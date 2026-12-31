//! Host-neutral procedure catalogue and persistent, generation-checked calls.
//! Spreadsheet glue belongs to the host (DNA Calc's `calc-vba`), not to this engine.
use calcvba_bundle::{ArrayElementType, coreir::CoreConst};
use calcvba_hal::{HostServices, adapters::builder::HostBuilder};
use calcvba_ir::{CalcProgram, CalcTy, FuncId};
use calcvba_rt_abi::host_entry::LinkedTarget;
use calcvba_runtime::ObjectRefExt;
use calcvba_runtime::Variant;
use calcvba_symbol::{TypeLibResolver, manifest as sym};
use std::{
    borrow::Cow,
    cell::{Cell, Ref, RefCell},
    marker::PhantomData,
    rc::Rc,
    sync::Arc,
};
mod automatic_session;
#[cfg(all(
    target_arch = "wasm32",
    target_os = "unknown",
    feature = "browser-worker"
))]
mod browser_worker;
mod cache;
mod debug;
mod events;
mod image;
mod invocation;
mod typed_stack;
use cache::PreparedCode;
pub use cache::{CacheStats, CodeCache, OwnedSession};
pub use calcvba_bundle::ProcedureKind;
pub use calcvba_host_api::ScalarType;
pub use calcvba_rt_abi::host_entry::{Arguments, Scalar, TYPED_ENTRY_ABI, TypedContext};
pub use calcvba_symbol::model::Visibility;
pub use calcvba_symbol::portability;
pub use debug::{DebugInstall, DebugInstaller, DebugTarget, FrameCompiler};
mod project_graph;
pub mod provider;

/// What the JIT needs of the page or worker around a WebAssembly build.
#[cfg(all(feature = "jit", target_family = "wasm"))]
pub use calcvba_jit::wasm_code;

/// Whether this build can run the JIT here. On WebAssembly somebody has to instantiate its code
/// ([`wasm_code::set_host`]).
pub fn jit_available() -> bool {
    #[cfg(all(feature = "jit", target_family = "wasm"))]
    return wasm_code::has_host();
    #[cfg(not(all(feature = "jit", target_family = "wasm")))]
    return cfg!(feature = "jit");
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Interpreter,
    Jit,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Parameter {
    pub name: String,
    pub ty: CalcTy,
    pub array_element: Option<ArrayElementType>,
    pub by_ref: bool,
    pub optional: bool,
    pub param_array: bool,
    pub default: Option<CoreConst>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Procedure {
    pub project: String,
    pub module: String,
    pub name: String,
    pub kind: ProcedureKind,
    pub visibility: Visibility,
    pub option_private_module: bool,
    pub parameters: Vec<Parameter>,
    pub return_type: Option<CalcTy>,
    id: FuncId,
    document_class: Option<usize>,
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum Error {
    #[error("compile: {0}")]
    Compile(String),
    #[error("unknown or ambiguous public procedure: {0}")]
    UnknownProcedure(String),
    #[error("unsupported signature: {0}")]
    UnsupportedSignature(String),
    #[error("stale procedure handle or handle from another session")]
    StaleHandle,
    #[error("procedure argument count/type mismatch")]
    ArgumentMismatch,
    #[error("execution budget exhausted")]
    BudgetExceeded,
    #[error("session is already executing")]
    Reentry,
    #[error("JIT backend is not enabled")]
    BackendUnavailable,
    #[error("backend does not support this module: {0}")]
    UnsupportedBackend(String),
    #[error("backend: {0}")]
    Backend(String),
    #[error("VBA error {number}: {description}")]
    Runtime {
        number: i32,
        description: String,
        vba_source: String,
    },
    /// `End`, or the debugger's Reset at a stop, ended the run before it returned: the
    /// procedure gives no value. After `End` the session has reset the project's module-level
    /// and Static variables (Excel's `Application.Run` raises 0x800A9C68 for it); after a Reset
    /// the debugging host resets it. A worksheet function ended so shows `#VALUE!` in Excel.
    #[error("the run ended with End or the debugger's Reset")]
    Ended,
}

/// A final JIT entry. The code has fixed-width zeros at the offsets in
/// `names`, which also records the function signature and frame information.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelocatableCode {
    pub project: String,
    pub procedure: String,
    pub form: String,
    pub bytes: Vec<u8>,
    pub names: Vec<String>,
}

/// Something in a project the JIT does not compile ([`Module::jit_declines`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JitDecline {
    /// `None` when the refusal is about the whole project.
    pub procedure: Option<String>,
    /// The refused statement's module and 1-based line; `None` when a procedure as a whole is
    /// refused.
    pub module: Option<String>,
    pub line: Option<u32>,
    /// The refused instruction's name, the same wherever it occurs.
    pub construct: Option<String>,
    pub reason: String,
}

/// One ordinary or frameless body available to this session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JitMade {
    pub stored: bool,
    pub project: String,
    pub procedure: String,
    pub form: String,
}

#[cfg(feature = "jit")]
fn form_name(frameless: bool) -> String {
    if frameless { "frameless" } else { "ordinary" }.into()
}

#[cfg(feature = "jit")]
fn procedure_name(program: &CalcProgram, index: usize) -> String {
    let func = &program.funcs[index];
    let module = if func.lines.module.is_empty() {
        // Synthetic members have no source lines.
        let proc = FuncId(index);
        program
            .classes
            .iter()
            .find(|class| {
                class.initialize == Some(proc)
                    || class.terminate == Some(proc)
                    || class.methods.iter().any(|method| method.proc == proc)
            })
            .map_or("<project>", |class| class.name.as_str())
    } else {
        &func.lines.module
    };
    let accessor = match func.kind {
        ProcedureKind::PropertyGet => ".Get",
        ProcedureKind::PropertyLet => ".Let",
        ProcedureKind::PropertySet => ".Set",
        ProcedureKind::Sub | ProcedureKind::Function => "",
    };
    format!("{module}.{}{accessor}", func.name)
}

#[derive(Clone)]
pub struct Module {
    #[cfg(feature = "jit")]
    stored: Vec<Arc<calcvba_jit::StoredCode>>,
    /// Hashes in link order of the prefix loaded from packed images.
    #[cfg(feature = "jit")]
    image_hashes: Vec<u64>,
    program: CalcProgram,
    reference_programs: Vec<CalcProgram>,
    procedures: Vec<Procedure>,
    standard_procedure_count: usize,
    host: Arc<dyn HostServices>,
    documents: Vec<DocumentModule>,
    codepage: Option<u16>,
    /// The project's source map when it was compiled for the debugger
    /// ([`Module::load_project_for_debugging`]).
    source_map: Option<calcvba_ir::source_map::SourceMap>,
    /// What that compilation started from, to compile watch expressions and Immediate lines at
    /// a stop ([`FrameCompiler`]).
    debug_source: Option<debug::DebugSource>,
    /// The referenced projects' source maps and debug sources, parallel to
    /// `reference_programs`, when they were compiled for the debugger
    /// ([`Module::load_project_graph_for_debugging`]).
    reference_debug: Vec<Option<(calcvba_ir::source_map::SourceMap, debug::DebugSource)>>,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct DocumentModule {
    name: String,
    host_type: String,
    class: usize,
}
impl DocumentModule {
    fn is_user_form(&self) -> bool {
        self.host_type.eq_ignore_ascii_case("MSForms.UserForm")
    }
}
impl Module {
    pub fn load(module_name: &str, source: &str) -> Result<Self, Error> {
        Self::load_with_portability(module_name, source, portability::Mode::Native)
    }

    pub fn load_with_portability(
        module_name: &str,
        source: &str,
        mode: portability::Mode,
    ) -> Result<Self, Error> {
        let manifest = sym::SymbolProjectManifest {
            project_name: "HostProject".into(),
            project_kind: sym::ProjectKind::Library,
            modules: vec![sym::ModuleUnit {
                module_name: module_name.into(),
                module_kind: sym::ModuleKind::Procedural,
                attributes: sym::ModuleAttributes::named(module_name),
                source: source.into(),
            }],
            references: vec![],
            reference_projects: vec![],
            conditional_constants: Default::default(),
            conditional_compilation_target: Default::default(),
            codepage: None,
        };
        Self::load_project_with_portability(
            &manifest,
            &calcvba_symbol::CatalogTypeLibResolver,
            mode,
        )
    }
    /// The host supplies ordered references, type libraries and module identities.
    /// No host library name, object model, ProgID or activation is invented here.
    pub fn load_project(
        manifest: &sym::SymbolProjectManifest,
        resolver: &dyn TypeLibResolver,
    ) -> Result<Self, Error> {
        Self::load_project_with_portability(
            manifest,
            resolver,
            portability::Mode::for_project(manifest),
        )
    }

    /// Load source with explicit portability requirements. Call `portability::check_project`
    /// to inspect the findings and host-dependent uses independently of compilation.
    pub fn load_project_with_portability(
        manifest: &sym::SymbolProjectManifest,
        resolver: &dyn TypeLibResolver,
        mode: portability::Mode,
    ) -> Result<Self, Error> {
        mode.check(std::slice::from_ref(manifest), portability::Host::current())
            .map_err(|diagnostic| Error::Compile(diagnostic.render_human()))?;
        Self::load_project_unchecked(manifest, resolver, mode, None)
    }

    /// [`Self::load_project_with_portability`] compiled for the debugger: the program carries
    /// its source statements and the module its source map. A session prepared from it runs on
    /// VM3 only, every call in frames, and takes a debug agent
    /// ([`OwnedSession::attach_debugger`]).
    /// The module keeps `manifest` and `resolver`: a watch expression or an Immediate line
    /// compiles against them at a stop ([`DebugTarget::compiler`]).
    pub fn load_project_for_debugging(
        manifest: &sym::SymbolProjectManifest,
        resolver: Arc<dyn TypeLibResolver>,
        mode: portability::Mode,
    ) -> Result<Self, Error> {
        mode.check(std::slice::from_ref(manifest), portability::Host::current())
            .map_err(|diagnostic| Error::Compile(diagnostic.render_human()))?;
        Self::load_project_unchecked(manifest, &*resolver.clone(), mode, Some(resolver))
    }

    /// [`Self::load_project_graph_with_portability`] compiled for the debugger: `manifests`
    /// holds the referenced projects first and the project last. Each is compiled as
    /// [`Self::load_project_for_debugging`] compiles one, so a run stops in a referenced
    /// project's procedures too, as the VBE stops in any open project.
    pub fn load_project_graph_for_debugging(
        manifests: &[sym::SymbolProjectManifest],
        resolver: Arc<dyn TypeLibResolver>,
        mode: portability::Mode,
    ) -> Result<Self, Error> {
        mode.check(manifests, portability::Host::current())
            .map_err(|diagnostic| Error::Compile(diagnostic.render_human()))?;
        let (project, references) = manifests
            .split_last()
            .ok_or_else(|| Error::Compile("empty project closure".into()))?;
        let mut reference_programs = Vec::with_capacity(references.len());
        let mut reference_debug = Vec::with_capacity(references.len());
        for manifest in references {
            let module =
                Self::load_project_unchecked(manifest, &*resolver, mode, Some(resolver.clone()))?;
            reference_programs.push(module.program);
            reference_debug.push(module.source_map.zip(module.debug_source));
        }
        let mut module =
            Self::load_project_unchecked(project, &*resolver.clone(), mode, Some(resolver))?;
        module.reference_programs = reference_programs;
        module.reference_debug = reference_debug;
        Ok(module)
    }

    /// Whether this module was compiled for the debugger.
    pub fn debuggable(&self) -> bool {
        self.source_map.is_some() && self.debug_source.is_some()
    }

    fn load_project_unchecked(
        manifest: &sym::SymbolProjectManifest,
        resolver: &dyn TypeLibResolver,
        mode: portability::Mode,
        // A debug compilation keeps its type libraries ([`Self::load_project_for_debugging`]).
        debug: Option<Arc<dyn TypeLibResolver>>,
    ) -> Result<Self, Error> {
        let (core, catalogue) =
            calcvba_bind::bind_host_project(manifest, resolver, mode, debug.is_some())
                .map_err(|e| Error::Compile(e.to_diagnostic().render_human()))?;
        let (mut program, mut source_map) = calcvba_ir::elaborate::elaborate_with_source_map(
            &core,
            &calcvba_ir::elaborate::ElaborateOptions::default(),
        )
        .map_err(|e| Error::Compile(e.to_string()))?;
        // A source-module host has explicit bound procedures, not an implicit
        // program run entry or diagnostic entry-local snapshot. Initialization
        // remains the separate compiler-owned global initializer.
        let elaborated_entry = program.entry.take();
        if debug.is_some() {
            let map = source_map
                .as_mut()
                .ok_or_else(|| Error::Compile("a debug compilation has no source map".into()))?;
            // Clearing the entry renumbers nothing the map points at; the map describes the
            // program as linked.
            map.program = Some(calcvba_ir::source_map::ProgramFingerprint::of(&program));
        } else {
            source_map = None;
        }
        calcvba_ir::verify_program(&program).map_err(|e| {
            // Name the procedures the verifier points at by index.
            let text = format!("{e:?}");
            let named: Vec<String> = program
                .funcs
                .iter()
                .enumerate()
                .filter(|(i, _)| text.contains(&format!("func: {i},")))
                .map(|(i, f)| format!("{i}={}", f.name))
                .collect();
            let mut at = Vec::new();
            for (i, f) in program.funcs.iter().enumerate() {
                for (b, block) in f.blocks.iter().enumerate() {
                    for (j, inst) in block.instrs.iter().enumerate() {
                        if text.contains(&format!("func: {i}, block: {b}, inst: {j},")) {
                            at.push(format!("{}#{b}.{j}: {inst:?}", f.name));
                        }
                    }
                }
            }
            Error::Compile(format!(
                "invalid program: {text} (procedures {}; instructions {})",
                named.join(", "),
                at.join("; ")
            ))
        })?;
        let documents: Vec<_> = manifest
            .modules
            .iter()
            .filter(|m| m.module_kind == sym::ModuleKind::Document)
            .filter_map(|m| {
                Some(DocumentModule {
                    name: m.module_name.clone(),
                    host_type: m.attributes.host_document_type.clone()?,
                    class: program
                        .classes
                        .iter()
                        .position(|c| c.name.eq_ignore_ascii_case(&m.module_name))?,
                })
            })
            .collect();
        let mut procedures: Vec<_> = catalogue
            .into_iter()
            .filter_map(|p| {
                let module = manifest
                    .modules
                    .iter()
                    .find(|module| module.module_name.eq_ignore_ascii_case(&p.module))?;
                let func = &program.funcs[p.index];
                let document_class = match module.module_kind {
                    sym::ModuleKind::Procedural => None,
                    sym::ModuleKind::Document
                        if matches!(p.visibility, Visibility::Public | Visibility::Private)
                            && matches!(
                                func.kind,
                                ProcedureKind::Sub | ProcedureKind::Function
                            ) =>
                    {
                        Some(
                            documents
                                .iter()
                                .find(|document| document.name.eq_ignore_ascii_case(&p.module))?
                                .class,
                        )
                    }
                    _ => return None,
                };
                let hidden_parameters = usize::from(document_class.is_some());
                Some(Procedure {
                    project: manifest.project_name.clone(),
                    module: p.module,
                    name: p.name,
                    kind: func.kind,
                    visibility: p.visibility,
                    option_private_module: p.option_private_module,
                    parameters: func
                        .locals
                        .iter()
                        .take(func.param_count)
                        .zip(&core.procs[p.index].params)
                        .skip(hidden_parameters)
                        .map(|(local, param)| Parameter {
                            name: local.name.clone(),
                            ty: local.ty.clone(),
                            array_element: local.array_element.clone(),
                            by_ref: param.by_ref,
                            optional: param.optional,
                            param_array: param.variadic,
                            default: param.default.clone(),
                        })
                        .collect(),
                    return_type: func.return_local.map(|id| func.locals[id.0].ty.clone()),
                    id: FuncId(p.index),
                    document_class,
                })
            })
            .collect();
        procedures.sort_by_key(|procedure| procedure.document_class.is_some());
        let standard_procedure_count = procedures
            .iter()
            .take_while(|procedure| procedure.document_class.is_none())
            .count();
        Ok(Self {
            program,
            reference_programs: vec![],
            #[cfg(feature = "jit")]
            stored: vec![],
            #[cfg(feature = "jit")]
            image_hashes: vec![],
            reference_debug: vec![],
            procedures,
            standard_procedure_count,
            host: HostBuilder::new().build(),
            documents,
            codepage: manifest.codepage,
            source_map,
            debug_source: debug.map(|typelibs| debug::DebugSource {
                manifest: manifest.clone(),
                typelibs,
                entry: elaborated_entry,
            }),
        })
    }
    /// Compile leaf-first units, retaining independent canonical stores.
    pub fn load_project_graph(
        manifests: &[sym::SymbolProjectManifest],
        resolver: &dyn TypeLibResolver,
    ) -> Result<Self, Error> {
        let mode = manifests
            .last()
            .map(portability::Mode::for_project)
            .unwrap_or(portability::Mode::Native);
        Self::load_project_graph_with_portability(manifests, resolver, mode)
    }

    /// Compile leaf-first units with explicit portability enforcement across the whole closure.
    pub fn load_project_graph_with_portability(
        manifests: &[sym::SymbolProjectManifest],
        resolver: &dyn TypeLibResolver,
        mode: portability::Mode,
    ) -> Result<Self, Error> {
        mode.check(manifests, portability::Host::current())
            .map_err(|diagnostic| Error::Compile(diagnostic.render_human()))?;
        Self::load_project_graph_unchecked(manifests, resolver, mode)
    }

    fn load_project_graph_unchecked(
        manifests: &[sym::SymbolProjectManifest],
        resolver: &dyn TypeLibResolver,
        mode: portability::Mode,
    ) -> Result<Self, Error> {
        let mut modules = manifests
            .iter()
            .map(|m| Self::load_project_unchecked(m, resolver, mode, None))
            .collect::<Result<Vec<_>, _>>()?;
        let mut root = modules
            .pop()
            .ok_or_else(|| Error::Compile("empty project closure".into()))?;
        root.reference_programs = modules.into_iter().map(|m| m.program).collect();
        Ok(root)
    }
    /// This module and what it refers to as a compiled image, which [`Self::from_image`] reads
    /// and [`Self::load_project_with_compiled_references`] takes in place of the sources. A
    /// build makes it once; it holds for the CalcVBA revision that wrote it.
    pub fn to_image(&self) -> Result<Vec<u8>, Error> {
        image::write(self)
    }

    /// The module that [`Self::to_image`] wrote, ready to run: nothing is compiled. It has no
    /// host yet, and nothing for the debugger.
    pub fn from_image(bytes: &[u8]) -> Result<Self, Error> {
        image::read(bytes)
    }

    /// Compile `manifest` alone and link it to projects compiled before: `references` holds what
    /// [`Self::to_image`] wrote for each, leaf first. `manifest.reference_projects` still
    /// describes them, and only declarations are read there: procedures may have no body.
    pub fn load_project_with_compiled_references(
        manifest: &sym::SymbolProjectManifest,
        references: &[&[u8]],
        resolver: &dyn TypeLibResolver,
        mode: portability::Mode,
    ) -> Result<Self, Error> {
        let mut programs = Vec::with_capacity(references.len());
        #[cfg(feature = "jit")]
        let mut hashes = Vec::new();
        for bytes in references {
            let reference = Self::from_image(bytes)?;
            #[cfg(feature = "jit")]
            hashes.extend(reference.image_hashes);
            programs.extend(reference.reference_programs);
            programs.push(reference.program);
        }
        let mut module = Self::load_project_with_portability(manifest, resolver, mode)?;
        module.reference_programs = programs;
        #[cfg(feature = "jit")]
        {
            module.image_hashes = hashes;
        }
        Ok(module)
    }

    /// The capabilities this module's code can request, read from its bound OxIR (and its
    /// reference programs). A static over-approximation; see `calcvba_lib::triage`.
    pub fn predicted_capabilities(&self) -> calcvba_lib::Prediction {
        let mut programs = self.programs().into_iter();
        let mut total = calcvba_lib::predicted_capabilities(programs.next().expect("a program"));
        for program in programs {
            total.merge(&calcvba_lib::predicted_capabilities(program));
        }
        total
    }
    /// Each procedure the JIT does not compile, with the reason; empty when the module can run
    /// on [`Backend::Jit`]. Nothing runs.
    pub fn jit_declines(&self) -> Result<Vec<JitDecline>, Error> {
        #[cfg(feature = "jit")]
        return Ok(calcvba_jit::JitEngine
            .declines(&self.programs())
            .map_err(jit_error)?
            .into_iter()
            .map(|decline| {
                let (module, line) = decline.location.map(|at| (at.module, at.line)).unzip();
                JitDecline {
                    procedure: decline.procedure,
                    module,
                    line,
                    construct: decline.construct,
                    reason: decline.reason,
                }
            })
            .collect());
        #[cfg(not(feature = "jit"))]
        Err(Error::BackendUnavailable)
    }
    /// Final ordinary and frameless code of this project and its compiled
    /// references, in program order. No VBA runs.
    pub fn relocatable_code(&self) -> Result<Vec<RelocatableCode>, Error> {
        #[cfg(feature = "jit")]
        {
            let programs = self.programs();
            let forms = calcvba_jit::JitEngine
                .relocatable_code(&programs)
                .map_err(jit_error)?;
            Ok(forms
                .into_iter()
                .map(|code| {
                    let program = programs[code.program];
                    RelocatableCode {
                        project: program.unit_name.clone(),
                        procedure: procedure_name(program, code.procedure),
                        form: form_name(code.frameless),
                        bytes: code.bytes,
                        names: code.names,
                    }
                })
                .collect())
        }
        #[cfg(not(feature = "jit"))]
        Err(Error::BackendUnavailable)
    }

    /// Final ordinary and frameless bodies of the selected library procedures.
    /// The filter receives the same qualified names as [Self::relocatable_code].
    pub fn stored_code(
        &self,
        project: &str,
        keep: &dyn Fn(&str) -> bool,
    ) -> Result<Vec<u8>, Error> {
        #[cfg(feature = "jit")]
        {
            calcvba_jit::JitEngine
                .stored_code(&self.programs(), project, &|library, i| {
                    keep(&procedure_name(library, i))
                })
                .map_err(jit_error)
        }
        #[cfg(not(feature = "jit"))]
        {
            let _ = (project, keep);
            Err(Error::BackendUnavailable)
        }
    }

    /// Attach trusted executable code from [Self::stored_code] for one library.
    /// Only load files shipped with the application. Compatibility checks do
    /// not make code from another source safe to execute.
    pub fn with_stored_code(self, code: Arc<[u8]>) -> Result<Module, Error> {
        #[cfg(feature = "jit")]
        {
            let mut module = self;
            let file =
                calcvba_jit::StoredCode::read(code, &module.programs(), &module.image_hashes)
                    .map_err(jit_error)?;
            if module
                .stored
                .iter()
                .any(|other| other.name() == file.name())
            {
                return Err(Error::Compile(format!(
                    "stored code already supplied for {}",
                    file.name()
                )));
            }
            module.stored.push(Arc::new(file));
            Ok(module)
        }
        #[cfg(not(feature = "jit"))]
        {
            let _ = code;
            Err(Error::BackendUnavailable)
        }
    }

    fn programs(&self) -> Vec<&CalcProgram> {
        self.reference_programs
            .iter()
            .chain(std::iter::once(&self.program))
            .collect()
    }
    pub fn with_host(mut self, host: Arc<dyn HostServices>) -> Self {
        self.host = host;
        self
    }
    pub fn procedures(&self) -> impl ExactSizeIterator<Item = &Procedure> {
        self.procedures[..self.standard_procedure_count].iter()
    }
    /// Document commands are reached by their code name and procedure name.
    pub fn document_procedures(&self) -> impl ExactSizeIterator<Item = &Procedure> {
        self.procedures[self.standard_procedure_count..].iter()
    }
    pub fn com_interfaces(&self) -> &[calcvba_ir::ComInterface] {
        &self.program.com_interfaces
    }
    pub fn event_routes(&self) -> &[calcvba_bundle::EventRoute] {
        &self.program.event_routes
    }
    pub fn prepare(&self, backend: Backend) -> Result<Session<'_>, Error> {
        Session::new(self, backend)
    }
    pub fn into_session(self, backend: Backend) -> Result<OwnedSession, Error> {
        OwnedSession::new(self, backend)
    }
}

/// Bind-once dynamic adapter. Arguments/results retain exact VBA carriers.
/// ByRef arguments given as host cells alias them (call_values_by_ref,
/// call_values_with_writebacks); other ByRef arguments are private copies.
#[derive(Clone)]
pub struct BoundProcedure {
    owner: Rc<()>,
    generation: u64,
    id: FuncId,
    metadata: usize,
}
impl BoundProcedure {
    pub fn generation(&self) -> u64 {
        self.generation
    }
}

/// Contains no public address and cannot execute without a matching live session.
pub struct TypedProcedure<A, R> {
    bound: BoundProcedure,
    #[cfg(feature = "jit")]
    native: Option<calcvba_jit::TypedEntry<A, R>>,
    signature: PhantomData<fn() -> (A, R)>,
}

// One per loaded session, called through on every entry: boxing the interpreter would add an
// indirection to each call for no saving.
#[allow(clippy::large_enum_variant)]
enum Executable<'a> {
    Interpreter(RefCell<calcvba_vm3::Vm3<'a>>),
    #[cfg(feature = "jit")]
    Jit(
        Rc<calcvba_jit::CompiledImage<'a>>,
        // Shared with the run while it is parked on a stack of its own.
        Rc<RefCell<calcvba_jit::JitSession<'a>>>,
    ),
}

/// The host policy's code page override wins over the project's own code page.
fn effective_codepage(host: &dyn HostServices, module: &Module) -> Option<u16> {
    host.policy().codepage.or(module.codepage)
}

/// The typed form of a procedure, or why it has none, worked out when it is first asked for: a
/// project may have thousands of procedures that nothing calls this way.
type TypedCode<'a> = std::cell::LazyCell<
    Result<calcvba_vm3::typed::TypedInterpreter<'a>, String>,
    Box<dyn FnOnce() -> Result<calcvba_vm3::typed::TypedInterpreter<'a>, String> + 'a>,
>;

fn typed_code<'a>(
    bind: impl FnOnce() -> Result<calcvba_vm3::typed::TypedInterpreter<'a>, String> + 'a,
) -> TypedCode<'a> {
    std::cell::LazyCell::new(Box::new(bind))
}

pub struct Session<'a> {
    /// The JIT's run while it waits. First, so that it ends before what it borrows.
    #[cfg(feature = "jit")]
    parked: RefCell<Option<calcvba_jit::waiting::Parked>>,
    module: &'a Module,
    programs: Vec<&'a CalcProgram>,
    host: &'a dyn HostServices,
    executable: Executable<'a>,
    typed: Vec<TypedCode<'a>>,
    owning_typed: Vec<Vec<TypedCode<'a>>>,
    owner: Rc<()>,
    generation: u64,
    executing: RefCell<()>,
    typed_depth: Cell<u32>,
    typed_context: Cell<*mut calcvba_host_api::TypedContext>,
    suspended: Cell<u32>,
    /// The run is parked at a host call that waits for its answer; `suspended` keeps every other
    /// call out until it goes on.
    waiting: Cell<bool>,
    /// What waits is an event handler that no procedure's call encloses: the host delivers its
    /// event again to go on.
    waiting_handler: Cell<bool>,
    object_owner: RefCell<calcvba_runtime::object_owner::RuntimeObjectOwner>,
    automatic: Rc<events::AutomaticEvents>,
    /// The debug agent's hooks while one is installed ([`OwnedSession::attach_debugger`]).
    debugger: RefCell<Option<debug::DebugHooks<'a>>>,
    /// The agent is to go once no VBA of this session runs.
    detach_asked: Cell<bool>,
    /// Why the project has no typed entries ([`END_TYPED`], [`OUTSIDE_TYPED`],
    /// [`REFERENCE_TYPED`]), if it has none: its document event handlers then run on the
    /// session's run.
    general_only: Option<&'static str>,
    /// [`runs_by_name`].
    runs_by_name: bool,
}
#[cfg(feature = "jit")]
impl Drop for Session<'_> {
    /// A run that still waits ends in what every call of the session runs in: its objects' owner
    /// and its code page, whatever the thread is in at the moment.
    fn drop(&mut self) {
        let Some(parked) = self.parked.take() else {
            return;
        };
        // While the thread ends there is nothing to enter.
        if !calcvba_runtime::events::thread_lives() {
            return;
        }
        let _codepage =
            calcvba_runtime::ansi::enter_codepage(effective_codepage(self.host, self.module));
        let _object_scope = self.object_owner.borrow().enter();
        drop(parked);
    }
}

struct TypedActivation<'a> {
    _codepage: calcvba_runtime::ansi::CodepageGuard,
    _policy: calcvba_hal::capability::HostPolicyScope,
    _wait: calcvba_hal::wait::WaitScope,
    _executing: Ref<'a, ()>,
    depth: &'a Cell<u32>,
    context: &'a Cell<*mut calcvba_host_api::TypedContext>,
}
thread_local! {
    // Bound the whole synchronous engine stack, including callbacks that cross
    // multiple independent sessions on the same host thread.
    static TYPED_CALL_DEPTH: Cell<u32> = const { Cell::new(0) };
}
impl Drop for TypedActivation<'_> {
    fn drop(&mut self) {
        let left = TYPED_CALL_DEPTH.with(|depth| {
            depth.set(depth.get() - 1);
            depth.get()
        });
        if left == 0 {
            calcvba_host_api::discard_unhandled_event_failure();
        }
        self.depth.set(self.depth.get() - 1);
        if self.depth.get() == 0 {
            self.context.set(std::ptr::null_mut());
        }
    }
}
const INITIALIZATION_BUDGET: u64 = 1_000_000;
/// Why a project with `End` has no typed entries: `End` ends the run and resets the project,
/// which the Variant entry ([`Session::call_bound`]) does and the typed entries do not.
const END_TYPED: &str = "the project uses End, which runs through the Variant entry";
/// Why a project that makes objects outside the host's own has no typed entries on a host that
/// asks for it ([`HostServices::typed_route_takes_outside_objects`]).
const OUTSIDE_TYPED: &str =
    "the project uses outside objects, which are called through the Variant entry";
/// Why a project with ByRef references has no typed entries: a reference reaches into the cell of
/// the element or field it stands for, and typed frames hold no such cells.
const REFERENCE_TYPED: &str =
    "the project refers to elements or fields, which the Variant entry reaches in place";
/// Whether the code can make or get an object that is neither the host's nor CalcVBA's own.
fn uses_outside_objects(module: &Module, host: &dyn HostServices) -> bool {
    let predicted = module.predicted_capabilities();
    predicted.com_progid_unknown
        || predicted
            .details
            .get(&calcvba_hal::Capability::ComActivate)
            .is_some_and(|classes| {
                classes.iter().any(|class| {
                    !host.is_host_class(class) && !class.eq_ignore_ascii_case("VBScript.RegExp")
                })
            })
}
/// Whether the code calls a member named `Run`, as `Application.Run` is.
fn runs_by_name(module: &Module) -> bool {
    module.programs().iter().any(|program| {
        let early = |method: &calcvba_ir::ComMethodRef| {
            let interface = program.com_interfaces.get(method.iface.0);
            let member = interface.and_then(|own| own.com_members()?.get(method.member));
            member.is_some_and(|member| member.name.eq_ignore_ascii_case("Run"))
        };
        let blocks = program.funcs.iter().flat_map(|func| &func.blocks);
        blocks
            .flat_map(|block| &block.instrs)
            .any(|inst| match inst {
                calcvba_ir::CalcInst::ComCallEarly { method, .. } => early(method),
                calcvba_ir::CalcInst::ComCallLate { name, .. } => name.eq_ignore_ascii_case("Run"),
                _ => false,
            })
    })
}
impl<'a> Session<'a> {
    fn new(module: &'a Module, backend: Backend) -> Result<Self, Error> {
        PreparedCode::compile(module, backend, None)?.start(&*module.host)
    }
    fn from_code(
        module: &'a Module,
        host: &'a dyn HostServices,
        code: PreparedCode<'a>,
    ) -> Result<Self, Error> {
        let object_owner = calcvba_runtime::object_owner::RuntimeObjectOwner::fresh()
            .ok_or_else(|| Error::Backend("object owner identity exhausted".into()))?;
        let _codepage = calcvba_runtime::ansi::enter_codepage(effective_codepage(host, module));
        let _object_scope = object_owner.enter();
        let executable = match code {
            PreparedCode::Interpreter(_) => Executable::Interpreter(RefCell::new(
                calcvba_vm3::Vm3::link_with_budget(
                    &module.programs(),
                    host,
                    Some(INITIALIZATION_BUDGET),
                )
                .map_err(vm_error)?,
            )),
            #[cfg(feature = "jit")]
            PreparedCode::Jit(_, image) => {
                let mut state = image.start_session(host).map_err(jit_error)?;
                let result = image
                    .initialize_session(&mut state, INITIALIZATION_BUDGET)
                    .map_err(jit_error)?;
                if result.raised {
                    return Err(Error::Runtime {
                        number: result.err.number,
                        description: result.err.description,
                        vba_source: result.err.source,
                    });
                }
                Executable::Jit(image, Rc::new(RefCell::new(state)))
            }
        };
        let debug = module.debuggable();
        let ends = module.programs().iter().any(|program| {
            program.funcs.iter().any(|func| {
                func.blocks
                    .iter()
                    .any(|block| matches!(block.terminator, calcvba_ir::CalcTerminator::Halt))
            })
        });
        let refers = module.programs().iter().any(|program| {
            program.funcs.iter().any(|func| {
                func.blocks
                    .iter()
                    .flat_map(|block| &block.instrs)
                    .any(|inst| matches!(inst, calcvba_ir::CalcInst::MakeRef { .. }))
            })
        });
        let general_only = if ends {
            Some(END_TYPED)
        } else if !host.typed_route_takes_outside_objects() && uses_outside_objects(module, host) {
            Some(OUTSIDE_TYPED)
        } else if refers {
            Some(REFERENCE_TYPED)
        } else {
            None
        };
        let programs = module.programs();
        let has_classes = programs.iter().any(|program| !program.classes.is_empty());
        let refused = if debug {
            Some(debug::DEBUG_TYPED)
        } else {
            general_only
        };
        let typed = module
            .program
            .funcs
            .iter()
            .map(|func| {
                typed_code(move || {
                    if let Some(why) = refused {
                        Err(why.into())
                    } else if has_classes {
                        Err("source class sessions require owning activations".into())
                    } else {
                        calcvba_vm3::typed::TypedInterpreter::bind_with_interfaces(
                            func,
                            &module.program.com_interfaces,
                        )
                    }
                })
            })
            .collect();
        let all: Rc<[_]> = programs.as_slice().into();
        let owning_typed = programs
            .iter()
            .map(|&program| {
                let bind = |func| {
                    let all = all.clone();
                    typed_code(move || match refused {
                        Some(why) => Err(why.into()),
                        None => calcvba_vm3::typed::TypedInterpreter::bind_with_programs(
                            func, program, &all,
                        ),
                    })
                };
                program.funcs.iter().map(bind).collect()
            })
            .collect();
        let event_state = match &executable {
            Executable::Interpreter(state) => state.borrow().typed_event_state(),
            #[cfg(feature = "jit")]
            Executable::Jit(_, state) => state.borrow().typed_event_state(),
        };
        Ok(Self {
            automatic: events::AutomaticEvents::new(event_state),
            object_owner: RefCell::new(object_owner),
            module,
            programs,
            host,
            executable,
            typed,
            owning_typed,
            owner: Rc::new(()),
            generation: 1,
            executing: RefCell::new(()),
            typed_depth: Cell::new(0),
            typed_context: Cell::new(std::ptr::null_mut()),
            suspended: Cell::new(0),
            waiting: Cell::new(false),
            waiting_handler: Cell::new(false),
            #[cfg(feature = "jit")]
            parked: RefCell::new(None),
            debugger: RefCell::new(None),
            detach_asked: Cell::new(false),
            general_only,
            runs_by_name: runs_by_name(module),
        })
    }
    /// Reinitialize globals/Static/Err using retained code. Bound handles stay valid, and a
    /// debugger stays attached with its breakpoints, as after the VBE's Reset.
    pub fn reset(&self) -> Result<(), Error> {
        if self.suspended.get() != 0 {
            return Err(Error::Reentry);
        }
        let _executing = self
            .executing
            .try_borrow_mut()
            .map_err(|_| Error::Reentry)?;
        let next_owner = calcvba_runtime::object_owner::RuntimeObjectOwner::fresh()
            .ok_or_else(|| Error::Backend("object owner identity exhausted".into()))?;
        let _codepage =
            calcvba_runtime::ansi::enter_codepage(effective_codepage(self.host, self.module));
        let _object_scope = next_owner.enter();
        let _policy = self.host.enter_policy();
        match &self.executable {
            Executable::Interpreter(state) => {
                let mut next = calcvba_vm3::Vm3::link_with_budget(
                    &self.module.programs(),
                    self.host,
                    Some(INITIALIZATION_BUDGET),
                )
                .map_err(vm_error)?;
                // Under the debugger the new VM takes it over: breakpoints, watches, the pause
                // flag and the agent.
                if self.debugger_attached() {
                    state
                        .try_borrow_mut()
                        .map_err(|_| Error::Reentry)?
                        .debug_hand_over(&mut next)
                        .map_err(vm_error)?;
                }
                // Clearing may run handlers, so it happens with the state unborrowed, and only
                // once the replacement exists: a failed reset leaves the old bindings in place.
                drop(state.try_borrow_mut().map_err(|_| Error::Reentry)?);
                self.automatic.clear();
                *state.try_borrow_mut().map_err(|_| Error::Reentry)? = next;
            }
            #[cfg(feature = "jit")]
            Executable::Jit(image, state) => {
                let mut next = image.start_session(self.host).map_err(jit_error)?;
                let result = image
                    .initialize_session(&mut next, INITIALIZATION_BUDGET)
                    .map_err(jit_error)?;
                if result.raised {
                    return Err(Error::Runtime {
                        number: result.err.number,
                        description: result.err.description,
                        vba_source: result.err.source,
                    });
                }
                // Clearing may run handlers, so it happens with the state unborrowed, and only
                // once the replacement exists: a failed reset leaves the old bindings in place.
                drop(state.try_borrow_mut().map_err(|_| Error::Reentry)?);
                self.automatic.clear();
                *state.try_borrow_mut().map_err(|_| Error::Reentry)? = next;
            }
        }
        *self.object_owner.borrow_mut() = next_owner;
        let state = match &self.executable {
            Executable::Interpreter(state) => state.borrow().typed_event_state(),
            #[cfg(feature = "jit")]
            Executable::Jit(_, state) => state.borrow().typed_event_state(),
        };
        self.automatic.adopt(state);
        let documents = self
            .automatic
            .documents
            .borrow()
            .iter()
            .map(|((_, class), source)| (*class, source.clone()))
            .collect::<Vec<_>>();
        self.automatic.documents.borrow_mut().clear();
        drop(_executing);
        for (class, source) in documents {
            let document = self
                .module
                .documents
                .iter()
                .find(|d| d.class == class)
                .ok_or(Error::ArgumentMismatch)?;
            self.bind_document(&document.name, &source, !document.is_user_form())?;
        }
        Ok(())
    }
    pub fn backend(&self) -> Backend {
        match &self.executable {
            Executable::Interpreter(_) => Backend::Interpreter,
            #[cfg(feature = "jit")]
            Executable::Jit(..) => Backend::Jit,
        }
    }
    /// Who owns the instances that this session makes ([`calcvba_runtime::ObjectRefExt::object_owner_id`]).
    /// Another one after `End`.
    pub fn object_owner(&self) -> u64 {
        self.object_owner.borrow().id()
    }
    pub fn procedures(&self) -> impl ExactSizeIterator<Item = &Procedure> {
        self.module.procedures()
    }
    pub fn document_procedures(&self) -> impl ExactSizeIterator<Item = &Procedure> {
        self.module.document_procedures()
    }
    pub fn com_interfaces(&self) -> &[calcvba_ir::ComInterface] {
        self.module.com_interfaces()
    }
    pub fn bind(
        &self,
        module: &str,
        name: &str,
        kind: ProcedureKind,
    ) -> Result<BoundProcedure, Error> {
        let module_key = calcvba_symbol::model::fold_identifier(module);
        let name_key = calcvba_symbol::model::fold_identifier(name);
        let mut candidates = self.module.procedures.iter().enumerate().filter(|(_, p)| {
            p.visibility == Visibility::Public
                && calcvba_symbol::model::fold_identifier(&p.module) == module_key
                && calcvba_symbol::model::fold_identifier(&p.name) == name_key
                && p.kind == kind
        });
        let (index, procedure) = candidates
            .next()
            .ok_or_else(|| Error::UnknownProcedure(format!("{module}.{name}")))?;
        if candidates.next().is_some() {
            return Err(Error::UnknownProcedure(format!("{module}.{name}")));
        }
        Ok(BoundProcedure {
            owner: self.owner.clone(),
            generation: self.generation,
            id: procedure.id,
            metadata: index,
        })
    }
    /// One of this session's [`Self::procedures`], Private or not: for a host that runs the
    /// procedure its user is in, as the VBE's Run Sub does. [`Self::bind`] finds a Public one
    /// by name.
    pub fn bind_procedure(&self, procedure: &Procedure) -> Result<BoundProcedure, Error> {
        let index = self
            .module
            .procedures
            .iter()
            .position(|p| p == procedure)
            .ok_or(Error::StaleHandle)?;
        Ok(BoundProcedure {
            owner: self.owner.clone(),
            generation: self.generation,
            id: procedure.id,
            metadata: index,
        })
    }
    fn validate(&self, handle: &BoundProcedure) -> Result<(), Error> {
        if handle.generation != self.generation || !Rc::ptr_eq(&handle.owner, &self.owner) {
            return Err(Error::StaleHandle);
        }
        Ok(())
    }
    fn validate_typed(&self, handle: &BoundProcedure) -> Result<(), Error> {
        self.validate(handle)?;
        if self.module.procedures[handle.metadata]
            .document_class
            .is_some()
        {
            return Err(Error::UnsupportedSignature(
                "use a bound document command call".into(),
            ));
        }
        Ok(())
    }
    pub fn bind_typed<A: Arguments, R: Scalar>(
        &self,
        module: &str,
        name: &str,
    ) -> Result<TypedProcedure<A, R>, Error> {
        let bound = self.bind(module, name, ProcedureKind::Function)?;
        self.bind_typed_handle(&bound)
    }
    /// Add a checked native signature to an already resolved Function/Property Get.
    pub fn bind_typed_handle<A: Arguments, R: Scalar>(
        &self,
        bound: &BoundProcedure,
    ) -> Result<TypedProcedure<A, R>, Error> {
        self.validate_typed(bound)?;
        let typed = self.typed[bound.id.0]
            .as_ref()
            .map_err(|e| Error::UnsupportedSignature(e.clone()))?;
        if typed.layout().parameters != A::types() || typed.layout().result != R::TYPE {
            return Err(Error::ArgumentMismatch);
        }
        #[cfg(feature = "jit")]
        let native = match &self.executable {
            Executable::Interpreter(_) => None,
            Executable::Jit(image, _) => {
                Some(image.bind_typed::<A, R>(bound.id).map_err(jit_error)?)
            }
        };
        Ok(TypedProcedure {
            bound: bound.clone(),
            #[cfg(feature = "jit")]
            native,
            signature: PhantomData,
        })
    }
    /// No name lookup, Variant argument vector, Variant frame or allocation.
    pub fn call_typed<A: Arguments, R: Scalar>(
        &self,
        handle: &TypedProcedure<A, R>,
        args: A,
        max_blocks: u64,
    ) -> Result<R, Error> {
        self.call_typed_in_context(
            handle,
            args,
            &mut calcvba_host_api::TypedContext {
                remaining_blocks: max_blocks,
            },
        )
    }
    pub fn call_typed_in_context<A: Arguments, R: Scalar>(
        &self,
        handle: &TypedProcedure<A, R>,
        args: A,
        context: &mut calcvba_host_api::TypedContext,
    ) -> Result<R, Error> {
        self.validate(&handle.bound)?;
        let _activation = self.enter_typed(context)?;
        let result = if !args.is_valid() {
            Err(6)
        } else {
            match &self.executable {
                Executable::Interpreter(_) => {
                    let typed = self.typed[handle.bound.id.0]
                        .as_ref()
                        .expect("bound typed interpreter");
                    let slots = args.slots();
                    typed
                        .invoke_slots(&slots[..A::COUNT], context)
                        .map(R::from_bits)
                }
                #[cfg(feature = "jit")]
                Executable::Jit(image, _) => handle
                    .native
                    .as_ref()
                    .expect("bound native entry")
                    .invoke_in_context(image, args, context),
            }
        };
        result.map_err(|number| self.typed_error(number))
    }
    fn enter_typed(
        &self,
        context: &mut calcvba_host_api::TypedContext,
    ) -> Result<TypedActivation<'_>, Error> {
        self.enter_activation(context, false)
    }
    fn enter_activation(
        &self,
        context: &mut calcvba_host_api::TypedContext,
        resuming: bool,
    ) -> Result<TypedActivation<'_>, Error> {
        if self.suspended.get() != 0 && self.typed_depth.get() == 0 && !resuming {
            return Err(Error::Reentry);
        }
        let executing = self.executing.try_borrow().map_err(|_| Error::Reentry)?;
        let pointer = context as *mut _;
        if self.typed_depth.get() != 0 && self.typed_context.get() != pointer {
            return Err(Error::Reentry);
        }
        if !TYPED_CALL_DEPTH.with(|depth| {
            if depth.get() >= 64 {
                false
            } else {
                depth.set(depth.get() + 1);
                true
            }
        }) {
            return Err(self.typed_error(28));
        }
        self.typed_context.set(pointer);
        self.typed_depth.set(self.typed_depth.get() + 1);
        Ok(TypedActivation {
            _codepage: calcvba_runtime::ansi::enter_codepage(effective_codepage(
                self.host,
                self.module,
            )),
            _policy: self.host.enter_policy(),
            _wait: calcvba_hal::wait::scope(false),
            _executing: executing,
            depth: &self.typed_depth,
            context: &self.typed_context,
        })
    }
    fn typed_error(&self, number: i32) -> Error {
        if number == -1 {
            return Error::BudgetExceeded;
        }
        match &self.executable {
            Executable::Interpreter(state) => {
                if let Ok(mut state) = state.try_borrow_mut() {
                    state.record_typed_entry_error(number);
                }
            }
            #[cfg(feature = "jit")]
            Executable::Jit(_, state) => {
                // A run that waits keeps its state, and its own `Err`.
                if let Ok(mut state) = state.try_borrow_mut() {
                    state.record_typed_entry_error(number);
                }
            }
        }
        Error::Runtime {
            number,
            description: calcvba_runtime::default_error_message(number).into(),
            vba_source: self.module.program.unit_name.clone(),
        }
    }
    pub fn bind_slots(
        &self,
        bound: &BoundProcedure,
        arguments: &[ScalarType],
        result: ScalarType,
    ) -> Result<(), Error> {
        self.validate_typed(bound)?;
        let layout = self.typed[bound.id.0]
            .as_ref()
            .or(self.owning_typed.last().expect("root entries")[bound.id.0].as_ref())
            .map_err(|e| Error::UnsupportedSignature(e.clone()))?
            .layout();
        if !layout.has_result
            || !matches!(
                layout.result.legacy(),
                Some(ScalarType::Long | ScalarType::Double | ScalarType::HostObject)
            )
        {
            return Err(Error::UnsupportedSignature(
                "typed host Sub entry requires an explicit void carrier".into(),
            ));
        }
        if arguments.len() > layout.parameters.len()
            || layout.parameters[..arguments.len()] != *arguments
            || layout.optional_parameters[arguments.len()..]
                .iter()
                .any(|p| !*p)
            || layout.result != result
        {
            return Err(Error::ArgumentMismatch);
        }
        Ok(())
    }
    pub fn call_slots(
        &self,
        bound: &BoundProcedure,
        args: &[calcvba_host_api::Slot<'_>],
        context: &mut calcvba_host_api::TypedContext,
    ) -> Result<calcvba_host_api::ScalarBits, Error> {
        self.validate_typed(bound)?;
        let _activation = self.enter_typed(context)?;
        let typed = self.typed[bound.id.0]
            .as_ref()
            .or(self.owning_typed.last().expect("root entries")[bound.id.0].as_ref())
            .map_err(|e| Error::UnsupportedSignature(e.clone()))?;
        if args.len() > typed.layout().parameters.len()
            || typed.layout().optional_parameters[args.len()..]
                .iter()
                .any(|p| !p)
            || args
                .iter()
                .zip(&typed.layout().parameters)
                .any(|(a, t)| a.ty() != *t)
        {
            return Err(Error::ArgumentMismatch);
        }
        if !matches!(
            typed.layout().result.legacy(),
            Some(ScalarType::Long | ScalarType::Double)
        ) {
            return Err(Error::UnsupportedSignature(
                "owning object results require begin_invocation".into(),
            ));
        }
        if self.typed[bound.id.0].is_err() {
            let mut frame = self.new_activation(bound, args)?;
            let status = self.execute_frame(&mut frame, context, u64::MAX)?;
            if status != 0 {
                return Err(Error::Backend("unexpected finite-slice suspension".into()));
            }
            return Ok(frame.raw_result());
        }
        let result = match &self.executable {
            Executable::Interpreter(_) => self.typed[bound.id.0]
                .as_ref()
                .expect("pure typed entry")
                .invoke_slots(args, context),
            #[cfg(feature = "jit")]
            Executable::Jit(image, _) => image.invoke_typed_slots(bound.id, args, context),
        };
        result.map_err(|number| self.typed_error(number))
    }
    fn bind_values(
        &self,
        bound: &BoundProcedure,
        arguments: &[calcvba_host_api::ValueType],
        result: calcvba_host_api::ValueType,
    ) -> Result<(), Error> {
        self.validate_typed(bound)?;
        let layout = self.owning_typed.last().expect("root entries")[bound.id.0]
            .as_ref()
            .map_err(|e| Error::UnsupportedSignature(e.clone()))?
            .layout();
        for (index, argument) in arguments.iter().enumerate() {
            if layout.param_array.is_some_and(|tail| index >= tail) {
                continue;
            }
            if let Some(iid) = argument.interface()
                && layout.parameter_iids.get(index) != Some(&Some(iid))
            {
                return Err(Error::ArgumentMismatch);
            }
        }
        if let Some(iid) = result.interface() {
            let nominal = self.module.procedures[bound.metadata]
                .return_type
                .as_ref()
                .and_then(|ty| {
                    let CalcTy::Object(calcvba_ir::ObjClass::ComIface(id)) = ty else {
                        return None;
                    };
                    let calcvba_ir::ComInterface::Com(meta) =
                        self.module.program.com_interfaces.get(id.0)?
                    else {
                        return None;
                    };
                    meta.iid.map(provider::interface_id)
                });
            if nominal != Some(iid) {
                return Err(Error::ArgumentMismatch);
            }
        }
        let arguments: Vec<_> = arguments.iter().map(|ty| ty.carrier()).collect();
        if let Some(tail) = layout.param_array {
            if arguments.len() < tail
                || arguments[..tail] != layout.parameters[..tail]
                || layout.result != result.carrier()
            {
                return Err(Error::ArgumentMismatch);
            }
            return Ok(());
        }
        if arguments.len() > layout.parameters.len()
            || layout.parameters[..arguments.len()] != arguments
            || layout.optional_parameters[arguments.len()..]
                .iter()
                .any(|p| !p)
            || layout.result != result.carrier()
        {
            return Err(Error::ArgumentMismatch);
        }
        Ok(())
    }
    fn call_values(
        &self,
        bound: &BoundProcedure,
        args: &[calcvba_host_api::ValueSlot<'_>],
        context: &mut TypedContext,
    ) -> Result<calcvba_host_api::Value, Error> {
        self.validate_typed(bound)?;
        let _activation = self.enter_typed(context)?;
        let mut frame = self.new_value_activation(bound, args)?;
        if self.execute_frame(&mut frame, context, u64::MAX)? != 0 {
            return Err(Error::Backend("unexpected synchronous suspension".into()));
        }
        Ok(frame.result())
    }
    fn call_values_with_writebacks(
        &self,
        bound: &BoundProcedure,
        args: &mut [calcvba_host_api::Value],
        context: &mut TypedContext,
    ) -> Result<calcvba_host_api::Value, Error> {
        self.validate_typed(bound)?;
        let _activation = self.enter_typed(context)?;
        let inputs = args
            .iter()
            .map(|v| v.borrow_slot().ok_or(Error::ArgumentMismatch))
            .collect::<Result<Vec<_>, _>>()?;
        let mut frame = self.new_value_activation(bound, &inputs)?;
        drop(inputs);
        let base = args.as_mut_ptr();
        // SAFETY: args stays mutably borrowed, and untouched, until the frame drops.
        let cells = (0..args.len())
            .map(|i| Some(unsafe { base.add(i) }))
            .collect::<Vec<_>>();
        // SAFETY: each cell is a live element of args, which outlives the frame.
        unsafe { frame.alias_host_cells(&cells) }?;
        if self.execute_frame(&mut frame, context, u64::MAX)? != 0 {
            return Err(Error::Backend("unexpected synchronous suspension".into()));
        }
        Ok(frame.result())
    }
    fn call_values_by_ref(
        &self,
        bound: &BoundProcedure,
        args: &[calcvba_host_api::ValueArg<'_>],
        context: &mut TypedContext,
    ) -> Result<calcvba_host_api::Value, Error> {
        use calcvba_host_api::ValueArg;
        self.validate_typed(bound)?;
        let _activation = self.enter_typed(context)?;
        // A reentrant call cannot alias a cell an outer frame holds: that frame may
        // still have borrowed its value. One call may name a cell twice (F x, x).
        if args
            .iter()
            .any(|arg| matches!(arg, ValueArg::ByRef(cell) if cell.is_lent()))
        {
            return Err(Error::Reentry);
        }
        // Loans outlive the frame (declared first, dropped last).
        let loans = args
            .iter()
            .map(|arg| match arg {
                ValueArg::ByRef(cell) => Some(cell.lend()),
                ValueArg::Value(_) => None,
            })
            .collect::<Vec<_>>();
        // The frame starts from a copy of each cell (checked like any argument); the
        // copy is released when the parameter is pointed at the cell.
        let copies = args
            .iter()
            .map(|arg| match arg {
                ValueArg::ByRef(cell) => cell.get().map(Some),
                ValueArg::Value(_) => Ok(None),
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(|n| self.typed_error(n))?;
        let inputs = args
            .iter()
            .zip(&copies)
            .map(|(arg, copy)| match (arg, copy) {
                (ValueArg::Value(slot), _) => Ok(*slot),
                (ValueArg::ByRef(_), Some(copy)) => {
                    copy.borrow_slot().ok_or(Error::ArgumentMismatch)
                }
                (ValueArg::ByRef(_), None) => Err(Error::ArgumentMismatch),
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut frame = self.new_value_activation(bound, &inputs)?;
        drop(inputs);
        drop(copies);
        let cells = loans
            .iter()
            .map(|loan| loan.as_ref().map(|loan| loan.as_ptr()))
            .collect::<Vec<_>>();
        // SAFETY: each loan keeps its cell held (not replaceable) past the frame's drop.
        unsafe { frame.alias_host_cells(&cells) }?;
        if self.execute_frame(&mut frame, context, u64::MAX)? != 0 {
            return Err(Error::Backend("unexpected synchronous suspension".into()));
        }
        let result = frame.result();
        drop(frame);
        drop(loans);
        Ok(result)
    }
    fn new_activation(
        &self,
        bound: &BoundProcedure,
        args: &[calcvba_host_api::Slot<'_>],
    ) -> Result<typed_stack::TypedStack, Error> {
        if args.len() > calcvba_host_api::MAX_TYPED_ARGS {
            return Err(Error::ArgumentMismatch);
        }
        let mut values = [calcvba_host_api::ValueSlot::Long(0); calcvba_host_api::MAX_TYPED_ARGS];
        for (i, arg) in args.iter().enumerate() {
            values[i] = (*arg).into();
        }
        self.new_value_activation(bound, &values[..args.len()])
    }
    fn new_value_activation(
        &self,
        bound: &BoundProcedure,
        args: &[calcvba_host_api::ValueSlot<'_>],
    ) -> Result<typed_stack::TypedStack, Error> {
        let _policy = self.host.enter_policy();
        let _object_scope = self.object_owner.borrow().enter();
        // Reject the complete reachable typed call graph before any body effect.
        let root = self.module.reference_programs.len();
        self.validate_reachable(root, bound.id)?;
        let typed = self.owning_typed.last().expect("root entries")[bound.id.0]
            .as_ref()
            .map_err(|e| Error::UnsupportedSignature(e.clone()))?;
        let tail_owner = if let Some(tail) = typed.layout().param_array {
            if args.len() < tail {
                return Err(Error::ArgumentMismatch);
            }
            let values = args[tail..]
                .iter()
                .map(|arg| {
                    // SAFETY: the borrowed ValueSlot retains its exact input carrier.
                    unsafe { calcvba_host_api::value::retain_bits(arg.ty(), arg.bits()) }
                        .map(calcvba_rt_abi::host_entry::value::to_variant)
                        .map_err(|_| Error::ArgumentMismatch)
                })
                .collect::<Result<Vec<_>, _>>()?;
            Some(calcvba_host_api::Value::Array(Some(
                calcvba_runtime::safe_array::SafeArray::from_variants(values),
            )))
        } else {
            None
        };
        let packed;
        let args = if let Some(owner) = &tail_owner {
            let tail = typed.layout().param_array.expect("prepared tail");
            packed = args[..tail]
                .iter()
                .copied()
                .chain(std::iter::once(owner.borrow_slot().expect("array owner")))
                .collect::<Vec<_>>();
            &packed[..]
        } else {
            args
        };
        if args.len() > typed.layout().parameters.len()
            || typed.layout().optional_parameters[args.len()..]
                .iter()
                .any(|p| !p)
            || args
                .iter()
                .zip(&typed.layout().parameters)
                .any(|(arg, ty)| arg.ty() != *ty)
        {
            return Err(Error::ArgumentMismatch);
        }
        let defaults = self.module.procedures[bound.metadata]
            .parameters
            .iter()
            .enumerate()
            .skip(args.len())
            .map(|(i, p)| {
                let value = p
                    .default
                    .as_ref()
                    .map(provider::default_value)
                    .unwrap_or_else(|| {
                        if typed.layout().parameters[i] == calcvba_host_api::ValueType::Variant {
                            Variant::from_error_code(0x8002_0004u32 as i32)
                        } else if typed.layout().parameters[i] == ScalarType::HostObject {
                            Variant::nothing()
                        } else {
                            Variant::empty()
                        }
                    });
                calcvba_rt_abi::host_entry::value::from_variant(typed.layout().parameters[i], value)
                    .map_err(|_| Error::ArgumentMismatch)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut prepared = args.to_vec();
        prepared.extend(
            defaults
                .iter()
                .map(|v| v.borrow_slot().expect("admitted optional carrier")),
        );
        self.new_internal_stack(root, bound.id, &prepared)
    }
    fn resume_frame(
        &self,
        bound: &BoundProcedure,
        frame: &mut typed_stack::TypedStack,
        context: &mut TypedContext,
        operations: u64,
        resuming: bool,
    ) -> Result<i32, Error> {
        self.validate_typed(bound)?;
        let _activation = self.enter_activation(context, resuming)?;
        self.execute_frame(frame, context, operations)
    }
    fn execute_frame(
        &self,
        frame: &mut typed_stack::TypedStack,
        context: &mut TypedContext,
        operations: u64,
    ) -> Result<i32, Error> {
        let _object_scope = self.object_owner.borrow().enter();
        let _wait = calcvba_hal::wait::scope(false);
        let result = frame.resume(
            &self.programs,
            &self.owning_typed,
            context,
            operations,
            self.host,
            |unit, id, frame, context, operations| match &self.executable {
                Executable::Interpreter(_) => self.owning_typed[unit][id.0]
                    .as_ref()
                    .expect("bound owning entry")
                    .resume(frame, context, operations),
                #[cfg(feature = "jit")]
                Executable::Jit(image, _) => {
                    // SAFETY: frame was built from this exact checked function and
                    // the same leased canonical store; active guards span entry.
                    unsafe { image.resume_activation_in(unit, id, frame, context, operations) }
                }
            },
        );
        result.map_err(|number| frame.error(number, &self.module.program.unit_name))
    }
    /// The reentrant form of [`call_bound`](Self::call_bound): called from a host member that a
    /// running procedure of this session called (`Application.Run`), it runs the bound procedure
    /// on that run. `Error::Reentry` when no procedure of this session is running on this thread.
    /// Delivered with [`calcvba_hal::wait::deliver`] it may park: `wait::take_paused` then tells, the
    /// error means nothing, and a call delivered with `Resume` goes on with it.
    pub fn call_bound_reentrant(
        &self,
        handle: &BoundProcedure,
        args: &[Variant],
    ) -> Result<Variant, Error> {
        self.validate(handle)?;
        let args = self.dynamic_arguments(handle, args)?;
        let unit = self.module.programs().len() - 1;
        // Another project may be running, called by this one.
        let _owner_scope = self.object_owner.borrow().enter();
        match calcvba_runtime::events::call_project_procedure_for(
            self.object_owner.borrow().id(),
            unit,
            handle.id.0,
            args.into_owned(),
        ) {
            None => Err(Error::Reentry),
            Some(Ok(value)) => Ok(value),
            Some(Err(fault)) if fault.compile => {
                Err(Error::Compile(fault.description.to_string_lossy()))
            }
            Some(Err(fault)) => Err(Error::Runtime {
                number: fault.number,
                description: fault.description.to_string_lossy(),
                vba_source: if fault.source.is_empty() {
                    self.module.program.unit_name.clone()
                } else {
                    fault.source.to_string_lossy()
                },
            }),
        }
    }
    /// Check host arguments and supply the attached document instance as Me.
    fn dynamic_arguments<'args>(
        &self,
        handle: &BoundProcedure,
        args: &'args [Variant],
    ) -> Result<Cow<'args, [Variant]>, Error> {
        let procedure = &self.module.procedures[handle.metadata];
        let owner = self.object_owner.borrow().id();
        if args.len() != procedure.parameters.len()
            || args.iter().zip(&procedure.parameters).any(|(value, p)| {
                !prepared_argument_matches(value, &p.ty)
                    || value.as_object_ref().is_some_and(|object| {
                        object.is_project_instance()
                            && object.object_owner_id() != Some(owner)
                            // One of another project goes where any object may.
                            && !(calcvba_runtime::stand_in::has_stand_ins()
                                && matches!(
                                    p.ty,
                                    CalcTy::Variant
                                        | CalcTy::Object(calcvba_ir::ObjClass::Untyped)
                                ))
                    })
            })
        {
            return Err(Error::ArgumentMismatch);
        }
        if let Some(class) = procedure.document_class {
            let receiver = self.document_command_receiver(class)?;
            let mut values = Vec::with_capacity(args.len() + 1);
            values.push(receiver);
            values.extend_from_slice(args);
            Ok(Cow::Owned(values))
        } else {
            Ok(Cow::Borrowed(args))
        }
    }
    /// Explicit dynamic adapter: exact-arity arguments already prepared by host.
    pub fn call_bound(
        &self,
        handle: &BoundProcedure,
        args: &[Variant],
        max_steps: u64,
    ) -> Result<Variant, Error> {
        let _codepage =
            calcvba_runtime::ansi::enter_codepage(effective_codepage(self.host, self.module));
        let _object_scope = self.object_owner.borrow().enter();
        let _wait = calcvba_hal::wait::scope(false);
        self.validate(handle)?;
        if self.suspended.get() != 0 {
            return Err(Error::Reentry);
        }
        let _executing = self
            .executing
            .try_borrow_mut()
            .map_err(|_| Error::Reentry)?;
        let args = self.dynamic_arguments(handle, args)?;
        let (value, ended) = match &self.executable {
            Executable::Interpreter(state) => {
                let mut state = state.try_borrow_mut().map_err(|_| Error::Reentry)?;
                state.set_execution_budget(max_steps);
                // An earlier run the debugger ended (an event handler's) is not this call's.
                state.debug_take_terminated();
                state.take_ended();
                let value = state
                    .invoke_function_values(handle.id, args.into_owned())
                    .map_err(vm_error);
                let ended = state.take_ended();
                // The debugger's Reset: the debugging host resets the project.
                if state.debug_take_terminated() {
                    return Err(Error::Ended);
                }
                (value, ended)
            }
            #[cfg(feature = "jit")]
            Executable::Jit(image, state) => {
                let mut state = state.try_borrow_mut().map_err(|_| Error::Reentry)?;
                state.take_ended();
                let value = image.invoke_in_session(&mut state, handle.id, &args, max_steps);
                (jit_value(value), state.take_ended())
            }
        };
        if !ended {
            return value;
        }
        drop(_executing);
        self.end_run()?;
        Err(Error::Ended)
    }
    /// [`Self::call_bound`] where a host call may park the run (`calcvba_hal::wait`). A JIT run
    /// needs a stack of its own for that; where there is none ([`calcvba_jit::waiting::available`])
    /// it is a plain call, and none of its host calls may wait.
    pub fn call_bound_waiting(
        &self,
        handle: &BoundProcedure,
        args: &[Variant],
        max_steps: u64,
    ) -> Result<calcvba_host_api::CallProgress, Error> {
        #[cfg(feature = "jit")]
        if matches!(self.executable, Executable::Jit(..)) && !calcvba_jit::waiting::available() {
            return self
                .call_bound(handle, args, max_steps)
                .map(calcvba_host_api::CallProgress::Returned);
        }
        self.run_waiting(|| {
            self.validate(handle)?;
            if self.suspended.get() != 0 {
                return Err(Error::Reentry);
            }
            let args = self.dynamic_arguments(handle, args)?.into_owned();
            match &self.executable {
                Executable::Interpreter(state) => {
                    let mut state = state.try_borrow_mut().map_err(|_| Error::Reentry)?;
                    state.set_execution_budget(max_steps);
                    state.debug_take_terminated();
                    state.take_ended();
                    Ok(vm_progress(state.begin_function_values(handle.id, args)))
                }
                #[cfg(feature = "jit")]
                Executable::Jit(image, state) => {
                    state
                        .try_borrow_mut()
                        .map_err(|_| Error::Reentry)?
                        .take_ended();
                    // SAFETY: the run is kept in this session, which drops it before the image,
                    // the state and what they borrow.
                    let progress =
                        unsafe { image.invoke_waiting(state, handle.id, args, max_steps) };
                    Ok(self.jit_progress(progress.ok_or_else(no_stack)?))
                }
            }
        })
    }
    /// Go on with the parked run: the host call it waits on is made again.
    pub fn resume_waiting(&self) -> Result<calcvba_host_api::CallProgress, Error> {
        if !self.waiting.get() || self.waiting_handler.get() {
            return Err(Error::Reentry);
        }
        self.run_waiting(|| match &self.executable {
            Executable::Interpreter(state) => {
                let mut state = state.try_borrow_mut().map_err(|_| Error::Reentry)?;
                Ok(vm_progress(state.resume_function_values()))
            }
            #[cfg(feature = "jit")]
            Executable::Jit(..) => {
                if !calcvba_jit::waiting::available() {
                    return Err(cannot_go_on());
                }
                let parked = self.parked.take().ok_or(Error::Reentry)?;
                Ok(self.jit_progress(parked.resume()))
            }
        })
    }
    /// The value of a run that returned; `None`, with the run kept, when it waits.
    #[cfg(feature = "jit")]
    fn jit_progress(
        &self,
        progress: calcvba_jit::waiting::Progress<
            Result<calcvba_jit::JitOutcome, calcvba_jit::JitError>,
        >,
    ) -> Result<Option<Variant>, Error> {
        match progress {
            calcvba_jit::waiting::Progress::Finished(outcome) => jit_value(outcome).map(Some),
            calcvba_jit::waiting::Progress::Parked(parked) => {
                *self.parked.borrow_mut() = Some(parked);
                Ok(None)
            }
        }
    }
    /// Give up the parked run, if any. On a page a JIT run ends on its own stack, so from outside
    /// `calcvba_wasm_code::coroutine::enter` it stays parked.
    pub fn cancel_waiting(&self) {
        if !self.waiting.get() {
            return;
        }
        #[cfg(feature = "jit")]
        if matches!(self.executable, Executable::Jit(..)) && !calcvba_jit::waiting::available() {
            return;
        }
        let _codepage =
            calcvba_runtime::ansi::enter_codepage(effective_codepage(self.host, self.module));
        let _object_scope = self.object_owner.borrow().enter();
        let _wait = calcvba_hal::wait::scope(false);
        if let Ok(_executing) = self.executing.try_borrow_mut() {
            match &self.executable {
                Executable::Interpreter(state) => {
                    let Ok(mut state) = state.try_borrow_mut() else {
                        return;
                    };
                    state.cancel_function_values();
                }
                #[cfg(feature = "jit")]
                Executable::Jit(..) => drop(self.parked.take()),
            }
            self.waiting.set(false);
            self.waiting_handler.set(false);
            self.suspended.set(0);
        }
        if !self.waiting.get() {
            self.automatic.forget_parked();
        }
    }
    /// `run` gives the value of a run that returned, or `None` when it waits; its outer error is
    /// that nothing ran.
    fn run_waiting(
        &self,
        run: impl FnOnce() -> Result<Result<Option<Variant>, Error>, Error>,
    ) -> Result<calcvba_host_api::CallProgress, Error> {
        use calcvba_host_api::CallProgress;
        let _codepage =
            calcvba_runtime::ansi::enter_codepage(effective_codepage(self.host, self.module));
        let _object_scope = self.object_owner.borrow().enter();
        let executing = self
            .executing
            .try_borrow_mut()
            .map_err(|_| Error::Reentry)?;
        let progress = run()?;
        let waiting = matches!(progress, Ok(None));
        self.waiting.set(waiting);
        self.suspended.set(u32::from(waiting));
        if waiting {
            return Ok(CallProgress::Waiting);
        }
        // Handlers that the host left waiting ended with the run.
        self.automatic.forget_parked();
        let (ended, terminated) = match &self.executable {
            Executable::Interpreter(state) => {
                let mut state = state.try_borrow_mut().map_err(|_| Error::Reentry)?;
                (state.take_ended(), state.debug_take_terminated())
            }
            #[cfg(feature = "jit")]
            Executable::Jit(_, state) => {
                let mut state = state.try_borrow_mut().map_err(|_| Error::Reentry)?;
                (state.take_ended(), false)
            }
        };
        if terminated {
            return Err(Error::Ended);
        }
        if ended {
            drop(executing);
            self.end_run()?;
            return Err(Error::Ended);
        }
        Ok(CallProgress::Returned(
            progress?.unwrap_or_else(Variant::empty),
        ))
    }
    /// After a run that `End` ended, with the VM released: reset the project's module-level and
    /// Static variables and close the files `Open` opened (the End statement page; Excel ww23).
    /// The outermost invocation does this, a host call or a host-originated event's handler;
    /// its caller gets no value.
    pub(crate) fn end_run(&self) -> Result<(), Error> {
        self.reset()?;
        // `Reset`'s close of every file; a host without file I/O has none open.
        if let Err(error) = self.host.fs().close_variant(Variant::from_i32(0))
            && error.kind == calcvba_hal::HalErrorKind::PolicyDenied
        {
            return Err(runtime_error(calcvba_rt_abi::Fault::from_hal(error)));
        }
        Ok(())
    }
}

fn prepared_argument_matches(value: &Variant, ty: &CalcTy) -> bool {
    use calcvba_runtime::VarType as V;
    let tag = value.vtype();
    match ty {
        CalcTy::Variant => true,
        CalcTy::Bool => tag == V::Boolean,
        CalcTy::Byte => tag == V::Byte,
        CalcTy::Integer => tag == V::Integer,
        CalcTy::Long => tag == V::Long,
        CalcTy::LongLong => tag == V::LongLong,
        CalcTy::Single => tag == V::Single,
        CalcTy::Double => tag == V::Double,
        CalcTy::Currency => tag == V::Currency,
        CalcTy::Date => tag == V::Date,
        CalcTy::Decimal => tag == V::Decimal,
        CalcTy::Str | CalcTy::FixedStr(_) => tag == V::String,
        CalcTy::Object(_) => tag == V::Object,
        CalcTy::Array(_, _) => tag == V::ArrayVariant,
        CalcTy::Record(_) => tag == V::Record,
        CalcTy::ProcRef => tag == V::ProcRef,
    }
}

fn runtime_error(fault: calcvba_rt_abi::Fault) -> Error {
    Error::Runtime {
        number: fault.code,
        description: fault.message.to_string_lossy(),
        vba_source: fault
            .source
            .map(|s| s.to_string_lossy())
            .unwrap_or_default(),
    }
}

fn vm_error(error: calcvba_vm3::Vm3Error) -> Error {
    match error {
        calcvba_vm3::Vm3Error::BudgetExceeded => Error::BudgetExceeded,
        calcvba_vm3::Vm3Error::VbaCompile(message) => Error::Compile(message),
        calcvba_vm3::Vm3Error::Fault(f) | calcvba_vm3::Vm3Error::EventAbort(f) => runtime_error(f),
        other => Error::Backend(other.to_string()),
    }
}
fn vm_progress(
    progress: Result<calcvba_vm3::CallProgress, calcvba_vm3::Vm3Error>,
) -> Result<Option<Variant>, Error> {
    match progress.map_err(vm_error)? {
        calcvba_vm3::CallProgress::Finished(value) => Ok(Some(value)),
        calcvba_vm3::CallProgress::Waiting => Ok(None),
    }
}
/// The value of a call that ran, or the error it left unhandled.
#[cfg(feature = "jit")]
fn jit_value(
    outcome: Result<calcvba_jit::JitOutcome, calcvba_jit::JitError>,
) -> Result<Variant, Error> {
    let mut outcome = outcome.map_err(jit_error)?;
    if outcome.raised {
        return Err(Error::Runtime {
            number: outcome.err.number,
            description: outcome.err.description,
            vba_source: outcome.err.source,
        });
    }
    Ok(outcome.values.pop().unwrap_or_else(Variant::empty))
}
#[cfg(feature = "jit")]
fn no_stack() -> Error {
    Error::Backend("no memory for the stack of a run that may wait".into())
}
#[cfg(feature = "jit")]
fn cannot_go_on() -> Error {
    Error::Backend("a run that waits goes on only inside `coroutine::enter`".into())
}
#[cfg(feature = "jit")]
fn jit_error(error: calcvba_jit::JitError) -> Error {
    match error {
        calcvba_jit::JitError::BudgetExceeded => Error::BudgetExceeded,
        calcvba_jit::JitError::VbaCompile(message) => Error::Compile(message),
        calcvba_jit::JitError::Unsupported(what)
        | calcvba_jit::JitError::UnsupportedIn { what, .. } => Error::UnsupportedBackend(what),
        other => Error::Backend(other.to_string()),
    }
}

#[cfg(all(test, feature = "jit"))]
#[test]
fn class_entries_without_source_lines_keep_their_module_names() {
    let class = |name: &str| sym::ModuleUnit {
        module_name: name.into(),
        module_kind: sym::ModuleKind::Class,
        attributes: sym::ModuleAttributes::named(name),
        source: "Private Sub Class_Terminate()\nEnd Sub\nPublic Sub ResetValue()\nEnd Sub\n".into(),
    };
    let manifest = sym::SymbolProjectManifest {
        project_name: "Library".into(),
        project_kind: sym::ProjectKind::Library,
        modules: vec![class("First"), class("Second")],
        references: vec![],
        reference_projects: vec![],
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    let mut module =
        Module::load_project(&manifest, &calcvba_symbol::CatalogTypeLibResolver).unwrap();
    for func in &mut module.program.funcs {
        func.lines.module.clear();
    }
    let forms = module.relocatable_code().unwrap();
    for class in ["First", "Second"] {
        for member in ["Class_Terminate", "ResetValue"] {
            let key = format!("{class}.{member}");
            assert!(forms.iter().any(|f| f.procedure == key), "{key}");
        }
    }
}
