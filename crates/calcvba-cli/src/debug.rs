//! `debug`: run VBA source files, or a `.basproj` with the projects it references, on VM3 with
//! the in-process debug agent; `dap`: the debug adapter (Debug Adapter Protocol on
//! stdin/stdout) that launches or attaches to `debug` hosts.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use calcvba_bind::frame_code::{FrameCompileError, FrameInput};
use calcvba_debug_agent::hosted::Options;
use calcvba_debug_agent::standalone::{self, Connection, DebugProgram};
use calcvba_debug_agent::{DebugCompiler, Launch, LaunchedDebugger, ModuleSource};
use calcvba_debug_wire::RunOutcome;
use calcvba_engine::{
    Engine, HostConfig,
    runner::{RunnerBootstrapOptions, resolve_runner_bootstrap},
};
use calcvba_host::{Backend, BoundProcedure, OwnedSession, ProcedureKind, Visibility};
use calcvba_ir::source_map::{FrameCode, SourceMap};
use calcvba_ir::{CalcProgram, FuncId};
use calcvba_language_service::Workspace;
use calcvba_symbol::manifest::{
    ModuleAttributes, ModuleKind, ModuleUnit, ProjectKind, SymbolProjectManifest,
};

const USAGE: &str = "usage: calcvba-cli debug <module.bas|module.cls>... [--entry [Module.]Procedure | --design] [--stop-on-entry] [--texts texts.json|-] (--listen [127.0.0.1:port] [--no-wait] | --connect 127.0.0.1:port)\n       calcvba-cli debug <project.basproj> [--entry [Module.]Procedure | --design] [--stop-on-entry] [--texts texts.json|-] --connect 127.0.0.1:port\n       calcvba-cli dap";

struct Args {
    files: Vec<String>,
    entry: Option<String>,
    /// No run: the VBE's design mode, for the Immediate window and watches.
    design: bool,
    stop_on_entry: bool,
    /// A file (`-`: stdin) holding a JSON array of `{path, text}`: the editor's text of those
    /// files, run in place of what the files hold.
    texts: Option<String>,
    listen: Option<String>,
    no_wait: bool,
    connect: Option<String>,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut parsed = Args {
        files: Vec::new(),
        entry: None,
        design: false,
        stop_on_entry: false,
        texts: None,
        listen: None,
        no_wait: false,
        connect: None,
    };
    let mut iter = args.iter().peekable();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--entry" => parsed.entry = Some(iter.next().ok_or(USAGE)?.clone()),
            "--stop-on-entry" => parsed.stop_on_entry = true,
            "--design" => parsed.design = true,
            "--no-wait" => parsed.no_wait = true,
            "--texts" => parsed.texts = Some(iter.next().ok_or(USAGE)?.clone()),
            "--connect" => parsed.connect = Some(iter.next().ok_or(USAGE)?.clone()),
            "--listen" => {
                parsed.listen = Some(match iter.peek() {
                    Some(next) if !next.starts_with("--") && next.contains(':') => {
                        iter.next().expect("peeked").clone()
                    }
                    _ => "127.0.0.1:0".to_string(),
                });
            }
            other if other.starts_with("--") => return Err(format!("unknown option {other}")),
            file => parsed.files.push(file.to_string()),
        }
    }
    if parsed.files.is_empty()
        || parsed.listen.is_some() == parsed.connect.is_some()
        || (parsed.design && parsed.entry.is_some())
    {
        return Err(USAGE.into());
    }
    Ok(parsed)
}

/// The `Attribute VB_Name = "..."` of an exported module, else the file stem.
fn module_name(path: &Path, text: &str) -> String {
    text.lines()
        .filter_map(|line| line.trim().strip_prefix("Attribute VB_Name"))
        .filter_map(|rest| rest.split('"').nth(1))
        .next()
        .map(str::to_string)
        .unwrap_or_else(|| {
            path.file_stem().map_or_else(
                || "Module1".into(),
                |stem| stem.to_string_lossy().into_owned(),
            )
        })
}

/// The file as the host names it: canonical when it exists.
fn file_key(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// The `--texts` file (`-`: stdin): each file's text as the editor has it.
fn read_texts(file: &str) -> Result<Vec<(PathBuf, String)>, String> {
    let json = match file {
        "-" => std::io::read_to_string(std::io::stdin()),
        file => std::fs::read_to_string(file),
    }
    .map_err(|error| format!("cannot read {file}: {error}"))?;
    let items: Vec<serde_json::Value> =
        serde_json::from_str(&json).map_err(|error| format!("{file}: {error}"))?;
    items
        .iter()
        .map(|item| {
            let path = item.get("path").and_then(serde_json::Value::as_str);
            let text = item.get("text").and_then(serde_json::Value::as_str);
            match (path, text) {
                (Some(path), Some(text)) => Ok((file_key(Path::new(path)), text.to_string())),
                _ => Err(format!("{file}: each item is {{\"path\", \"text\"}}")),
            }
        })
        .collect()
}

fn read_module(
    file: &str,
    texts: &[(PathBuf, String)],
) -> Result<(ModuleUnit, ModuleSource), String> {
    let path = Path::new(file)
        .canonicalize()
        .map_err(|error| format!("cannot read {file}: {error}"))?;
    let text = match texts.iter().find(|(own, _)| *own == path) {
        Some((_, text)) => text.clone(),
        None => {
            let bytes =
                std::fs::read(&path).map_err(|error| format!("cannot read {file}: {error}"))?;
            String::from_utf8(bytes)
                .unwrap_or_else(|error| error.into_bytes().iter().map(|&b| char::from(b)).collect())
        }
    };
    let name = module_name(&path, &text);
    let kind = if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cls"))
    {
        ModuleKind::Class
    } else {
        ModuleKind::Procedural
    };
    Ok((
        ModuleUnit {
            module_name: name.clone(),
            module_kind: kind,
            attributes: ModuleAttributes::named(&name),
            source: text.clone(),
        },
        ModuleSource {
            unit: 0,
            name,
            path: Some(path.to_string_lossy().into_owned()),
            text,
        },
    ))
}

/// The standalone host's compiler while debugging: the one project, kept up to date with edits.
struct Compiler<'e> {
    engine: &'e Engine,
    manifest: SymbolProjectManifest,
}

impl Compiler<'_> {
    fn with_edits(&self, edits: &[(&str, &str)]) -> SymbolProjectManifest {
        let mut manifest = self.manifest.clone();
        for (name, text) in edits {
            if let Some(module) = manifest
                .modules
                .iter_mut()
                .find(|module| module.module_name.eq_ignore_ascii_case(name))
            {
                module.source = (*text).to_string();
            }
        }
        manifest
    }
}

impl DebugCompiler for Compiler<'_> {
    fn compile_in_frame(
        &mut self,
        _unit: usize,
        program: &CalcProgram,
        map: &SourceMap,
        func: FuncId,
        input: FrameInput<'_>,
    ) -> Result<FrameCode, FrameCompileError> {
        self.engine
            .compile_in_frame(&self.manifest, program, map, func, input)
    }

    fn compile_in_project(
        &mut self,
        _unit: usize,
        program: &CalcProgram,
        input: FrameInput<'_>,
    ) -> Result<FrameCode, FrameCompileError> {
        self.engine
            .compile_in_project(&self.manifest, program, input)
    }

    fn compile_edit(
        &mut self,
        _unit: usize,
        edits: &[(&str, &str)],
        linked: &CalcProgram,
    ) -> Result<(CalcProgram, SourceMap), String> {
        self.engine
            .compile_edit_with_source_map(&self.with_edits(edits), linked)
            .map_err(|diagnostic| diagnostic.diagnostic().render_human())
    }

    fn edited(&mut self, _unit: usize, edits: &[(&str, &str)]) {
        self.manifest = self.with_edits(edits);
    }
}

/// The procedure a launch runs: the one `--entry` names, else the project file's startup
/// procedure, else the project's `Sub Main`. It is one the host can run: a Sub or Function of
/// a standard module with no parameters. `--entry` may name a Private one, which the VBE's Run
/// Sub runs when the caret is in it (cvr1 15:29 finding 14); a bare name is the Public one,
/// when a module has one.
fn project_entry(
    session: &OwnedSession,
    entry: Option<&str>,
    startup: Option<&str>,
) -> Result<BoundProcedure, String> {
    let named = entry.or(startup);
    let (module, name) = match named.map(|entry| entry.split_once('.').ok_or(entry)) {
        Some(Ok((module, name))) => (Some(module), name),
        Some(Err(name)) => (None, name),
        None => (None, "Main"),
    };
    let found: Vec<_> = session
        .procedures()
        .filter(|procedure| {
            procedure.name.eq_ignore_ascii_case(name)
                && module.is_none_or(|module| procedure.module.eq_ignore_ascii_case(module))
                && procedure.parameters.is_empty()
                && match entry {
                    None => procedure.kind == ProcedureKind::Sub,
                    Some(_) => {
                        matches!(procedure.kind, ProcedureKind::Sub | ProcedureKind::Function)
                    }
                }
        })
        .collect();
    let public: Vec<_> = found
        .iter()
        .copied()
        .filter(|procedure| procedure.visibility == Visibility::Public)
        .collect();
    let found = if public.is_empty() && entry.is_some() {
        found
    } else {
        public
    };
    match (found.as_slice(), named) {
        ([procedure], _) => session
            .bind_procedure(procedure)
            .map_err(|error| error.to_string()),
        ([], None) => Err("no Sub Main: pass --entry [Module.]Procedure".into()),
        ([], Some(named)) => Err(format!(
            "no {} {named} without parameters",
            match entry {
                None => "public procedure",
                Some(_) => "procedure",
            }
        )),
        (_, _) => Err(format!(
            "{name} is a procedure of more than one module: pass --entry Module.{name}"
        )),
    }
}

/// Debug a `.basproj` the adapter launched: the project and the projects it references,
/// directly or not, with its conditional constants, compiled as calcvba-service compiles it
/// (class files' export headers read as blank lines), in a host session under the agent.
fn run_project(args: &Args, project_file: &Path) -> Result<RunOutcome, String> {
    let Some(addr) = args.connect.clone() else {
        return Err("a .basproj is debugged as the adapter launches it: --connect".into());
    };
    let token = std::env::var("CALCVBA_DEBUG_TOKEN")
        .map_err(|_| "--connect needs CALCVBA_DEBUG_TOKEN from the adapter")?;
    let texts = match &args.texts {
        Some(file) => read_texts(file)?,
        None => Vec::new(),
    };
    let mut workspace = Workspace::new();
    let loaded = workspace
        .load_project_file(project_file)
        .map_err(|error| format!("cannot load {}: {error}", project_file.display()))?;
    let project = *loaded.last().ok_or("the project file holds no project")?;
    for (path, text) in &texts {
        let solution = workspace.current_solution();
        let modules: Vec<_> = solution
            .projects()
            .into_iter()
            .flat_map(|owner| solution.modules(owner))
            .filter(|&module| {
                solution
                    .module_file(module)
                    .is_some_and(|file| file_key(file) == *path)
            })
            .collect();
        if modules.is_empty() {
            return Err(format!(
                "no module of {} is read from {}",
                project_file.display(),
                path.display()
            ));
        }
        for module in modules {
            workspace
                .set_module_text(module, text, 1)
                .map_err(|error| error.to_string())?;
        }
    }
    let solution = workspace.current_solution();
    let mut paths = Vec::new();
    let mut documents = Vec::new();
    for owner in solution.project_closure(project) {
        for module in solution.modules(owner) {
            let Some(name) = solution.module_name(module) else {
                continue;
            };
            let key = if owner == project {
                name.to_string()
            } else {
                format!("{}.{name}", solution.project_name(owner))
            };
            if let Some(file) = solution.module_file(module) {
                paths.push((key.clone(), file.to_string_lossy().into_owned()));
            }
            if let Some(text) = solution.module_text(module) {
                documents.push((key, text.to_string()));
            }
        }
    }
    let described =
        calcvba_project::load_basproj(project_file).map_err(|err| err.to_diagnostic().message)?;
    let engine = debug_engine(project_file.parent(), Some(&described))?;
    let module = calcvba_host::Module::load_project_graph_for_debugging(
        &solution.compiler_closure(project),
        solution.type_libraries(),
        solution.portability_mode(project),
    )
    .map_err(|error| error.to_string())?
    .with_host(engine.host_services());
    let session = Rc::new(
        module
            .into_session(Backend::Interpreter)
            .map_err(|error| error.to_string())?,
    );
    let entry = if args.design {
        None
    } else {
        Some(project_entry(
            &session,
            args.entry.as_deref(),
            solution.project_entry_point(project),
        )?)
    };
    let debugger = LaunchedDebugger::connect(
        Rc::clone(&session),
        Options {
            host: "calcvba-cli".into(),
            program: project_file.display().to_string(),
            paths,
            texts: documents,
            ..Options::default()
        },
        Launch {
            addr,
            token,
            stop_on_entry: args.stop_on_entry,
        },
    )
    .map_err(|error| error.to_string())?;
    let outcome = match entry {
        None => {
            debugger.serve_design();
            RunOutcome::Completed
        }
        Some(entry) => {
            debugger.configure();
            let result = session.call_bound(&entry, &[], u64::MAX);
            let reset = debugger.reset_asked();
            match result {
                Ok(_) => RunOutcome::Completed,
                // `End` ends the run as it completes; the IDE's Reset ends it unfinished.
                Err(calcvba_host::Error::Ended) if reset => RunOutcome::Terminated,
                Err(calcvba_host::Error::Ended) => RunOutcome::Completed,
                Err(calcvba_host::Error::Runtime {
                    number,
                    description,
                    ..
                }) => RunOutcome::Error {
                    number,
                    description,
                },
                Err(error) => RunOutcome::Failed {
                    message: error.to_string(),
                },
            }
        }
    };
    debugger.exited(outcome.clone());
    Ok(outcome)
}

/// The engine `run` and `run-project` would use for this source, so that a program under the
/// debugger has the same files, environment, components and libraries.
fn debug_engine(
    folder: Option<&Path>,
    project: Option<&calcvba_project::LoadedProject>,
) -> Result<Engine, String> {
    let env = |key: &str| std::env::var(key).ok();
    let options = RunnerBootstrapOptions::default();
    let resolved = match project {
        Some(project) => crate::resolve_project_runner_bootstrap(project, &options, env),
        None => resolve_runner_bootstrap(&options, env),
    }?;
    let mut engine = Engine::new(HostConfig::default());
    engine.set_runtime_profile(resolved.runtime_profile);
    engine.set_host_policy(resolved.policy);
    crate::apply_policy(
        &mut engine,
        folder,
        project.is_some_and(|project| {
            project.manifest.project_kind == calcvba_project::manifest::ProjectKind::Host
        }),
        project.is_some_and(|project| {
            project.conditional_compilation_target.host
                == calcvba_symbol::cond_comp::ConditionalCompilationHost::Mac
        }),
    );
    Ok(engine)
}

fn run(args: &[String]) -> Result<RunOutcome, String> {
    let args = parse(args)?;
    if let [file] = args.files.as_slice()
        && Path::new(file)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("basproj"))
    {
        return run_project(&args, &file_key(Path::new(file)));
    }
    let texts = match &args.texts {
        Some(file) => read_texts(file)?,
        None => Vec::new(),
    };
    let mut units = Vec::new();
    let mut sources = Vec::new();
    for file in &args.files {
        let (unit, source) = read_module(file, &texts)?;
        units.push(unit);
        sources.push(source);
    }
    let manifest = SymbolProjectManifest {
        project_name: "VBAProject".into(),
        project_kind: ProjectKind::Source,
        modules: units,
        references: Vec::new(),
        reference_projects: Vec::new(),
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    let engine = debug_engine(
        args.files.first().and_then(|file| Path::new(file).parent()),
        None,
    )?;
    let (program, map) = engine
        .compile_with_source_map(&manifest)
        .map_err(|diagnostic| diagnostic.diagnostic().render_human())?;
    let entry = match &args.entry {
        None if args.design => None,
        None => {
            if program.entry.is_none() {
                return Err("no Sub Main: pass --entry [Module.]Procedure".into());
            }
            None
        }
        Some(entry) => {
            let (module, procedure) = match entry.split_once('.') {
                Some((module, procedure)) => (Some(module), procedure),
                None => (None, entry.as_str()),
            };
            let found = program.funcs.iter().enumerate().position(|(index, func)| {
                func.name.eq_ignore_ascii_case(procedure)
                    && module.is_none_or(|module| {
                        map.func(FuncId(index))
                            .and_then(|source| map.modules.get(source.module() as usize))
                            .is_some_and(|source| source.name.eq_ignore_ascii_case(module))
                    })
            });
            Some(FuncId(
                found.ok_or_else(|| format!("no procedure {entry}"))?,
            ))
        }
    };
    let pid = std::process::id();
    let name = args.files.join(" ");
    let connection = match (&args.listen, &args.connect) {
        (Some(addr), _) => {
            let wait = !args.no_wait;
            let verb = if wait { "waits for" } else { "runs, open to" };
            Connection::Listen {
                addr: addr.clone(),
                token: std::env::var("CALCVBA_DEBUG_TOKEN").ok(),
                wait,
                announce: Box::new(move |bound| {
                    eprintln!("calcvba-cli debug: process {pid} {verb} a debugger on {bound}");
                }),
            }
        }
        (None, Some(addr)) => Connection::Connect {
            addr: addr.clone(),
            token: std::env::var("CALCVBA_DEBUG_TOKEN")
                .map_err(|_| "--connect needs CALCVBA_DEBUG_TOKEN from the adapter")?,
        },
        (None, None) => return Err(USAGE.into()),
    };
    let host = engine.host_services();
    let outcome = standalone::run(
        DebugProgram {
            program: &program,
            map: &map,
            sources,
            entry,
            design: args.design,
            stop_on_entry: args.stop_on_entry,
            name,
            compiler: Some(Box::new(Compiler {
                engine: &engine,
                manifest: manifest.clone(),
            })),
        },
        &*host,
        connection,
    );
    outcome.map_err(|error| error.to_string())
}

pub fn debug(args: &[String]) {
    match run(args) {
        Ok(RunOutcome::Completed | RunOutcome::Terminated) => {}
        Ok(RunOutcome::Error {
            number,
            description,
        }) => {
            eprintln!("calcvba-cli debug: run-time error {number}: {description}");
            std::process::exit(1);
        }
        Ok(RunOutcome::Failed { message }) => {
            eprintln!("calcvba-cli debug: {message}");
            std::process::exit(1);
        }
        Err(message) => {
            eprintln!("calcvba-cli debug: {message}");
            std::process::exit(2);
        }
    }
}

pub fn dap() {
    let host = std::env::current_exe().unwrap_or_else(|_| "calcvba-cli".into());
    let config = calcvba_dap::AdapterConfig {
        host,
        host_args: vec!["debug".into()],
    };
    if let Err(error) = calcvba_dap::serve(std::io::stdin(), std::io::stdout(), config) {
        eprintln!("calcvba-cli dap: {error}");
        std::process::exit(1);
    }
}
