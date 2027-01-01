use crate::{BuildError, artifact_stem, build_artifacts, load_single_project, write_bytes};
use calcvba_bundle::{ExportTarget, ExportToken, ProjectMemberKind};
use calcvba_project::OutputType;
use cranelift_codegen::ir::{AbiParam, types};
use cranelift_module::Module;
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone)]
pub struct NativeLibraryBuildOptions {
    pub project_path: PathBuf,
    pub out_dir: PathBuf,
    /// Override a shipped template; ABI and image checks still apply.
    pub template_path: Option<PathBuf>,
}
#[derive(Debug, Clone)]
pub struct NativeLibraryBuildOutput {
    pub dll_path: PathBuf,
    pub map_path: PathBuf,
}
/// A standalone native build has the same template override and path options.
pub type NativeExecutableBuildOptions = NativeLibraryBuildOptions;
#[derive(Debug, Clone)]
pub struct NativeExecutableBuildOutput {
    pub exe_path: PathBuf,
    pub map_path: PathBuf,
}
struct NativeBuildOutput {
    image_path: PathBuf,
    map_path: PathBuf,
}

fn native_error(message: impl ToString) -> BuildError {
    BuildError::NativeExport(message.to_string())
}

const LINUX_ELF: bool = cfg!(all(
    target_os = "linux",
    target_arch = "x86_64",
    target_env = "gnu"
));

fn native_module() -> Result<calcvba_aot::PeModule, BuildError> {
    if LINUX_ELF {
        calcvba_aot::PeModule::new_elf()
    } else {
        calcvba_aot::PeModule::new()
    }
    .map_err(native_error)
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
fn linux_template(executable: bool) -> &'static [u8] {
    if executable {
        include_bytes!("../../../assets/native/calcvba-linux-x64")
    } else {
        include_bytes!("../../../assets/native/calcvba-linux-x64.so")
    }
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")))]
fn linux_template(_: bool) -> &'static [u8] {
    unreachable!("Linux templates are bundled for Linux x86-64 GNU")
}

enum NativeTemplate<'a> {
    Pe(calcvba_pe::Template<'a>),
    Elf(Box<calcvba_pe::elf::Template<'a>>),
}

impl<'a> NativeTemplate<'a> {
    fn parse(bytes: &'a [u8], executable: bool) -> Result<Self, BuildError> {
        if LINUX_ELF {
            let template = calcvba_pe::elf::Template::parse(bytes).map_err(native_error)?;
            if template.is_library() == executable {
                return Err(native_error(if executable {
                    "Exe requires a PIE native template"
                } else {
                    "NativeLibrary requires an ELF shared-object template"
                }));
            }
            Ok(Self::Elf(Box::new(template)))
        } else {
            let template =
                calcvba_pe::Template::parse(bytes, calcvba_pe::HELPER_ABI).map_err(native_error)?;
            if template.is_dll() == executable {
                return Err(native_error(if executable {
                    "Exe requires an EXE native template"
                } else {
                    "NativeLibrary requires a DLL native template"
                }));
            }
            Ok(Self::Pe(template))
        }
    }
}

impl NativeTemplate<'_> {
    /// What the template says it does beyond its helper contract (`TEMPLATE_FEATURE_*`).
    fn features(&self) -> u32 {
        match self {
            Self::Pe(template) => template.manifest.features,
            Self::Elf(template) => template.manifest.features,
        }
    }

    /// Whether the template carries version `version` of the helper `name`.
    fn has_helper(&self, name: &str, version: u16) -> bool {
        match self {
            Self::Pe(template) => template.manifest.resolve(name, version).is_ok(),
            Self::Elf(template) => template.manifest.resolve(name, version).is_ok(),
        }
    }
}

/// Where the first `End` statement of `modules` is, as `module:line:1`.
fn end_statement_location(modules: &[calcvba_project::ModuleUnit]) -> String {
    for module in modules {
        for (index, line) in module.source.lines().enumerate() {
            let code = line.split('\'').next().unwrap_or_default();
            if code
                .split(':')
                .any(|statement| statement.trim().eq_ignore_ascii_case("End"))
            {
                return format!("{}:{}:1", module.module_name, index + 1);
            }
        }
    }
    modules.first().map_or_else(
        || "project:1:1".into(),
        |module| format!("{}:1:1", module.module_name),
    )
}

struct NativeBodyImports {
    library_helpers:
        std::collections::HashMap<calcvba_bundle::NativeImplId, cranelift_module::FuncId>,
    long_from_f64: cranelift_module::FuncId,
    value_helpers: std::collections::HashMap<&'static str, cranelift_module::FuncId>,
    foreign_states:
        std::collections::HashMap<calcvba_jit::native::NativeCallSite, cranelift_module::DataId>,
}

fn native_body_imports(
    module: &mut calcvba_aot::PeModule,
    program: &calcvba_ir::CalcProgram,
) -> Result<NativeBodyImports, BuildError> {
    let ptr = module.target_config().pointer_type();
    let mut math_signature = module.make_signature();
    math_signature.params = vec![
        AbiParam::new(ptr),
        AbiParam::new(types::F64),
        AbiParam::new(ptr),
    ];
    math_signature.returns.push(AbiParam::new(types::I32));
    let long_from_f64 = module
        .declare_helper("cvb_long_from_f64", 1, &math_signature)
        .map_err(native_error)?;
    let mut library_helpers = std::collections::HashMap::new();
    for (native, name) in [
        (calcvba_bundle::NativeImplId::Abs, "cvb_abs_f64"),
        (calcvba_bundle::NativeImplId::Sqr, "cvb_sqr_f64"),
    ] {
        library_helpers.insert(
            native,
            module
                .declare_helper(name, 1, &math_signature)
                .map_err(native_error)?,
        );
    }
    let mut value_helpers = std::collections::HashMap::new();
    for (name, params) in calcvba_jit::native::value_helper_signatures() {
        let mut signature = module.make_signature();
        signature.params = params.iter().copied().map(AbiParam::new).collect();
        signature.returns.push(AbiParam::new(types::I32));
        value_helpers.insert(
            *name,
            module
                .declare_helper(
                    name,
                    calcvba_jit::native::value_helper_version(name),
                    &signature,
                )
                .map_err(native_error)?,
        );
    }
    if LINUX_ELF {
        let name = "cvb_string_import_ansi";
        let mut signature = module.make_signature();
        signature.params = vec![
            AbiParam::new(ptr),
            AbiParam::new(types::I32),
            AbiParam::new(ptr),
        ];
        signature.returns.push(AbiParam::new(types::I32));
        value_helpers.insert(
            name,
            module
                .declare_helper(name, 1, &signature)
                .map_err(native_error)?,
        );
    }
    let mut foreign_states = std::collections::HashMap::new();
    for (procedure, function) in program.funcs.iter().enumerate() {
        for block in &function.blocks {
            for (index, instruction) in block.instrs.iter().enumerate() {
                if !matches!(
                    instruction,
                    calcvba_ir::CalcInst::CallNative {
                        callee: calcvba_ir::CalcNativeCallee::Declare { .. },
                        ..
                    }
                ) {
                    continue;
                }
                let id = module
                    .declare_anonymous_data(true, false)
                    .map_err(native_error)?;
                let mut data = cranelift_module::DataDescription::new();
                data.define(vec![0; 16].into_boxed_slice());
                data.set_align(8);
                module.define_data(id, &data).map_err(native_error)?;
                foreign_states.insert((procedure, block.id.0, index), id);
            }
        }
    }
    Ok(NativeBodyImports {
        library_helpers,
        long_from_f64,
        value_helpers,
        foreign_states,
    })
}

/// The line of `source`, from 1, that declares the procedure `name`. Comments and texts declare nothing.
fn declaration_line(source: &str, name: &str) -> Option<usize> {
    use calcvba_syntax::SyntaxKind;
    let (mut line, mut start) = (1, 1);
    let mut words: Vec<&str> = Vec::new();
    for (kind, text) in calcvba_syntax::lexer::tokenize(source) {
        match kind {
            SyntaxKind::Whitespace | SyntaxKind::Comment | SyntaxKind::LineContinuation => {}
            SyntaxKind::Newline => words.clear(),
            _ => {
                let is = |back: usize, wanted: &[&str]| {
                    let word = words.len().checked_sub(back).map(|at| words[at]);
                    word.is_some_and(|word| wanted.iter().any(|w| word.eq_ignore_ascii_case(w)))
                };
                if text.eq_ignore_ascii_case(name)
                    && (is(1, &["Sub", "Function"])
                        || is(1, &["Get", "Let", "Set"]) && is(2, &["Property"]))
                {
                    return Some(start);
                }
                if words.is_empty() {
                    start = line;
                }
                words.push(text);
            }
        }
        line += text.matches('\n').count();
    }
    None
}

/// What to add to `message` when the refused procedure uses the objects of the application
/// around it, as `Range` and `ActiveSheet` do without an object before them, and what is
/// refused is a call to a COM object. The native compiler names only the call's signature.
fn needs_host(
    program: &calcvba_ir::CalcProgram,
    refused: &calcvba_jit::ProcedureName,
    message: &str,
) -> Option<String> {
    use calcvba_ir::{CalcCallArg, CalcConst, CalcInst, CalcNativeCallee, CalcOperand};
    if !message.contains("typed COM") && !message.contains("typed host") {
        return None;
    }
    let class = program
        .funcs
        .iter()
        .filter(|function| function.name == refused.name && function.lines.module == refused.module)
        .flat_map(|function| &function.blocks)
        .flat_map(|block| &block.instrs)
        .find_map(|instruction| match instruction {
            CalcInst::CallNative {
                callee: CalcNativeCallee::Builtin(calcvba_bundle::NativeImplId::AppObject),
                args,
                ..
            } => match args.first() {
                Some(CalcCallArg::Operand(CalcOperand::Const(CalcConst::Str(class)))) => {
                    Some(class.to_ascii_uppercase())
                }
                _ => None,
            },
            _ => None,
        })?;
    // The class is the CLSID of the library's `Global`.
    let host = match class.as_str() {
        "{00020812-0000-0000-C000-000000000046}" => "Excel",
        "{000209B9-0000-0000-C000-000000000046}" => "Word",
        _ => {
            return Some(
                "This code uses the own objects of the application it was written for, which are \
                 there only when it runs in that application"
                    .to_owned(),
            );
        }
    };
    Some(format!(
        "This code uses {host}'s own objects, which are there only when it runs in {host}: a \
         built program starts {host} with CreateObject(\"{host}.Application\") and works on the \
         object that returns"
    ))
}

/// Compile procedure bodies without publishing a DLL. The conformance census
/// uses exactly the same compiler and runtime imports as NativeLibrary builds.
pub fn check_native_program(
    program: &calcvba_ir::CalcProgram,
    roots: &[calcvba_ir::FuncId],
) -> Result<(), BuildError> {
    let mut program = program.clone();
    let copies = calcvba_ir::specialize_byref_variants(&mut program);
    let program = &program;
    let mut module = native_module()?;
    let imports = native_body_imports(&mut module, program)?;
    calcvba_jit::native::compile_native_scalars(
        &mut module,
        program,
        &copies,
        roots,
        &imports.library_helpers,
        imports.long_from_f64,
        &imports.value_helpers,
        &imports.foreign_states,
    )
    .map_err(native_error)?;
    if LINUX_ELF {
        let template =
            calcvba_pe::elf::Template::parse(linux_template(false)).map_err(native_error)?;
        module.finish_elf(&template, &[]).map_err(native_error)?;
    }
    Ok(())
}

/// As [`check_native_program`] for a project closure: links the programs the way
/// the native build does, then checks every function of the linked program.
pub fn check_native_image(programs: &[calcvba_ir::CalcProgram]) -> Result<(), BuildError> {
    let linked = crate::native_link::link(programs).map_err(native_error)?;
    let roots: Vec<_> = (0..linked.funcs.len()).map(calcvba_ir::FuncId).collect();
    check_native_program(&linked, &roots)
}

/// Compile and patch entirely in this process. There is deliberately no cargo,
/// linker invocation, runtime compiler or interpreter in the resulting DLL.
pub fn build_native_library(
    options: &NativeLibraryBuildOptions,
) -> Result<NativeLibraryBuildOutput, BuildError> {
    let output = build_native_artifact(options, OutputType::NativeLibrary)?;
    Ok(NativeLibraryBuildOutput {
        dll_path: output.image_path,
        map_path: output.map_path,
    })
}

/// Compile Sub Main and its reachable closure into the shipped executable
/// template. No compiler, linker or interpreter runs inside the resulting EXE.
pub fn build_native_executable(
    options: &NativeExecutableBuildOptions,
) -> Result<NativeExecutableBuildOutput, BuildError> {
    let output = build_native_artifact(options, OutputType::Exe)?;
    Ok(NativeExecutableBuildOutput {
        exe_path: output.image_path,
        map_path: output.map_path,
    })
}

/// Build an out-of-process Automation server containing compiled VBA entries.
pub fn build_native_com_executable(
    options: &NativeExecutableBuildOptions,
) -> Result<NativeExecutableBuildOutput, BuildError> {
    let output = build_native_artifact(options, OutputType::ComExe)?;
    Ok(NativeExecutableBuildOutput {
        exe_path: output.image_path,
        map_path: output.map_path,
    })
}

/// Build an in-process COM server containing compiled VBA entries: a DLL on Windows, a
/// shared object on GNU/Linux. It exports `DllGetClassObject` and `DllCanUnloadNow`; its
/// class factories, dual interfaces and `IDispatch` need no registry and no type library.
pub fn build_native_com_library(
    options: &NativeLibraryBuildOptions,
) -> Result<NativeLibraryBuildOutput, BuildError> {
    let output = build_native_artifact(options, OutputType::ComLibrary)?;
    Ok(NativeLibraryBuildOutput {
        dll_path: output.image_path,
        map_path: output.map_path,
    })
}

fn build_native_artifact(
    options: &NativeLibraryBuildOptions,
    required: OutputType,
) -> Result<NativeBuildOutput, BuildError> {
    let mut loaded = load_single_project(&options.project_path)?;
    let com_library = required == OutputType::ComLibrary;
    let executable = required != OutputType::NativeLibrary && !com_library;
    let com_executable = required == OutputType::ComExe;
    if LINUX_ELF && com_executable {
        return Err(native_error("ComExe requires Windows"));
    }
    if loaded.output_type != required {
        return Err(native_error(format!(
            "{required:?} requires OutputType={required:?}"
        )));
    }
    if required == OutputType::NativeLibrary && loaded.native_exports.is_empty() {
        return Err(native_error(
            "NativeLibrary requires at least one NativeExport",
        ));
    }
    let mut closure = calcvba_project::load_project_closure(&options.project_path)?;
    let com = if com_executable || com_library {
        Some(crate::native_com::prepare(
            &mut loaded,
            closure.last_mut().expect("root project"),
            if com_library { "ComLibrary" } else { "ComExe" },
        )?)
    } else {
        None
    };
    // Native images call the platform's Scripting runtime, as Excel does.
    // The native lane has no `VT_BYREF` cells yet (step 10): elements and fields passed
    // ByRef keep copy-in and copy-out there.
    let image = build_artifacts(
        &closure,
        calcvba_symbol::DictionarySource::platform_default(),
        &calcvba_ir::elaborate::ElaborateOptions {
            byref_references: false,
        },
    )?;
    let mut linked = crate::native_link::link(&image.programs).map_err(native_error)?;
    let copies = calcvba_ir::specialize_byref_variants(&mut linked);
    let program = &linked;
    let mut roots = Vec::new();
    if required == OutputType::Exe {
        if !loaded.native_exports.is_empty() {
            return Err(native_error(
                "Exe selects Sub Main; NativeExport declarations require NativeLibrary",
            ));
        }
        let entry = program
            .entry
            .ok_or_else(|| native_error("Exe requires Sub Main"))?;
        let function = &program.funcs[entry.0];
        if function.param_count != 0
            || function.return_local.is_some()
            || function.kind != calcvba_bundle::ProcedureKind::Sub
        {
            return Err(native_error("Exe entry must be a parameterless Sub"));
        }
        let (module_name, procedure_name) = loaded
            .entry_point
            .as_deref()
            .and_then(|name| name.rsplit_once('.'))
            .map(|(module, procedure)| (module.to_owned(), procedure.to_owned()))
            .unwrap_or_else(|| ("Main".into(), "Main".into()));
        loaded
            .native_exports
            .push(calcvba_project::NativeExportDescriptor {
                exported_name: "CalcVbaExeMain".into(),
                module_name,
                procedure_name,
                calling_convention: calcvba_project::CallingConvention::Stdcall,
                ordinal: None,
                string_encoding: calcvba_project::StringEncoding::Bstr,
                error_policy: calcvba_project::ErrorPolicy::HResult,
                kind: None,
                param_types: None,
                return_type: None,
            });
        roots.push(entry);
    }
    if required != OutputType::Exe {
        for selected in &loaded.native_exports {
            if LINUX_ELF
                && selected
                    .exported_name
                    .eq_ignore_ascii_case(calcvba_pe::elf::FREE_BSTR)
            {
                return Err(native_error("CalcVbaFreeBstr is a reserved runtime export"));
            }
            if [
                "CalcVbaGetLastError",
                "CalcVbaGetLastErrorHelp",
                "CalcVbaShutdown",
            ]
            .iter()
            .any(|name| selected.exported_name.eq_ignore_ascii_case(name))
            {
                return Err(native_error(
                    "CalcVbaGetLastError, CalcVbaGetLastErrorHelp and CalcVbaShutdown are reserved runtime exports",
                ));
            }
            let module = loaded
                .manifest
                .modules
                .iter()
                .find(|m| m.module_name.eq_ignore_ascii_case(&selected.module_name))
                .ok_or_else(|| {
                    native_error(format!(
                        "export {}: absent module {}",
                        selected.exported_name, selected.module_name
                    ))
                })?;
            if module.module_kind != calcvba_project::manifest::ModuleKind::Procedural {
                return Err(native_error(format!(
                    "export {} must select a Public procedure in a standard module",
                    selected.exported_name
                )));
            }
            let token = ExportToken::ModuleFunc {
                module: selected.module_name.clone(),
                member: selected.procedure_name.clone(),
                kind: ProjectMemberKind::Method,
            };
            let target = program
                .exports
                .iter()
                .find(|e| e.token.matches(&token))
                .and_then(|e| {
                    if let ExportTarget::Proc(id) = e.target {
                        Some(calcvba_ir::FuncId(id))
                    } else {
                        None
                    }
                })
                .ok_or_else(|| {
                    native_error(format!(
                        "export {}: no Public procedure {}.{}",
                        selected.exported_name, selected.module_name, selected.procedure_name
                    ))
                })?;
            let func = &program.funcs[target.0];
            if let Some(parameter) = func.locals[..func.param_count]
                .iter()
                .filter_map(|local| local.param.as_ref())
                .find(|parameter| parameter.variadic || parameter.optional)
            {
                let kind = if parameter.variadic {
                    "ParamArray signature"
                } else {
                    "optional signature"
                };
                let line = declaration_line(&module.source, &selected.procedure_name).unwrap_or(1);
                return Err(native_error(format!(
                    "{}:{line}:1: native export procedure {}: {kind} requires a fixed foreign ABI",
                    module.module_name, func.name
                )));
            }
            roots.push(target);
        }
    }
    let template_bytes = if let Some(path) = &options.template_path {
        fs::read(path).map_err(|source| BuildError::Io {
            path: path.display().to_string(),
            source,
        })?
    } else if LINUX_ELF {
        linux_template(executable).to_vec()
    } else if com_executable {
        include_bytes!("../../../assets/native/calcvba-native-com-x64.exe").to_vec()
    } else if executable {
        include_bytes!("../../../assets/native/calcvba-native-x64.exe").to_vec()
    } else {
        include_bytes!("../../../assets/native/calcvba-native-x64.dll").to_vec()
    };
    let template = NativeTemplate::parse(&template_bytes, executable)?;
    if com_library
        && !(template.has_helper("cvb_com_class_object", 3)
            && template.has_helper("cvb_com_can_unload", 1))
    {
        return Err(native_error(
            "ComLibrary needs a native template with the in-process COM server; this template \
             predates it (build the templates again with scripts/build-native-template.ps1)",
        ));
    }
    let mut module = native_module()?;
    let mut enter_signature = module.make_signature();
    enter_signature.returns.push(AbiParam::new(types::I32));
    let enter = module
        .declare_helper("cvb_enter_scalar", 2, &enter_signature)
        .map_err(native_error)?;
    let ptr = module.target_config().pointer_type();
    let NativeBodyImports {
        library_helpers,
        long_from_f64,
        value_helpers,
        foreign_states,
    } = native_body_imports(&mut module, program)?;
    let plans = calcvba_jit::native::compile_native_scalars(
        &mut module,
        program,
        &copies,
        &roots,
        &library_helpers,
        long_from_f64,
        &value_helpers,
        &foreign_states,
    )
    .map_err(|error| {
        let mut message = error.to_string();
        if let calcvba_jit::JitError::UnsupportedIn { procedure, .. } = &error {
            if let Some(why) = needs_host(program, procedure, &message) {
                message = format!("{message}. {why}");
            }
            let calcvba_jit::ProcedureName { module, name } = &**procedure;
            // Linked with the projects it references, a procedure is `Project::Name`.
            let (project, name) = name
                .split_once("::")
                .unwrap_or((loaded.manifest.project_name.as_str(), name.as_str()));
            let line_of = |unit: &str, source: &str| {
                // The loader's own module that starts the program has a `Sub Main` too.
                (!unit.starts_with("__OxVba")
                    && (module.is_empty() || unit.eq_ignore_ascii_case(module)))
                .then(|| declaration_line(source, name))?
            };
            let place = if project.eq_ignore_ascii_case(&loaded.manifest.project_name) {
                loaded.manifest.modules.iter().find_map(|unit| {
                    let line = line_of(&unit.module_name, &unit.source)?;
                    Some(format!("{}:{line}", unit.module_name))
                })
            } else {
                closure
                    .iter()
                    .filter(|unit| unit.project_name.eq_ignore_ascii_case(project))
                    .flat_map(|unit| &unit.modules)
                    .find_map(|unit| {
                        let line = line_of(&unit.module_name, &unit.source)?;
                        Some(format!("{project}.{}:{line}", unit.module_name))
                    })
            };
            if let Some(place) = place {
                return native_error(format!("{place}:1: {message}"));
            }
        }
        let origin = loaded
            .manifest
            .modules
            .iter()
            .map(|source| source.module_name.as_str())
            .find(|name| !name.starts_with("__OxVba"))
            .unwrap_or("project");
        native_error(format!("{origin}:1:1: {message}"))
    })?;
    let state = module
        .declare_anonymous_data(true, false)
        .map_err(native_error)?;
    let mut bytes = vec![0; calcvba_jit::native::native_state_size(program)];
    bytes[..8].copy_from_slice(&u64::MAX.to_le_bytes());
    let mut data = cranelift_module::DataDescription::new();
    data.define(bytes.into_boxed_slice());
    data.set_align(8);
    module.define_data(state, &data).map_err(native_error)?;
    let mut record_signature = module.make_signature();
    record_signature.params = vec![
        AbiParam::new(ptr),
        AbiParam::new(types::I32),
        AbiParam::new(ptr),
        AbiParam::new(ptr),
    ];
    record_signature.returns.push(AbiParam::new(types::I32));
    let record_error = module
        .declare_helper("cvb_record_error", 1, &record_signature)
        .map_err(native_error)?;
    let mut error_signature = module.make_signature();
    error_signature.params = vec![AbiParam::new(ptr); 3];
    error_signature.returns.push(AbiParam::new(types::I32));
    let get_last_error = module
        .declare_helper("cvb_get_last_error", 1, &error_signature)
        .map_err(native_error)?;
    let reached: std::collections::BTreeSet<_> =
        plans.iter().map(|plan| plan.procedure.0).collect();
    // End discards the Class_Terminate of the objects it destroys through the template's
    // cvb_error_control action; a template that predates the action refuses it and End goes
    // on, so those objects would run Class_Terminate.
    let ends = reached.iter().any(|&procedure| {
        program.funcs[procedure]
            .blocks
            .iter()
            .any(|block| matches!(block.terminator, calcvba_ir::CalcTerminator::Halt))
    });
    let terminates = program.classes.iter().any(|class| {
        class
            .terminate
            .is_some_and(|terminate| reached.contains(&terminate.0))
    });
    if ends
        && terminates
        && template.features() & calcvba_rt_abi::native_export::TEMPLATE_FEATURE_END == 0
    {
        return Err(native_error(format!(
            "{}: End needs a native template that runs no Class_Terminate after End; this \
             template predates it (build the templates again with \
             scripts/build-native-template.ps1)",
            end_statement_location(&loaded.manifest.modules)
        )));
    }
    let mut foreign_slots: Vec<_> = foreign_states
        .into_iter()
        .filter_map(|((procedure, _, _), slot)| reached.contains(&procedure).then_some(slot))
        .collect();
    foreign_slots.sort_unstable();
    let mut runtime = calcvba_jit::native::NativeRuntime {
        end_reset: None,
        foreign_states: foreign_slots,
        values: value_helpers,
        context: state,
        enter,
        record_error,
        get_last_error,
        initializer: program
            .global_initializer
            .and_then(|id| plans.iter().find(|p| p.procedure == id).map(|p| p.function)),
    };
    runtime.end_reset = calcvba_jit::native::compile_end_reset(&mut module, program, &runtime)
        .map_err(native_error)?;
    let mut exports = Vec::new();
    let mut com_entries = Vec::new();
    for (index, (selected, root)) in loaded.native_exports.iter().zip(&roots).enumerate() {
        let body = plans
            .iter()
            .find(|p| p.procedure == *root)
            .expect("compiled reachable export");
        let wrapper = calcvba_jit::native::compile_native_wrapper(
            &mut module,
            &format!("cvb$export${index}"),
            body,
            &runtime,
            calcvba_jit::native::NativeWrapperOptions {
                hresult: selected.error_policy == calcvba_project::ErrorPolicy::HResult,
                string_encoding: match selected.string_encoding {
                    calcvba_project::StringEncoding::Bstr => 0,
                    calcvba_project::StringEncoding::Utf16 => 1,
                    calcvba_project::StringEncoding::Ansi => 2,
                },
                ansi_codepage: LINUX_ELF.then_some(
                    loaded
                        .codepage
                        .unwrap_or(calcvba_runtime::ansi::DEFAULT_CODEPAGE),
                ),
                source: &loaded.manifest.project_name,
                com_receiver: com
                    .as_ref()
                    .is_some_and(|com| com.receiver_exports.contains(&selected.exported_name)),
                end_is_success: required == OutputType::Exe,
            },
        )
        .map_err(native_error)?;
        if com_library {
            // A COM library's entries are reached through its class objects only.
            com_entries.push(wrapper);
        } else {
            exports.push((selected.exported_name.clone(), selected.ordinal, wrapper));
        }
    }
    if let (true, Some(com)) = (com_library, &com) {
        let metadata = serde_json::to_vec(&com.library(&loaded.native_exports)?)
            .map_err(BuildError::DescriptorSerialize)?;
        let mut signature = module.make_signature();
        signature.params = vec![AbiParam::new(ptr); 8];
        signature.returns.push(AbiParam::new(types::I32));
        let class_object = module
            .declare_helper("cvb_com_class_object", 3, &signature)
            .map_err(native_error)?;
        let mut signature = module.make_signature();
        signature.params = vec![AbiParam::new(ptr)];
        signature.returns.push(AbiParam::new(types::I32));
        let can_unload = module
            .declare_helper("cvb_com_can_unload", 1, &signature)
            .map_err(native_error)?;
        let (get, unload) = calcvba_jit::native::compile_com_library_exports(
            &mut module,
            &runtime,
            &com_entries,
            &metadata,
            class_object,
            can_unload,
        )
        .map_err(native_error)?;
        exports.push(("DllGetClassObject".into(), None, get));
        exports.push(("DllCanUnloadNow".into(), None, unload));
    }
    let error_accessor = calcvba_jit::native::compile_last_error_wrapper(&mut module, &runtime)
        .map_err(native_error)?;
    exports.push(("CalcVbaGetLastError".into(), None, error_accessor));
    let help_accessor = calcvba_jit::native::compile_last_error_help_wrapper(&mut module, &runtime)
        .map_err(native_error)?;
    exports.push(("CalcVbaGetLastErrorHelp".into(), None, help_accessor));
    let shutdown = calcvba_jit::native::compile_shutdown_wrapper(&mut module, program, &runtime)
        .map_err(native_error)?;
    exports.push(("CalcVbaShutdown".into(), None, shutdown));
    let name = artifact_stem(&loaded.manifest.project_name);
    let image_bytes = image.to_bytes().map_err(native_error)?;
    let (filename, patched) = match template {
        NativeTemplate::Elf(template) => {
            let mut native = module
                .finish_elf(&template, &exports)
                .map_err(native_error)?;
            native.image = image_bytes;
            let filename = if executable {
                name.clone()
            } else {
                format!("{name}.so")
            };
            let patched = template
                .patch(&native, "CalcVbaExeMain")
                .map_err(native_error)?;
            (filename, patched)
        }
        NativeTemplate::Pe(template) => {
            let mut native = module.finish(&template, &exports).map_err(native_error)?;
            native.image = image_bytes;
            let extension = if executable { "exe" } else { "dll" };
            let filename = format!("{name}.{extension}");
            let mut patched = template.patch(&filename, &native).map_err(native_error)?;
            if required == OutputType::Exe {
                calcvba_pe::patch_executable_entries(
                    &mut patched.bytes,
                    &patched.map,
                    "CalcVbaExeMain",
                )
                .map_err(native_error)?;
            }
            (filename, patched)
        }
    };
    let mut map = String::from("Export\tOrdinal\tProcedure\tWrapperRva\n");
    for (name, ordinal, rva) in &patched.map {
        let source = loaded
            .native_exports
            .iter()
            .find(|e| e.exported_name == *name);
        let procedure = source
            .map(|e| format!("{}.{}", e.module_name, e.procedure_name))
            .unwrap_or_else(|| {
                if name == calcvba_pe::elf::FREE_BSTR {
                    "runtime BSTR release".into()
                } else if name == "DllGetClassObject" {
                    "COM class objects".into()
                } else if name == "DllCanUnloadNow" {
                    "COM server lifetime".into()
                } else {
                    "runtime error accessor".into()
                }
            });
        map.push_str(&format!("{name}\t{ordinal}\t{procedure}\t{rva:#010x}\n"));
    }
    // All compilation, relocation and image checks succeeded before publishing.
    fs::create_dir_all(&options.out_dir).map_err(|source| BuildError::Io {
        path: options.out_dir.display().to_string(),
        source,
    })?;
    let image_path = options.out_dir.join(filename);
    let map_path = options.out_dir.join(format!("{name}.map"));
    write_native_image(&image_path, &patched.bytes, executable)?;
    write_bytes(&map_path, map.as_bytes())?;
    if let Some(com) = com {
        if com_library {
            crate::native_com::write_library(&options.out_dir, &name, &com)?;
        } else {
            crate::native_com::write(&options.out_dir, &name, &com)?;
        }
    }
    Ok(NativeBuildOutput {
        image_path,
        map_path,
    })
}

fn write_native_image(path: &Path, bytes: &[u8], executable: bool) -> Result<(), BuildError> {
    #[cfg(target_os = "linux")]
    if LINUX_ELF {
        use std::{
            io::{self, Write},
            os::unix::fs::{OpenOptionsExt, PermissionsExt},
            sync::atomic::{AtomicUsize, Ordering},
        };
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let write = || -> io::Result<()> {
            let old_mode = match fs::metadata(path) {
                Ok(metadata) => Some(metadata.permissions().mode()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => return Err(error),
            };
            let (temporary, mut file) = loop {
                let serial = NEXT.fetch_add(1, Ordering::Relaxed);
                let temporary =
                    path.with_file_name(format!(".calcvba-{}-{serial}.tmp", std::process::id()));
                match fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o666)
                    .open(&temporary)
                {
                    Ok(file) => break (temporary, file),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(error) => return Err(error),
                }
            };
            let publish = (|| {
                file.write_all(bytes)?;
                let current = file.metadata()?.permissions().mode();
                let mut mode = old_mode.unwrap_or(current);
                let reader = if executable {
                    mode |= (mode & 0o444) >> 2;
                    // Open an independent reader before applying the final access bits.
                    if current & 0o400 == 0 {
                        file.set_permissions(fs::Permissions::from_mode(current | 0o400))?;
                    }
                    Some(fs::File::open(&temporary)?)
                } else {
                    None
                };
                if mode != current || (executable && current & 0o400 == 0) {
                    file.set_permissions(fs::Permissions::from_mode(mode))?;
                }
                file.sync_all()?;
                drop(file);
                if let Some(reader) = reader {
                    wait_for_executable_writers(&reader)?;
                }
                fs::rename(&temporary, path)
            })();
            if publish.is_err() {
                let _ = fs::remove_file(&temporary);
            }
            publish
        };
        return write().map_err(|source| BuildError::Io {
            path: path.display().to_string(),
            source,
        });
    }
    #[cfg(not(target_os = "linux"))]
    let _ = executable;
    write_bytes(path, bytes)
}

#[cfg(target_os = "linux")]
fn wait_for_executable_writers(reader: &fs::File) -> std::io::Result<()> {
    use std::{
        io,
        os::fd::AsRawFd,
        time::{Duration, Instant},
    };

    let set_lease = |kind: libc::c_int| {
        // SAFETY: reader keeps the staging file descriptor open throughout fcntl.
        if unsafe { libc::fcntl(reader.as_raw_fd(), libc::F_SETLEASE, kind) } == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    };
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        // execve rejects an inode while any writable descriptor is alive. A concurrently
        // forked child may hold a copy until exec closes it. A read lease checks that count.
        let error = match set_lease(libc::F_RDLCK) {
            Ok(()) => return set_lease(libc::F_UNLCK),
            Err(error) => error,
        };
        match error.raw_os_error() {
            Some(libc::EINTR) => continue,
            Some(libc::EAGAIN) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(1));
            }
            Some(libc::EAGAIN) => return Err(io::Error::from_raw_os_error(libc::ETXTBSY)),
            Some(libc::EINVAL | libc::ENOSYS | libc::EOPNOTSUPP | libc::EPERM | libc::EACCES) => {
                // Some filesystems and kernels have no leases. Publish after closing our
                // own descriptor, as for the shared-library artifact.
                return Ok(());
            }
            _ => return Err(error),
        }
    }
}

/// The compiled-in template is also available to packaging tools.
pub fn write_native_template(path: &Path) -> Result<(), BuildError> {
    write_bytes(
        path,
        if LINUX_ELF {
            linux_template(false)
        } else {
            include_bytes!("../../../assets/native/calcvba-native-x64.dll")
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hint_about_excel_is_for_the_refused_procedure_alone() {
        let folder =
            std::env::temp_dir().join(format!("calcvba-build-needs-host-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        for (module, code) in [("Plain", "x = 1"), ("Sheet", "Range(\"A1\").Value = 1")] {
            fs::write(
                folder.join(format!("{module}.bas")),
                format!(
                    "Attribute VB_Name = \"{module}\"\r\nPrivate Sub Fill()\r\n    {code}\r\nEnd Sub\r\n"
                ),
            )
            .unwrap();
        }
        let project = folder.join("P.basproj");
        fs::write(
            &project,
            "<Project Sdk=\"CalcVBA.Sdk\"><PropertyGroup><OutputType>Library</OutputType>\
             <ProjectName>P</ProjectName></PropertyGroup><ItemGroup>\
             <Module Include=\"Plain.bas\"/><Module Include=\"Sheet.bas\"/>\
             <COMReference Include=\"Excel\"><Guid>00020813-0000-0000-C000-000000000046</Guid>\
             <Intrinsic>true</Intrinsic></COMReference></ItemGroup></Project>",
        )
        .unwrap();
        let image = build_artifacts(
            &calcvba_project::load_project_closure(&project).unwrap(),
            calcvba_symbol::DictionarySource::platform_default(),
            &calcvba_ir::elaborate::ElaborateOptions {
                byref_references: false,
            },
        )
        .unwrap();
        let hint = |module: &str| {
            let refused = calcvba_jit::ProcedureName {
                module: module.into(),
                name: "Fill".into(),
            };
            let message = "native export procedure Fill: unsupported native typed COM signature";
            needs_host(&image.programs[0], &refused, message)
        };
        assert_eq!(hint("Plain"), None);
        assert!(hint("Sheet").unwrap().contains("Excel's own objects"));
        fs::remove_dir_all(folder).unwrap();
    }
}
