//! `calcvba-cli` — command-line driver for the clean execution stack.
//!
//! The run subcommands execute VBA through `calcvba_bind` →
//! `calcvba_ir::elaborate` → `calcvba_vm3`:
//!   * `run <source.bas>` — execute a single source module.
//!   * `run-project [path] [--entry M.P]` — load a `.basproj`/`.vbp` (and its
//!     transitive project-reference graph) into a closure and execute it.
//!   * `build <project> --target WrappedComServer --out-dir <dir>` — emit the
//!     clean package and wrapper artifacts for an in-process COM DLL target.
//!
//! The run commands accept a platform host profile. The legacy compiler and host execution paths
//! remain removed; `build` is the clean wrapper-artifact lane.

use calcvba_runtime::ObjectRefExt;
mod debug;
mod office;
use std::path::{Path, PathBuf};
use std::{env, fs};

use calcvba_diagnostics::{Diagnostic, DiagnosticPhase, DiagnosticReport};
use calcvba_engine::{
    Engine, ExecBackend, HostConfig, ResolvedRunnerBootstrap, RunnerBootstrapFallbacks,
    RunnerBootstrapOptions, resolve_runner_bootstrap, resolve_runner_bootstrap_with_fallbacks,
};
use calcvba_runtime::{VarType, Variant};

/// `--policy safe|full` wraps the host in the capability policy (and its audit log). Without
/// the flag, behaviour is unchanged.
static POLICY_MODE: std::sync::OnceLock<calcvba_hal::PolicyMode> = std::sync::OnceLock::new();
static PORTABILITY_MODE: std::sync::OnceLock<calcvba_symbol::portability::Mode> =
    std::sync::OnceLock::new();
static CODEPAGE: std::sync::OnceLock<u16> = std::sync::OnceLock::new();
static WINDOWS_ENV: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();

/// A host flag given twice with different values: the first would silently win, so refuse.
fn repeated_flag(name: &str) -> ! {
    eprintln!("calcvba-cli: {name} is given more than once with different values");
    std::process::exit(2);
}

fn extract_host_flags(args: Vec<String>) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len());
    let mut windows_env = Vec::new();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        if arg == "--policy" {
            let value = iter.next().unwrap_or_default();
            match calcvba_hal::PolicyMode::from_name(&value) {
                Some(mode) => {
                    if POLICY_MODE.set(mode).is_err() && POLICY_MODE.get() != Some(&mode) {
                        repeated_flag("--policy");
                    }
                }
                None => {
                    eprintln!("calcvba-cli: --policy takes `safe` or `full`");
                    std::process::exit(2);
                }
            }
        } else if arg == "--portability-mode" {
            let value = iter.next().unwrap_or_default();
            let Some(mode) = calcvba_symbol::portability::Mode::from_name(&value) else {
                eprintln!(
                    "calcvba-cli: --portability-mode takes windows-faithful, strict or native"
                );
                std::process::exit(2);
            };
            if PORTABILITY_MODE.set(mode).is_err() && PORTABILITY_MODE.get() != Some(&mode) {
                repeated_flag("--portability-mode");
            }
        } else if arg == "--pass-env" {
            let name = iter.next().unwrap_or_default();
            if name.is_empty() || name.contains(['=', '\0']) {
                eprintln!("calcvba-cli: --pass-env takes an environment variable name");
                std::process::exit(2);
            }
            windows_env.push(name);
        } else if arg == "--codepage" {
            let value = iter.next().unwrap_or_default();
            let Ok(cp) = value.parse::<u16>() else {
                eprintln!("calcvba-cli: --codepage takes a numeric Windows/ANSI code page");
                std::process::exit(2);
            };
            if !calcvba_runtime::ansi::is_supported_codepage(cp) {
                eprintln!("calcvba-cli: unsupported --codepage `{cp}`");
                std::process::exit(2);
            }
            if CODEPAGE.set(cp).is_err() && CODEPAGE.get() != Some(&cp) {
                repeated_flag("--codepage");
            }
        } else {
            out.push(arg);
        }
    }
    let _ = WINDOWS_ENV.set(windows_env);
    out
}

/// Install the policy wrapper last: later `set_*` calls rebuild the host.
fn apply_policy(
    engine: &mut Engine,
    project_root: Option<&Path>,
    workbook_project: bool,
    mac_dialect: bool,
) {
    use calcvba_symbol::portability::Mode;
    let mode = PORTABILITY_MODE
        .get()
        .copied()
        .unwrap_or(if workbook_project {
            Mode::WindowsFaithful
        } else {
            Mode::Native
        });
    engine.set_portability_mode(mode);
    let mut policy = engine.host_policy().clone();
    policy.mac_dialect = mac_dialect;
    policy.standard_streams = true;
    if let Some(root) = project_root {
        // A `Declare`d library may lie beside the project, as it may beside a built program.
        policy.native_library_dirs.push(root.to_path_buf());
    }
    if mode == Mode::WindowsFaithful
        && let Some(root) = project_root
    {
        let root = if root.as_os_str().is_empty() {
            Path::new(".")
        } else {
            root
        };
        policy = if mac_dialect {
            policy.with_mac_posix_root(root)
        } else {
            policy.with_windows_drive_root('C', root)
        };
    }
    if let Some(cp) = CODEPAGE.get().copied() {
        policy = policy.with_codepage(cp);
    }
    if let Some(names) = WINDOWS_ENV.get().filter(|names| !names.is_empty()) {
        policy.windows_environment_passthrough.clone_from(names);
    }
    engine.set_host_policy(policy);
    if let Some(mode) = POLICY_MODE.get().copied() {
        engine.wrap_host_services(|inner| {
            calcvba_hal::PolicyHost::with_mode(inner, mode).into_host()
        });
    }
}

/// `triage <project|source.bas>`: print the predicted capabilities as JSON. Executes nothing.
fn run_triage(args: Vec<String>) {
    let Some(path) = args.get(1).map(PathBuf::from) else {
        eprintln!("usage: calcvba-cli triage <project.basproj|project.vbp|dir|source.bas>");
        std::process::exit(2);
    };
    let is_bas = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("bas"));
    let result = if is_bas {
        let source = fs::read_to_string(&path).unwrap_or_else(|err| {
            eprintln!("calcvba-cli triage: {}: {err}", path.display());
            std::process::exit(1);
        });
        calcvba_engine::triage::predict_source(&source)
    } else {
        let file = resolve_project_file(Some(&path)).unwrap_or_else(|_| {
            eprintln!(
                "calcvba-cli triage: no .basproj or .vbp project at {}",
                path.display()
            );
            std::process::exit(1);
        });
        let closure =
            calcvba_project::load_project_closure_with_entry(&file, None).unwrap_or_else(|err| {
                eprintln!("calcvba-cli triage: {}", err.to_diagnostic().message);
                std::process::exit(1);
            });
        calcvba_engine::triage::predict_project_closure(&closure)
    };
    let prediction = &result.prediction;
    let details: serde_json::Map<String, serde_json::Value> = prediction
        .details
        .iter()
        .map(|(cap, set)| (cap.name().to_string(), serde_json::json!(set)))
        .collect();
    let json = serde_json::json!({
        "project": path.display().to_string(),
        "source": prediction.source.name(),
        "fallback_reason": result.fallback_reason,
        "procedures": prediction.procedures,
        "capabilities": prediction.capabilities.iter().map(|c| c.name()).collect::<Vec<_>>(),
        "details": details,
        "dynamic": prediction.dynamic,
        "com_progid_unknown": prediction.com_progid_unknown,
    });
    println!("{}", serde_json::to_string_pretty(&json).expect("json"));
}

fn check_portability(args: &[String]) -> Result<(), String> {
    use calcvba_engine::portability::check_source_projects;
    use calcvba_symbol::portability::{Host, source_manifest};

    let mut args = args.iter().map(String::as_str);
    let mut host = Host::current();
    let mut portability = false;
    let mut input = None;
    while let Some(arg) = args.next() {
        match arg {
            "--portability" => portability = true,
            "--host" => {
                host = args
                    .next()
                    .and_then(Host::from_name)
                    .ok_or("--host takes windows, macos, linux, wasi or browser")?;
            }
            arg if !arg.starts_with('-') && input.is_none() => input = Some(Path::new(arg)),
            arg => return Err(format!("unexpected argument {arg}")),
        }
    }
    let input = input.filter(|_| portability).ok_or(
        "usage: calcvba-cli check --portability [--host <host>] <project|source.bas|workbook>",
    )?;
    let extension = input
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default();
    let report = match extension.to_ascii_lowercase().as_str() {
        "bas" | "cls" | "frm" => {
            let source = fs::read_to_string(input)
                .map_err(|error| format!("{}: {error}", input.display()))?;
            check_source_projects(
                &[source_manifest(&input.display().to_string(), &source)],
                host,
            )?
        }
        "xls" | "xlsm" | "xlsb" | "xlam" | "xla" | "bin" | "xltm" | "xlt" | "xlsx" => {
            let workbook = calcvba_office::OfficeFile::open(input)
                .map_err(|error| format!("{}: {error}", input.display()))?;
            let project = workbook
                .project
                .to_manifest()
                .map_err(|error| error.to_string())?;
            check_source_projects(&[project], host)?
        }
        "oxi" => {
            let bytes = fs::read(input).map_err(|error| format!("{}: {error}", input.display()))?;
            calcvba_engine::portability::check_image_bytes(&bytes, host)
                .map_err(|error| format!("{}: {error}", input.display()))?
        }
        _ => {
            let project = resolve_project_file(Some(&input.to_owned()))
                .map_err(|_| format!("no .basproj or .vbp project at {}", input.display()))?;
            let closure = calcvba_project::load_project_closure_with_entry(&project, None)
                .map_err(|error| error.to_diagnostic().message)?;
            check_source_projects(&closure, host)?
        }
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?
    );
    Ok(())
}

fn main() {
    let cli_args: Vec<String> = extract_host_flags(env::args().skip(1).collect());
    match cli_args.first().map(String::as_str) {
        Some("triage") => run_triage(cli_args),
        Some("check") => {
            if let Err(error) = check_portability(&cli_args[1..]) {
                eprintln!("calcvba-cli check: {error}");
                std::process::exit(1);
            }
        }
        Some(command @ ("inspect-vba" | "export-vba" | "write-vba")) => {
            if let Err(error) = office::run(command, &cli_args[1..]) {
                eprintln!("calcvba-cli: {error}");
                std::process::exit(1);
            }
        }
        Some("run-project") => run_project(cli_args),
        Some("debug") => debug::debug(&cli_args[1..]),
        Some("dap") => debug::dap(),
        Some("lsp") => std::process::exit(calcvba_lsp::serve_stdio()),
        Some("build") => run_build(cli_args),
        Some("run-image") => run_execute(cli_args),
        Some("run") | None => run_execute(cli_args),
        Some("help") | Some("--help") | Some("-h") => print_usage(),
        Some(other) => {
            eprintln!("calcvba-cli: unknown subcommand `{other}`");
            print_usage();
            std::process::exit(2);
        }
    }
}
fn print_usage() {
    eprintln!(
        "usage:\n  calcvba-cli run <source.bas> [--backend vm3|jit] [--dump-values]\n  calcvba-cli run-project [path] [--entry Module.Procedure] [--backend vm3|jit]\n  calcvba-cli build <project> --target OxImage|NativeLibrary|Exe|ComExe|ComLibrary|ComServer --out-dir <dir>\n  calcvba-cli run-image <project.oxi> [--backend vm3|jit]\n  calcvba-cli debug <module.bas>... [--entry [Module.]Procedure] [--stop-on-entry] (--listen [addr] | --connect addr)\n  calcvba-cli dap   (Debug Adapter Protocol on stdin/stdout)\n  calcvba-cli lsp   (Language Server Protocol on stdin/stdout)\n  calcvba-cli triage <project|source.bas>   (predicted capabilities as JSON)
  calcvba-cli check --portability [--host <host>] <project|source.bas|workbook>\n  calcvba-cli inspect-vba <workbook>\n  calcvba-cli export-vba <workbook> --out-dir <new-folder>\n  calcvba-cli write-vba <workbook> --project <project.basproj> --out <new-workbook>\n\n  --profile <id>  --policy safe|full  --portability-mode windows-faithful|strict|native  --pass-env NAME  --dump-bootstrap  --diagnostic-format human|json"
    );
}

// ---------------------------------------------------------------------------
// run subcommand: execute a single VBA source module on the clean path
// ---------------------------------------------------------------------------

fn run_execute(mut cli_args: Vec<String>) {
    let image_mode = cli_args.first().is_some_and(|arg| arg == "run-image");
    if image_mode {
        cli_args[0] = "run".into();
    }
    let args = if cli_args.is_empty() {
        None
    } else {
        Some(match parse_run_args_checked(cli_args) {
            Ok(args) => args,
            Err(RunArgsFailure::Usage) => {
                eprintln!(
                    "usage: calcvba-cli run <source.bas> [--diagnostic-format <human|json>] [bootstrap options]"
                );
                std::process::exit(2);
            }
            Err(RunArgsFailure::Unreadable {
                path,
                error,
                diagnostic_format,
            }) => {
                let diagnostic = Diagnostic::error(
                    "HOST-E-READ",
                    DiagnosticPhase::Host,
                    format!("cannot read {}: {error}", path.display()),
                );
                emit_diagnostic("calcvba-cli", &diagnostic, diagnostic_format);
                std::process::exit(1);
            }
        })
    };
    let diagnostic_format = args
        .as_ref()
        .map(|a| a.diagnostic_format)
        .unwrap_or_default();
    let config = HostConfig {
        backend: args.as_ref().map(|a| a.backend).unwrap_or(ExecBackend::Vm3),
    };
    let mut engine = Engine::new(config);
    if let Some(run_args) = args.as_ref() {
        let resolved = resolve_runner_bootstrap(&run_args.bootstrap, |key| env::var(key).ok())
            .unwrap_or_else(|err| {
                let diagnostic = Diagnostic::error(
                    "HOST-E-BOOTSTRAP",
                    DiagnosticPhase::Host,
                    format!("bootstrap failed: {err}"),
                );
                emit_diagnostic("calcvba-cli", &diagnostic, diagnostic_format);
                std::process::exit(2);
            });
        engine.set_runtime_profile(resolved.runtime_profile);
        engine.set_host_policy(resolved.policy.clone());
        if run_args.dump_bootstrap {
            println!("BOOTSTRAP:{}", resolved.fingerprint());
        }
    }
    let image = args
        .as_ref()
        .filter(|_| image_mode)
        .map(|args| calcvba_ir::CalcImage::from_bytes(args.source.as_bytes()))
        .transpose()
        .unwrap_or_else(|err| {
            let diagnostic =
                Diagnostic::error("RUN-E-IMAGE", DiagnosticPhase::Host, err.to_string());
            emit_diagnostic(
                "calcvba-cli: execution failed",
                &diagnostic,
                diagnostic_format,
            );
            std::process::exit(1);
        });
    apply_policy(
        &mut engine,
        args.as_ref().and_then(|args| args.source_path.parent()),
        false,
        image.as_ref().is_some_and(|image| {
            image
                .programs
                .get(image.entry)
                .is_some_and(|program| program.mac_dialect)
        }),
    );
    let source = args
        .as_ref()
        .map(|a| a.source.clone())
        .unwrap_or_else(|| "Sub Main()\nEnd Sub".to_string());
    let dump_values = args.as_ref().map(|a| a.dump_values).unwrap_or(false);

    let outcome = match &image {
        Some(image) => engine.execute_image_with_variant_snapshot(image),
        None => engine.execute_source_with_variant_snapshot_clean(&source),
    };
    match outcome {
        Ok(values) => {
            if dump_values {
                print_values(&values);
            }
        }
        Err(err) => {
            emit_diagnostic(
                "calcvba-cli: execution failed",
                err.diagnostic(),
                diagnostic_format,
            );
            std::process::exit(1);
        }
    }
}

// ---------------------------------------------------------------------------
// run-project subcommand: load a `.basproj`/`.vbp` closure and execute it
// ---------------------------------------------------------------------------

fn run_project(args: Vec<String>) {
    let parsed = parse_run_project_args_from(args).unwrap_or_else(|| {
        eprintln!(
            "usage: calcvba-cli run-project [path] [--entry <Module.Procedure>] [--diagnostic-format <human|json>] [bootstrap options]"
        );
        std::process::exit(2);
    });

    // The clean path runs a `.basproj`/`.vbp` and its reference graph as a closure.
    let project_file = match resolve_project_file(parsed.input_path.as_ref()) {
        Ok(project_file) => project_file,
        Err(err) => {
            let location = parsed
                .input_path
                .as_deref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| ".".to_string());
            let diagnostic = match err {
                ResolveProjectError::Ambiguous(err) => Diagnostic::error(
                    "PROJ-E-PROJECT-FILE-AMBIGUOUS",
                    DiagnosticPhase::ProjectLoad,
                    format!("{err}"),
                )
                .with_help(
                    "Pass an explicit .basproj or .vbp path to select which project to run.",
                ),
                ResolveProjectError::NotFound => Diagnostic::error(
                    "PROJ-E-PROJECT-FILE-NOT-FOUND",
                    DiagnosticPhase::ProjectLoad,
                    format!("no .basproj or .vbp project file found at {location}"),
                )
                .with_help("Pass an explicit .basproj or .vbp path, or run from a directory containing exactly one project file."),
            };
            emit_diagnostic(
                "calcvba-cli run-project",
                &diagnostic,
                parsed.diagnostic_format,
            );
            std::process::exit(1);
        }
    };

    // The single-project view supplies the runner-bootstrap fallbacks (default
    // profile / policy declared in the project file).
    let loaded = load_project_for_bootstrap(&project_file).unwrap_or_else(|err| {
        emit_diagnostic(
            "calcvba-cli run-project",
            &err.to_diagnostic(),
            parsed.diagnostic_format,
        );
        std::process::exit(1);
    });

    let mut engine = Engine::new(HostConfig {
        backend: parsed.backend,
    });
    let resolved =
        resolve_project_runner_bootstrap(&loaded, &parsed.bootstrap, |key| env::var(key).ok())
            .unwrap_or_else(|err| {
                let diagnostic = Diagnostic::error(
                    "HOST-E-BOOTSTRAP",
                    DiagnosticPhase::Host,
                    format!("bootstrap failed: {err}"),
                );
                emit_diagnostic(
                    "calcvba-cli run-project",
                    &diagnostic,
                    parsed.diagnostic_format,
                );
                std::process::exit(2);
            });
    engine.set_runtime_profile(resolved.runtime_profile);
    engine.set_host_policy(resolved.policy.clone());
    apply_policy(
        &mut engine,
        project_file.parent(),
        loaded.manifest.project_kind == calcvba_project::manifest::ProjectKind::Host,
        loaded.conditional_compilation_target.host
            == calcvba_symbol::cond_comp::ConditionalCompilationHost::Mac,
    );
    if parsed.dump_bootstrap {
        println!("BOOTSTRAP:{}", resolved.fingerprint());
    }

    let closure = calcvba_project::load_project_closure_with_entry(
        &project_file,
        parsed.entry_point_override.as_deref(),
    )
    .unwrap_or_else(|err| {
        emit_diagnostic(
            "calcvba-cli run-project",
            &err.to_diagnostic(),
            parsed.diagnostic_format,
        );
        std::process::exit(1);
    });

    match engine.execute_project_closure_with_variant_snapshot(&closure) {
        Ok(values) => {
            if parsed.dump_values {
                print_values(&values);
            }
        }
        Err(err) => {
            emit_diagnostic(
                "calcvba-cli run-project",
                err.diagnostic(),
                parsed.diagnostic_format,
            );
            std::process::exit(1);
        }
    }
}

// ---------------------------------------------------------------------------
// build subcommand: emit clean wrapper artifacts
// ---------------------------------------------------------------------------

fn run_build(args: Vec<String>) {
    let parsed = parse_build_args_from(args).unwrap_or_else(|| {
        eprintln!(
            "usage: calcvba-cli build <project.basproj|project.vbp> --target <ComServer|OxImage|NativeLibrary|Exe|ComExe|ComLibrary> --out-dir <dir> [--diagnostic-format <human|json>]"
        );
        std::process::exit(2);
    });

    if parsed.native_library
        || parsed.native_executable
        || parsed.com_executable
        || parsed.com_library
    {
        let options = calcvba_build::NativeLibraryBuildOptions {
            project_path: parsed.project_path.clone(),
            out_dir: parsed.out_dir,
            template_path: None,
        };
        let output = if parsed.com_executable {
            calcvba_build::build_native_com_executable(&options)
                .map(|out| ("COM EXE", out.exe_path, out.map_path))
        } else if parsed.native_executable {
            calcvba_build::build_native_executable(&options)
                .map(|out| ("EXE", out.exe_path, out.map_path))
        } else if parsed.com_library {
            calcvba_build::build_native_com_library(&options).map(|out| {
                let kind = if out.dll_path.extension().is_some_and(|ext| ext == "so") {
                    "COM SO"
                } else {
                    "COM DLL"
                };
                (kind, out.dll_path, out.map_path)
            })
        } else {
            calcvba_build::build_native_library(&options).map(|out| {
                let kind = if out.dll_path.extension().is_some_and(|ext| ext == "so") {
                    "SO"
                } else {
                    "DLL"
                };
                (kind, out.dll_path, out.map_path)
            })
        };
        match output {
            Ok((kind, path, map)) => {
                println!("{kind}:{}", path.display());
                println!("MAP:{}", map.display());
            }
            Err(error) => {
                emit_diagnostic(
                    "calcvba-cli build",
                    &build_diagnostic("BUILD-E-NATIVE-EXPORT", &parsed.project_path, &error),
                    parsed.diagnostic_format,
                );
                std::process::exit(1);
            }
        }
        return;
    }
    if parsed.oximage {
        match calcvba_build::build_oximage(&parsed.project_path, &parsed.out_dir) {
            Ok(path) => println!("OXI:{}", path.display()),
            Err(err) => {
                emit_diagnostic(
                    "calcvba-cli build",
                    &build_diagnostic("BUILD-E-OXIMAGE", &parsed.project_path, &err),
                    parsed.diagnostic_format,
                );
                std::process::exit(1);
            }
        }
        return;
    }

    match calcvba_build::build_wrapped_com_server(&calcvba_build::WrappedComServerBuildOptions {
        project_path: parsed.project_path.clone(),
        out_dir: parsed.out_dir,
        compile_dll: true,
        comhost_dll_path: None,
    }) {
        Ok(output) => {
            println!("OXI:{}", output.oxi_path.display());
            println!("COM_DESCRIPTOR:{}", output.descriptor_path.display());
            println!("IDL:{}", output.idl_path.display());
            if let Some(path) = output.comhost_source_path.as_ref() {
                println!("COMHOST_SOURCE:{}", path.display());
            }
            println!("DLL_TARGET:{}", output.dll_target_path.display());
            println!("TLB_TARGET:{}", output.tlb_target_path.display());
        }
        Err(err) => {
            let mut diagnostic =
                build_diagnostic("BUILD-E-WRAPPED-COM-SERVER", &parsed.project_path, &err);
            diagnostic.message = format!("WrappedComServer build failed: {err}");
            emit_diagnostic("calcvba-cli build", &diagnostic, parsed.diagnostic_format);
            std::process::exit(1);
        }
    }
}

/// A build's error, with its file and line when it is about a place in the code.
fn build_diagnostic(
    code: &'static str,
    project: &Path,
    error: &calcvba_build::BuildError,
) -> Diagnostic {
    let diagnostic = Diagnostic::error(code, DiagnosticPhase::Host, error.to_string());
    match calcvba_build::error_place(project, error) {
        Some(place) => diagnostic.with_source(place),
        None => diagnostic,
    }
}

/// Why a run-project input could not be resolved to a single project file.
enum ResolveProjectError {
    /// No `.basproj`/`.vbp` at the path (or a non-project file argument).
    NotFound,
    /// A directory contains more than one candidate project file — reporting
    /// this as "not found" (the old behavior) hid the real cause.
    Ambiguous(calcvba_project::BasProjError),
}

/// Resolve a run-project input to a concrete `.basproj`/`.vbp` file. A directory
/// is searched for a unique project file; a directory with several candidates is
/// [`ResolveProjectError::Ambiguous`], and one with none (or a non-project file
/// argument) is [`ResolveProjectError::NotFound`].
fn resolve_project_file(input: Option<&PathBuf>) -> Result<PathBuf, ResolveProjectError> {
    let input = input.cloned().unwrap_or_else(|| PathBuf::from("."));
    if input.is_dir() {
        for ext in ["basproj", "vbp"] {
            match calcvba_project::discover_project_file_in_dir(&input, ext) {
                Ok(Some(p)) => return Ok(p),
                Ok(None) => {}
                Err(err) => return Err(ResolveProjectError::Ambiguous(err)),
            }
        }
        return Err(ResolveProjectError::NotFound);
    }
    match input.extension().and_then(|e| e.to_str()) {
        Some(ext) if ext.eq_ignore_ascii_case("basproj") || ext.eq_ignore_ascii_case("vbp") => {
            Ok(input)
        }
        _ => Err(ResolveProjectError::NotFound),
    }
}

fn load_project_for_bootstrap(
    file: &Path,
) -> Result<calcvba_project::LoadedProject, calcvba_project::BasProjError> {
    if file
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("vbp"))
    {
        calcvba_project::load_vbp(file)
    } else {
        calcvba_project::load_basproj(file)
    }
}

fn resolve_project_runner_bootstrap(
    loaded: &calcvba_project::LoadedProject,
    bootstrap: &RunnerBootstrapOptions,
    env_get: impl Fn(&str) -> Option<String>,
) -> Result<ResolvedRunnerBootstrap, String> {
    resolve_runner_bootstrap_with_fallbacks(
        bootstrap,
        &RunnerBootstrapFallbacks {
            profile: loaded.default_runtime_profile.clone(),
        },
        env_get,
    )
}

fn print_values(values: &[Variant]) {
    let payload = values
        .iter()
        .map(format_variant_value)
        .collect::<Vec<_>>()
        .join("|");
    println!("VALUES:{payload}");
}

fn emit_diagnostic(prefix: &str, diagnostic: &Diagnostic, format: DiagnosticFormat) {
    match format {
        DiagnosticFormat::Human => eprintln!("{prefix}: {}", diagnostic.render_human()),
        DiagnosticFormat::Json => {
            match DiagnosticReport::single(diagnostic.clone()).to_json_pretty() {
                Ok(json) => eprintln!("{json}"),
                Err(err) => eprintln!(
                    "{prefix}: failed to serialize diagnostic JSON: {err}; {}",
                    diagnostic.render_human()
                ),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// argument parsing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum DiagnosticFormat {
    #[default]
    Human,
    Json,
}

#[derive(Debug, Clone)]
struct RunArgs {
    source_path: PathBuf,
    source: String,
    dump_values: bool,
    dump_bootstrap: bool,
    backend: ExecBackend,
    diagnostic_format: DiagnosticFormat,
    bootstrap: RunnerBootstrapOptions,
}

#[derive(Debug, Clone)]
struct RunProjectArgs {
    input_path: Option<PathBuf>,
    backend: ExecBackend,
    dump_values: bool,
    dump_bootstrap: bool,
    diagnostic_format: DiagnosticFormat,
    bootstrap: RunnerBootstrapOptions,
    entry_point_override: Option<String>,
}

#[derive(Debug, Clone)]
struct BuildArgs {
    project_path: PathBuf,
    out_dir: PathBuf,
    diagnostic_format: DiagnosticFormat,
    oximage: bool,
    native_library: bool,
    native_executable: bool,
    com_executable: bool,
    com_library: bool,
}

/// Why the arguments of `run` did not parse: a usage error, or a source file that cannot be read
/// (a missing file, or text that is not UTF-8), which is reported as such.
enum RunArgsFailure {
    Usage,
    Unreadable {
        path: PathBuf,
        error: std::io::Error,
        diagnostic_format: DiagnosticFormat,
    },
}

#[cfg(test)]
fn parse_run_args_from(args: Vec<String>) -> Option<RunArgs> {
    parse_run_args_checked(args).ok()
}

fn parse_run_args_checked(args: Vec<String>) -> Result<RunArgs, RunArgsFailure> {
    let usage = || RunArgsFailure::Usage;
    let mut iter = args.into_iter();
    if iter.next().ok_or_else(usage)? != "run" {
        return Err(usage());
    }
    let collected: Vec<String> = iter.collect();
    let mut path: Option<String> = None;
    let mut dump_values = false;
    let mut dump_bootstrap = false;
    let mut backend = ExecBackend::Vm3;
    let mut diagnostic_format = DiagnosticFormat::Human;
    let mut bootstrap = RunnerBootstrapOptions::default();

    let mut i = 0;
    while i < collected.len() {
        let arg = collected[i].as_str();
        match arg {
            "--dump-values" => dump_values = true,
            "--dump-bootstrap" => dump_bootstrap = true,
            "--jit" => backend = ExecBackend::Jit,
            "--backend" => {
                i += 1;
                backend =
                    parse_exec_backend(collected.get(i).ok_or_else(usage)?).ok_or_else(usage)?;
            }
            "--diagnostic-format" => {
                i += 1;
                diagnostic_format = parse_diagnostic_format(collected.get(i).ok_or_else(usage)?)
                    .ok_or_else(usage)?;
            }
            _ => match consume_bootstrap_flag(&mut bootstrap, arg, collected.get(i + 1)) {
                Some(Ok(())) => i += 1,
                Some(Err(())) => return Err(usage()),
                None if !arg.starts_with('-') && path.is_none() => path = Some(arg.to_string()),
                None => return Err(usage()),
            },
        }
        i += 1;
    }

    let source_path = PathBuf::from(path.ok_or_else(usage)?);
    let source = match fs::read_to_string(&source_path) {
        Ok(source) => source,
        Err(error) => {
            return Err(RunArgsFailure::Unreadable {
                path: source_path,
                error,
                diagnostic_format,
            });
        }
    };
    Ok(RunArgs {
        source_path,
        source,
        dump_values,
        dump_bootstrap,
        backend,
        diagnostic_format,
        bootstrap,
    })
}

fn parse_build_args_from(args: Vec<String>) -> Option<BuildArgs> {
    let mut iter = args.into_iter();
    if iter.next()? != "build" {
        return None;
    }
    let collected: Vec<String> = iter.collect();
    let mut project_path: Option<PathBuf> = None;
    let mut target: Option<String> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut diagnostic_format = DiagnosticFormat::Human;

    let mut i = 0;
    while i < collected.len() {
        let arg = collected[i].as_str();
        match arg {
            "--target" => {
                i += 1;
                target = Some(collected.get(i)?.clone());
            }
            "--out-dir" => {
                i += 1;
                out_dir = Some(PathBuf::from(collected.get(i)?));
            }
            "--diagnostic-format" => {
                i += 1;
                diagnostic_format = parse_diagnostic_format(collected.get(i)?)?;
            }
            _ if !arg.starts_with('-') && project_path.is_none() => {
                project_path = Some(PathBuf::from(arg));
            }
            _ => return None,
        }
        i += 1;
    }

    let target = target?;
    let oximage = target.eq_ignore_ascii_case("OxImage") || target.eq_ignore_ascii_case("Bundle");
    let native_library = target.eq_ignore_ascii_case("NativeLibrary");
    let native_executable = target.eq_ignore_ascii_case("Exe");
    let com_executable = target.eq_ignore_ascii_case("ComExe");
    let com_library = target.eq_ignore_ascii_case("ComLibrary");
    if !oximage
        && !native_library
        && !native_executable
        && !com_executable
        && !com_library
        && !target.eq_ignore_ascii_case("ComServer")
        && !target.eq_ignore_ascii_case("WrappedComServer")
    {
        return None;
    }

    Some(BuildArgs {
        project_path: project_path?,
        out_dir: out_dir?,
        diagnostic_format,
        oximage,
        native_library,
        native_executable,
        com_executable,
        com_library,
    })
}

fn parse_run_project_args_from(args: Vec<String>) -> Option<RunProjectArgs> {
    let mut iter = args.into_iter();
    if iter.next()? != "run-project" {
        return None;
    }
    let collected: Vec<String> = iter.collect();
    let mut input_path: Option<PathBuf> = None;
    let mut backend = ExecBackend::Vm3;
    let mut dump_values = false;
    let mut dump_bootstrap = false;
    let mut diagnostic_format = DiagnosticFormat::Human;
    let mut bootstrap = RunnerBootstrapOptions::default();
    let mut entry_point_override: Option<String> = None;

    let mut i = 0;
    while i < collected.len() {
        let arg = collected[i].as_str();
        match arg {
            "--jit" => backend = ExecBackend::Jit,
            "--backend" => {
                i += 1;
                backend = parse_exec_backend(collected.get(i)?)?;
            }
            "--dump-values" => dump_values = true,
            "--dump-bootstrap" => dump_bootstrap = true,
            "--diagnostic-format" => {
                i += 1;
                diagnostic_format = parse_diagnostic_format(collected.get(i)?)?;
            }
            "--entry" => {
                i += 1;
                entry_point_override = Some(collected.get(i)?.clone());
            }
            _ => match consume_bootstrap_flag(&mut bootstrap, arg, collected.get(i + 1)) {
                Some(Ok(())) => i += 1,
                Some(Err(())) => return None,
                None if !arg.starts_with('-') && input_path.is_none() => {
                    input_path = Some(PathBuf::from(arg));
                }
                None => return None,
            },
        }
        i += 1;
    }

    Some(RunProjectArgs {
        input_path,
        backend,
        dump_values,
        dump_bootstrap,
        diagnostic_format,
        bootstrap,
        entry_point_override,
    })
}
fn consume_bootstrap_flag(
    bootstrap: &mut RunnerBootstrapOptions,
    flag: &str,
    value: Option<&String>,
) -> Option<Result<(), ()>> {
    if flag != "--profile" {
        return None;
    }
    Some(
        value
            .map(|value| {
                bootstrap.profile = Some(value.clone());
            })
            .ok_or(()),
    )
}

// ---------------------------------------------------------------------------
// value formatting + scalar parsers
// ---------------------------------------------------------------------------

fn format_variant_value(value: &Variant) -> String {
    match value.vtype() {
        VarType::ByRef => format_variant_value(&value.clone()),
        VarType::Empty => "empty".to_string(),
        VarType::Null => "null".to_string(),
        VarType::Error => format!("error:{}", value.as_error_code().unwrap_or(0)),
        VarType::Integer => format!("i16:{}", value.as_i16().unwrap_or(0)),
        VarType::Long => format!("i32:{}", value.as_i32().unwrap_or(0)),
        VarType::SignedByte => format!("i8:{}", value.as_i8().unwrap_or(0)),
        VarType::Byte => format!("u8:{}", value.as_u8().unwrap_or(0)),
        VarType::UnsignedInteger => format!("u16:{}", value.as_u16().unwrap_or(0)),
        VarType::UnsignedLong => format!("u32:{}", value.as_u32().unwrap_or(0)),
        VarType::Int => format!("int:{}", value.as_i32().unwrap_or(0)),
        VarType::UnsignedInt => format!("uint:{}", value.as_u32().unwrap_or(0)),
        VarType::LongLong => format!("i64:{}", value.as_i64().unwrap_or(0)),
        VarType::UnsignedLongLong => format!("u64:{}", value.as_u64().unwrap_or(0)),
        VarType::Single => format!("f64:{}", f64::from(value.as_f32().unwrap_or(0.0))),
        VarType::Double => format!("f64:{}", value.as_f64().unwrap_or(0.0)),
        VarType::Date => format!("f64:{}", value.as_date_f64().unwrap_or(0.0)),
        VarType::Decimal => match value.as_decimal96() {
            Some(value) => format!("decimal:{value}"),
            None => "decimal:<invalid>".to_string(),
        },
        VarType::Currency => format!(
            "currency:{}",
            calcvba_runtime::CurrencyValue::from_scaled_i64(
                value.as_currency_scaled_i64().unwrap_or(0)
            )
        ),
        VarType::Boolean => format!("bool:{}", value.as_bool().unwrap_or(false)),
        VarType::String => format!(
            "string:{:?}",
            value
                .as_bstr()
                .map(|text| text.as_str())
                .unwrap_or_default()
        ),
        VarType::ArrayVariant => match value.as_safearray() {
            Some(array) => format!("array:{array:?}"),
            None => "array:<invalid>".to_string(),
        },
        VarType::Object => match value.as_object_ref() {
            Some(handle) => format!("object:{}", handle.display_text()),
            None => "object:<null>".to_string(),
        },
        VarType::Record => match value.as_com_record() {
            Some(record) => format!("record:{record:?}"),
            None => "record:<invalid>".to_string(),
        },
        VarType::ProcRef => match value.as_proc_ref() {
            Some(proc) => format!("proc:{proc}"),
            None => "proc:<invalid>".to_string(),
        },
    }
}
fn parse_diagnostic_format(value: &str) -> Option<DiagnosticFormat> {
    match value.trim().to_ascii_lowercase().as_str() {
        "human" => Some(DiagnosticFormat::Human),
        "json" => Some(DiagnosticFormat::Json),
        _ => None,
    }
}

fn parse_exec_backend(value: &str) -> Option<ExecBackend> {
    ExecBackend::parse(value)
}
#[cfg(test)]
mod tests {
    #[test]
    fn parse_com_server_target() {
        let parsed = super::parse_build_args_from(
            [
                "build",
                "Project.basproj",
                "--target",
                "ComServer",
                "--out-dir",
                "out",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        )
        .unwrap();
        assert!(!parsed.oximage && !parsed.native_library);
    }

    use super::*;

    fn unique_temp_dir(tag: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU32, Ordering};
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("calcvba_cli_test_{}_{n}_{tag}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn resolve_project_file_reports_ambiguous_dir() {
        // Two candidate project files must be reported as ambiguous, not as
        // "no project file found" (the old behavior swallowed the Err).
        let dir = unique_temp_dir("ambig");
        std::fs::write(dir.join("a.basproj"), "").unwrap();
        std::fs::write(dir.join("b.basproj"), "").unwrap();
        assert!(
            matches!(
                resolve_project_file(Some(&dir)),
                Err(ResolveProjectError::Ambiguous(_))
            ),
            "two .basproj files must be Ambiguous"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn resolve_project_file_single_and_missing() {
        let dir = unique_temp_dir("single");
        std::fs::write(dir.join("only.basproj"), "").unwrap();
        assert!(
            matches!(resolve_project_file(Some(&dir)), Ok(p) if p.ends_with("only.basproj")),
            "a single project file resolves"
        );
        std::fs::remove_dir_all(&dir).ok();

        let empty = unique_temp_dir("empty");
        assert!(matches!(
            resolve_project_file(Some(&empty)),
            Err(ResolveProjectError::NotFound)
        ));
        std::fs::remove_dir_all(&empty).ok();
    }

    #[test]
    fn parse_run_args_with_flags() {
        let args = vec![
            "run".to_string(),
            "Cargo.toml".to_string(),
            "--dump-values".to_string(),
            "--jit".to_string(),
        ];
        let parsed = parse_run_args_from(args).expect("args should parse");
        assert!(parsed.dump_values);
        assert_eq!(parsed.backend, ExecBackend::Jit);
    }

    #[test]
    fn parse_run_args_with_backend_jit() {
        let args = vec![
            "run".to_string(),
            "Cargo.toml".to_string(),
            "--backend".to_string(),
            "jit".to_string(),
        ];
        let parsed = parse_run_args_from(args).expect("args should parse");
        assert_eq!(parsed.backend, ExecBackend::Jit);
    }

    #[test]
    fn parse_run_args_rejects_noncanonical_backend_alias() {
        let args = vec![
            "run".to_string(),
            "Cargo.toml".to_string(),
            "--backend".to_string(),
            "vm".to_string(),
        ];
        assert!(parse_run_args_from(args).is_none());
    }

    #[test]
    fn parse_runner_bootstrap_flags() {
        let args = vec![
            "run".to_string(),
            "Cargo.toml".to_string(),
            "--diagnostic-format".to_string(),
            "json".to_string(),
            "--profile".to_string(),
            "linux-stdio".to_string(),
            "--dump-bootstrap".to_string(),
        ];
        let parsed = parse_run_args_from(args).expect("args should parse");
        assert!(parsed.dump_bootstrap);
        assert_eq!(parsed.diagnostic_format, DiagnosticFormat::Json);
        assert_eq!(parsed.bootstrap.profile.as_deref(), Some("linux-stdio"));
    }

    #[test]
    fn reject_unknown_flags() {
        let args = vec![
            "run".to_string(),
            "Cargo.toml".to_string(),
            "--unknown".to_string(),
        ];
        assert!(parse_run_args_from(args).is_none());
    }

    #[test]
    fn reject_bootstrap_flag_missing_value() {
        let args = vec![
            "run".to_string(),
            "Cargo.toml".to_string(),
            "--profile".to_string(),
        ];
        assert!(parse_run_args_from(args).is_none());
    }

    #[test]
    fn format_variant_value_preserves_date_payloads() {
        let value = Variant::from_date_f64(46_081.0);
        assert_eq!(format_variant_value(&value), "f64:46081");
    }

    #[test]
    fn format_variant_value_preserves_single_payloads() {
        let value = Variant::from_f32(0.3335753);
        assert_eq!(format_variant_value(&value), "f64:0.3335753083229065");
    }

    #[test]
    fn parse_run_project_args_with_entry_override() {
        let args = vec![
            "run-project".to_string(),
            ".".to_string(),
            "--entry".to_string(),
            "Startup.Boot".to_string(),
            "--diagnostic-format".to_string(),
            "json".to_string(),
            "--profile".to_string(),
            "windows-stdio".to_string(),
            "--jit".to_string(),
        ];
        let parsed = parse_run_project_args_from(args).expect("args should parse");
        assert_eq!(parsed.entry_point_override.as_deref(), Some("Startup.Boot"));
        assert_eq!(parsed.bootstrap.profile.as_deref(), Some("windows-stdio"));
        assert_eq!(parsed.backend, ExecBackend::Jit);
        assert_eq!(parsed.diagnostic_format, DiagnosticFormat::Json);
        assert_eq!(parsed.input_path, Some(PathBuf::from(".")));
    }

    #[test]
    fn parse_native_executable_build_target() {
        let parsed = parse_build_args_from(
            [
                "build",
                "Hello.basproj",
                "--target",
                "Exe",
                "--out-dir",
                "out",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        )
        .expect("Exe target");
        assert!(parsed.native_executable);
        assert!(!parsed.native_library && !parsed.oximage);
    }

    #[test]
    fn parse_build_args_for_wrapped_com_server() {
        let args = vec![
            "build".to_string(),
            "demo.basproj".to_string(),
            "--target".to_string(),
            "WrappedComServer".to_string(),
            "--out-dir".to_string(),
            "target/calcvba-build/demo".to_string(),
            "--diagnostic-format".to_string(),
            "json".to_string(),
        ];
        let parsed = parse_build_args_from(args).expect("args should parse");
        assert_eq!(parsed.project_path, PathBuf::from("demo.basproj"));
        assert_eq!(parsed.out_dir, PathBuf::from("target/calcvba-build/demo"));
        assert_eq!(parsed.diagnostic_format, DiagnosticFormat::Json);
    }

    #[test]
    fn accept_bundle_compatibility_spelling_as_oximage_target() {
        let args = vec![
            "build".to_string(),
            "demo.basproj".to_string(),
            "--target".to_string(),
            "Bundle".to_string(),
            "--out-dir".to_string(),
            "target/calcvba-build/demo".to_string(),
        ];
        assert!(
            parse_build_args_from(args)
                .expect("Bundle is an OxImage target")
                .oximage
        );
    }

    #[test]
    fn reject_unknown_diagnostic_format() {
        let args = vec![
            "run".to_string(),
            "Cargo.toml".to_string(),
            "--diagnostic-format".to_string(),
            "sarif".to_string(),
        ];
        assert!(parse_run_args_from(args).is_none());
    }

    #[test]
    fn format_scalar_variants() {
        assert_eq!(format_variant_value(&Variant::from_i32(42)), "i32:42");
        assert_eq!(format_variant_value(&Variant::from_bool(true)), "bool:true");
        assert_eq!(format_variant_value(&Variant::empty()), "empty");
    }
}
