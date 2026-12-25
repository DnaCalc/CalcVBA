//! `calcvba-bind` — the binder.
//!
//! A single typed pass that walks the resolved `calcvba-syntax` CST, asks the
//! `calcvba-symbol` resolution environment what each name means, infers types,
//! inserts coercions, and emits the symbol-free `calcvba_bundle::coreir` Core IR
//! that `calcvba-ir::elaborate` turns into typed OxIR for VM3 and the JIT. This
//! ties the clean path together: source → preprocessing/CST → symbol resolution
//! → Core IR → OxIR/OxImage → VM3/JIT.

mod call;
mod error;
mod expr;
pub mod frame_code;
mod ids;
mod place;
pub mod portability;
mod proc;
mod semantic;
mod source;
mod stmt;
mod types;

pub use call::com_member_return_type;
pub use error::{BindError, BindErrorSite, LocatedBindError};
pub use semantic::{
    ExpressionType, SemanticComCall, SemanticDefaultDispatch, SemanticModel, SemanticSymbol,
    SemanticSymbolKind, SourceLocation, SymbolKey, SymbolReference, analyze_program,
};

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use calcvba_bundle::coreir::{
    CoreArg, CoreAsNew, CoreClass, CoreClassAsNewField, CoreConst, CoreLocal, CorePlace, CoreProc,
    CoreProgram, CoreStmt, CoreValue, ErrorOp, LabelId, LocalId, ProcId,
};
use calcvba_bundle::{
    BundleExport, BundleImport, ComClassExport, EventRoute, ExportTarget, ExportToken,
    ExternalCallDescriptor, ProcedureKind, StringCompareMode,
};
use calcvba_bundle::{coreir::CoreCallee, native::NativeImplId};
use calcvba_runtime::DynLinkSymbol;
use calcvba_symbol::binding::{Binding, DispatchRoute};
use calcvba_symbol::manifest::{ModuleKind, SymbolProjectManifest};
use calcvba_symbol::model::{
    ScopeId, SymbolId, SymbolImpl, SymbolKind, SymbolNamespace, fold_identifier,
};
use calcvba_symbol::portability::Mode;
use calcvba_symbol::provider::{ResolutionContext, ResolutionEnvironment};
use calcvba_symbol::signature::{BuiltinType, VarTypeRef};
use calcvba_symbol::surface::ProjectExportSurface;
use calcvba_symbol::surface::{MemberOrigin, SurfaceType, SurfaceTypeKind};
use calcvba_symbol::{
    TypeLibResolver, build_resolution_environment,
    build_resolution_environment_with_project_surfaces,
};
use calcvba_syntax::{SyntaxKind, SyntaxNode};

use crate::ids::{DefaultTypeRules, IdAllocator, ProcInfo};

/// Collects the cross-bundle imports a project's binding makes (deduped by
/// `(unit, token)`, case-insensitively). Lives on [`Lower`] behind a `RefCell` so
/// any proc body can `intern` an import during lowering; drained into
/// `CoreProgram.imports` afterward, with each `ExternProc`/`NewExtern` carrying its
/// returned index.
#[derive(Default)]
struct ImportCollector {
    imports: Vec<BundleImport>,
}

impl ImportCollector {
    /// Return the index of `import`, adding it if new (VBA-case-insensitive match).
    fn intern(&mut self, import: BundleImport) -> usize {
        if let Some(i) = self.imports.iter().position(|e| {
            e.unit.eq_ignore_ascii_case(&import.unit) && e.token.matches(&import.token)
        }) {
            return i;
        }
        self.imports.push(import);
        self.imports.len() - 1
    }
}

/// Bind a whole project: parse (once) + resolve + lower every active module's
/// CST to symbol-free Core IR.
pub fn bind_program(
    manifest: &SymbolProjectManifest,
    typelibs: &dyn TypeLibResolver,
) -> Result<CoreProgram, BindError> {
    bind_program_with_portability(manifest, typelibs, Mode::Native)
}

pub fn bind_program_with_portability(
    manifest: &SymbolProjectManifest,
    typelibs: &dyn TypeLibResolver,
    mode: Mode,
) -> Result<CoreProgram, BindError> {
    let manifest =
        &*calcvba_symbol::scripting::with_builtin_scripting(manifest, typelibs.dictionary_source());
    let env = build_resolution_environment(manifest, typelibs)?;
    bind_one(&env, manifest, mode)
}

/// Bind a whole project as [`bind_program_with_portability`] does, and on failure
/// report where the binder raised the error: the module and the span of the
/// innermost statement or expression it was binding (a module that does not
/// parse: its first parse error).
pub fn bind_program_located(
    manifest: &SymbolProjectManifest,
    typelibs: &dyn TypeLibResolver,
    mode: Mode,
) -> Result<CoreProgram, LocatedBindError> {
    bind_located_with(
        manifest,
        typelibs,
        mode,
        false,
        BindPass::Compile,
        |core, _, _| core,
    )
}

fn bind_located_with<T>(
    manifest: &SymbolProjectManifest,
    typelibs: &dyn TypeLibResolver,
    mode: Mode,
    source_map: bool,
    pass: BindPass<'_>,
    finish: impl FnOnce(CoreProgram, &ResolutionEnvironment, &SymbolProjectManifest) -> T,
) -> Result<T, LocatedBindError> {
    let effective =
        calcvba_symbol::scripting::with_builtin_scripting(manifest, typelibs.dictionary_source());
    // The site is in the module's own text, not the text the compiler bound.
    let in_own_text = |mut located: LocatedBindError| {
        if let Some(site) = &mut located.site {
            semantic::map_site(&semantic::text_maps(manifest, &effective), site);
        }
        located
    };
    // A workbook opens with a module that does not parse; each procedure whose body holds an
    // error reports it when it is run (mac1 case 69). Any other error stops the build.
    let workbook = matches!(pass, BindPass::WorkbookExecution);
    let (env, mut errors) =
        calcvba_symbol::build_resolution_environment_located(&effective, typelibs, workbook);
    let Some(env) = env else {
        let error = errors.pop().expect("a build that stops has its error");
        return Err(in_own_text(semantic::located_symbol_error(error)));
    };
    let sites = ErrorSites::default();
    if !errors.is_empty() {
        match deferred_syntax_errors(&env, &errors) {
            Some(deferred) => *sites.deferred_syntax.borrow_mut() = deferred,
            None => {
                return Err(in_own_text(semantic::located_symbol_error(
                    errors.swap_remove(0),
                )));
            }
        }
    }
    let core = bind_one_with(
        &env,
        &effective,
        mode,
        &sites,
        source_map.then_some(manifest),
        pass,
    )
    .map_err(|error| {
        let site = sites.take(&error);
        in_own_text(LocatedBindError { error, site })
    })?;
    Ok(finish(core, &env, &effective))
}

/// The procedure that reports an error at `offset`: the one whose body holds it, or for a line
/// after a procedure's end, that procedure (Excel 16.0.20625 runs the procedure after the line and
/// every other module, and reports the error when the one before it runs). `None` before the first
/// procedure and in a procedure's declaration line: an error there stops every macro of the
/// project (smc4 cases d-func and d-begin), so no one procedure can report it.
fn procedure_body_at<'a>(
    cst: SyntaxNode<'a>,
    source_text: &str,
    offset: u32,
    unclosed: bool,
) -> Option<SyntaxNode<'a>> {
    let procedures: Vec<SyntaxNode<'a>> = cst
        .child_nodes()
        .into_iter()
        .filter(|node| {
            matches!(
                node.kind(),
                SyntaxKind::SubDecl | SyntaxKind::FunctionDecl | SyntaxKind::PropertyDecl
            )
        })
        .collect();
    let Some(declaration) = procedures.iter().copied().find(|node| {
        let (start, end) = node.text_range();
        start <= offset && offset <= end
    }) else {
        return procedures
            .into_iter()
            .take_while(|node| node.text_range().1 < offset)
            .last();
    };
    if unclosed {
        return Some(declaration);
    }
    let name = declaration.proc_name_token()?;
    let between = source_text.get(name.offset as usize..offset as usize)?;
    let continued = between.replace("\r\n", "\n").replace(" _\n", " ");
    continued.contains(['\n', ':']).then_some(declaration)
}

/// Each error in a procedure's body as that procedure's diagnostic: (folded module name,
/// procedure start, rendered diagnostic). `None` when an error lies in no body.
fn deferred_syntax_errors(
    env: &ResolutionEnvironment,
    errors: &[calcvba_symbol::LocatedSymbolError],
) -> Option<Vec<(String, u32, String)>> {
    let mut deferred: Vec<(String, u32, String)> = Vec::new();
    for located in errors {
        let calcvba_symbol::SymbolModelError::Parse {
            module,
            source_text,
            errors,
        } = &located.error
        else {
            // A rejected local declaration (`Dim a` twice) or a statement outside procedures.
            let module = located.module.as_deref()?;
            let (start, end) = located.span?;
            let cst = env
                .modules()
                .find(|m| m.module_name.eq_ignore_ascii_case(module))?;
            let declaration = procedure_body_at(cst.syntax, &cst.syntax.text(), start, false)?;
            let at = declaration.text_range().0;
            let folded = fold_identifier(module);
            if !deferred.iter().any(|(m, a, _)| *m == folded && *a == at) {
                let diagnostic = located
                    .error
                    .to_diagnostic()
                    .with_source(
                        calcvba_diagnostics::DiagnosticSource::module(module)
                            .with_span(calcvba_diagnostics::SourceSpan::new(start, end)),
                    )
                    .render_human();
                deferred.push((folded, at, diagnostic));
            }
            continue;
        };
        let cst = env
            .modules()
            .find(|m| m.module_name.eq_ignore_ascii_case(module))?;
        for error in errors {
            // A body that never ends is reported at the module's last token, which can be on
            // the declaration line itself.
            let unclosed = error.message.starts_with("Expected End ");
            let declaration = procedure_body_at(cst.syntax, source_text, error.offset, unclosed)?;
            let start = declaration.text_range().0;
            let folded = fold_identifier(module);
            if deferred
                .iter()
                .any(|(m, at, _)| *m == folded && *at == start)
            {
                continue;
            }
            let diagnostic = LocatedBindError {
                error: BindError::Symbol(calcvba_symbol::SymbolModelError::Parse {
                    module: module.clone(),
                    source_text: source_text.clone(),
                    errors: vec![error.clone()],
                }),
                site: Some(BindErrorSite {
                    module: module.clone(),
                    span: calcvba_diagnostics::SourceSpan::point(error.offset),
                }),
            }
            .to_diagnostic()
            .render_human();
            deferred.push((folded, start, diagnostic));
        }
    }
    Some(deferred)
}

/// Compiler-owned procedure identity for hosting. Includes project-private
/// modules and private declarations; hosts choose their exposure policy.
#[derive(Debug, Clone)]
pub struct ModuleProcedure {
    pub index: usize,
    pub module: String,
    pub name: String,
    pub visibility: calcvba_symbol::model::Visibility,
    pub option_private_module: bool,
}

/// Bind once and publish module-procedure facts from the very same resolved CST.
/// Unlike cross-project exports, this catalogue retains Option Private Module.
pub fn bind_program_with_procedures(
    manifest: &SymbolProjectManifest,
    typelibs: &dyn TypeLibResolver,
) -> Result<(CoreProgram, Vec<ModuleProcedure>), BindError> {
    bind_program_with_procedures_and_portability(manifest, typelibs, Mode::Native)
}

pub fn bind_program_with_procedures_and_portability(
    manifest: &SymbolProjectManifest,
    typelibs: &dyn TypeLibResolver,
    mode: Mode,
) -> Result<(CoreProgram, Vec<ModuleProcedure>), BindError> {
    bind_program_with_procedures_located(manifest, typelibs, mode, false).map_err(|e| e.error)
}

/// [`bind_program_with_procedures_and_portability`] for a debug compilation, as
/// [`bind_program_with_source_map`] binds one: a host session under the debugger (DNA Calc's
/// workbook project) gets its procedure catalogue and source statements from one bind.
pub fn bind_program_with_procedures_and_source_map(
    manifest: &SymbolProjectManifest,
    typelibs: &dyn TypeLibResolver,
    mode: Mode,
) -> Result<(CoreProgram, Vec<ModuleProcedure>), BindError> {
    bind_program_with_procedures_located(manifest, typelibs, mode, true).map_err(|e| e.error)
}

/// Bind a host project and collect its procedures, retaining source locations on errors.
/// Set `source_map` to retain statement locations in the compiled program for debugging.
pub fn bind_program_with_procedures_located(
    manifest: &SymbolProjectManifest,
    typelibs: &dyn TypeLibResolver,
    mode: Mode,
    source_map: bool,
) -> Result<(CoreProgram, Vec<ModuleProcedure>), LocatedBindError> {
    bind_program_with_procedures_on_pass(
        manifest,
        typelibs,
        mode,
        source_map,
        BindPass::Compile,
        false,
    )
}

/// Bind a workbook for execution. A missing member in a procedure's body is
/// reported when execution first reaches that procedure. Compile diagnostics
/// still use the ordinary binder and stop at that error.
pub fn bind_workbook_for_execution(
    manifest: &SymbolProjectManifest,
    typelibs: &dyn TypeLibResolver,
    source_map: bool,
) -> Result<(CoreProgram, Vec<ModuleProcedure>), LocatedBindError> {
    bind_program_with_procedures_on_pass(
        manifest,
        typelibs,
        Mode::WindowsFaithful,
        source_map,
        BindPass::WorkbookExecution,
        false,
    )
}

/// Bind a host project and collect its standard and document module procedures.
pub fn bind_host_project(
    manifest: &SymbolProjectManifest,
    typelibs: &dyn TypeLibResolver,
    mode: Mode,
    source_map: bool,
) -> Result<(CoreProgram, Vec<ModuleProcedure>), LocatedBindError> {
    let pass = BindPass::to_run(manifest, mode);
    bind_program_with_procedures_on_pass(manifest, typelibs, mode, source_map, pass, true)
}

fn bind_program_with_procedures_on_pass(
    manifest: &SymbolProjectManifest,
    typelibs: &dyn TypeLibResolver,
    mode: Mode,
    source_map: bool,
    pass: BindPass<'_>,
    include_documents: bool,
) -> Result<(CoreProgram, Vec<ModuleProcedure>), LocatedBindError> {
    bind_located_with(
        manifest,
        typelibs,
        mode,
        source_map,
        pass,
        |core, env, effective| {
            let procedures = module_procedures(env, effective, &core, |_, kind| {
                *kind == ModuleKind::Procedural
                    || (include_documents && *kind == ModuleKind::Document)
            });
            (core, procedures)
        },
    )
}

fn module_procedures(
    env: &ResolutionEnvironment,
    manifest: &SymbolProjectManifest,
    core: &CoreProgram,
    include: impl Fn(&str, &ModuleKind) -> bool,
) -> Vec<ModuleProcedure> {
    use calcvba_symbol::{
        model::Visibility,
        scanner::{decl_visibility, option_private_module},
    };
    let mut procedures = Vec::new();
    let mut index = 0;
    for module in env.modules() {
        let included = include(module.module_name, &module.module_kind);
        let private_module = option_private_module(module.syntax)
            || manifest
                .modules
                .iter()
                .find(|m| m.module_name.eq_ignore_ascii_case(module.module_name))
                .is_some_and(|m| m.attributes.option_private_module);
        for declaration in module.syntax.child_nodes().into_iter().filter(|node| {
            matches!(
                node.kind(),
                SyntaxKind::SubDecl | SyntaxKind::FunctionDecl | SyntaxKind::PropertyDecl
            ) && node.proc_name_token().is_some()
        }) {
            if included {
                procedures.push(ModuleProcedure {
                    index,
                    module: module.module_name.into(),
                    name: core.procs[index].name.clone(),
                    visibility: decl_visibility(declaration, Visibility::Public),
                    option_private_module: private_module,
                });
            }
            index += 1;
        }
    }
    procedures
}

/// [`bind_program`] for a debug compilation: procedure bodies carry
/// [`CoreStmt::Source`](calcvba_bundle::coreir::CoreStmt::Source) markers and the program
/// carries a [`CoreSourceMap`](calcvba_bundle::source::CoreSourceMap). The executable
/// statements bind exactly as in an ordinary compilation.
pub fn bind_program_with_source_map(
    manifest: &SymbolProjectManifest,
    typelibs: &dyn TypeLibResolver,
) -> Result<CoreProgram, BindError> {
    bind_program_with_source_map_keeping_imports(manifest, typelibs, &[])
        .map_err(|located| located.error)
}

/// [`bind_program_with_source_map`] for a recompilation of a running program: its import
/// table starts as `imports` (the running program's), so every import keeps its index and code
/// that adds one (a new library call) only appends to the table. An error says where the binder
/// raised it, as [`bind_program_located`] does.
pub fn bind_program_with_source_map_keeping_imports(
    manifest: &SymbolProjectManifest,
    typelibs: &dyn TypeLibResolver,
    imports: &[BundleImport],
) -> Result<CoreProgram, LocatedBindError> {
    let effective =
        calcvba_symbol::scripting::with_builtin_scripting(manifest, typelibs.dictionary_source());
    let in_own_text = |mut located: LocatedBindError| {
        if let Some(site) = &mut located.site {
            semantic::map_site(&semantic::text_maps(manifest, &effective), site);
        }
        located
    };
    let (env, mut errors) =
        calcvba_symbol::build_resolution_environment_located(&effective, typelibs, false);
    let Some(env) = env else {
        let error = errors.pop().expect("a build that stops has its error");
        return Err(in_own_text(semantic::located_symbol_error(error)));
    };
    let sites = ErrorSites::default();
    bind_one_seeded(
        &env,
        &effective,
        Mode::Native,
        &sites,
        Some(manifest),
        BindPass::Compile,
        imports,
    )
    .map_err(|error| {
        let site = sites.take(&error);
        in_own_text(LocatedBindError { error, site })
    })
}

/// [`bind_projects`] for a debug compilation (see [`bind_program_with_source_map`]).
pub fn bind_projects_with_source_map(
    closure_leaf_first: &[SymbolProjectManifest],
    typelibs: &dyn TypeLibResolver,
) -> Result<Vec<CoreProgram>, BindError> {
    bind_project_units_with(
        closure_leaf_first,
        typelibs,
        Mode::Native,
        true,
        |core, _, _, _| core,
    )
}

/// Bind one source project against already-compiled referenced project
/// surfaces. The supplied surfaces are the source-less equivalent of
/// `manifest.reference_projects`: they publish names, callable signatures, and
/// class activation contracts, while their bodies are linked later as separate
/// compiled programs.
pub fn bind_program_with_project_surfaces(
    manifest: &SymbolProjectManifest,
    typelibs: &dyn TypeLibResolver,
    external_project_surfaces: &[ProjectExportSurface],
) -> Result<CoreProgram, BindError> {
    let env = build_resolution_environment_with_project_surfaces(
        manifest,
        typelibs,
        external_project_surfaces,
    )?;
    bind_one(&env, manifest, Mode::Native)
}

/// Bind every referenced project plus the active project — the **whole transitive
/// closure**, leaf-first — into one `CoreProgram` per project (each a bundle). Each
/// project is bound from its own full [`SymbolProjectManifest`] (carrying its
/// flattened transitive reference source). The caller elaborates each to OxIR and links
/// them with `calcvba_vm3::Vm3::link` (entry last); the linker resolves each import by unit
/// name against any loaded program and rejects a duplicate unit, so a shared/diamond
/// dependency (`A→B→D`, `A→C→D`) appears — and links — exactly once.
///
/// `closure_leaf_first` lists every project in the closure in leaf-first order,
/// **deduped by unit name** (a project that several others reference is bound once).
/// The active (entry) project is last.
pub fn bind_projects(
    closure_leaf_first: &[SymbolProjectManifest],
    typelibs: &dyn TypeLibResolver,
) -> Result<Vec<CoreProgram>, BindError> {
    bind_projects_with_portability(closure_leaf_first, typelibs, Mode::Native)
}

pub fn bind_projects_with_portability(
    closure_leaf_first: &[SymbolProjectManifest],
    typelibs: &dyn TypeLibResolver,
    mode: Mode,
) -> Result<Vec<CoreProgram>, BindError> {
    bind_project_units(closure_leaf_first, typelibs, mode, |core, _, _, _| core)
}

pub struct BoundSourceProject {
    pub core: CoreProgram,
    pub procedures: Vec<ModuleProcedure>,
    /// The procedures (by index) whose body the compiler set aside, and why: calling one raises
    /// that error before any of its statements run.
    pub refused: Vec<(usize, String)>,
}

/// Why `proc` raises an error in place of its body.
fn refusal(proc: &CoreProc) -> Option<&str> {
    let [only] = &proc.body[..] else {
        return None;
    };
    let text = match only {
        CoreStmt::Error(ErrorOp::Raise {
            number: CoreValue::Const(CoreConst::I32(429)),
            source: None,
            description: Some(description),
            ..
        }) => description,
        CoreStmt::Eval(CoreValue::Call {
            callee: CoreCallee::Native(calcvba_bundle::NativeImplId::DeferredCompileError),
            args,
        }) => match &args[..] {
            [CoreArg::ByVal(description)] => description,
            _ => return None,
        },
        _ => return None,
    };
    match text {
        CoreValue::Const(CoreConst::Str(text)) => Some(text),
        _ => None,
    }
}

/// Bind a closure as a host compiles it to run ([`Mode::for_project`]) and publish the
/// identities of its original source procedures. Compiler-injected code remains in the bound
/// project so its effects propagate.
pub fn bind_projects_with_source_procedures(
    closure_leaf_first: &[SymbolProjectManifest],
    typelibs: &dyn TypeLibResolver,
) -> Result<Vec<BoundSourceProject>, BindError> {
    check_unit_names(closure_leaf_first)?;
    closure_leaf_first
        .iter()
        .map(|manifest| {
            let mode = Mode::for_project(manifest);
            let pass = BindPass::to_run(manifest, mode);
            bind_located_with(
                manifest,
                typelibs,
                mode,
                false,
                pass,
                |core, env, effective| {
                    let procedures = module_procedures(env, effective, &core, |name, _| {
                        manifest
                            .modules
                            .iter()
                            .any(|module| module.module_name.eq_ignore_ascii_case(name))
                    });
                    let refused = core
                        .procs
                        .iter()
                        .enumerate()
                        .filter_map(|(index, proc)| Some((index, refusal(proc)?.to_owned())))
                        .collect();
                    BoundSourceProject {
                        core,
                        procedures,
                        refused,
                    }
                },
            )
            .map_err(|located| located.error)
        })
        .collect()
}

/// The closure is already deduped by project FILE (path); two entries sharing a unit NAME are
/// therefore two *different* projects colliding on a name — bind none silently (it would drop a
/// project's bundle entirely, and `Vm::link` rejects duplicate unit names anyway). Error loudly
/// instead.
fn check_unit_names(closure: &[SymbolProjectManifest]) -> Result<(), BindError> {
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    match closure
        .iter()
        .find(|manifest| !seen.insert(fold_identifier(&manifest.project_name)))
    {
        Some(twice) => Err(BindError::Malformed(format!(
            "duplicate project unit name `{}` in the reference closure",
            twice.project_name
        ))),
        None => Ok(()),
    }
}

fn bind_project_units<T>(
    closure_leaf_first: &[SymbolProjectManifest],
    typelibs: &dyn TypeLibResolver,
    mode: Mode,
    finish: impl Fn(
        CoreProgram,
        &ResolutionEnvironment,
        &SymbolProjectManifest,
        &SymbolProjectManifest,
    ) -> T,
) -> Result<Vec<T>, BindError> {
    bind_project_units_with(closure_leaf_first, typelibs, mode, false, finish)
}

fn bind_project_units_with<T>(
    closure_leaf_first: &[SymbolProjectManifest],
    typelibs: &dyn TypeLibResolver,
    mode: Mode,
    source_map: bool,
    finish: impl Fn(
        CoreProgram,
        &ResolutionEnvironment,
        &SymbolProjectManifest,
        &SymbolProjectManifest,
    ) -> T,
) -> Result<Vec<T>, BindError> {
    check_unit_names(closure_leaf_first)?;
    let mut programs = Vec::with_capacity(closure_leaf_first.len());
    for manifest in closure_leaf_first {
        let effective = &*calcvba_symbol::scripting::with_builtin_scripting(
            manifest,
            typelibs.dictionary_source(),
        );
        let env = build_resolution_environment(effective, typelibs)?;
        let core = bind_one_with(
            &env,
            effective,
            mode,
            &ErrorSites::default(),
            source_map.then_some(manifest),
            BindPass::Compile,
        )?;
        programs.push(finish(core, &env, effective, manifest));
    }
    Ok(programs)
}

/// Bind one project (already-built environment) to its `CoreProgram` bundle.
fn bind_one(
    env: &ResolutionEnvironment,
    manifest: &SymbolProjectManifest,
    mode: Mode,
) -> Result<CoreProgram, BindError> {
    bind_one_with(
        env,
        manifest,
        mode,
        &ErrorSites::default(),
        None,
        BindPass::Compile,
    )
}

#[derive(Clone, Copy)]
enum BindPass<'a> {
    Compile,
    Analyze(&'a semantic::Collector),
    WorkbookExecution,
}

impl BindPass<'_> {
    /// The pass that compiles `manifest` to run it on a host.
    fn to_run(manifest: &SymbolProjectManifest, mode: Mode) -> Self {
        if mode == Mode::WindowsFaithful
            && manifest
                .modules
                .iter()
                .any(|module| module.module_kind == ModuleKind::Document)
        {
            Self::WorkbookExecution
        } else {
            Self::Compile
        }
    }
}

/// Bind one project. An analysis records an error and continues whenever
/// there is enough of the project left to bind.
fn bind_one_with(
    env: &ResolutionEnvironment,
    manifest: &SymbolProjectManifest,
    mode: Mode,
    sites: &ErrorSites,
    source_map: Option<&SymbolProjectManifest>,
    pass: BindPass<'_>,
) -> Result<CoreProgram, BindError> {
    bind_one_seeded(env, manifest, mode, sites, source_map, pass, &[])
}

/// [`bind_one_with`] whose import table starts as `imports`: an import already there keeps
/// its index, and the ones the project adds come after it.
///
/// With `source_map`, a debug compilation: `source_map` is the project as written, whose
/// module texts the map describes. `manifest` may be a copy the compiler rewrote (its
/// built-in Scripting support); spans are mapped back to the written text.
fn bind_one_seeded(
    env: &ResolutionEnvironment,
    manifest: &SymbolProjectManifest,
    mode: Mode,
    sites: &ErrorSites,
    source_map: Option<&SymbolProjectManifest>,
    pass: BindPass<'_>,
    imports: &[BundleImport],
) -> Result<CoreProgram, BindError> {
    let ids = IdAllocator::build(env, manifest)?;
    let lower = Lower {
        env,
        manifest,
        ids: &ids,
        mode,
        type_ctx: types::TypeContext::from_target(manifest.conditional_compilation_target),
        imports: RefCell::new(ImportCollector {
            imports: imports.to_vec(),
        }),
        retained_object_names: RefCell::default(),
        sites,
        collector: match pass {
            BindPass::Analyze(collector) => Some(collector),
            BindPass::Compile | BindPass::WorkbookExecution => None,
        },
        proc_modules: collect_proc_decl_modules(env),
        module_lines: env.modules().map(|_| std::cell::OnceCell::new()).collect(),
        own_texts: source_map
            .map(|own| source::OwnTexts::new(env, manifest, own))
            .unwrap_or_default(),
    };
    let event_routes = build_event_routes(&lower)?;

    // Proc decl nodes in the same order `ids.procs` was built (ProcId order). The
    // two are produced by the identical filter; guard against any future drift so
    // a body can never be bound against the wrong frame.
    let decls = collect_proc_decls(env);
    let decl_modules = collect_proc_decl_module_indices(env);
    if ids.procs.len() != decls.len() {
        return Err(BindError::Malformed(format!(
            "proc-decl/frame count mismatch: {} frames vs {} decls",
            ids.procs.len(),
            decls.len()
        )));
    }
    let check_portability = mode == Mode::WindowsFaithful && env.has_unavailable_type_libraries();
    let defer_solver = matches!(pass, BindPass::WorkbookExecution)
        && manifest
            .references
            .contains(&calcvba_symbol::manifest::ProjectReference::ExcelSolver)
        && !manifest
            .reference_projects
            .iter()
            .any(|project| project.project_name.eq_ignore_ascii_case("Solver"));
    let mut unavailable = Vec::with_capacity(ids.procs.len());
    let mut procs: Vec<CoreProc> = Vec::with_capacity(ids.procs.len());
    let mut proc_sources = Vec::new();
    for ((info, decl), &module) in ids.procs.iter().zip(&decls).zip(&decl_modules) {
        // Check a body when it is reached. Strict binding can stop before
        // later procedures after encountering an error.
        let unavailable_library = if check_portability {
            lower.proc_lower(info).unavailable_type_library_in(*decl)
        } else {
            None
        };
        let mut blocked = unavailable_library.is_some();
        let unbound = |body| proc::BoundProcBody {
            body,
            label_lines: Vec::new(),
            locals: info.locals.clone(),
            implicit_locals: Vec::new(),
        };
        let unavailable_reference = |description| {
            unbound(vec![CoreStmt::Error(ErrorOp::Raise {
                number: CoreValue::Const(CoreConst::I32(429)),
                source: None,
                description: Some(Box::new(CoreValue::Const(CoreConst::Str(description)))),
                help_file: None,
                help_context: None,
                inherit: false,
            })])
        };
        let source_module =
            (source_map.is_some() && unavailable_library.is_none()).then_some(module);
        let syntax_error = lower.proc_modules.get(procs.len()).and_then(|name| {
            let folded = fold_identifier(name);
            let start = decl.text_range().0;
            sites
                .deferred_syntax
                .borrow()
                .iter()
                .find(|(m, at, _)| *m == folded && *at == start)
                .map(|(_, _, diagnostic)| diagnostic.clone())
        });
        let bound_body = if let Some(diagnostic) = syntax_error {
            blocked = true;
            unbound(vec![CoreStmt::Eval(CoreValue::Call {
                callee: CoreCallee::Native(calcvba_bundle::NativeImplId::DeferredCompileError),
                args: vec![CoreArg::ByVal(CoreValue::Const(CoreConst::Str(diagnostic)))],
            })])
        } else if let Some(description) = unavailable_library {
            unavailable_reference(description)
        } else {
            sites.enter_module(lower.proc_modules.get(procs.len()).copied());
            let before_imports = lower.imports.borrow().imports.len();
            let bound = lower
                .bind_proc_body(info, *decl, module, source_module)
                .inspect_err(|error| {
                    // An error raised outside any statement (an undefined label found
                    // after the body) is placed on the procedure's name.
                    if let Some(name) = decl.proc_name_token() {
                        sites.note_span(name.offset, name.offset + name.text.len() as u32, error);
                    }
                });
            let bound = match bound {
                Ok(_)
                    if defer_solver
                        && lower.imports.borrow().imports[before_imports..]
                            .iter()
                            .any(|import| import.unit.eq_ignore_ascii_case("Solver")) =>
                {
                    lower.imports.borrow_mut().imports.truncate(before_imports);
                    blocked = true;
                    unavailable_reference("The Solver project is unavailable on this host".into())
                }
                Ok(bound) => bound,
                // Excel compiles a body when its module is first called: whatever is wrong in
                // this one, the other procedures run (smc4 step 1, Excel 16.0.20625).
                Err(error) if matches!(pass, BindPass::WorkbookExecution) => {
                    let site = sites.take(&error);
                    let diagnostic = LocatedBindError { error, site }
                        .to_diagnostic()
                        .render_human();
                    lower.imports.borrow_mut().imports.truncate(before_imports);
                    blocked = true;
                    unbound(vec![CoreStmt::Eval(CoreValue::Call {
                        callee: CoreCallee::Native(
                            calcvba_bundle::NativeImplId::DeferredCompileError,
                        ),
                        args: vec![CoreArg::ByVal(CoreValue::Const(CoreConst::Str(diagnostic)))],
                    })])
                }
                Err(error) => {
                    lower.tolerate(error)?;
                    unbound(Vec::new())
                }
            };
            sites.enter_module(None);
            bound
        };
        unavailable.push(blocked);
        if source_map.is_some() {
            proc_sources.push(Some(source::proc_source(
                env,
                &ids,
                info,
                *decl,
                module,
                &bound_body,
                &lower.own_texts,
            )));
        }
        procs.push(CoreProc {
            name: info.name.clone(),
            module: lower
                .proc_modules
                .get(procs.len())
                .map(|name| name.to_string())
                .unwrap_or_default(),
            kind: info.kind,
            params: info.params.clone(),
            locals: bound_body.locals,
            return_local: info.return_local,
            label_lines: bound_body.label_lines,
            body: bound_body.body,
        });
    }

    // Module-level fixed-size array globals AND every proc's `Static` array/record
    // locals are allocated once per VM session. Keep them in a hidden initializer
    // proc rather than splicing into `Main`, because COM activation-style hosts can
    // enter directly through class members without running the top-level entry proc.
    let mut inits = lower.module_global_array_inits()?;
    inits.extend(lower.static_local_inits(&decls, &unavailable)?);
    let global_initializer = if inits.is_empty() {
        None
    } else {
        let proc = ProcId(procs.len());
        procs.push(CoreProc {
            name: "__vba_global_initialize".to_string(),
            module: String::new(),
            kind: ProcedureKind::Sub,
            params: Vec::new(),
            locals: Vec::new(),
            return_local: None,
            label_lines: Vec::new(),
            body: inits,
        });
        Some(proc)
    };

    let mut classes = ids.classes.clone();
    for class in &mut classes {
        class.runtime_type_name = manifest.modules.iter().find_map(|module| {
            (module.module_name == class.name)
                .then(|| {
                    calcvba_symbol::scripting::runtime_type_name(module)
                        .map(str::to_owned)
                        .or_else(|| {
                            (module.attributes.com_class).then(|| module.module_name.clone())
                        })
                })
                .flatten()
        });
    }
    // Hidden class initializers are wired only through class metadata; exports,
    // event routes, and source-proc maps continue to come from `ids`.
    if let Err(error) = lower.attach_synthetic_class_initializers(&mut classes, &mut procs) {
        lower.tolerate(error)?;
    }
    if let Err(error) = lower.attach_class_as_new_fields(&mut classes) {
        lower.tolerate(error)?;
    }

    // The active project's published surface → this bundle's exports (the contract
    // a referrer's imports resolve against). Imports were accumulated while lowering.
    let exports = build_exports(env, &ids);
    fn record_names(
        ty: &calcvba_bundle::VarTypeRef,
        env: &ResolutionEnvironment,
        names: &mut std::collections::BTreeSet<String>,
    ) {
        use calcvba_bundle::VarTypeRef;
        match ty {
            VarTypeRef::Udt(name) | VarTypeRef::Object(name) if env.is_udt(name) => {
                names.insert(env.canonical_udt_name(name).unwrap_or(name).to_string());
            }
            VarTypeRef::Array(element) | VarTypeRef::FixedArray { element, .. } => {
                record_names(element, env, names)
            }
            _ => {}
        }
    }
    let mut names = std::collections::BTreeSet::new();
    for global in &ids.globals {
        record_names(&global.ty, env, &mut names);
    }
    for proc in &procs {
        for parameter in &proc.params {
            record_names(&parameter.ty, env, &mut names);
        }
        for local in &proc.locals {
            record_names(&local.ty, env, &mut names);
        }
    }
    for class in &classes {
        for field in &class.fields {
            record_names(&field.ty, env, &mut names);
        }
    }
    for symbol in env.symbols.symbols() {
        if let SymbolImpl::Declare(d) = &symbol.imp
            && let Some(name) = &d.return_record_type
            && env.is_udt(name)
        {
            names.insert(env.canonical_udt_name(name).unwrap_or(name).to_string());
        }
    }
    let record_types: std::collections::BTreeMap<String, Vec<calcvba_bundle::ArrayElementType>> =
        names
            .into_iter()
            .filter_map(|name| {
                if let calcvba_bundle::ArrayElementType::Record(fields) =
                    lower.array_element_layout(&calcvba_bundle::VarTypeRef::Udt(name.clone()))
                {
                    Some((name, fields))
                } else {
                    None
                }
            })
            .collect();
    let record_display_names = record_types
        .keys()
        .map(|name| {
            let display = env
                .udt_display_name(name)
                .unwrap_or_else(|| name.rsplit('.').next().unwrap_or(name))
                .to_string();
            (name.clone(), display)
        })
        .collect();
    let imports = lower.imports.into_inner().imports;

    let mut object_names = lower.retained_object_names.into_inner();
    fn collect_object_names(
        ty: &calcvba_bundle::VarTypeRef,
        names: &mut std::collections::BTreeSet<String>,
    ) {
        use calcvba_bundle::VarTypeRef;
        match ty {
            VarTypeRef::Object(name) => {
                names.insert(name.clone());
            }
            VarTypeRef::Array(element) | VarTypeRef::FixedArray { element, .. } => {
                collect_object_names(element, names)
            }
            _ => {}
        }
    }
    for global in &ids.globals {
        collect_object_names(&global.ty, &mut object_names);
    }
    for proc in &procs {
        for param in &proc.params {
            collect_object_names(&param.ty, &mut object_names);
        }
        for local in &proc.locals {
            collect_object_names(&local.ty, &mut object_names);
        }
    }
    for class in &classes {
        for field in &class.fields {
            collect_object_names(&field.ty, &mut object_names);
        }
        for iface in &class.implements {
            object_names.insert(iface.clone());
        }
    }
    // WithEvents bindings keep their sources outside the instance's field table.
    for symbol in ids.withevents_binding_of.keys() {
        if let Some(SymbolImpl::DeclaredType(ty)) =
            env.symbols.symbol(*symbol).map(|symbol| &symbol.imp)
        {
            collect_object_names(ty, &mut object_names);
        }
    }
    let mut object_interfaces: Vec<calcvba_com::TypeLibInterfaceMetadata> = object_names
        .iter()
        .map(|name| name.to_ascii_lowercase())
        .collect::<std::collections::BTreeSet<_>>()
        .iter()
        .filter_map(|name| env.object_interface(name))
        .collect();
    for class in &classes {
        for iface in &class.implements {
            let already_present = object_interfaces.iter().any(|existing| {
                existing.name.eq_ignore_ascii_case(iface)
                    || existing
                        .name
                        .rsplit('.')
                        .next()
                        .is_some_and(|bare| bare.eq_ignore_ascii_case(iface))
            });
            if !already_present
                && let Some(meta) =
                    resolve_implemented_typelib_interface(iface, &manifest.references)
            {
                object_interfaces.push(meta);
            }
        }
    }

    let external_calls = build_external_calls(env, &record_types);
    let source_map = source_map.map(|_| {
        source::program_source_map(
            env,
            manifest,
            &ids,
            proc_sources,
            procs.len(),
            &lower.own_texts,
        )
    });
    Ok(CoreProgram {
        record_types,
        record_display_names,
        long_ptr_width: manifest.conditional_compilation_target.pointer_width,
        globals: ids.globals.clone(),
        procs,
        classes,
        object_interfaces,
        event_routes,
        external_calls,
        com_class_exports: build_com_class_exports(manifest),
        entry: ids.entry(),
        global_initializer,
        unit_name: manifest.project_name.clone(),
        exports,
        imports,
        source_map,
    })
}

fn resolve_implemented_typelib_interface(
    raw_name: &str,
    references: &[calcvba_symbol::manifest::ProjectReference],
) -> Option<calcvba_com::TypeLibInterfaceMetadata> {
    let trimmed = raw_name.trim();
    let (qualifier, bare) = match trimmed.rsplit_once('.') {
        Some((q, n)) if !q.trim().is_empty() && !n.trim().is_empty() => (Some(q.trim()), n.trim()),
        _ => (None, trimmed),
    };
    let mut candidates = vec![bare.to_string()];
    if !bare.starts_with('_') {
        candidates.push(format!("_{bare}"));
    }
    for reference in references {
        let calcvba_symbol::manifest::ProjectReference::TypeLibrary {
            name,
            guid,
            version_major,
            version_minor,
            lcid,
            import_lib,
        } = reference
        else {
            continue;
        };
        if let Some(q) = qualifier
            && !name.eq_ignore_ascii_case(q)
        {
            continue;
        }
        let request = calcvba_com::TypeLibResolveRequest {
            reference_name: name.clone(),
            requested_coclass: None,
            importlib_hint: import_lib.clone(),
            libid_hint: guid.clone(),
            major_version_hint: *version_major,
            minor_version_hint: *version_minor,
            lcid_hint: *lcid,
        };
        for candidate in &candidates {
            if let Some(mut meta) =
                calcvba_com::resolve_typelib_interface_metadata(&request, candidate)
            {
                meta.name = trimmed.to_string();
                return Some(meta);
            }
        }
    }
    None
}

/// True for a user-defined type, or an array of one.
fn holds_record(ty: &VarTypeRef) -> bool {
    match ty {
        VarTypeRef::Udt(_) => true,
        VarTypeRef::Array(element) | VarTypeRef::FixedArray { element, .. } => {
            holds_record(element)
        }
        _ => false,
    }
}

/// This bundle's export table: each public coclass → a `Class` token resolving to
/// its `ClassId`; each public hidden-module member → a `ModuleFunc` token resolving
/// to its proc/accessor `ProcId`. Built from the active export surface (the single
/// source of truth for what is published) so source- and compiled-form contracts
/// agree.
fn build_exports(env: &ResolutionEnvironment, ids: &IdAllocator) -> Vec<BundleExport> {
    let Some(active) = env.export_surfaces().first() else {
        return Vec::new();
    };
    let mut exports = Vec::new();
    for ty in &active.types {
        match &ty.kind {
            SurfaceTypeKind::Coclass { .. } => {
                if let Some(&class_id) = ids.class_of.get(&fold_identifier(&ty.name)) {
                    exports.push(BundleExport {
                        token: ExportToken::Class {
                            name: ty.name.clone(),
                        },
                        target: ExportTarget::Class(class_id.0),
                    });
                }
            }
            SurfaceTypeKind::Module => export_module_members(ids, ty, &mut exports),
        }
    }
    exports
}

/// A hidden module's public members → `ModuleFunc` export tokens. A member's
/// `ProcId` comes from `proc_of` (method) or `prop_accessor_of` (a property/field
/// accessor), keyed by its originating symbol + kind.
fn export_module_members(ids: &IdAllocator, ty: &SurfaceType, out: &mut Vec<BundleExport>) {
    for m in &ty.members {
        // A standard module's `Public` variable: the variable itself (its read member
        // stands for the pair of accessors the surface describes).
        if m.origin == MemberOrigin::Field {
            if ty.global_namespace
                && m.member_kind == calcvba_bundle::ProjectMemberKind::PropertyGet
                && let Some(&global) = ids.global_of.get(&m.symbol)
            {
                out.push(BundleExport {
                    token: ExportToken::ModuleVar {
                        module: ty.name.clone(),
                        member: m.name.clone(),
                    },
                    target: ExportTarget::Global(global.0),
                });
            }
            continue;
        }
        let proc = match m.origin {
            MemberOrigin::Proc => ids.proc_of.get(&m.symbol).copied(),
            MemberOrigin::PropertyAccessor | MemberOrigin::Field => ids
                .prop_accessor_of
                .get(&(m.symbol, m.member_kind))
                .copied(),
        };
        if let Some(proc) = proc {
            out.push(BundleExport {
                token: ExportToken::ModuleFunc {
                    module: ty.name.clone(),
                    member: m.name.clone(),
                    kind: m.member_kind,
                },
                target: ExportTarget::Proc(proc.0),
            });
        }
    }
}

/// Proc decl nodes across all active modules, in `ProcId` order (mirrors the
/// loop in [`IdAllocator::build`]).
/// The module index (in `env.modules()` order) of each [`collect_proc_decls`] entry.
fn collect_proc_decl_module_indices(env: &ResolutionEnvironment) -> Vec<u32> {
    let mut modules = Vec::new();
    for (index, module) in env.modules().enumerate() {
        for node in module.syntax.child_nodes() {
            if matches!(
                node.kind(),
                SyntaxKind::SubDecl | SyntaxKind::FunctionDecl | SyntaxKind::PropertyDecl
            ) && node.proc_name_token().is_some()
            {
                modules.push(index as u32);
            }
        }
    }
    modules
}

fn collect_proc_decls<'a>(env: &'a ResolutionEnvironment) -> Vec<SyntaxNode<'a>> {
    let mut decls = Vec::new();
    for module in env.modules() {
        for node in module.syntax.child_nodes() {
            if matches!(
                node.kind(),
                SyntaxKind::SubDecl | SyntaxKind::FunctionDecl | SyntaxKind::PropertyDecl
            ) && node.proc_name_token().is_some()
            {
                decls.push(node);
            }
        }
    }
    decls
}

/// The module of each procedure [`collect_proc_decls`] returns, in the same order.
fn collect_proc_decl_modules(env: &ResolutionEnvironment) -> Vec<&str> {
    let mut modules = Vec::new();
    for module in env.modules() {
        for node in module.syntax.child_nodes() {
            if matches!(
                node.kind(),
                SyntaxKind::SubDecl | SyntaxKind::FunctionDecl | SyntaxKind::PropertyDecl
            ) && node.proc_name_token().is_some()
            {
                modules.push(module.module_name);
            }
        }
    }
    modules
}

/// Resolve `WithEvents` sinks to event routes: for each `WithEvents` field
/// (binding token `T`, source class `C`) in a sink class, and each event `E` of
/// `C`, a handler proc named `<field>_<event>` in the sink class produces an
/// `EventRoute{ binding: T, event: index(E), handler }`. This is the table vm2
/// consults when a `RaiseEvent` fires (`event_routes[(binding, event)]`).
fn build_event_routes(lower: &Lower<'_>) -> Result<Vec<EventRoute>, BindError> {
    let (env, ids, manifest) = (lower.env, lower.ids, lower.manifest);
    let symbols = &env.symbols;
    let module_scope_by_name: HashMap<String, ScopeId> = env
        .modules()
        .map(|m| (fold_identifier(m.module_name), m.module_scope))
        .collect();
    let active_project_name = env
        .export_surfaces()
        .first()
        .map(|surface| fold_identifier(&surface.project_name));
    let mut routes = Vec::new();
    // Binding tokens are assigned in module and declaration order.
    let mut bindings: Vec<_> = ids.withevents_binding_of.iter().collect();
    bindings.sort_unstable_by_key(|(_, binding)| **binding);
    for (&field_sym, &binding) in bindings {
        let Some(field) = symbols.symbol(field_sym) else {
            continue;
        };
        let sink_scope = field.scope;
        let Some(field_name) = symbols.name(field.name).map(|n| n.folded.clone()) else {
            continue;
        };
        // The source class is the WithEvents field's declared object type — an
        // active class OR a referenced one (resolved through its export surface).
        let SymbolImpl::DeclaredType(VarTypeRef::Object(source_name)) = &field.imp else {
            continue;
        };
        let Some(events) = source_events(
            env,
            ids,
            &module_scope_by_name,
            active_project_name.as_deref(),
            source_name,
        ) else {
            // A COM source type no loaded typelib describes (a library reference the
            // project names but this host does not provide, e.g. WinHttpRequest with the
            // Safe policy). No object of that type can be created here, so no event can
            // fire and there are no routes to bind; a use of the field is refused where
            // it runs (late-bound member call on an unavailable type), not at load.
            if source_name.contains('.') {
                // A qualified name (`Project.Class`) that does not resolve is a real error.
                // The VBE selects the declarator: `WithEvents name As Type`.
                let module = env
                    .modules()
                    .find(|module| module.module_scope == sink_scope);
                let declarator =
                    field
                        .provenance
                        .span
                        .zip(module.as_ref())
                        .and_then(|(span, module)| {
                            module
                                .syntax
                                .covering_node(span.start, span.end)
                                .filter(|node| node.kind() == SyntaxKind::VarDeclarator)
                        });
                let error = BindError::UserDefinedTypeNotDefined {
                    name: declarator
                        .and_then(|node| node.declared_type())
                        .map(|ty| ty.text().trim().to_string())
                        .unwrap_or_else(|| source_name.clone()),
                };
                let site = declarator
                    .and_then(|node| node.significant_range())
                    .or_else(|| field.provenance.span.map(|span| (span.start, span.end)));
                if let Some((start, end)) = site {
                    lower
                        .sites
                        .enter_module(module.map(|module| module.module_name));
                    lower.sites.note_span(start, end, &error);
                }
                lower.tolerate(error)?;
                lower.sites.enter_module(None);
            }
            continue;
        };
        for (ev_name_folded, event) in events {
            let handler_name = format!("{field_name}_{ev_name_folded}");
            if let Ok(Some(handler_sym)) =
                symbols.find_in_scope(sink_scope, SymbolNamespace::Procedure, &handler_name)
                && let Some(&proc) = ids.proc_of.get(&handler_sym)
            {
                let native = env
                    .com_source_event_metadata(source_name)
                    .and_then(|events| {
                        events.into_iter().find(|metadata| {
                            metadata.token == event
                                && fold_identifier(&metadata.name) == ev_name_folded
                        })
                    });
                if let Some(native) = &native {
                    validate_event_handler(env, ids, proc.0, native)?;
                }
                routes.push(EventRoute {
                    binding,
                    event,
                    handler: proc.0,
                    native,
                    document_class: None,
                });
            }
        }
    }
    for module in manifest
        .modules
        .iter()
        .filter(|module| module.module_kind == ModuleKind::Document)
    {
        let Some(source) = &module.attributes.host_document_type else {
            continue;
        };
        let Some(&class) = ids.class_of.get(&fold_identifier(&module.module_name)) else {
            continue;
        };
        let Some(&scope) = module_scope_by_name.get(&fold_identifier(&module.module_name)) else {
            continue;
        };
        let prefix = source.rsplit('.').next().unwrap_or(source);
        for native in env.com_source_event_metadata(source).unwrap_or_default() {
            let name = format!("{}_{}", prefix, native.name);
            if let Ok(Some(symbol)) =
                symbols.find_in_scope(scope, SymbolNamespace::Procedure, &name)
                && let Some(proc) = ids.proc_of.get(&symbol)
            {
                validate_event_handler(env, ids, proc.0, &native)?;
                routes.push(EventRoute {
                    binding: i32::MIN
                        .checked_add(i32::try_from(class.0).map_err(|_| {
                            BindError::Unsupported("too many document classes".into())
                        })?)
                        .ok_or_else(|| {
                            BindError::Unsupported("too many document classes".into())
                        })?,
                    event: native.token,
                    handler: proc.0,
                    native: Some(native),
                    document_class: Some(class.0),
                });
            }
        }
    }
    // Remove repeated source-event declarations while retaining the selected
    // coclass source IID in each native route. Multiple source interfaces sharing
    // a name and DISPID still need a separate source-selection parity proof.
    let mut seen = std::collections::HashSet::new();
    routes.retain(|route| seen.insert((route.binding, route.event, route.handler)));
    Ok(routes)
}

fn validate_event_handler(
    env: &ResolutionEnvironment,
    ids: &IdAllocator,
    procedure: usize,
    event: &calcvba_com::TypeLibEventMetadata,
) -> Result<(), BindError> {
    use calcvba_com::TypeLibParamType as P;
    let proc = &ids.procs[procedure];
    let fail = || {
        BindError::Unsupported(format!(
            "event handler {} signature does not match {}",
            proc.name, event.name
        ))
    };
    if proc.kind != ProcedureKind::Sub || proc.params.len() != event.parameter_types.len() + 1 {
        return Err(fail());
    }
    for (index, (parameter, expected)) in proc
        .params
        .iter()
        .skip(1)
        .zip(&event.parameter_types)
        .enumerate()
    {
        if parameter.optional || parameter.variadic || parameter.by_ref != expected.is_by_ref() {
            return Err(fail());
        }
        if matches!(expected, P::Object | P::ByRefObject) {
            let VarTypeRef::Object(name) = &parameter.ty else {
                return Err(fail());
            };
            // `As Object` declares the generic IDispatch, which is what an event parameter of
            // type Object (`Sh As Object` in `SheetChange`) is; a typed event parameter needs its
            // own interface, as in VBA.
            let generic_dispatch = calcvba_com::ComInterfaceIid {
                data1: 0x0002_0400,
                data2: 0,
                data3: 0,
                data4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46],
            };
            if let Some(iid) = event.parameter_iids.get(index).copied().flatten() {
                let declared = if name.eq_ignore_ascii_case("Object") {
                    Some(generic_dispatch)
                } else {
                    env.object_interface(name).and_then(|m| m.iid)
                };
                if declared != Some(iid) {
                    return Err(fail());
                }
            }
        } else if parameter.ty != call::tlb_param_to_vartype(expected) {
            return Err(fail());
        }
    }
    Ok(())
}

/// The `(folded event name, event id)` list of a WithEvents source class. An
/// **active** source reads its `Event` symbols + `ids.event_index_of`; a
/// **referenced** source reads its export surface's `SurfaceEvent`s (whose
/// `event_id` equals the source bundle's own `event_index_of`, so a sink built here
/// routes the same id the source's `RaiseEvent` fires). A **COM coclass** source
/// (a referenced typelib coclass, e.g. `OxVba.TestEventServer`) reads the typelib's
/// source events via the `ComTypeLibProvider`, whose `event id` is the event's
/// dispid/token — exactly the value `subscribe_com_events` passes to
/// `subscribe_event`, so a delivered callback for that dispid routes to the handler.
/// `source_name` may be project-qualified (`Lib.Clock`).
fn source_events(
    env: &ResolutionEnvironment,
    ids: &IdAllocator,
    module_scope_by_name: &HashMap<String, ScopeId>,
    active_project_name: Option<&str>,
    source_name: &str,
) -> Option<Vec<(String, i32)>> {
    // Active project class.
    let source_name_folded = fold_identifier(source_name);
    let active_class_name = match source_name.split_once('.') {
        Some((project, class))
            if active_project_name.is_some_and(|active| fold_identifier(project) == active) =>
        {
            Some(fold_identifier(class))
        }
        Some(_) => None,
        None => Some(source_name_folded),
    };
    if let Some(source_class_name) = active_class_name
        && let Some(&source_scope) = module_scope_by_name.get(&source_class_name)
    {
        let symbols = &env.symbols;
        let mut out = Vec::new();
        for ev_sym in symbols.symbols_in_scope(source_scope).unwrap_or_default() {
            let Some(ev) = symbols.symbol(ev_sym) else {
                continue;
            };
            if ev.kind != SymbolKind::Event {
                continue;
            }
            let Some(&event) = ids.event_index_of.get(&ev_sym) else {
                continue;
            };
            let Some(ev_name) = symbols.name(ev.name).map(|n| n.folded.clone()) else {
                continue;
            };
            out.push((ev_name, event));
        }
        return Some(out);
    }
    // Referenced project class (possibly `Project.Class`). Search the referenced
    // surfaces (index 0 is the active project's own surface, skipped).
    let (proj, class) = match source_name.split_once('.') {
        Some((p, c)) => (Some(fold_identifier(p)), fold_identifier(c)),
        None => (None, fold_identifier(source_name)),
    };
    for surface in env.export_surfaces().iter().skip(1) {
        if proj
            .as_deref()
            .is_some_and(|p| fold_identifier(&surface.project_name) != p)
        {
            continue;
        }
        if let Some(ty) = surface
            .types
            .iter()
            .find(|t| fold_identifier(&t.name) == class)
        {
            return Some(
                ty.events
                    .iter()
                    .map(|e| (fold_identifier(&e.name), e.event_id))
                    .collect(),
            );
        }
    }
    // Referenced COM coclass (a typelib source). The `event id` is the event's
    // dispid/token — the runtime subscribe/poll key.
    if let Some(events) = env.com_source_events(source_name) {
        return Some(events);
    }
    None
}

/// Build the `Declare Lib` external-call descriptors from the scanned `Declare`
/// symbols. The source-declared fields come straight from the symbol model; the
/// runtime-resolution fields (`symbol`/`marshal_lane`/`selection_policy`) get the
/// loader's canonical defaults. ByRef write-back targets are the call-site
/// `CallArg::ByRef` slots, so the descriptor carries no write-back list.
///
/// `marshal_lane` is a **static** property of the target: a real library binds to
/// the native FFI lane (`m1-native-ffi`); the synthetic `host` library (the HAL's
/// `hostping`/`hostdouble` self-test symbols) stays on the deterministic lane. The
/// HAL decides at run time whether to actually call native code (it requires
/// `allow_dynamic_link` + a non-deterministic policy on a matching host profile),
/// so sandboxed/deterministic runs stay safe without any binder-side policy logic.
fn build_external_calls(
    env: &ResolutionEnvironment,
    records: &std::collections::BTreeMap<String, Vec<calcvba_bundle::ArrayElementType>>,
) -> Vec<ExternalCallDescriptor> {
    let mut out: Vec<ExternalCallDescriptor> = Vec::new();
    for sym in env.symbols.symbols() {
        let SymbolImpl::Declare(d) = &sym.imp else {
            continue;
        };
        let marshal_lane = if d.library.eq_ignore_ascii_case("host") {
            "m0-deterministic"
        } else {
            "m1-native-ffi"
        };
        out.push(ExternalCallDescriptor {
            descriptor_id: d.descriptor_id,
            declared_name: d.declared_name.clone(),
            library: d.library.clone(),
            alias: d
                .ordinal_value
                .map_or_else(|| d.alias.clone(), |ordinal| format!("#{ordinal}")),
            ordinal_alias: d.ordinal_alias,
            symbol: DynLinkSymbol::new(d.descriptor_id as i32),
            marshal_lane: marshal_lane.to_string(),
            calling_convention: "platform-default".to_string(),
            selection_policy: if d.ordinal_alias {
                "ordinal-literal-canonical".to_string()
            } else {
                "case-insensitive-canonical".to_string()
            },
            param_count: d.param_types.len(),
            param_types: d.param_types.clone(),
            param_by_ref: d.param_by_ref.clone(),
            return_type: d.return_type,
            return_record_name: d
                .return_record_type
                .as_deref()
                .filter(|name| env.is_udt(name))
                .map(|name| env.canonical_udt_name(name).unwrap_or(name).to_string()),
            return_record_fields: d.return_record_type.as_deref().and_then(|name| {
                let name = env.canonical_udt_name(name).unwrap_or(name);
                records
                    .iter()
                    .find(|(candidate, _)| candidate.eq_ignore_ascii_case(name))
                    .map(|(_, fields)| fields.clone())
            }),
        });
    }
    out.sort_by_key(|d| d.descriptor_id);
    out.dedup_by_key(|d| d.descriptor_id);
    out
}

/// COM-server export metadata for each class module (hosting only; not used by
/// VM execution). `creatable`/`prog_id` come from the module's VB attributes.
fn build_com_class_exports(manifest: &SymbolProjectManifest) -> Vec<ComClassExport> {
    manifest
        .modules
        .iter()
        .filter(|m| m.module_kind == ModuleKind::Class)
        .map(|m| {
            let class_name = if m.attributes.vb_name.is_empty() {
                m.module_name.clone()
            } else {
                m.attributes.vb_name.clone()
            };
            ComClassExport {
                class_name,
                prog_id: m.attributes.prog_id.clone(),
                creatable: m.attributes.vb_creatable,
            }
        })
        .collect()
}

/// Project-wide immutable lowering context (resolution + id maps). The import
/// collector is interior-mutable so proc bodies can register cross-bundle imports.
struct Lower<'a> {
    env: &'a ResolutionEnvironment,
    manifest: &'a SymbolProjectManifest,
    ids: &'a IdAllocator,
    mode: Mode,
    type_ctx: types::TypeContext,
    imports: RefCell<ImportCollector>,
    retained_object_names: RefCell<std::collections::BTreeSet<String>>,
    /// Where the binder raised its error, for [`bind_program_located`].
    sites: &'a ErrorSites,
    /// In an analysis ([`analyze_program`]), where compile errors are collected.
    collector: Option<&'a semantic::Collector>,
    /// The module of each procedure, in `ids.procs` order.
    proc_modules: Vec<&'a str>,
    /// In a debug compilation, each module's text as written, when the compiler bound a
    /// rewritten copy.
    own_texts: source::OwnTexts,
    /// Where each module's lines start, by module index, made when a body is bound.
    module_lines: Vec<std::cell::OnceCell<Vec<u32>>>,
}

/// The place of the error the binder is returning: the module being bound and
/// the innermost statement or expression whose binding failed. Each statement
/// or expression clears it on entry and records itself on a failure, unless a
/// failure inside it already recorded the same error; so the innermost failing
/// node wins, and an error the binder caught and replaced is not reported at
/// the place of the one it replaced.
#[derive(Default)]
struct ErrorSites {
    module: RefCell<Option<String>>,
    recorded: RefCell<Option<(BindErrorSite, String)>>,
    /// Workbook procedures that do not parse: (folded module, procedure start, diagnostic).
    deferred_syntax: RefCell<Vec<(String, u32, String)>>,
}

impl ErrorSites {
    fn enter_module(&self, module: Option<&str>) {
        *self.module.borrow_mut() = module.map(str::to_string);
    }

    fn current_module(&self) -> Option<String> {
        self.module.borrow().clone()
    }

    fn clear(&self) {
        self.recorded.borrow_mut().take();
    }

    fn note_node(&self, node: SyntaxNode<'_>, error: &BindError) {
        // In a function call the VBE selects the value given a second time (smo1 W1); a
        // call statement keeps the procedure's name below.
        if matches!(error, BindError::NamedArgumentAlreadySpecified)
            && node.kind() == SyntaxKind::IndexExpr
            && let Some(value) = duplicate_named_value(node)
        {
            let (start, end) = value.text_range();
            self.note_span(start, end, error);
            return;
        }
        let wrong_count = matches!(
            error,
            BindError::WrongNumberOfArgumentsOrInvalidPropertyAssignment
        ) && matches!(node.kind(), SyntaxKind::CallStmt | SyntaxKind::IndexExpr);
        if matches!(
            error,
            BindError::NamedArgumentAlreadySpecified | BindError::ArgumentNotOptional { .. }
        ) || wrong_count
            || matches!(error, BindError::InvalidUseOfProperty)
                && node.kind() == SyntaxKind::CallStmt
        {
            let target = match node.kind() {
                SyntaxKind::CallStmt => node.call_callee(),
                SyntaxKind::AssignStmt | SyntaxKind::LetStmt | SyntaxKind::SetStmt => {
                    node.assign_target()
                }
                _ => Some(node),
            };
            if let Some(mut callee) = target {
                if callee.kind() == SyntaxKind::IndexExpr {
                    callee = callee.index_base().unwrap_or(callee);
                }
                let name = match callee.kind() {
                    SyntaxKind::IdentExpr => callee.ident_name_token(),
                    SyntaxKind::MemberExpr => callee.member_name_token(),
                    _ => None,
                };
                if let Some(name) = name {
                    let span = match error {
                        BindError::ArgumentNotOptional { .. }
                        | BindError::WrongNumberOfArgumentsOrInvalidPropertyAssignment => {
                            member_selection(callee, unbracket_identifier(name.text))
                        }
                        _ => None,
                    };
                    let (mut start, end) =
                        span.unwrap_or((name.offset, name.offset + name.text.len() as u32));
                    // The VBE selects `Call NeedLong` for a wrong count or a missing argument.
                    let whole_call = wrong_count
                        || matches!(error, BindError::ArgumentNotOptional { .. })
                            && node.kind() == SyntaxKind::CallStmt;
                    if whole_call
                        && span.is_none()
                        && let Some(token) = node.first_significant_token()
                        && token.kind == SyntaxKind::KwCall
                    {
                        start = token.offset;
                    }
                    self.note_span(start, end, error);
                    return;
                }
            }
        }
        // The VBE selects a missing member from its `.`: `.total` of `Me.total`.
        if let BindError::MethodOrDataMemberNotFound { name } = error
            && let Some((start, end)) = member_selection(node, name)
        {
            self.note_span(start, end, error);
            return;
        }
        let mut start = None;
        let mut end = 0;
        let mut visit = |token: calcvba_syntax::SyntaxToken<'_>| {
            if !token.kind.is_trivia() && token.kind != SyntaxKind::Eof {
                start.get_or_insert(token.offset);
                end = token.offset + token.text.len() as u32;
            }
        };
        visit_tokens(node, &mut visit);
        if let Some(start) = start {
            self.note_span(start, end, error);
        }
    }

    fn note_span(&self, start: u32, end: u32, error: &BindError) {
        let Some(module) = self.module.borrow().clone() else {
            return;
        };
        let message = error.to_string();
        let mut recorded = self.recorded.borrow_mut();
        if recorded.as_ref().is_some_and(|(_, m)| *m == message) {
            return;
        }
        *recorded = Some((
            BindErrorSite {
                module,
                span: calcvba_diagnostics::SourceSpan::new(start, end),
            },
            message,
        ));
    }

    /// The recorded place, when it belongs to `error`.
    fn take(&self, error: &BindError) -> Option<BindErrorSite> {
        let (site, message) = self.recorded.borrow_mut().take()?;
        (message == error.to_string()).then_some(site)
    }
}

/// The value of the named argument that repeats a parameter in the call `node`: a name given
/// twice, or the one named argument when a positional argument filled its parameter.
fn duplicate_named_value(node: SyntaxNode<'_>) -> Option<SyntaxNode<'_>> {
    use calcvba_syntax::red::ArgItem;
    let items = node.index_arg_list()?.arg_items();
    let named: Vec<_> = items
        .iter()
        .filter_map(|item| match item {
            ArgItem::Named { name, value } => Some((unbracket_identifier(name.text), *value)),
            _ => None,
        })
        .collect();
    for (index, (name, value)) in named.iter().enumerate() {
        if named[..index]
            .iter()
            .any(|(earlier, _)| earlier.eq_ignore_ascii_case(name))
        {
            return Some(*value);
        }
    }
    match named.as_slice() {
        [(_, value)] => Some(*value),
        _ => None,
    }
}

/// The `.name` (or `!name`) of the first member access named `name` in `node`,
/// in source order: `node` itself, or a member access under it (the statement
/// `w.Secret` holds `w.Secret`; `a.b.c` holds `a.b`).
fn member_selection(node: SyntaxNode<'_>, name: &str) -> Option<(u32, u32)> {
    if node.kind() == SyntaxKind::MemberExpr
        && let Some(member) = node.member_name_token()
        && unbracket_identifier(member.text).eq_ignore_ascii_case(name)
    {
        let start = node
            .child_tokens()
            .into_iter()
            .find(|t| matches!(t.kind, SyntaxKind::Dot | SyntaxKind::Bang))
            .map_or(member.offset, |dot| dot.offset);
        return Some((start, member.offset + member.text.len() as u32));
    }
    node.child_nodes()
        .into_iter()
        .find_map(|child| member_selection(child, name))
}

fn visit_tokens<'t>(node: SyntaxNode<'t>, f: &mut impl FnMut(calcvba_syntax::SyntaxToken<'t>)) {
    for child in node.children() {
        match child {
            calcvba_syntax::SyntaxElement::Token(token) => f(token),
            calcvba_syntax::SyntaxElement::Node(node) => visit_tokens(node, f),
        }
    }
}

impl Lower<'_> {
    /// In an analysis, record `error` at the site the binder noted for it and
    /// let binding continue; in a compile, return it.
    fn tolerate(&self, error: BindError) -> Result<(), BindError> {
        let Some(collector) = self.collector else {
            return Err(error);
        };
        let site = self.sites.take(&error);
        collector.push(LocatedBindError { error, site });
        Ok(())
    }

    /// [`Self::tolerate`] for an error found outside any statement of the
    /// procedure `decl`, which a compile places on the procedure's name.
    fn tolerate_in_proc(&self, decl: SyntaxNode<'_>, error: BindError) -> Result<(), BindError> {
        if self.collector.is_some()
            && let Some(name) = decl.proc_name_token()
        {
            self.sites
                .note_span(name.offset, name.offset + name.text.len() as u32, &error);
        }
        self.tolerate(error)
    }

    /// Whether `class` is a document module of the project.
    fn is_document_class(&self, class: calcvba_bundle::coreir::ClassId) -> bool {
        let name = &self.ids.classes[class.0].name;
        self.env.modules().any(|module| {
            module.module_kind == calcvba_symbol::manifest::ModuleKind::Document
                && module.module_name.eq_ignore_ascii_case(name)
        })
    }

    /// Register a cross-bundle import and return its index in `CoreProgram.imports`.
    fn intern_import(&self, import: BundleImport) -> usize {
        self.imports.borrow_mut().intern(import)
    }

    fn coerce_target(&self, to: &VarTypeRef) -> Option<calcvba_bundle::coreir::CoerceTarget> {
        types::coerce_target_with(self.type_ctx, to)
    }

    fn coerce_store(&self, value: CoreValue, to: &VarTypeRef) -> CoreValue {
        types::coerce_store_with(self.type_ctx, value, to)
    }

    fn coerce(&self, value: CoreValue, from: &VarTypeRef, to: &VarTypeRef) -> CoreValue {
        let value = self.document_as_host(value, from, to);
        types::coerce_with(self.type_ctx, value, from, to)
    }

    /// A document module's instance used as its host type (`Set wb = ThisWorkbook` with
    /// `wb As Workbook` or `As Excel.Workbook`) is the host object it carries.
    pub(crate) fn document_as_host(
        &self,
        value: CoreValue,
        from: &VarTypeRef,
        to: &VarTypeRef,
    ) -> CoreValue {
        if !self.is_document_host(from, to) {
            return value;
        }
        CoreValue::Load(CorePlace::Field {
            object: Box::new(value),
            field: calcvba_bundle::HOST_DOCUMENT_FIELD,
        })
    }

    /// Whether `from` is a document module and `to` its host type.
    pub(crate) fn is_document_host(&self, from: &VarTypeRef, to: &VarTypeRef) -> bool {
        let unqualified = |name: &str| name.rsplit('.').next().unwrap_or(name).to_string();
        self.document_host_type(from).is_some_and(|host| {
            matches!(to, VarTypeRef::Object(name)
                if name.eq_ignore_ascii_case(host)
                    || (!name.contains('.') && unqualified(host).eq_ignore_ascii_case(name)))
        })
    }

    /// Whether `ty` is a form's class, whose name is no variable (`UserForm1` passed ByRef
    /// `As UserForm` is a copy).
    pub(crate) fn is_user_form(&self, ty: &VarTypeRef) -> bool {
        self.document_host_type(ty)
            .is_some_and(|host| host.eq_ignore_ascii_case("MSForms.UserForm"))
    }

    fn document_host_type(&self, ty: &VarTypeRef) -> Option<&str> {
        let VarTypeRef::Object(name) = ty else {
            return None;
        };
        let name = if let Some((project, module)) = name.split_once('.')
            && project.eq_ignore_ascii_case(&self.manifest.project_name)
        {
            module
        } else {
            name
        };
        self.manifest
            .modules
            .iter()
            .find(|module| {
                module.module_kind == ModuleKind::Document
                    && module.module_name.eq_ignore_ascii_case(name)
            })
            .and_then(|module| module.attributes.host_document_type.as_deref())
    }

    fn numeric_mode(&self, ty: &VarTypeRef) -> calcvba_bundle::NumericMode {
        types::numeric_mode_with(self.type_ctx, ty)
    }

    fn result_type(
        &self,
        op: calcvba_bundle::coreir::CoreBinOp,
        lhs: &VarTypeRef,
        rhs: &VarTypeRef,
    ) -> VarTypeRef {
        types::result_type_with(self.type_ctx, op, lhs, rhs)
    }

    fn is_longlong(&self, ty: &VarTypeRef) -> bool {
        types::is_longlong_with(self.type_ctx, ty)
    }

    /// Resolve `New <name>` to its instantiation value + inferred object type — the
    /// resolution ladder shared by the `New` expression and every `As New` slot.
    fn new_value_for_type(
        &self,
        name: &str,
    ) -> Result<(CoreValue, calcvba_symbol::signature::VarTypeRef), BindError> {
        let folded = calcvba_symbol::model::fold_identifier(name);
        if let Some(&class_id) = self.ids.class_of.get(&folded) {
            if self.env.modules().any(|module| {
                module.module_kind == ModuleKind::Form
                    && fold_identifier(module.module_name) == folded
            }) {
                return Err(BindError::Unsupported(format!(
                    "New {name} requires UserForm host support"
                )));
            }
            return Ok((
                CoreValue::New(class_id),
                VarTypeRef::Object(name.to_string()),
            ));
        }
        // A creatable coclass published by a referenced project.
        if let Some((unit, class)) = self.env.resolve_extern_coclass(name) {
            let import = self.intern_import(BundleImport {
                unit,
                token: ExportToken::Class {
                    name: class.clone(),
                },
            });
            return Ok((CoreValue::NewExtern { import }, VarTypeRef::Object(class)));
        }
        // A creatable COM coclass from a referenced typelib.
        if let Some(prog_id) = self.env.resolve_coclass(name) {
            let args = vec![CoreArg::ByVal(CoreValue::Const(CoreConst::Str(prog_id)))];
            return Ok((
                CoreValue::Call {
                    callee: CoreCallee::Native(NativeImplId::NewComObject),
                    args,
                },
                VarTypeRef::Object(name.to_string()),
            ));
        }
        if name.contains('.') && !self.env.is_known_object_type(name) {
            return Err(BindError::UserDefinedTypeNotDefined { name: name.into() });
        }
        Err(BindError::Unsupported(format!(
            "New {name} (only project classes are creatable)"
        )))
    }

    fn as_new_binding_for_type(&self, type_name: &str) -> Result<CoreAsNew, BindError> {
        let (value, _ty) = self.new_value_for_type(type_name)?;
        match value {
            CoreValue::New(class) => Ok(CoreAsNew::ProjectClass { class }),
            CoreValue::NewExtern { import } => Ok(CoreAsNew::ExternClass { import }),
            CoreValue::Call { callee, args } => match (callee, args.as_slice()) {
                (
                    CoreCallee::Native(NativeImplId::NewComObject),
                    [CoreArg::ByVal(CoreValue::Const(CoreConst::Str(prog_id)))],
                ) => Ok(CoreAsNew::ComClass {
                    prog_id: prog_id.clone(),
                }),
                _ => Err(BindError::Unsupported(format!(
                    "As New {type_name} (unsupported activation path)"
                ))),
            },
            _ => Err(BindError::Unsupported(format!(
                "As New {type_name} (unsupported activation path)"
            ))),
        }
    }

    fn attach_class_as_new_fields(&self, classes: &mut [CoreClass]) -> Result<(), BindError> {
        for module in self.env.modules() {
            let Some(display) = ids::class_name_for(self.manifest, module.module_name) else {
                continue;
            };
            let Some(&class_id) = self.ids.class_of.get(&fold_identifier(&display)) else {
                continue;
            };
            let class = classes
                .get_mut(class_id.0)
                .ok_or_else(|| BindError::Malformed(format!("unknown class `{display}`")))?;
            let mut as_new_fields = Vec::new();
            for node in module.syntax.child_nodes() {
                if node.kind() != SyntaxKind::DimStmt {
                    continue;
                }
                for declarator in node.declarators() {
                    if !declarator.is_new() {
                        continue;
                    }
                    let Some(name) = declarator.declarator_name() else {
                        continue;
                    };
                    let logical = name.text.trim_start_matches('[').trim_end_matches(']');
                    let sym = self
                        .env
                        .symbols
                        .find_in_scope(module.module_scope, SymbolNamespace::Member, logical)
                        .map_err(|e| BindError::Malformed(format!("{e:?}")))?
                        .ok_or_else(|| {
                            BindError::Malformed(format!("class field `{logical}` has no symbol"))
                        })?;
                    let field = *self.ids.field_token_of.get(&sym).ok_or_else(|| {
                        BindError::Malformed(format!("class field `{logical}` has no field token"))
                    })?;
                    let Some(symbol) = self.env.symbols.symbol(sym) else {
                        return Err(BindError::Malformed(format!(
                            "class field `{logical}` symbol is missing"
                        )));
                    };
                    if symbol.kind != SymbolKind::Field {
                        continue;
                    }
                    let SymbolImpl::DeclaredType(ty @ VarTypeRef::Object(type_name)) = &symbol.imp
                    else {
                        continue;
                    };
                    if self.mode == Mode::WindowsFaithful
                        && self.env.unavailable_type_library_for(ty).is_some()
                    {
                        continue;
                    }
                    as_new_fields.push(CoreClassAsNewField {
                        field,
                        binding: self.as_new_binding_for_type(type_name)?,
                    });
                }
            }
            class.as_new_fields = as_new_fields;
        }
        Ok(())
    }

    /// A declared type name may be a class, a `Type` (UDT), or an `Enum`; the
    /// parser/scanner initially carries all user-defined names as `Object(name)`.
    /// Normalize the value-type cases wherever the binder reads a declared type.
    /// Is `ty` one of the project's own `Type`s?
    fn is_project_udt(&self, ty: &VarTypeRef) -> bool {
        matches!(self.resolve_udt_type(ty.clone()), VarTypeRef::Udt(_))
    }

    fn resolve_udt_type(&self, ty: VarTypeRef) -> VarTypeRef {
        match ty {
            VarTypeRef::Object(name) | VarTypeRef::Udt(name) if self.env.is_udt(&name) => {
                VarTypeRef::Udt(
                    self.env
                        .canonical_udt_name(&name)
                        .unwrap_or(&name)
                        .to_string(),
                )
            }
            VarTypeRef::Object(name) if self.env.is_enum_type(&name) => {
                VarTypeRef::Builtin(calcvba_symbol::signature::BuiltinType::Long)
            }
            VarTypeRef::FixedArray { element, bounds } => VarTypeRef::FixedArray {
                element: Box::new(self.resolve_udt_type(*element)),
                bounds,
            },
            VarTypeRef::Array(element) => {
                VarTypeRef::Array(Box::new(self.resolve_udt_type(*element)))
            }
            other => other,
        }
    }

    /// The runtime array-element layout for a `ReDim`/`Erase` element type. Builtin
    /// elements map to their scalar tag; a **UDT element** becomes a recursive
    /// [`ArrayElementType::Record`] carrying each field's layout (so the VM seeds a
    /// default record per element, recursing into nested scalar-UDT subfields). A
    /// class- or interface-typed object element carries its COM interface IID
    /// ([`ArrayElementType::Interface`]) so the SAFEARRAY carries that IID at `psa - 16`
    /// rather than `IID_IDispatch`. A field that is itself an *array* (of UDT or
    /// otherwise) stays `Variant` — unallocated until its own `ReDim`. The recursion
    /// terminates because VBA forbids by-value self-referential UDTs.
    fn array_element_layout(&self, elem: &VarTypeRef) -> calcvba_bundle::ArrayElementType {
        match self.resolve_udt_type(elem.clone()) {
            VarTypeRef::Udt(udt) => {
                let fields = self
                    .env
                    .udt_field_list(&udt)
                    .map(|fs| {
                        fs.iter()
                            .map(|(_, ty)| self.array_field_layout(ty))
                            .collect()
                    })
                    .unwrap_or_default();
                calcvba_bundle::ArrayElementType::Record(fields)
            }
            VarTypeRef::Object(name) => {
                resolve_object_array_element(self.env, self.manifest, &name)
            }
            other => crate::types::array_element_of_with(self.type_ctx, &other),
        }
    }

    /// The layout of one *record field* for [`Self::array_element_layout`]: a scalar
    /// UDT field is a nested `Record`; an array field (`Words() As OcrWord`) stays
    /// `Variant` (unallocated until `ReDim`); a builtin maps to its scalar tag.
    fn array_field_layout(&self, ty: &VarTypeRef) -> calcvba_bundle::ArrayElementType {
        match self.resolve_udt_type(ty.clone()) {
            VarTypeRef::Udt(_) => self.array_element_layout(ty),
            VarTypeRef::FixedString(len) => {
                calcvba_bundle::ArrayElementType::FixedString(len as usize)
            }
            VarTypeRef::FixedArray { element, bounds } => {
                calcvba_bundle::ArrayElementType::FixedArray {
                    element: Box::new(self.array_field_layout(&element)),
                    bounds,
                }
            }
            // VBA stores these UDT fields as pointers: an interface pointer and a SAFEARRAY*.
            VarTypeRef::Object(name) => {
                resolve_object_array_element(self.env, self.manifest, &name)
            }
            VarTypeRef::Array(element) => calcvba_bundle::ArrayElementType::DynamicArray(Box::new(
                self.array_field_layout(&element),
            )),
            other => crate::types::array_element_of_with(self.type_ctx, &other),
        }
    }

    fn array_element_for_var_type(
        &self,
        ty: &VarTypeRef,
    ) -> Option<calcvba_bundle::ArrayElementType> {
        match ty {
            VarTypeRef::Array(inner) => Some(self.array_element_layout(inner)),
            VarTypeRef::FixedArray { element, .. } => Some(self.array_element_layout(element)),
            _ => None,
        }
    }
}

/// Resolve an object element type name (`Object`, `Collection`, a project class, an
/// imported COM interface, or a referenced project class) to `ArrayElementType::Object`
/// (`IID_IDispatch`) or `ArrayElementType::Interface(iid)`.
pub(crate) fn resolve_object_array_element(
    env: &ResolutionEnvironment,
    manifest: &SymbolProjectManifest,
    name: &str,
) -> calcvba_bundle::ArrayElementType {
    use calcvba_runtime::com::{Guid, IID_IDISPATCH, IID_VBA_COLLECTION};
    if name.eq_ignore_ascii_case("Object") {
        return calcvba_bundle::ArrayElementType::Object;
    }
    let active_class_name = match name.split_once('.') {
        Some((project, class)) if project.eq_ignore_ascii_case(&manifest.project_name) => {
            Some(class)
        }
        Some(_) => None,
        None => Some(name),
    };
    if let Some(candidate) = active_class_name {
        for module in &manifest.modules {
            if let Some(canonical) = ids::class_name_for(manifest, &module.module_name)
                && canonical.eq_ignore_ascii_case(candidate)
            {
                let iid = Guid::deterministic(&manifest.project_name, &format!("I{canonical}"))
                    .to_le_bytes();
                return calcvba_bundle::ArrayElementType::Interface(iid);
            }
        }
    }
    if let Some(iid) = env.object_interface(name).and_then(|meta| meta.iid) {
        let mut bytes = [0u8; 16];
        bytes[..4].copy_from_slice(&iid.data1.to_le_bytes());
        bytes[4..6].copy_from_slice(&iid.data2.to_le_bytes());
        bytes[6..8].copy_from_slice(&iid.data3.to_le_bytes());
        bytes[8..].copy_from_slice(&iid.data4);
        if bytes == IID_IDISPATCH.to_le_bytes() {
            return calcvba_bundle::ArrayElementType::Object;
        }
        return calcvba_bundle::ArrayElementType::Interface(bytes);
    }
    if let Some((unit, class)) = env.resolve_extern_class_identity(name) {
        if unit.eq_ignore_ascii_case("VBA") && class.eq_ignore_ascii_case("Collection") {
            return calcvba_bundle::ArrayElementType::Interface(IID_VBA_COLLECTION.to_le_bytes());
        }
        let iid = Guid::deterministic(&unit, &format!("I{class}")).to_le_bytes();
        return calcvba_bundle::ArrayElementType::Interface(iid);
    }
    calcvba_bundle::ArrayElementType::Object
}

pub(crate) fn array_element_in_env(
    ctx: types::TypeContext,
    env: &ResolutionEnvironment,
    manifest: &SymbolProjectManifest,
    ty: &VarTypeRef,
) -> Option<calcvba_bundle::ArrayElementType> {
    fn of(
        ctx: types::TypeContext,
        env: &ResolutionEnvironment,
        manifest: &SymbolProjectManifest,
        elem: &VarTypeRef,
    ) -> calcvba_bundle::ArrayElementType {
        match elem {
            VarTypeRef::Object(name) if !env.is_udt(name) && !env.is_enum_type(name) => {
                resolve_object_array_element(env, manifest, name)
            }
            VarTypeRef::FixedArray { element, bounds } => {
                calcvba_bundle::ArrayElementType::FixedArray {
                    element: Box::new(of(ctx, env, manifest, element)),
                    bounds: bounds.clone(),
                }
            }
            other => types::array_element_of_with(ctx, other),
        }
    }
    match ty {
        VarTypeRef::Array(inner) => Some(of(ctx, env, manifest, inner)),
        VarTypeRef::FixedArray { element, .. } => Some(of(ctx, env, manifest, element)),
        _ => None,
    }
}

/// Per-procedure mutable lowering state.
struct ProcLower<'a> {
    g: &'a Lower<'a>,
    info: LowerContext,
    locals: Vec<CoreLocal>,
    /// A call's argument bound to learn its type, by kind and range, for the call to take.
    bound_ahead: Option<(calcvba_syntax::SyntaxKind, (u32, u32), Bound)>,
    implicit_local_of: HashMap<String, LocalId>,
    /// Active `With` receivers (for leading-dot member access).
    with_stack: Vec<Bound>,
    /// Source-level loop nesting used to validate `Exit For` / `Exit Do`.
    loop_stack: Vec<LoopContext>,
    next_with_temp: usize,
    /// Label name → its allocated id (allocated on first reference).
    labels: HashMap<String, LabelId>,
    label_order: Vec<String>,
    /// Where each label was first named by a branch (its token's range).
    label_ref_spans: HashMap<LabelId, (u32, u32)>,
    /// Labels actually *defined* (via a `LabelStmt`), as opposed to merely
    /// referenced (`GoTo`/`GoSub`/`On Error GoTo`/`Resume`). Used to reject a
    /// label defined more than once within the procedure — a VBA compile error
    /// ("Duplicate declaration in current scope"). Label scope is per-procedure,
    /// so this set is fresh per [`ProcLower`].
    defined_labels: HashSet<LabelId>,
    /// Numeric-line metadata parallel to `label_order`: `Some(n)` for a label
    /// definition whose source token is an integer line number.
    label_lines: Vec<Option<i32>>,
    /// The module (its index) whose statements this procedure binds, for their lines.
    module: Option<u32>,
    /// Debug compilations: the module (source-map index) whose statements this
    /// procedure binds; each bound statement list then carries `CoreStmt::Source` spans.
    source_module: Option<u32>,
    /// Debug compilations: the span of the statement being bound (`Debug.Assert` marks it).
    statement_span: Option<calcvba_bundle::source::SourceSpan>,
    /// Debug compilations: the end of the `Else` keyword of the single-line `If` whose
    /// then-part is bound next; the VBE's highlight of its last statement runs to it.
    then_part_end: Option<u32>,
    /// Debug compilations: the `:` before the first statement of the block bound next, when
    /// it is outside that block (a one-line procedure's `Sub F(): x = 1`).
    block_lead: Option<u32>,
}

struct LowerContext {
    name: String,
    /// The symbol-model scope used for unqualified name resolution. Procedure
    /// bodies use their procedure scope; module-level declarations use the
    /// declaring module scope so `Private` globals resolve exactly as they do in
    /// VBA.
    proc_scope: ScopeId,
    local_of: HashMap<SymbolId, LocalId>,
    param_count: usize,
    param_array: Option<LocalId>,
    return_local: Option<LocalId>,
    return_type: VarTypeRef,
    class_name: Option<String>,
    me_local: Option<LocalId>,
    compare_mode: StringCompareMode,
    option_base: i32,
    option_explicit: bool,
    default_types: DefaultTypeRules,
}

impl LowerContext {
    fn from_proc(info: &ProcInfo) -> Self {
        Self {
            name: info.name.clone(),
            proc_scope: info.proc_scope,
            local_of: info.local_of.clone(),
            param_count: info.params.len(),
            param_array: info
                .params
                .iter()
                .position(|param| param.variadic)
                .map(LocalId),
            return_local: info.return_local,
            return_type: info.return_type.clone(),
            class_name: info.class_name.clone(),
            me_local: info.me_local,
            compare_mode: info.compare_mode,
            option_base: info.option_base,
            option_explicit: info.option_explicit,
            default_types: info.default_types.clone(),
        }
    }

    fn from_module(
        module_name: &str,
        module_scope: ScopeId,
        compare_mode: StringCompareMode,
        option_base: i32,
    ) -> Self {
        Self {
            name: module_name.to_string(),
            proc_scope: module_scope,
            local_of: HashMap::new(),
            param_count: 0,
            param_array: None,
            return_local: None,
            return_type: VarTypeRef::Variant,
            class_name: None,
            me_local: None,
            compare_mode,
            option_base,
            option_explicit: false,
            default_types: DefaultTypeRules::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoopContext {
    For,
    Do,
    While,
}

/// The result of binding an expression: its value, inferred type, and (when it
/// denotes an l-value) the place it reads from / writes to.
#[derive(Debug, Clone)]
struct Bound {
    value: CoreValue,
    ty: VarTypeRef,
    /// The l-value this expression denotes, when any. Consumed by the
    /// objects/COM phase (default-member application, `With`/member receivers)
    /// and by `udt_receiver_place` to reach a UDT `With`-receiver's record.
    place: Option<CorePlace>,
}

/// The builtin type a VBA type-declaration character denotes (`$`→String, `%`→
/// Integer, …). Used to tell a genuine type-suffixed variable/function reference
/// (which the suffix matches) from a `$`-variant library intrinsic shadowed by an
/// unrelated same-named member. Returns `None` for an unrecognized suffix.
fn type_decl_builtin(suffix: &str) -> Option<BuiltinType> {
    Some(match suffix {
        "%" => BuiltinType::Integer,
        "&" => BuiltinType::Long,
        "^" => BuiltinType::LongLong,
        "!" => BuiltinType::Single,
        "#" => BuiltinType::Double,
        "@" => BuiltinType::Currency,
        "$" => BuiltinType::String,
        _ => return None,
    })
}

impl<'a> ProcLower<'a> {
    // ── Resolution helpers ──────────────────────────────────

    fn resolve(&self, name: &str) -> Option<Binding> {
        // Declarations are scanned without their brackets (`[_opMin]` declares `_opMin`).
        let bare = unbracket_identifier(name);
        let found = self
            .g
            .env
            .resolve(&ResolutionContext::at(self.info.proc_scope), bare);
        let binding = match found {
            Some(global) if matches!(global.route, DispatchRoute::AppObjectMember { .. }) => {
                self.resolve_document_host_member(bare).or(Some(global))
            }
            None => self.resolve_document_host_member(bare),
            found => found,
        };
        if let Some(binding) = &binding {
            self.note_binding(name, binding);
        }
        binding
    }

    /// In an analysis, record that the name written `name` binds to
    /// `binding` (see [`semantic`]).
    pub(crate) fn note_binding(&self, name: &str, binding: &Binding) {
        if let Some(collector) = self.g.collector
            && let Some(target) = semantic::LinkTarget::of_binding(binding, name)
        {
            collector.link(name, target);
        }
    }

    /// The index and type of field `field` (as written) of the UDT `udt`; in
    /// an analysis, linked to the field.
    pub(crate) fn udt_field_of(&self, udt: &str, field: &str) -> Option<(usize, VarTypeRef)> {
        let (index, ty) = self
            .g
            .env
            .udt_field(udt, unbracket_identifier(field))
            .map(|(i, t)| (i, t.clone()))?;
        self.note_link(field, || semantic::LinkTarget::UdtField {
            udt: udt.to_string(),
            field: fold_identifier(unbracket_identifier(field)),
        });
        Some((index, ty))
    }

    /// In an analysis, record that the name written `name` is the member
    /// `member_of.name` of the VBA library (an `Err` or `Debug` member the
    /// binder handles itself).
    pub(crate) fn note_library_member(&self, name: &str, member_of: &str) {
        self.note_link(name, || {
            semantic::LinkTarget::External(format!(
                "VBA.{member_of}.{}",
                unbracket_identifier(name)
            ))
        });
    }

    /// In an analysis, record that the name written `name` binds to `target`.
    pub(crate) fn note_link(&self, name: &str, target: impl FnOnce() -> semantic::LinkTarget) {
        if let Some(collector) = self.g.collector {
            collector.link(name, target());
        }
    }

    /// In a document module (`ThisWorkbook`, a sheet) a bare name that the project does not declare
    /// is a member of the document's own host object, as if written `Me.<name>`, before it is one of
    /// the library's global members: `Range("A1")` in a sheet's code is on that sheet, whichever is
    /// active.
    fn resolve_document_host_member(&self, name: &str) -> Option<Binding> {
        self.me_value()?;
        let class = self.info.class_name.as_deref()?;
        let host = self
            .g
            .document_host_type(&VarTypeRef::Object(class.to_string()))?;
        self.resolve_member(&VarTypeRef::Object(host.to_string()), name, None)?;
        Some(Binding::new(
            None,
            DispatchRoute::AppObjectMember {
                type_name: host.to_string(),
                class: HOST_DOCUMENT_CLASS.to_string(),
            },
        ))
    }

    /// Resolve a bare identifier that may carry a type-declaration suffix (`Left$`,
    /// `count%`). VBA treats the `$`/`%`/… variant of a library intrinsic (`Left$`,
    /// `Str$`, …) as an identifier *distinct* from the bare name: a type-declaration
    /// character denotes a variable/function/property only when that referent's type
    /// matches the character, so a `Left As Single` property can never be `Left$`. So
    /// when a
    /// suffix is present and the bare-name resolution would otherwise bind to a
    /// referent whose type is incompatible with the suffix — e.g. a control's
    /// `Left As Single` property (including the implicit-`Me` `Left` inside the very
    /// class that owns it) shadowing the `Left$` string intrinsic — fall through to
    /// the same-suffixed library intrinsic. The scope chain holds no symbol folded
    /// *with* a suffix, so re-resolving the suffixed name reaches the VBA library
    /// provider's `$`-variant entry (`name_to_intrinsic("Left$")`); if there is no
    /// such intrinsic it is an ordinary suffixed variable read and the bare
    /// resolution stands.
    fn resolve_suffixed(&self, node: SyntaxNode<'_>, name: &str) -> Option<Binding> {
        let bare = self.resolve(name);
        let Some(suffix) = node.type_suffix_token() else {
            return bare;
        };
        let Some(suffix_ty) = type_decl_builtin(suffix.text) else {
            return bare;
        };
        if let Some(binding) = &bare
            && self.suffix_matches_referent(binding, suffix_ty)
        {
            return bare;
        }
        match self.resolve(&format!("{name}{}", suffix.text)) {
            Some(suffixed) => {
                self.note_binding(name, &suffixed);
                Some(suffixed)
            }
            None => bare,
        }
    }

    /// Does `binding`'s referent legitimately carry a type-declaration suffix
    /// denoting `suffix_ty`? A same-typed variable/const read, or a function /
    /// property whose value type matches, can; anything else (a mismatched
    /// property/method, or a library intrinsic) cannot — the suffix then denotes the
    /// library intrinsic instead.
    fn suffix_matches_referent(&self, binding: &Binding, suffix_ty: BuiltinType) -> bool {
        let want = VarTypeRef::Builtin(suffix_ty);
        match &binding.route {
            DispatchRoute::Value => binding
                .symbol
                .is_some_and(|sym| self.symbol_type(sym) == want),
            DispatchRoute::ProjectMember { kind } => {
                self.member_return_type(binding.symbol, *kind) == want
            }
            _ => false,
        }
    }

    fn binding_is_module(&self, binding: &Binding) -> bool {
        binding
            .symbol
            .and_then(|sym| self.g.env.symbols.symbol(sym))
            .is_some_and(|symbol| symbol.kind == SymbolKind::Module)
    }

    fn module_as_value_error(&self, name: &str) -> BindError {
        BindError::ExpectedVariableOrProcedureNotModule {
            name: name.to_string(),
        }
    }

    /// Member resolution against a typed receiver (`recv.name`).
    fn resolve_member(
        &self,
        recv: &VarTypeRef,
        name: &str,
        want: Option<calcvba_bundle::ProjectMemberKind>,
    ) -> Option<Binding> {
        // `c.[Foo]` is the member `Foo` (the brackets only escape the name).
        let binding = self.g.env.resolve_member_from_scope(
            self.info.proc_scope,
            recv,
            unbracket_identifier(name),
            want,
        );
        if let Some(binding) = &binding {
            self.note_binding(name, binding);
        }
        binding
    }

    fn resolve_default_member(&self, recv: &VarTypeRef) -> Option<Binding> {
        self.g
            .env
            .resolve_default_member_from_scope(self.info.proc_scope, recv)
    }

    fn resolve_default_member_kind(
        &self,
        recv: &VarTypeRef,
        want: Option<calcvba_bundle::ProjectMemberKind>,
    ) -> Option<Binding> {
        self.g
            .env
            .resolve_default_member_kind_from_scope(self.info.proc_scope, recv, want)
    }

    /// The value of `Me` inside a class member — a `Load` of the implicit `Me`
    /// slot (synthetic parameter 0). `None` outside a class member.
    pub(crate) fn me_value(&self) -> Option<CoreValue> {
        self.info
            .me_local
            .map(|l| CoreValue::Load(CorePlace::Local(l)))
    }

    /// The declared type of a resolved symbol (Variant if it has no declared type).
    fn symbol_type(&self, sym: SymbolId) -> VarTypeRef {
        let ty = match self.g.env.symbols.symbol(sym).map(|s| &s.imp) {
            Some(SymbolImpl::DeclaredType(t)) => t.clone(),
            _ => VarTypeRef::Variant,
        };
        self.g.resolve_udt_type(ty)
    }

    /// The place + type for a resolved variable symbol: a local/param slot, a
    /// global slot, or — inside a class member — a per-instance field / WithEvents
    /// binding reached through `Me`.
    fn place_for_symbol(&self, sym: SymbolId) -> Option<(CorePlace, VarTypeRef)> {
        if let Some(&lid) = self.info.local_of.get(&sym) {
            return Some((CorePlace::Local(lid), self.symbol_type(sym)));
        }
        if let Some(&gid) = self.g.ids.global_of.get(&sym) {
            return Some((CorePlace::Global(gid), self.symbol_type(sym)));
        }
        if let Some(&field) = self.g.ids.field_token_of.get(&sym) {
            let me = self.me_value()?;
            return Some((
                CorePlace::Field {
                    object: Box::new(me),
                    field,
                },
                self.symbol_type(sym),
            ));
        }
        if let Some(&binding) = self.g.ids.withevents_binding_of.get(&sym) {
            let me = self.me_value()?;
            return Some((
                CorePlace::WithEvents {
                    owner: Box::new(me),
                    binding,
                },
                self.symbol_type(sym),
            ));
        }
        self.referenced_module_variable(sym)
    }

    /// A referenced project's `Public` standard-module variable (its export surface binds
    /// the name to the variable's symbol): the variable itself, in the owning project's
    /// globals, reached through a `ModuleVar` import. A variable of a user-defined type
    /// stays unbound: its record layout belongs to the other project.
    fn referenced_module_variable(&self, sym: SymbolId) -> Option<(CorePlace, VarTypeRef)> {
        use calcvba_symbol::model::ScopeKind;
        let symbols = &self.g.env.symbols;
        let symbol = symbols.symbol(sym)?;
        if symbol.kind != SymbolKind::Field {
            return None;
        }
        let module_scope = symbols.scope(symbol.scope).ok()?;
        let project_scope = symbols.scope(module_scope.parent?).ok()?;
        if module_scope.kind != ScopeKind::Module
            || project_scope.kind != ScopeKind::ReferencedProject
        {
            return None;
        }
        let name_of = |id| symbols.name(id).map(|name| name.first_spelling.clone());
        let unit = name_of(project_scope.name?)?;
        let module = name_of(module_scope.name?)?;
        let member = name_of(symbol.name)?;
        let ty = self.symbol_type(sym);
        if holds_record(&ty) {
            return None;
        }
        let import = self.g.intern_import(BundleImport {
            unit,
            token: ExportToken::ModuleVar { module, member },
        });
        Some((
            CorePlace::GlobalExtern {
                import,
                ty: ty.clone(),
            },
            ty,
        ))
    }

    /// VBA without `Option Explicit` creates a procedure-local variable when an
    /// ordinary unresolved variable name is used, typed by the module's Def*
    /// directives or Variant by default. `Option Explicit` turns the same use
    /// into the compile diagnostic "Variable not defined".
    /// True when `name` was already declared implicitly in this procedure (no `Option Explicit`).
    fn is_implicit_local(&self, name: &str) -> bool {
        !self.info.option_explicit
            && self
                .implicit_local_of
                .contains_key(&fold_identifier(unbracket_identifier(name)))
    }

    fn implicit_local(&mut self, name: &str) -> Result<(CorePlace, VarTypeRef), BindError> {
        let display = unbracket_identifier(name).to_string();
        if self.has_ambiguous_unqualified_name(&display) {
            return Err(BindError::AmbiguousName { name: display });
        }
        if self.info.option_explicit {
            return Err(BindError::VariableNotDefined {
                name: name.to_string(),
            });
        }
        let folded = fold_identifier(&display);
        self.note_link(name, || semantic::LinkTarget::Implicit {
            scope: self.info.proc_scope,
            name: folded.clone(),
        });
        if let Some(&local) = self.implicit_local_of.get(&folded) {
            let offset = local.0.checked_sub(self.info.param_count).ok_or_else(|| {
                BindError::Malformed(format!(
                    "implicit local `{display}` points outside procedure locals"
                ))
            })?;
            let ty = self
                .locals
                .get(offset)
                .ok_or_else(|| {
                    BindError::Malformed(format!("implicit local `{display}` has no local slot"))
                })?
                .ty
                .clone();
            Ok((CorePlace::Local(local), ty))
        } else {
            let ty = self
                .info
                .default_types
                .type_for(&display)
                .unwrap_or(VarTypeRef::Variant);
            let local = LocalId(self.info.param_count + self.locals.len());
            self.locals.push(CoreLocal {
                name: display,
                ty: ty.clone(),
                array_element: None,
            });
            self.implicit_local_of.insert(folded, local);
            Ok((CorePlace::Local(local), ty))
        }
    }

    /// `Some(return_local)` if `name` is the enclosing function's name (the
    /// function-result pseudo-variable).
    fn return_target(&self, name: &str) -> Option<LocalId> {
        if self.info.return_local.is_some()
            && fold_identifier(name) == fold_identifier(&self.info.name)
        {
            self.note_link(name, || {
                semantic::LinkTarget::Procedure(self.info.proc_scope)
            });
            self.info.return_local
        } else {
            None
        }
    }

    /// The id of the label a `GoTo`/`GoSub`/`On Error GoTo`/`Resume`/computed
    /// branch names, remembering where it was first named.
    fn label_ref(&mut self, token: calcvba_syntax::SyntaxToken<'_>) -> LabelId {
        let id = self.label_id(token.text);
        self.label_ref_spans
            .entry(id)
            .or_insert_with(|| token.range());
        self.note_link(token.text, || semantic::LinkTarget::Label {
            scope: self.info.proc_scope,
            name: fold_identifier(token.text),
        });
        id
    }

    /// Allocate (or reuse) the id for a label name.
    fn label_id(&mut self, name: &str) -> LabelId {
        let key = fold_identifier(name);
        if let Some(id) = self.labels.get(&key) {
            return *id;
        }
        let id = LabelId(self.label_order.len());
        self.labels.insert(key.clone(), id);
        self.label_order.push(key);
        self.label_lines.push(None);
        id
    }

    /// An analysis's [`Self::validate_label_refs`]: every label named but not
    /// defined, each marked where it was first named.
    fn collect_undefined_labels(&self) {
        let Some(collector) = self.g.collector else {
            return;
        };
        let module = self.g.sites.current_module();
        for (idx, name) in self.label_order.iter().enumerate() {
            let id = LabelId(idx);
            if self.defined_labels.contains(&id) {
                continue;
            }
            let site =
                module
                    .clone()
                    .zip(self.label_ref_spans.get(&id))
                    .map(|(module, &(start, end))| BindErrorSite {
                        module,
                        span: calcvba_diagnostics::SourceSpan::new(start, end),
                    });
            collector.push(LocatedBindError {
                error: BindError::LabelNotDefined { name: name.clone() },
                site,
            });
        }
    }

    /// The first label named but not defined is an error, marked where it was
    /// first named.
    fn validate_label_refs(&self) -> Result<(), BindError> {
        for (idx, name) in self.label_order.iter().enumerate() {
            let id = LabelId(idx);
            if !self.defined_labels.contains(&id) {
                let error = BindError::LabelNotDefined { name: name.clone() };
                if let Some(&(start, end)) = self.label_ref_spans.get(&id) {
                    self.g.sites.note_span(start, end, &error);
                }
                return Err(error);
            }
        }
        Ok(())
    }

    fn unresolved(&self, name: &str, context: &str) -> BindError {
        if is_unqualified_name_context(context) && self.has_ambiguous_unqualified_name(name) {
            return BindError::AmbiguousName {
                name: unbracket_identifier(name).to_string(),
            };
        }
        if context == "call statement" {
            return BindError::SubOrFunctionNotDefined {
                name: name.to_string(),
            };
        }
        if matches!(
            context,
            "member" | "member call" | "member assignment target" | "member array" | "ReDim member"
        ) {
            return BindError::MethodOrDataMemberNotFound {
                name: unbracket_identifier(name).to_string(),
            };
        }
        BindError::Unresolved {
            name: name.to_string(),
            context: context.to_string(),
        }
    }

    fn has_ambiguous_unqualified_name(&self, name: &str) -> bool {
        let name = unbracket_identifier(name);
        self.g
            .env
            .has_ambiguous_source_enum_member(self.info.proc_scope, name)
            || self.g.env.has_ambiguous_unqualified_name(name)
    }
}

/// The `class` an [`DispatchRoute::AppObjectMember`] carries when the receiver is the enclosing
/// document module's own host object rather than the application's instance.
pub(crate) const HOST_DOCUMENT_CLASS: &str = "__host_document";

fn is_unqualified_name_context(context: &str) -> bool {
    matches!(
        context,
        "expression" | "call statement" | "assignment target" | "place" | "AddressOf operand"
    )
}

/// The text of a foreign name `[text]`, or `None` for an ordinary identifier.
pub(crate) fn foreign_name_text(name: &str) -> Option<&str> {
    name.strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
}

pub(crate) fn unbracket_identifier(name: &str) -> &str {
    name.strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(name)
}
