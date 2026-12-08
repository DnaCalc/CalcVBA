//! `debug`: run VBA source files on VM3 with the in-process debug agent; `dap`: the debug
//! adapter (Debug Adapter Protocol on stdin/stdout) that launches or attaches to `debug` hosts.

use std::path::Path;

use calcvba_bind::frame_code::{FrameCompileError, FrameInput};
use calcvba_debug_agent::standalone::{self, Connection, DebugProgram};
use calcvba_debug_agent::{DebugCompiler, ModuleSource};
use calcvba_debug_wire::{Rendezvous, RunOutcome, new_token, rendezvous_path};
use calcvba_engine::{Engine, HostConfig};
use calcvba_ir::source_map::{FrameCode, SourceMap};
use calcvba_ir::{CalcProgram, FuncId};
use calcvba_symbol::manifest::{
    ModuleAttributes, ModuleKind, ModuleUnit, ProjectKind, SymbolProjectManifest,
};

const USAGE: &str = "usage: calcvba-cli debug <module.bas|module.cls>... [--entry [Module.]Procedure] [--stop-on-entry] (--listen [127.0.0.1:port] [--no-wait] | --connect 127.0.0.1:port)\n       calcvba-cli dap";

struct Args {
    files: Vec<String>,
    entry: Option<String>,
    stop_on_entry: bool,
    listen: Option<String>,
    no_wait: bool,
    connect: Option<String>,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut parsed = Args {
        files: Vec::new(),
        entry: None,
        stop_on_entry: false,
        listen: None,
        no_wait: false,
        connect: None,
    };
    let mut iter = args.iter().peekable();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--entry" => parsed.entry = Some(iter.next().ok_or(USAGE)?.clone()),
            "--stop-on-entry" => parsed.stop_on_entry = true,
            "--no-wait" => parsed.no_wait = true,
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
    if parsed.files.is_empty() || parsed.listen.is_some() == parsed.connect.is_some() {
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

fn read_module(file: &str) -> Result<(ModuleUnit, ModuleSource), String> {
    let path = Path::new(file)
        .canonicalize()
        .map_err(|error| format!("cannot read {file}: {error}"))?;
    let bytes = std::fs::read(&path).map_err(|error| format!("cannot read {file}: {error}"))?;
    let text = String::from_utf8(bytes)
        .unwrap_or_else(|error| error.into_bytes().iter().map(|&b| char::from(b)).collect());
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

fn run(args: &[String]) -> Result<RunOutcome, String> {
    let args = parse(args)?;
    let mut units = Vec::new();
    let mut sources = Vec::new();
    for file in &args.files {
        let (unit, source) = read_module(file)?;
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
    let engine = Engine::new(HostConfig::default());
    let (program, map) = engine
        .compile_with_source_map(&manifest)
        .map_err(|diagnostic| diagnostic.diagnostic().render_human())?;
    let entry = match &args.entry {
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
            let token = std::env::var("CALCVBA_DEBUG_TOKEN").unwrap_or_else(|_| new_token());
            let program_name = name.clone();
            let wait = !args.no_wait;
            let verb = if wait { "waits for" } else { "runs, open to" };
            Connection::Listen {
                addr: addr.clone(),
                token: Some(token.clone()),
                wait,
                announce: Box::new(move |bound| {
                    let rendezvous = Rendezvous {
                        pid,
                        port: bound.port(),
                        token,
                        program: program_name,
                    };
                    if let Err(error) = rendezvous.write() {
                        eprintln!("calcvba-cli debug: cannot write the rendezvous file: {error}");
                    }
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
    let _ = std::fs::remove_file(rendezvous_path(pid));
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
