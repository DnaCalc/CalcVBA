//! The agent on the owning thread, driven over an in-memory link by a scripted adapter thread.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use calcvba_bind::frame_code::{FrameCompileError, FrameInput, compile_in_frame};
use calcvba_bind::{bind_program_with_source_map_keeping_imports, bind_projects_with_source_map};
use calcvba_debug_agent::{AgentHost, DebugCompiler, Inbound, Link, ModuleSource, Session};
use calcvba_debug_wire::{
    Command, ErrorCode, EvaluateContext, Event, Message, ModuleEdit, Reply, Request, RunOutcome,
    SourceBreakpoint, StopReason, WireError, revision_text,
};
use calcvba_hal::HostPolicy;
use calcvba_hal::adapters::null::NullHostServices;
use calcvba_ir::elaborate::{ElaborateOptions, elaborate_with_source_map};
use calcvba_ir::source_map::{FrameCode, SourceMap};
use calcvba_ir::{CalcProgram, FuncId};
use calcvba_symbol::manifest::{
    ModuleAttributes, ModuleKind, ModuleUnit, ProjectKind, ProjectReference,
    ReferencedProjectManifest, SymbolProjectManifest,
};
use calcvba_symbol::provider::TypeLibResolver;
use calcvba_vm3::Vm3;
use calcvba_vm3::debug::DebugPauseHandle;

struct NullTypeLibs;

impl TypeLibResolver for NullTypeLibs {
    fn resolve(
        &self,
        _request: &calcvba_com::TypeLibResolveRequest,
    ) -> Option<calcvba_com::TypeLibMetadataBlob> {
        None
    }
}

type Modules = &'static [(&'static str, ModuleKind, &'static str)];

/// Linked projects, referenced first: each project references every project before it.
type Projects = &'static [(&'static str, Modules)];

fn module_units(modules: Modules) -> Vec<ModuleUnit> {
    modules
        .iter()
        .map(|(name, kind, source)| ModuleUnit {
            module_name: (*name).into(),
            module_kind: *kind,
            attributes: ModuleAttributes::named(*name),
            source: (*source).into(),
        })
        .collect()
}

fn compile_closure(projects: Projects) -> Vec<(SymbolProjectManifest, CalcProgram, SourceMap)> {
    let closure: Vec<SymbolProjectManifest> = projects
        .iter()
        .enumerate()
        .map(|(index, (name, modules))| SymbolProjectManifest {
            project_name: (*name).into(),
            project_kind: if index + 1 == projects.len() {
                ProjectKind::Source
            } else {
                ProjectKind::Library
            },
            modules: module_units(modules),
            references: projects[..index]
                .iter()
                .map(|(name, _)| ProjectReference::Project {
                    referenced_project_name: (*name).into(),
                })
                .collect(),
            reference_projects: projects[..index]
                .iter()
                .map(|(name, modules)| ReferencedProjectManifest {
                    project_name: (*name).into(),
                    project_kind: ProjectKind::Library,
                    modules: module_units(modules),
                    conditional_constants: BTreeMap::new(),
                    conditional_compilation_target: None,
                })
                .collect(),
            conditional_constants: BTreeMap::new(),
            conditional_compilation_target: Default::default(),
            codepage: None,
        })
        .collect();
    bind_projects_with_source_map(&closure, &NullTypeLibs)
        .expect("bind")
        .iter()
        .zip(closure.clone())
        .map(|(core, manifest)| {
            let (program, map) =
                elaborate_with_source_map(core, &ElaborateOptions::default()).expect("elaborate");
            (manifest, program, map.expect("source map"))
        })
        .collect()
}

fn compile(modules: Modules) -> (CalcProgram, SourceMap) {
    let projects: Projects = Box::leak(Box::new([("Proj", modules)]));
    let (_, program, map) = compile_closure(projects).pop().unwrap();
    (program, map)
}

/// The test host's compiler: each linked unit's manifest, kept up to date with edits.
struct Manifests(Vec<SymbolProjectManifest>);

impl DebugCompiler for Manifests {
    fn compile_in_frame(
        &mut self,
        unit: usize,
        program: &CalcProgram,
        map: &SourceMap,
        func: FuncId,
        input: FrameInput<'_>,
    ) -> Result<FrameCode, FrameCompileError> {
        compile_in_frame(
            &self.0[unit],
            &NullTypeLibs,
            program,
            map,
            func,
            input,
            &ElaborateOptions::default(),
        )
    }

    fn project_unit(&self) -> usize {
        self.0.len() - 1
    }

    fn compile_in_project(
        &mut self,
        unit: usize,
        program: &CalcProgram,
        input: FrameInput<'_>,
    ) -> Result<FrameCode, FrameCompileError> {
        calcvba_bind::frame_code::compile_in_project(
            &self.0[unit],
            &NullTypeLibs,
            program,
            input,
            &ElaborateOptions::default(),
        )
    }

    fn compile_edit(
        &mut self,
        unit: usize,
        edits: &[(&str, &str)],
        linked: &CalcProgram,
    ) -> Result<(CalcProgram, SourceMap), String> {
        let mut manifest = self.0[unit].clone();
        apply(&mut manifest, edits);
        let core =
            bind_program_with_source_map_keeping_imports(&manifest, &NullTypeLibs, &linked.imports)
                .map_err(|error| error.to_string())?;
        let (program, map) = elaborate_with_source_map(&core, &ElaborateOptions::default())
            .map_err(|error| error.to_string())?;
        Ok((program, map.ok_or("no source map")?))
    }

    fn edited(&mut self, unit: usize, edits: &[(&str, &str)]) {
        apply(&mut self.0[unit], edits);
    }
}

fn apply(manifest: &mut SymbolProjectManifest, edits: &[(&str, &str)]) {
    for (name, text) in edits {
        if let Some(module) = manifest
            .modules
            .iter_mut()
            .find(|module| module.module_name.eq_ignore_ascii_case(name))
        {
            module.source = (*text).to_string();
        }
    }
}

/// The adapter's side of an in-memory link.
struct Adapter {
    requests: Sender<Inbound>,
    replies: Receiver<Message>,
    pause: DebugPauseHandle,
    next: u64,
    events: Vec<Event>,
}

impl Adapter {
    fn send(&mut self, command: Command) -> u64 {
        self.next += 1;
        self.requests
            .send(Inbound::Request(Request {
                id: self.next,
                command,
            }))
            .unwrap();
        // The transport's waker: the owning thread looks at its inbox at the next statement.
        self.pause.request();
        self.next
    }

    fn call(&mut self, command: Command) -> Result<Reply, WireError> {
        let id = self.send(command);
        self.response(id)
    }

    /// The response to request `id`, keeping the events before it.
    fn response(&mut self, id: u64) -> Result<Reply, WireError> {
        loop {
            match self
                .replies
                .recv_timeout(Duration::from_secs(20))
                .expect("a reply")
            {
                Message::Response(response) if response.id == id => {
                    return response.into_result();
                }
                Message::Event(event) => self.events.push(event.event),
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    fn event(&mut self) -> Event {
        if !self.events.is_empty() {
            return self.events.remove(0);
        }
        match self
            .replies
            .recv_timeout(Duration::from_secs(20))
            .expect("an event")
        {
            Message::Event(event) => event.event,
            other => panic!("unexpected {other:?}"),
        }
    }
}

fn breakpoints(module: u64, lines: &[u32], revision: String) -> Command {
    Command::SetBreakpoints {
        module,
        revision,
        breakpoints: lines
            .iter()
            .map(|&line| SourceBreakpoint {
                line,
                column: None,
                condition: None,
                hit_condition: None,
            })
            .collect(),
    }
}

/// Run `Sub Main` of `source` under the agent while `script` plays the adapter on another
/// thread; returns the script's result and the outcome the agent reported.
fn debug<T: Send + 'static>(
    source: &'static str,
    script: impl FnOnce(&mut Adapter) -> T + Send + 'static,
) -> (T, RunOutcome) {
    let modules: Modules = Box::leak(Box::new([("Mod1", ModuleKind::Procedural, source)]));
    debug_project(modules, script)
}

fn debug_project<T: Send + 'static>(
    modules: Modules,
    script: impl FnOnce(&mut Adapter) -> T + Send + 'static,
) -> (T, RunOutcome) {
    let projects: Projects = Box::leak(Box::new([("Proj", modules)]));
    debug_closure(projects, script)
}

/// [`debug`] over linked projects: runs `Sub Main` of the last one.
fn debug_closure<T: Send + 'static>(
    projects: Projects,
    script: impl FnOnce(&mut Adapter) -> T + Send + 'static,
) -> (T, RunOutcome) {
    debug_closure_with_budget(projects, None, script)
}

fn debug_closure_with_budget<T: Send + 'static>(
    projects: Projects,
    steps: Option<u64>,
    script: impl FnOnce(&mut Adapter) -> T + Send + 'static,
) -> (T, RunOutcome) {
    let services = NullHostServices::new(HostPolicy::default());
    debug_closure_on(&services, projects, steps, script)
}

fn debug_closure_on<T: Send + 'static>(
    services: &dyn calcvba_hal::HostServices,
    projects: Projects,
    steps: Option<u64>,
    script: impl FnOnce(&mut Adapter) -> T + Send + 'static,
) -> (T, RunOutcome) {
    let units = compile_closure(projects);
    let programs: Vec<&CalcProgram> = units.iter().map(|(_, program, _)| program).collect();
    let maps: Vec<Option<&SourceMap>> = units.iter().map(|(_, _, map)| Some(map)).collect();
    let mut vm = Vm3::link(&programs, services).unwrap();
    if let Some(steps) = steps {
        vm.set_execution_budget(steps);
    }
    let pause = vm.enable_debugging(&maps).unwrap();
    let (link, requests, replies) = Link::in_memory();
    let mut adapter = Adapter {
        requests,
        replies,
        pause: pause.clone(),
        next: 0,
        events: Vec::new(),
    };
    let sources = projects
        .iter()
        .enumerate()
        .flat_map(|(unit, (_, modules))| {
            modules.iter().map(move |(name, _, text)| ModuleSource {
                unit,
                name: (*name).into(),
                path: None,
                text: (*text).into(),
            })
        })
        .collect();
    let program = programs[programs.len() - 1];
    let session = Rc::new(RefCell::new(Session::new(
        Some(link),
        programs.clone(),
        maps,
        sources,
        pause,
    )));
    // The host's compiler for Immediate lines, watches and edits: it holds the manifests.
    session.borrow_mut().set_compiler(Box::new(Manifests(
        units
            .iter()
            .map(|(manifest, _, _)| manifest.clone())
            .collect(),
    )));
    let driver = std::thread::spawn(move || {
        let result = script(&mut adapter);
        let mut outcome = None;
        while outcome.is_none() {
            if let Event::Exited { outcome: o } = adapter.event() {
                outcome = Some(o);
            }
        }
        (result, outcome.unwrap())
    });
    session.borrow_mut().configure(&mut vm);
    vm.set_debug_host(Some(Box::new(AgentHost(Rc::clone(&session)))))
        .unwrap();
    let main = FuncId(
        program
            .funcs
            .iter()
            .position(|func| func.name.eq_ignore_ascii_case("Main"))
            .unwrap(),
    );
    let result = vm.invoke_function_values(main, Vec::new());
    let outcome = if vm.debug_take_terminated() {
        RunOutcome::Terminated
    } else {
        match result {
            Ok(_) => RunOutcome::Completed,
            Err(error) => RunOutcome::Failed {
                message: error.to_string(),
            },
        }
    };
    session.borrow_mut().exited(outcome);
    driver.join().unwrap()
}

const CALLS: &str = "Function Twice(v As Long) As Long\r\n    Twice = v * 2\r\nEnd Function\r\n\r\nSub Main()\r\n    Dim r As Long\r\n    Dim s As String\r\n    Dim x\r\n    s = \"a\"\"b\"\r\n    r = 3: x = 1.5\r\n    r = Twice(r)\r\n    Debug.Print r\r\nEnd Sub\r\n";

fn variables(adapter: &mut Adapter, frame: u64) -> Vec<(String, String, String)> {
    let Ok(Reply::Scopes { scopes }) = adapter.call(Command::Scopes { frame }) else {
        panic!("scopes")
    };
    assert_eq!(scopes[0].name, "Locals");
    let Ok(Reply::Variables { variables }) = adapter.call(Command::Variables {
        reference: scopes[0].reference,
        start: None,
        count: None,
    }) else {
        panic!("variables")
    };
    variables
        .into_iter()
        .map(|v| (v.name, v.value, v.type_name))
        .collect()
}

#[test]
fn a_breakpoint_stops_and_the_adapter_reads_the_stack_and_locals() {
    let (log, outcome) = debug(CALLS, |adapter| {
        let mut log = Vec::new();
        let Ok(Reply::Breakpoints { breakpoints }) =
            adapter.call(breakpoints(1, &[2, 4, 99], revision_text(CALLS)))
        else {
            panic!("breakpoints")
        };
        let range = breakpoints[0].range.as_ref().unwrap();
        log.push(format!(
            "bp {} line {} {}:{}-{}:{}",
            breakpoints[0].verified,
            range.line,
            range.line,
            range.column,
            range.end_line,
            range.end_column
        ));
        log.push(format!(
            "bp {} {:?}",
            breakpoints[1].verified, breakpoints[1].message
        ));
        log.push(format!(
            "bp {} {:?}",
            breakpoints[2].verified, breakpoints[2].message
        ));
        assert_eq!(adapter.call(Command::ConfigurationDone), Ok(Reply::Done));
        let Event::Stopped(stopped) = adapter.event() else {
            panic!("stopped")
        };
        assert_eq!(stopped.reason, StopReason::Breakpoint);
        assert_eq!(stopped.breakpoints, vec![breakpoints[0].id]);
        log.push(format!(
            "stopped at line {}",
            stopped.location.as_ref().unwrap().line
        ));
        let Ok(Reply::StackTrace { mut frames }) = adapter.call(Command::StackTrace) else {
            panic!("stack")
        };
        for frame in &frames {
            match frame.range.as_ref() {
                Some(range) => log.push(format!("frame {} line {}", frame.name, range.line)),
                None => log.push(format!("row {} id {}", frame.name, frame.id)),
            }
        }
        frames.retain(|frame| frame.id != 0);
        for (name, value, ty) in variables(adapter, frames[0].id) {
            log.push(format!("Twice: {name} = {value} As {ty}"));
        }
        for (name, value, ty) in variables(adapter, frames[1].id) {
            log.push(format!("Main: {name} = {value} As {ty}"));
        }
        let Ok(Reply::Evaluate { value }) = adapter.call(Command::Evaluate {
            expression: " S ".into(),
            frame: Some(frames[1].id),
            context: EvaluateContext::Watch,
        }) else {
            panic!("evaluate")
        };
        log.push(format!("? s = {}", value.value));
        let Ok(Reply::Evaluate { value }) = adapter.call(Command::Evaluate {
            expression: "v * 10".into(),
            frame: None,
            context: EvaluateContext::Watch,
        }) else {
            panic!("evaluate")
        };
        log.push(format!("? v * 10 = {} As {}", value.value, value.type_name));
        assert_eq!(adapter.call(Command::StepOut), Ok(Reply::Done));
        let Event::Stopped(stopped) = adapter.event() else {
            panic!("stopped")
        };
        log.push(format!(
            "{:?} at line {}",
            stopped.reason,
            stopped.location.as_ref().unwrap().line
        ));
        // Handles from the earlier pause are stale.
        let stale = adapter.call(Command::Scopes {
            frame: frames[1].id,
        });
        assert_eq!(stale.unwrap_err().code, ErrorCode::StaleHandle);
        assert_eq!(adapter.call(Command::Continue), Ok(Reply::Done));
        log
    });
    assert_eq!(outcome, RunOutcome::Completed);
    assert_eq!(
        log,
        [
            "bp true line 2 2:5-2:18",
            "bp false Some(\"Breakpoint not allowed on this line\")",
            "bp false Some(\"the module has 14 lines\")",
            "stopped at line 2",
            "frame Proj.Mod1.Twice line 2",
            "row [<Non-Basic Code>] id 0",
            "frame Proj.Mod1.Main line 11",
            "row [<Non-Basic Code>] id 0",
            "Twice: Mod1 =  As Mod1/Mod1",
            "Twice: v = 3 As Long",
            "Twice: Twice = 0 As Long",
            "Main: Mod1 =  As Mod1/Mod1",
            "Main: r = 3 As Long",
            "Main: s = \"a\"\"b\" As String",
            "Main: x = 1.5 As Variant/Double",
            "? s = \"a\"\"b\"",
            "? v * 10 = 30 As Long",
            "Step at line 12",
        ]
    );
}

#[test]
fn breakpoints_against_other_source_text_do_not_bind() {
    let (state, outcome) = debug(CALLS, |adapter| {
        let reply = adapter.call(breakpoints(
            1,
            &[2],
            revision_text("Sub Main()\r\nEnd Sub\r\n"),
        ));
        let unknown = adapter.call(breakpoints(9, &[1], revision_text(CALLS)));
        assert_eq!(adapter.call(Command::ConfigurationDone), Ok(Reply::Done));
        (reply, unknown)
    });
    assert_eq!(outcome, RunOutcome::Completed);
    let (Ok(Reply::Breakpoints { breakpoints }), Ok(Reply::Breakpoints { breakpoints: none })) =
        state
    else {
        panic!("breakpoints")
    };
    assert!(!breakpoints[0].verified);
    assert_eq!(
        breakpoints[0].message.as_deref(),
        Some("the module was compiled from different text; recompile to bind")
    );
    assert_eq!(
        none[0].message.as_deref(),
        Some("no compiled module with that id")
    );
}

const LIB_MODULE1: &str =
    "Function Twice(v As Long) As Long\r\n    Twice = v * 2\r\nEnd Function\r\n";
const APP_MODULE1: &str =
    "Sub Main()\r\n    Dim r As Long\r\n    r = Twice(21)\r\n    Debug.Print r\r\nEnd Sub\r\n";

/// cvr1 finding 16: two linked projects each have a `Module1`; a breakpoint names its module
/// by id and binds in that project only, and the module's revision is required.
#[test]
fn a_breakpoint_binds_in_the_project_its_module_id_names() {
    let projects: Projects = &[
        (
            "LibProj",
            &[("Module1", ModuleKind::Procedural, LIB_MODULE1)],
        ),
        (
            "AppProj",
            &[("Module1", ModuleKind::Procedural, APP_MODULE1)],
        ),
    ];
    let (log, outcome) = debug_closure(projects, |adapter| {
        let mut log = Vec::new();
        let Ok(Reply::Modules { modules }) = adapter.call(Command::Modules) else {
            panic!("modules")
        };
        for module in &modules {
            log.push(format!(
                "module {} {}.{}",
                module.id, module.project, module.name
            ));
        }
        let mut set = |module: u64, line: u32, text: &str| {
            let Ok(Reply::Breakpoints { breakpoints }) =
                adapter.call(breakpoints(module, &[line], revision_text(text)))
            else {
                panic!("breakpoints")
            };
            let state = &breakpoints[0];
            match &state.range {
                Some(range) => format!("bp {module}:{line} -> {}:{}", range.module, range.line),
                None => format!("bp {module}:{line} {:?}", state.message),
            }
        };
        // The other project's text: a module is not named by its name alone.
        log.push(set(1, 2, APP_MODULE1));
        log.push(set(1, 2, LIB_MODULE1));
        log.push(set(2, 3, APP_MODULE1));
        assert_eq!(adapter.call(Command::ConfigurationDone), Ok(Reply::Done));
        for _ in 0..2 {
            let Event::Stopped(stopped) = adapter.event() else {
                panic!("stopped")
            };
            let Ok(Reply::StackTrace { frames }) = adapter.call(Command::StackTrace) else {
                panic!("stack")
            };
            let frames: Vec<String> = frames
                .iter()
                .map(|frame| match frame.range.as_ref() {
                    Some(range) => format!("{} {}:{}", frame.name, range.module, range.line),
                    None => frame.name.clone(),
                })
                .collect();
            let at = stopped.location.unwrap();
            log.push(format!(
                "stopped {}:{} [{}]",
                at.module,
                at.line,
                frames.join(", ")
            ));
            let Ok(Reply::Source { text }) = adapter.call(Command::Source { module: at.module })
            else {
                panic!("source")
            };
            log.push(format!(
                "source {}",
                text.lines().nth(at.line as usize - 1).unwrap().trim()
            ));
            assert_eq!(adapter.call(Command::Continue), Ok(Reply::Done));
        }
        log
    });
    assert_eq!(outcome, RunOutcome::Completed);
    assert_eq!(
        log,
        [
            "module 1 LibProj.Module1",
            "module 2 AppProj.Module1",
            "bp 1:2 Some(\"the module was compiled from different text; recompile to bind\")",
            "bp 1:2 -> 1:2",
            "bp 2:3 -> 2:3",
            "stopped 2:3 [AppProj.Module1.Main 2:3, [<Non-Basic Code>]]",
            "source r = Twice(21)",
            "stopped 1:2 [LibProj.Module1.Twice 1:2, [<Non-Basic Code>], AppProj.Module1.Main 2:3, [<Non-Basic Code>]]",
            "source Twice = v * 2",
        ]
    );
}

const LOOP: &str =
    "Sub Main()\r\n    Dim i As Long\r\n    Do\r\n        i = i + 1\r\n    Loop\r\nEnd Sub\r\n";

#[test]
fn a_pause_request_stops_a_running_loop_and_terminate_ends_it() {
    let (log, outcome) = debug(LOOP, |adapter| {
        let mut log = Vec::new();
        assert_eq!(adapter.call(Command::ConfigurationDone), Ok(Reply::Done));
        // Not stopped yet: reads are refused.
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(
            adapter.call(Command::StackTrace).unwrap_err().code,
            ErrorCode::NotPaused
        );
        assert_eq!(adapter.call(Command::Pause), Ok(Reply::Done));
        let Event::Stopped(stopped) = adapter.event() else {
            panic!("stopped")
        };
        log.push(format!("{:?}", stopped.reason));
        let Ok(Reply::Evaluate { value }) = adapter.call(Command::Evaluate {
            expression: "i".into(),
            frame: None,
            context: EvaluateContext::Watch,
        }) else {
            panic!("evaluate")
        };
        log.push(format!(
            "i > 0: {}",
            value.value.parse::<i64>().unwrap() > 0
        ));
        assert_eq!(adapter.call(Command::Terminate), Ok(Reply::Done));
        log
    });
    assert_eq!(log, ["Pause", "i > 0: true"]);
    assert_eq!(outcome, RunOutcome::Terminated);
}

#[test]
fn a_pause_in_a_loop_with_no_statements_shows_the_loop_line() {
    // cvr1 finding 6: a loop whose body has no statement still stops for a pause, on one of the
    // lines the VBE steps through in it: `Do While` before each test, `Loop` after each pass.
    const EMPTY_LOOP: &str =
        "Public n As Long\r\nSub Main()\r\n    Do While n = 0\r\n    Loop\r\nEnd Sub\r\n";
    let (lines, outcome) = debug(EMPTY_LOOP, |adapter| {
        assert_eq!(adapter.call(Command::ConfigurationDone), Ok(Reply::Done));
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(adapter.call(Command::Pause), Ok(Reply::Done));
        let Event::Stopped(stopped) = adapter.event() else {
            panic!("stopped")
        };
        assert_eq!(stopped.reason, StopReason::Pause);
        let Ok(Reply::StackTrace { frames }) = adapter.call(Command::StackTrace) else {
            panic!("stack")
        };
        let lines = (
            stopped.location.as_ref().map(|range| range.line),
            frames[0].range.as_ref().map(|range| range.line),
        );
        assert_eq!(adapter.call(Command::Terminate), Ok(Reply::Done));
        lines
    });
    assert!(
        lines == (Some(3), Some(3)) || lines == (Some(4), Some(4)),
        "{lines:?}"
    );
    assert_eq!(outcome, RunOutcome::Terminated);
}

fn children(adapter: &mut Adapter, reference: u64) -> Vec<String> {
    let Ok(Reply::Variables { variables }) = adapter.call(Command::Variables {
        reference,
        start: None,
        count: None,
    }) else {
        panic!("variables")
    };
    variables
        .into_iter()
        .map(|v| {
            format!(
                "{} = {} As {}{}",
                v.name,
                v.value,
                v.type_name,
                if v.reference == 0 { "" } else { " +" }
            )
        })
        .collect()
}

const SHAPES: Modules = &[
    (
        "Mod1",
        ModuleKind::Procedural,
        "Type Pt\r\n    x As Long\r\n    tag As String\r\nEnd Type\r\n\r\nSub Main()\r\n    Dim a(1 To 3) As Long\r\n    Dim m(0 To 1, 1 To 2)\r\n    Dim c As Class1\r\n    Dim p As Pt\r\n    a(2) = 7\r\n    m(1, 2) = \"x\"\r\n    m(0, 1) = 5\r\n    Set c = New Class1\r\n    c.n = 4\r\n    p.x = 3\r\n    p.tag = \"q\"\r\n    Stop\r\nEnd Sub\r\n",
    ),
    (
        "Class1",
        ModuleKind::Class,
        "Public n As Long\r\nPublic s As String\r\n",
    ),
];

/// The variables under `reference`, each with its children indented below it: the rows of the
/// VBE's Locals window with every "+" opened (`Expression | Value | Type`).
fn tree(adapter: &mut Adapter, reference: u64, depth: usize, out: &mut Vec<String>) {
    let Ok(Reply::Variables { variables }) = adapter.call(Command::Variables {
        reference,
        start: None,
        count: None,
    }) else {
        panic!("variables")
    };
    for variable in variables {
        out.push(format!(
            "{}{} | {} | {}{}",
            "  ".repeat(depth),
            variable.name,
            variable.value,
            variable.type_name,
            if variable.reference == 0 { "" } else { " +" }
        ));
        if variable.reference != 0 {
            tree(adapter, variable.reference, depth + 1, out);
        }
    }
}

/// RUN-ON-WINDOWS Q6 (jzs1): the VBE's DbgLocals probe, with `Main` for `LocalsProbe`.
const DBG_LOCALS: &str = "Option Explicit\r\nPrivate modArr(1 To 2) As Variant\r\nPublic modObj As Collection\r\n\r\nSub Main()\r\n    Dim v As Variant, s As String, d As Double, arr(0 To 2) As Long, c As Collection, e As Variant\r\n    Dim dt As Date, cur As Currency, b As Boolean, o As Object, nc As New Collection\r\n    v = 1.5: s = \"abc\": d = 2.25: arr(1) = 7\r\n    Set c = New Collection: c.Add 1: c.Add \"two\"\r\n    e = Empty\r\n    dt = #1/2/2003#\r\n    cur = 1.2345\r\n    b = True\r\n    modArr(1) = \"m\"\r\n    Set modObj = c\r\n    Debug.Print LocalsInner(5, s); s\r\nEnd Sub\r\n\r\nFunction LocalsInner(ByVal n As Long, ByRef t As String) As Long\r\n    Static hits As Long\r\n    hits = hits + 1\r\n    t = t & \"!\"\r\n    LocalsInner = n + hits\r\n    Debug.Print \"err:\"; Err.Number; \" n:\"; n\r\nEnd Function\r\n";

/// Q6a-c: the Call Stack and Locals rows at a breakpoint on `LocalsInner = n + hits`.
#[test]
fn the_call_stack_and_locals_show_the_rows_the_vbe_shows() {
    let modules: Modules = &[("DbgLocals", ModuleKind::Procedural, DBG_LOCALS)];
    let projects: Projects = Box::leak(Box::new([("VBAProject", modules)]));
    let (log, outcome) = debug_closure(projects, |adapter| {
        let Ok(Reply::Breakpoints {
            breakpoints: placed,
        }) = adapter.call(breakpoints(1, &[23], revision_text(DBG_LOCALS)))
        else {
            panic!("breakpoints")
        };
        assert!(placed[0].verified);
        assert_eq!(adapter.call(Command::ConfigurationDone), Ok(Reply::Done));
        let Event::Stopped(stopped) = adapter.event() else {
            panic!("stopped")
        };
        assert_eq!(stopped.reason, StopReason::Breakpoint);
        let Ok(Reply::StackTrace { frames }) = adapter.call(Command::StackTrace) else {
            panic!("stack")
        };
        let mut log: Vec<String> = frames.iter().map(|frame| frame.name.clone()).collect();
        for frame in [&frames[0], &frames[2]] {
            let Ok(Reply::Scopes { scopes }) = adapter.call(Command::Scopes { frame: frame.id })
            else {
                panic!("scopes")
            };
            log.push(format!(
                "{}: {:?}",
                frame.name,
                scopes.iter().map(|scope| &scope.name).collect::<Vec<_>>()
            ));
            tree(adapter, scopes[0].reference, 0, &mut log);
        }
        // This system's short date.
        let Ok(Reply::Evaluate { value: date }) = adapter.call(Command::Evaluate {
            expression: "CStr(dt)".into(),
            frame: Some(frames[2].id),
            context: EvaluateContext::Watch,
        }) else {
            panic!("evaluate")
        };
        assert_eq!(adapter.call(Command::Continue), Ok(Reply::Done));
        (log, date.value.trim_matches('"').to_string())
    });
    let (log, date) = log;
    let date = format!("dt | #{date}# | Date");
    assert_eq!(outcome, RunOutcome::Completed);
    let module = [
        "DbgLocals |  | DbgLocals/DbgLocals +",
        "  modArr |  | Variant(1 to 2) +",
        "    modArr(1) | \"m\" | Variant/String",
        "    modArr(2) | Empty | Variant/Empty",
        "  modObj |  | Collection/Collection +",
        "    Item 1 | 1 | Variant/Integer",
        "    Item 2 | \"two\" | Variant/String",
    ];
    let mut expected = vec![
        "VBAProject.DbgLocals.LocalsInner",
        "[<Non-Basic Code>]",
        "VBAProject.DbgLocals.Main",
        "[<Non-Basic Code>]",
        "VBAProject.DbgLocals.LocalsInner: [\"Locals\"]",
        // The Static comes first, above the module.
        "hits | 1 | Long",
    ];
    expected.extend(module);
    expected.extend([
        "n | 5 | Long",
        "t | \"abc!\" | String",
        "LocalsInner | 0 | Long",
        "VBAProject.DbgLocals.Main: [\"Locals\"]",
    ]);
    expected.extend(module);
    expected.extend([
        "v | 1.5 | Variant/Double",
        "s | \"abc!\" | String",
        "d | 2.25 | Double",
        "arr |  | Long(0 to 2) +",
        "  arr(0) | 0 | Long",
        "  arr(1) | 7 | Long",
        "  arr(2) | 0 | Long",
        "c |  | Collection/Collection +",
        "  Item 1 | 1 | Variant/Integer",
        "  Item 2 | \"two\" | Variant/String",
        "e | Empty | Variant/Empty",
        // The VBE writes a date in the PC's short-date order, as `Debug.Print` does.
        date.as_str(),
        "cur | 1.2345 | Currency",
        "b | True | Boolean",
        "o | Nothing | Object",
        // `As New`, never used: the Locals window does not create it.
        "nc | Nothing | Collection",
    ]);
    assert_eq!(log, expected);
}

const DBG_STEP_TWICE: &str = "Function Twice(v As Long) As Long\r\n    Static calls As Long\r\n    calls = calls + 1\r\n    Twice = v * 2\r\nEnd Function\r\n";

/// Q7c: an Immediate line that calls a procedure with a breakpoint breaks there, nested in
/// the first break; the Call Stack shows the Immediate window as `[<Debug Window>]`. Watches
/// and Immediate lines work at the nested break. F5 ends the line (it prints) and the first
/// break is back.
#[test]
fn an_immediate_line_breaks_inside_a_procedure_it_calls() {
    let modules: Modules = &[
        ("DbgLocals", ModuleKind::Procedural, DBG_LOCALS),
        ("DbgStep", ModuleKind::Procedural, DBG_STEP_TWICE),
    ];
    let projects: Projects = Box::leak(Box::new([("VBAProject", modules)]));
    let (log, outcome) = debug_closure(projects, |adapter| {
        let mut log = Vec::new();
        for (module, line, text) in [(1, 23, DBG_LOCALS), (2, 3, DBG_STEP_TWICE)] {
            let Ok(Reply::Breakpoints { breakpoints }) =
                adapter.call(breakpoints(module, &[line], revision_text(text)))
            else {
                panic!("breakpoints")
            };
            assert!(breakpoints[0].verified);
        }
        assert_eq!(adapter.call(Command::ConfigurationDone), Ok(Reply::Done));
        let Event::Stopped(_) = adapter.event() else {
            panic!("stopped")
        };
        let names = |adapter: &mut Adapter| {
            let Ok(Reply::StackTrace { frames }) = adapter.call(Command::StackTrace) else {
                panic!("stack")
            };
            frames
                .iter()
                .map(|frame| frame.name.clone())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let evaluate = adapter.send(Command::Evaluate {
            expression: "? Twice(3)".into(),
            frame: None,
            context: EvaluateContext::Repl,
        });
        let Event::Stopped(stopped) = adapter.event() else {
            panic!("nested stop")
        };
        log.push(format!(
            "{:?} at line {}",
            stopped.reason,
            stopped.location.unwrap().line
        ));
        log.push(names(adapter));
        // Input at the nested break runs in Twice's frame, nested in the first line.
        for (expression, context) in [
            ("v * 10", EvaluateContext::Watch),
            ("v = v + 1", EvaluateContext::Repl),
            ("v * 10", EvaluateContext::Watch),
        ] {
            let reply = adapter.call(Command::Evaluate {
                expression: expression.into(),
                frame: None,
                context,
            });
            log.push(match reply {
                Ok(Reply::Evaluate { value }) => format!("{expression}: {}", value.value),
                other => format!("{expression}: {other:?}"),
            });
        }
        assert_eq!(adapter.call(Command::Continue), Ok(Reply::Done));
        let printed = adapter.response(evaluate);
        log.push(format!("{:?}", printed.map(|_| ())));
        let Event::Stopped(stopped) = adapter.event() else {
            panic!("back at the first stop")
        };
        log.push(format!(
            "{:?} at line {}",
            stopped.reason,
            stopped.location.unwrap().line
        ));
        log.push(names(adapter));
        assert_eq!(adapter.call(Command::Continue), Ok(Reply::Done));
        log
    });
    assert_eq!(outcome, RunOutcome::Completed);
    assert_eq!(
        log,
        [
            "Breakpoint at line 3",
            "VBAProject.DbgStep.Twice, [<Debug Window>], VBAProject.DbgLocals.LocalsInner, \
             [<Non-Basic Code>], VBAProject.DbgLocals.Main, [<Non-Basic Code>]",
            "v * 10: 30",
            "v = v + 1: ",
            "v * 10: 40",
            "Ok(())",
            "Breakpoint at line 23",
            "VBAProject.DbgLocals.LocalsInner, [<Non-Basic Code>], VBAProject.DbgLocals.Main, \
             [<Non-Basic Code>]",
        ]
    );
}

/// Lib's procedures, which the project never calls: an Immediate line that calls one is the
/// first to need it (a new cross-project import, numbered by first use).
const LIB_UNUSED: &str = "Public Function One() As Long\r\n    One = 1\r\nEnd Function\r\n\r\nPublic Function Two() As Long\r\n    Two = 2\r\nEnd Function\r\n";

/// cvr1 12:19 finding 8: at the first stop an Immediate line calls `One`, which the project
/// does not use, then `Twice`, which stops there; at that nested stop a watch and an Immediate
/// line call `Two`, which neither the project nor the outer line uses. The agent compiled
/// them against the project's own numbering, where `Two` took the slot the outer line's `One`
/// has in the running program, and the VM refused them ("another library member than the
/// Immediate line it is nested in"). Now they compile against the numbering the unit runs
/// with there and run.
#[test]
fn input_at_a_nested_stop_calls_a_member_the_outer_line_does_not() {
    let modules: Modules = &[
        ("DbgLocals", ModuleKind::Procedural, DBG_LOCALS),
        ("DbgStep", ModuleKind::Procedural, DBG_STEP_TWICE),
    ];
    let lib: Modules = &[("LibCode", ModuleKind::Procedural, LIB_UNUSED)];
    let projects: Projects = Box::leak(Box::new([("Lib", lib), ("VBAProject", modules)]));
    let (log, outcome) = debug_closure(projects, |adapter| {
        let mut log = Vec::new();
        for (module, line, text) in [(2, 23, DBG_LOCALS), (3, 3, DBG_STEP_TWICE)] {
            let Ok(Reply::Breakpoints { breakpoints }) =
                adapter.call(breakpoints(module, &[line], revision_text(text)))
            else {
                panic!("breakpoints")
            };
            assert!(breakpoints[0].verified);
        }
        assert_eq!(adapter.call(Command::ConfigurationDone), Ok(Reply::Done));
        let Event::Stopped(_) = adapter.event() else {
            panic!("stopped")
        };
        let outer = adapter.send(Command::Evaluate {
            expression: "? One() + Twice(3)".into(),
            frame: None,
            context: EvaluateContext::Repl,
        });
        let Event::Stopped(stopped) = adapter.event() else {
            panic!("nested stop")
        };
        log.push(format!("{:?}", stopped.reason));
        for (expression, context) in [
            ("Two() * 10 + v", EvaluateContext::Watch),
            ("v = v + Two()", EvaluateContext::Repl),
            ("v", EvaluateContext::Watch),
            ("One() + Two()", EvaluateContext::Watch),
        ] {
            let reply = adapter.call(Command::Evaluate {
                expression: expression.into(),
                frame: None,
                context,
            });
            log.push(match reply {
                Ok(Reply::Evaluate { value }) => format!("{expression}: {}", value.value),
                other => format!("{expression}: {other:?}"),
            });
        }
        assert_eq!(adapter.call(Command::Continue), Ok(Reply::Done));
        log.push(format!("{:?}", adapter.response(outer).map(|_| ())));
        let Event::Stopped(_) = adapter.event() else {
            panic!("back at the first stop")
        };
        // Back at the first stop, the project's own numbering again.
        let reply = adapter.call(Command::Evaluate {
            expression: "Two() + n".into(),
            frame: None,
            context: EvaluateContext::Watch,
        });
        log.push(match reply {
            Ok(Reply::Evaluate { value }) => format!("Two() + n: {}", value.value),
            other => format!("Two() + n: {other:?}"),
        });
        assert_eq!(adapter.call(Command::Continue), Ok(Reply::Done));
        log
    });
    assert_eq!(outcome, RunOutcome::Completed);
    assert_eq!(
        log,
        [
            "Breakpoint",
            "Two() * 10 + v: 23",
            "v = v + Two(): ",
            "v: 5",
            "One() + Two(): 3",
            "Ok(())",
            "Two() + n: 7",
        ]
    );
}

/// Q7 after Reset and Q7f (design mode): while no VBA runs, an Immediate line runs with no
/// procedure, seeing what the project makes public (`? hits` is an implicit Empty), and a watch
/// reads a Public variable; a procedure the line calls stops at its breakpoint with
/// `[<Debug Window>]` below it (Q2c typed `Recurse 2` there). Hovers are break mode's only.
#[test]
fn the_immediate_window_and_watches_run_while_no_vba_runs() {
    let modules: Modules = &[
        ("DbgLocals", ModuleKind::Procedural, DBG_LOCALS),
        ("DbgStep", ModuleKind::Procedural, DBG_STEP_TWICE),
    ];
    let projects: Projects = Box::leak(Box::new([("VBAProject", modules)]));
    let (log, outcome) = debug_closure(projects, |adapter| {
        let mut log = Vec::new();
        let evaluate = |adapter: &mut Adapter, expression: &str, context| {
            let reply = adapter.call(Command::Evaluate {
                expression: expression.into(),
                frame: None,
                context,
            });
            match reply {
                Ok(Reply::Evaluate { value }) => {
                    format!("{expression}: {} {}", value.value, value.type_name)
                }
                Err(error) => format!("{expression}: {:?} {}", error.code, error.message),
                other => format!("{expression}: {other:?}"),
            }
        };
        for (expression, context) in [
            ("Twice(2)", EvaluateContext::Watch),
            ("? hits", EvaluateContext::Repl),
            ("modObj Is Nothing", EvaluateContext::Watch),
            ("hits", EvaluateContext::Watch),
            (
                "Set modObj = New Collection: modObj.Add 5",
                EvaluateContext::Repl,
            ),
            ("modObj.Count", EvaluateContext::Watch),
            ("modObj", EvaluateContext::Hover),
        ] {
            log.push(evaluate(adapter, expression, context));
        }
        let Ok(Reply::Breakpoints { breakpoints: set }) =
            adapter.call(breakpoints(2, &[3], revision_text(DBG_STEP_TWICE)))
        else {
            panic!("breakpoints")
        };
        assert!(set[0].verified);
        let line = adapter.send(Command::Evaluate {
            expression: "? Twice(3)".into(),
            frame: None,
            context: EvaluateContext::Repl,
        });
        let Event::Stopped(stopped) = adapter.event() else {
            panic!("stopped in Twice")
        };
        log.push(format!(
            "{:?} at line {}",
            stopped.reason,
            stopped.location.unwrap().line
        ));
        let Ok(Reply::StackTrace { frames }) = adapter.call(Command::StackTrace) else {
            panic!("stack")
        };
        log.push(
            frames
                .iter()
                .map(|frame| frame.name.clone())
                .collect::<Vec<_>>()
                .join(", "),
        );
        log.push(evaluate(adapter, "v * 10", EvaluateContext::Watch));
        assert_eq!(adapter.call(Command::Continue), Ok(Reply::Done));
        log.push(format!("{:?}", adapter.response(line).map(|_| ())));
        assert_eq!(
            adapter.call(breakpoints(2, &[], revision_text(DBG_STEP_TWICE))),
            Ok(Reply::Breakpoints {
                breakpoints: Vec::new()
            })
        );
        assert_eq!(adapter.call(Command::ConfigurationDone), Ok(Reply::Done));
        log
    });
    assert_eq!(outcome, RunOutcome::Completed);
    assert_eq!(
        log,
        [
            "Twice(2): 4 Long",
            "? hits:  ",
            "modObj Is Nothing: True Boolean",
            "hits: NotDefinedInContext <Expression not defined in context>",
            "Set modObj = New Collection: modObj.Add 5:  ",
            "modObj.Count: 1 Long",
            "modObj: NotPaused data tips show values in break mode only",
            "Breakpoint at line 3",
            "VBAProject.DbgStep.Twice, [<Debug Window>]",
            "v * 10: 30 Long",
            "Ok(())",
        ]
    );
}

#[test]
fn design_mode_immediate_refuses_a_bare_private_sub() {
    let modules: Modules = &[
        (
            "Module1",
            ModuleKind::Procedural,
            "Sub Main()\r\nEnd Sub\r\n",
        ),
        (
            "Helpers",
            ModuleKind::Procedural,
            "Private Sub HiddenProbe()\r\nEnd Sub\r\n",
        ),
    ];
    let (reply, outcome) = debug_project(modules, |adapter| {
        let reply = adapter.call(Command::Evaluate {
            expression: "HiddenProbe".into(),
            frame: None,
            context: EvaluateContext::Repl,
        });
        assert_eq!(adapter.call(Command::ConfigurationDone), Ok(Reply::Done));
        reply
    });
    assert_eq!(outcome, RunOutcome::Completed);
    let error = reply.expect_err("the private procedure is out of context");
    assert_eq!(error.code, ErrorCode::Evaluation);
    assert!(
        error.message.contains("Sub or Function not defined"),
        "{error:?}"
    );
}

#[test]
fn design_mode_immediate_loop_stays_active_until_break_or_reset() {
    const MODULES: Modules = &[(
        "Module1",
        ModuleKind::Procedural,
        "Sub Main()\r\nEnd Sub\r\nPublic Sub Spin()\r\n    Do\r\n    Loop\r\nEnd Sub\r\n\
        Public Function LongProbe() As Long\r\n    Dim n As Long\r\n    For n = 1 To 200\r\n        LongProbe = n\r\n    Next\r\nEnd Function\r\n",
    )];
    let projects: Projects = &[("Design", MODULES)];
    let (_, outcome) = debug_closure_with_budget(projects, Some(40), |adapter| {
        for break_first in [true, false] {
            let line = adapter.send(Command::Evaluate {
                expression: "Spin".into(),
                frame: None,
                context: EvaluateContext::Repl,
            });
            let pending = adapter.replies.recv_timeout(Duration::from_millis(100));
            assert!(
                matches!(pending, Err(std::sync::mpsc::RecvTimeoutError::Timeout)),
                "{pending:?}"
            );
            if break_first {
                assert_eq!(adapter.call(Command::Pause), Ok(Reply::Done));
                let Event::Stopped(stop) = adapter.event() else {
                    panic!("expected a Pause stop")
                };
                assert_eq!(stop.reason, StopReason::Pause);
                let Ok(Reply::StackTrace { frames }) = adapter.call(Command::StackTrace) else {
                    panic!("expected the loop frame")
                };
                assert_eq!(frames[0].name, "Design.Module1.Spin");
                let error = adapter
                    .call(Command::Evaluate {
                        expression: "LongProbe()".into(),
                        frame: None,
                        context: EvaluateContext::Watch,
                    })
                    .expect_err("watches stay budgeted even at an Immediate stop");
                assert!(
                    error.message.contains("execution budget exhausted"),
                    "{error:?}"
                );
            }
            assert_eq!(adapter.call(Command::Terminate), Ok(Reply::Done));
            assert!(matches!(adapter.response(line), Ok(Reply::Evaluate { .. })));
        }
        let result = adapter.call(Command::Evaluate {
            expression: "42".into(),
            frame: None,
            context: EvaluateContext::Watch,
        });
        let Ok(Reply::Evaluate { value }) = result else {
            panic!("{result:?}")
        };
        assert_eq!(value.value, "42");
        assert_eq!(adapter.call(Command::ConfigurationDone), Ok(Reply::Done));
    });
    assert_eq!(outcome, RunOutcome::Completed);
}

/// A host that stays loaded between calls (DNA Calc between recalculations) is in the VBE's
/// design mode then: an edit to a procedure body applies there and runs from the next call,
/// module variables keeping their values; one that adds a procedure needs a reset, as at a
/// stop; and an Immediate line reads the state the calls left.
#[test]
fn an_edit_between_calls_runs_from_the_next_call() {
    const BEFORE: &str = "Public n As Long\r\n\r\nFunction Value() As Long\r\n    n = n + 1\r\n    Value = n * 10\r\nEnd Function\r\n";
    let modules: Modules = &[("Mod1", ModuleKind::Procedural, BEFORE)];
    let projects: Projects = Box::leak(Box::new([("VBAProject", modules)]));
    let units = compile_closure(projects);
    let (manifest, program, map) = &units[0];
    let services = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[program], &services).unwrap();
    let pause = vm.enable_debugging(&[Some(map)]).unwrap();
    let (link, requests, replies) = Link::in_memory();
    let sources = vec![ModuleSource {
        unit: 0,
        name: "Mod1".into(),
        path: None,
        text: BEFORE.into(),
    }];
    let session = Rc::new(RefCell::new(Session::new(
        Some(link),
        vec![program],
        vec![Some(map)],
        sources,
        pause,
    )));
    session
        .borrow_mut()
        .set_compiler(Box::new(Manifests(vec![manifest.clone()])));
    vm.set_debug_host(Some(Box::new(AgentHost(Rc::clone(&session)))))
        .unwrap();
    // The host's idle handler answers what arrived between calls.
    let mut next = 0;
    let mut ask = |vm: &mut Vm3<'_>, command: Command| -> Result<Reply, WireError> {
        next += 1;
        requests
            .send(Inbound::Request(Request { id: next, command }))
            .unwrap();
        session.borrow_mut().attention(vm);
        loop {
            match replies.try_recv().expect("a reply") {
                Message::Response(response) if response.id == next => {
                    return response.into_result();
                }
                Message::Event(_) => {}
                other => panic!("unexpected {other:?}"),
            }
        }
    };
    assert_eq!(ask(&mut vm, Command::ConfigurationDone), Ok(Reply::Done));
    let value = FuncId(
        program
            .funcs
            .iter()
            .position(|f| f.name == "Value")
            .unwrap(),
    );
    let call = |vm: &mut Vm3<'_>| {
        vm.invoke_function_values(value, Vec::new())
            .unwrap()
            .as_i32()
    };
    assert_eq!(call(&mut vm), Some(10));
    let edit = |text: String| Command::ApplyEdits {
        edits: vec![ModuleEdit { module: 1, text }],
    };
    let Ok(Reply::Edited { changed, .. }) = ask(&mut vm, edit(BEFORE.replace("n * 10", "n * 100")))
    else {
        panic!("the edit applies between calls")
    };
    assert_eq!(changed, ["Mod1.Value"]);
    assert_eq!(call(&mut vm), Some(200));
    let refused = ask(&mut vm, edit(format!("{BEFORE}Sub Extra()\r\nEnd Sub\r\n")));
    assert_eq!(refused.unwrap_err().code, ErrorCode::NeedsReset);
    let Ok(Reply::Evaluate { value: n }) = ask(
        &mut vm,
        Command::Evaluate {
            expression: "n".into(),
            frame: None,
            context: EvaluateContext::Watch,
        },
    ) else {
        panic!("a design-mode watch")
    };
    assert_eq!((n.value.as_str(), n.type_name.as_str()), ("2", "Long"));
    assert_eq!(call(&mut vm), Some(300));
}

/// dap1's P3 (the VBE's Locals window edits, vbe1 2026-12-09): the typed text is an expression
/// in the frame, assigned with the variable's type; a name not in scope is an implicit Empty
/// (the module has no Option Explicit); a value the type cannot take is a run-time error and
/// the variable keeps its value; an object row takes no value.
#[test]
fn locals_edits_are_expressions_assigned_as_the_vbe_assigns_them() {
    const P3: &str = "Type Pt\r\n    x As Long\r\nEnd Type\r\nSub Main()\r\n    Dim r As Long, s As String, v As Variant, p As Pt\r\n    Dim a(1 To 3) As Long, c As Collection\r\n    Set c = New Collection\r\n    r = 1: s = \"a\": v = 2\r\n    Stop\r\n    Debug.Print r; s; v; p.x; a(2)\r\nEnd Sub\r\n";
    let modules: Modules = &[("Module1", ModuleKind::Procedural, P3)];
    let (log, outcome) = debug_project(modules, |adapter| {
        assert_eq!(adapter.call(Command::ConfigurationDone), Ok(Reply::Done));
        let Event::Stopped(_) = adapter.event() else {
            panic!("stopped at Stop")
        };
        let Ok(Reply::StackTrace { frames }) = adapter.call(Command::StackTrace) else {
            panic!("stack")
        };
        let Ok(Reply::Scopes { scopes }) = adapter.call(Command::Scopes {
            frame: frames[0].id,
        }) else {
            panic!("scopes")
        };
        let locals = scopes[0].reference;
        let mut log = Vec::new();
        for (name, typed) in [
            ("r", "41 + 1"),
            ("r", "\"abc\""),
            ("r", "abc"),
            ("r", "2.5"),
            ("s", "hi"),
            ("s", "\"hi\""),
            ("v", "\"x\""),
            ("v", "3 + 4"),
            ("c", "Nothing"),
        ] {
            let reply = adapter.call(Command::SetVariable {
                reference: locals,
                variable: name.into(),
                value: typed.into(),
            });
            log.push(match reply {
                Ok(Reply::Evaluate { value }) => {
                    format!("{name} {typed}: {} {}", value.value, value.type_name)
                }
                Err(error) => format!("{name} {typed}: {}", error.message),
                other => format!("{name} {typed}: {other:?}"),
            });
        }
        assert_eq!(adapter.call(Command::Continue), Ok(Reply::Done));
        log
    });
    assert_eq!(outcome, RunOutcome::Completed);
    assert_eq!(
        log[..8],
        [
            "r 41 + 1: 42 Long",
            "r \"abc\": Run-time error '13': Type mismatch",
            "r abc: 0 Long",
            "r 2.5: 2 Long",
            "s hi: \"\" String",
            "s \"hi\": \"hi\" String",
            "v \"x\": \"x\" Variant/String",
            "v 3 + 4: 7 Variant/Integer",
        ]
    );
    assert!(log[8].starts_with("c Nothing: "), "{}", log[8]);
    assert!(!log[8].contains("Nothing Collection"), "{}", log[8]);
}

/// Q6d: a watch whose names are not all in scope in its procedure reads `<Expression not
/// defined in context>`; one that is reads its value.
#[test]
fn a_watch_with_a_name_out_of_scope_is_not_defined_in_context() {
    let modules: Modules = &[("DbgLocals", ModuleKind::Procedural, DBG_LOCALS)];
    let projects: Projects = Box::leak(Box::new([("VBAProject", modules)]));
    let (log, outcome) = debug_closure(projects, |adapter| {
        let Ok(Reply::Breakpoints { .. }) =
            adapter.call(breakpoints(1, &[23], revision_text(DBG_LOCALS)))
        else {
            panic!("breakpoints")
        };
        assert_eq!(adapter.call(Command::ConfigurationDone), Ok(Reply::Done));
        let Event::Stopped(_) = adapter.event() else {
            panic!("stopped")
        };
        let log: Vec<String> = ["arr(1) + n", "n + 1"]
            .into_iter()
            .map(|expression| {
                let value = adapter.call(Command::Evaluate {
                    expression: expression.into(),
                    frame: None,
                    context: EvaluateContext::Watch,
                });
                match value {
                    Ok(Reply::Evaluate { value }) => format!("{expression} = {}", value.value),
                    Err(error) => format!("{expression}: {}", error.message),
                    Ok(other) => panic!("unexpected {other:?}"),
                }
            })
            .collect();
        assert_eq!(adapter.call(Command::Continue), Ok(Reply::Done));
        log
    });
    assert_eq!(outcome, RunOutcome::Completed);
    assert_eq!(
        log,
        [
            "arr(1) + n: <Expression not defined in context>",
            "n + 1 = 6"
        ]
    );
}

/// Q7b: `End` typed in the Immediate window ends the run at once.
#[test]
fn end_in_the_immediate_window_ends_the_run() {
    let (_, outcome) = debug(CALLS, |adapter| {
        let Ok(Reply::Breakpoints { .. }) =
            adapter.call(breakpoints(1, &[2], revision_text(CALLS)))
        else {
            panic!("breakpoints")
        };
        assert_eq!(adapter.call(Command::ConfigurationDone), Ok(Reply::Done));
        let Event::Stopped(_) = adapter.event() else {
            panic!("stopped")
        };
        let ended = adapter.call(Command::Evaluate {
            expression: "End".into(),
            frame: None,
            context: EvaluateContext::Repl,
        });
        assert!(matches!(ended, Ok(Reply::Evaluate { .. })), "{ended:?}");
    });
    assert_eq!(outcome, RunOutcome::Terminated);
}

#[test]
fn arrays_class_instances_and_records_expand_into_elements_and_fields() {
    let (log, outcome) = debug_project(SHAPES, |adapter| {
        assert_eq!(adapter.call(Command::ConfigurationDone), Ok(Reply::Done));
        let Event::Stopped(stopped) = adapter.event() else {
            panic!("stopped")
        };
        assert_eq!(stopped.reason, StopReason::Stop);
        let Ok(Reply::StackTrace { frames }) = adapter.call(Command::StackTrace) else {
            panic!("stack")
        };
        let Ok(Reply::Scopes { scopes }) = adapter.call(Command::Scopes {
            frame: frames[0].id,
        }) else {
            panic!("scopes")
        };
        let Ok(Reply::Variables { variables }) = adapter.call(Command::Variables {
            reference: scopes[0].reference,
            start: None,
            count: None,
        }) else {
            panic!("variables")
        };
        let mut log = Vec::new();
        for variable in variables {
            log.push(format!(
                "{} = {} As {}",
                variable.name, variable.value, variable.type_name
            ));
            if variable.reference != 0 {
                for child in children(adapter, variable.reference) {
                    log.push(format!("  {child}"));
                }
            }
        }
        assert_eq!(adapter.call(Command::Continue), Ok(Reply::Done));
        log
    });
    assert_eq!(outcome, RunOutcome::Completed);
    assert_eq!(
        log,
        [
            "Mod1 =  As Mod1/Mod1",
            "a =  As Long(1 to 3)",
            "  a(1) = 0 As Long",
            "  a(2) = 7 As Long",
            "  a(3) = 0 As Long",
            "m =  As Variant(0 to 1, 1 to 2)",
            "  m(0, 1) = 5 As Variant/Integer",
            "  m(1, 1) = Empty As Variant/Empty",
            "  m(0, 2) = Empty As Variant/Empty",
            "  m(1, 2) = \"x\" As Variant/String",
            "c =  As Class1/Class1",
            "  n = 4 As Long",
            "  s = \"\" As String",
            "p =  As Pt",
            "  x = 3 As Long",
            "  tag = \"q\" As String",
        ]
    );
}

const WATCH: Modules = &[
    (
        "Mod1",
        ModuleKind::Procedural,
        "Function Make(n As Long) As Class1\r\n    Set Make = New Class1\r\n    Make.n = n\r\nEnd Function\r\n\r\nSub Main()\r\n    Dim r As Long\r\n    Dim s As String\r\n    r = 3: s = \"ab\"\r\n    Stop\r\n    s = s & r\r\nEnd Sub\r\n",
    ),
    ("Class1", ModuleKind::Class, "Public n As Long\r\n"),
];

/// Watches and hovers read an expression's value in the stopped frame; the repl runs an
/// Immediate line there (dc-jz14k.3's compile_in_frame and debug_execute).
#[test]
fn watches_and_immediate_lines_run_in_the_stopped_frame() {
    let (log, outcome) = debug_project(WATCH, |adapter| {
        assert_eq!(adapter.call(Command::ConfigurationDone), Ok(Reply::Done));
        let Event::Stopped(stopped) = adapter.event() else {
            panic!("stopped")
        };
        assert_eq!(stopped.reason, StopReason::Stop);
        let mut log = Vec::new();
        for (text, context) in [
            ("r * 2 + 1", EvaluateContext::Watch),
            ("Make(2).n", EvaluateContext::Watch),
            ("r = 10", EvaluateContext::Repl),
            ("r", EvaluateContext::Watch),
            ("r = 10", EvaluateContext::Watch),
            ("s & r", EvaluateContext::Hover),
            ("r + 1", EvaluateContext::Repl),
            ("Make(r + 1)", EvaluateContext::Watch),
            ("r +", EvaluateContext::Watch),
            ("r / 0", EvaluateContext::Watch),
        ] {
            let line = match adapter.call(Command::Evaluate {
                expression: text.into(),
                frame: None,
                context,
            }) {
                Ok(Reply::Evaluate { value }) => {
                    let mut line = format!(
                        "{context:?} {text} -> {} As {}",
                        value.value, value.type_name
                    );
                    if value.reference != 0 {
                        line.push_str(&format!(" {:?}", children(adapter, value.reference)));
                    }
                    line
                }
                // The kind of error, not the binder's wording.
                Err(error) => format!(
                    "{context:?} {text} -> {:?}: {}",
                    error.code,
                    error.message.split(':').next().unwrap()
                ),
                Ok(other) => panic!("unexpected {other:?}"),
            };
            log.push(line);
        }
        assert_eq!(adapter.call(Command::Continue), Ok(Reply::Done));
        log
    });
    assert_eq!(outcome, RunOutcome::Completed);
    assert_eq!(
        log,
        [
            "Watch r * 2 + 1 -> 7 As Long",
            "Watch Make(2).n -> 2 As Long",
            // A repl line runs as a statement: an assignment, not a comparison.
            "Repl r = 10 ->  As ",
            "Watch r -> 10 As Long",
            "Watch r = 10 -> True As Boolean",
            // A data tip shows a variable, not an expression (Auto Data Tips).
            "Hover s & r -> Evaluation: no data tip",
            // No statement: the repl shows the expression's value.
            "Repl r + 1 -> 11 As Long",
            "Watch Make(r + 1) ->  As Class1/Class1 [\"n = 11 As Long\"]",
            "Watch r + -> Evaluation: Compile error",
            "Watch r / 0 -> Evaluation: Run-time error '11'",
        ]
    );
}

const BEFORE_EDIT: &str = "Function Twice(v As Long) As Long\r\n    Twice = v * 2\r\nEnd Function\r\n\r\nSub Main()\r\n    Dim r As Long\r\n    r = 3\r\n    Stop\r\n    r = Twice(r)\r\n    Stop\r\nEnd Sub\r\n";
/// `Twice` gets a new body that calls library functions the program did not use.
const TWICE_EDITED: &str = "Function Twice(v As Long) As Long\r\n    Twice = v * 3 + Len(UCase(\"abc\"))\r\nEnd Function\r\n\r\nSub Main()\r\n    Dim r As Long\r\n    r = 3\r\n    Stop\r\n    r = Twice(r)\r\n    Stop\r\nEnd Sub\r\n";
/// `Main`, which is on the stack, changes.
const MAIN_EDITED: &str = "Function Twice(v As Long) As Long\r\n    Twice = v * 2\r\nEnd Function\r\n\r\nSub Main()\r\n    Dim r As Long\r\n    r = 4\r\n    Stop\r\n    r = Twice(r)\r\n    Stop\r\nEnd Sub\r\n";
const BROKEN: &str = "Function Twice(v As Long) As Long\r\n    Twice = v *\r\nEnd Function\r\n\r\nSub Main()\r\n    Dim r As Long\r\n    r = 3\r\n    Stop\r\n    r = Twice(r)\r\n    Stop\r\nEnd Sub\r\n";

/// Edit and continue (dc-jz14k.4): while stopped, an edit to a procedure that is not on the
/// stack runs from its next call; the stopped procedure goes on with its edit (Q8a).
#[test]
fn an_edit_while_stopped_runs_from_the_next_call() {
    let (log, outcome) = debug(BEFORE_EDIT, |adapter| {
        let mut log = Vec::new();
        assert_eq!(adapter.call(Command::ConfigurationDone), Ok(Reply::Done));
        let Event::Stopped(stopped) = adapter.event() else {
            panic!("stopped")
        };
        log.push(format!(
            "{:?} at line {}",
            stopped.reason,
            stopped.location.unwrap().line
        ));
        let edit = |adapter: &mut Adapter, text: &str| match adapter.call(Command::ApplyEdits {
            edits: vec![ModuleEdit {
                module: 1,
                text: text.into(),
            }],
        }) {
            Ok(Reply::Edited { changed, modules }) => {
                assert_eq!(modules[0].revision, revision_text(text));
                format!("edited {changed:?}")
            }
            Err(error) => format!("{:?}", error.code),
            Ok(other) => panic!("unexpected {other:?}"),
        };
        log.push(edit(adapter, MAIN_EDITED));
        log.push(edit(adapter, BROKEN));
        log.push(edit(adapter, TWICE_EDITED));
        let Ok(Reply::Source { text }) = adapter.call(Command::Source { module: 1 }) else {
            panic!("source")
        };
        assert_eq!(text, TWICE_EDITED);
        for revision in [revision_text(BEFORE_EDIT), revision_text(TWICE_EDITED)] {
            let Ok(Reply::Breakpoints { breakpoints }) =
                adapter.call(breakpoints(1, &[2], revision))
            else {
                panic!("breakpoints")
            };
            log.push(format!("bp verified {}", breakpoints[0].verified));
        }
        assert_eq!(adapter.call(Command::Continue), Ok(Reply::Done));
        let Event::Stopped(stopped) = adapter.event() else {
            panic!("stopped")
        };
        log.push(format!(
            "{:?} at line {}",
            stopped.reason,
            stopped.location.unwrap().line
        ));
        assert_eq!(adapter.call(Command::Continue), Ok(Reply::Done));
        let Event::Stopped(stopped) = adapter.event() else {
            panic!("stopped")
        };
        let Ok(Reply::Evaluate { value }) = adapter.call(Command::Evaluate {
            expression: "r".into(),
            frame: None,
            context: EvaluateContext::Watch,
        }) else {
            panic!("evaluate")
        };
        log.push(format!(
            "{:?} at line {}: r = {}",
            stopped.reason,
            stopped.location.unwrap().line,
            value.value
        ));
        assert_eq!(adapter.call(Command::Continue), Ok(Reply::Done));
        log
    });
    assert_eq!(outcome, RunOutcome::Completed);
    assert_eq!(
        log,
        [
            "Stop at line 8",
            // `r = 4` had already run: r stays 3.
            "edited [\"Mod1.Main\"]",
            "Compile",
            "edited [\"Mod1.Twice\", \"Mod1.Main\"]",
            "bp verified false",
            "bp verified true",
            "Breakpoint at line 2",
            // 3 * 3 + Len("ABC")
            "Stop at line 10: r = 12",
        ]
    );
}

/// `DBG_LOCALS` with its 1-based line `line` replaced by `with` (`None` removes it).
fn edit_line(line: usize, with: Option<&str>) -> String {
    let mut lines: Vec<&str> = DBG_LOCALS.split("\r\n").collect();
    match with {
        Some(text) => lines[line - 1] = text,
        None => {
            lines.remove(line - 1);
        }
    }
    lines.join("\r\n")
}

/// `DBG_LOCALS` with `text` inserted as line `line`.
fn insert_line(line: usize, text: &str) -> String {
    let mut lines: Vec<&str> = DBG_LOCALS.split("\r\n").collect();
    lines.insert(line - 1, text);
    lines.join("\r\n")
}

/// Q8: edits typed while stopped at `LocalsInner = n + hits` (line 23), then F8. The VBE goes
/// on silently with an edit to a line already run, to the current line, a line inserted after
/// it, a new `Dim` and a deleted line, running the current line as edited; it asks to reset
/// for new parameters, a Static's new type and an edit to a caller's line on the stack.
#[test]
fn edits_to_the_stopped_procedure_go_on_as_the_vbe_does() {
    let cases: [(&str, String, usize); 10] = [
        // a) an already-run line.
        ("a", edit_line(22, Some("    t = t & \"?\"")), 1),
        // b) the current line.
        (
            "b",
            edit_line(23, Some("    LocalsInner = n + hits + 100")),
            1,
        ),
        // c) a line inserted after the current one.
        ("c", insert_line(24, "    Debug.Print \"added\""), 2),
        // d) a new variable at the top of the procedure.
        ("d", insert_line(20, "    Dim extra As Long"), 1),
        // e) a new variable in the caller, on the stack: the run steps back into it.
        ("e", insert_line(6, "    Dim extra2 As Long"), 3),
        // f) a new parameter.
        (
            "f",
            edit_line(
                19,
                Some(
                    "Function LocalsInner(ByVal n As Long, ByRef t As String, Optional k As Long) As Long",
                ),
            ),
            1,
        ),
        // g) a new module-level variable.
        ("g", insert_line(4, "Dim newMod As Long"), 1),
        // j) an already-run line deleted.
        ("j", edit_line(21, None), 1),
        // k) a Static's type.
        ("k", edit_line(20, Some("    Static hits As Integer")), 1),
        // l) the caller's line, on the stack.
        (
            "l",
            edit_line(16, Some("    Debug.Print LocalsInner(6, s); s")),
            1,
        ),
    ];
    let mut log = Vec::new();
    for (name, text, steps) in cases {
        let modules: Modules = Box::leak(Box::new([(
            "DbgLocals",
            ModuleKind::Procedural,
            DBG_LOCALS,
        )]));
        let projects: Projects = Box::leak(Box::new([("VBAProject", modules)]));
        let (lines, outcome) = debug_closure(projects, move |adapter| {
            let mut log = vec![name.to_string()];
            let Ok(Reply::Breakpoints { .. }) =
                adapter.call(breakpoints(1, &[23], revision_text(DBG_LOCALS)))
            else {
                panic!("breakpoints")
            };
            assert_eq!(adapter.call(Command::ConfigurationDone), Ok(Reply::Done));
            let Event::Stopped(_) = adapter.event() else {
                panic!("stopped")
            };
            log.push(
                match adapter.call(Command::ApplyEdits {
                    edits: vec![ModuleEdit { module: 1, text }],
                }) {
                    Ok(Reply::Edited { changed, .. }) => format!("edited {changed:?}"),
                    Err(error) => format!("{:?}", error.code),
                    Ok(other) => panic!("unexpected {other:?}"),
                },
            );
            for _ in 0..steps {
                assert_eq!(adapter.call(Command::StepOver), Ok(Reply::Done));
                let Event::Stopped(stopped) = adapter.event() else {
                    panic!("stopped")
                };
                log.push(format!("line {}", stopped.location.unwrap().line));
            }
            if name == "g" {
                // Usable at once; the module's other variables keep their values.
                for expression in ["VarType(newMod)", "modArr(1)"] {
                    let Ok(Reply::Evaluate { value }) = adapter.call(Command::Evaluate {
                        expression: expression.into(),
                        frame: None,
                        context: EvaluateContext::Watch,
                    }) else {
                        panic!("evaluate")
                    };
                    log.push(format!("{expression} = {}", value.value));
                }
            }
            if name == "d" {
                // The run goes on without the variable the edit declared.
                let typed = adapter.call(Command::Evaluate {
                    expression: "? VarType(extra)".into(),
                    frame: None,
                    context: EvaluateContext::Repl,
                });
                log.push(format!("{:?}", typed.map_err(|error| error.message)));
            }
            let watched = if name == "e" {
                ["s", "v", "arr(1)"]
            } else {
                ["LocalsInner", "t", "hits"]
            };
            for expression in watched {
                let Ok(Reply::Evaluate { value }) = adapter.call(Command::Evaluate {
                    expression: expression.into(),
                    frame: None,
                    context: EvaluateContext::Watch,
                }) else {
                    panic!("evaluate")
                };
                log.push(format!("{expression} = {}", value.value));
            }
            assert_eq!(adapter.call(Command::Continue), Ok(Reply::Done));
            log.join("; ")
        });
        assert_eq!(outcome, RunOutcome::Completed, "{lines}");
        log.push(lines);
    }
    let edited = "edited [\"DbgLocals.LocalsInner\"]";
    assert_eq!(
        log,
        [
            format!("a; {edited}; line 24; LocalsInner = 6; t = \"abc!\"; hits = 1"),
            format!("b; {edited}; line 24; LocalsInner = 106; t = \"abc!\"; hits = 1"),
            format!("c; {edited}; line 24; line 25; LocalsInner = 6; t = \"abc!\"; hits = 1"),
            format!(
                "d; {edited}; line 25; Err(\"Compile error: Variable not yet created in this \
                 context\"); LocalsInner = 6; t = \"abc!\"; hits = 1"
            ),
            "e; edited [\"DbgLocals.Main\"]; line 25; line 26; line 18; s = \"abc!\"; v = 1.5; \
             arr(1) = 7"
                .to_string(),
            "f; NeedsReset; line 24; LocalsInner = 6; t = \"abc!\"; hits = 1".to_string(),
            format!(
                "g; {edited}; line 25; VarType(newMod) = 3; modArr(1) = \"m\"; LocalsInner = 6; \
                 t = \"abc!\"; hits = 1"
            ),
            format!("j; {edited}; line 23; LocalsInner = 6; t = \"abc!\"; hits = 1"),
            "k; NeedsReset; line 24; LocalsInner = 6; t = \"abc!\"; hits = 1".to_string(),
            "l; NeedsReset; line 24; LocalsInner = 6; t = \"abc!\"; hits = 1".to_string(),
        ]
    );
}

/// J11: a `Dim` added to a paused caller (Q8e). Back in the caller the variable exists: 0,
/// assignable, and Locals lists it last.
#[test]
fn a_dim_added_to_a_paused_caller_exists_back_in_it() {
    let modules: Modules = Box::leak(Box::new([(
        "DbgLocals",
        ModuleKind::Procedural,
        DBG_LOCALS,
    )]));
    let projects: Projects = Box::leak(Box::new([("VBAProject", modules)]));
    let (log, outcome) = debug_closure(projects, |adapter| {
        let mut log = Vec::new();
        let Ok(Reply::Breakpoints { .. }) =
            adapter.call(breakpoints(1, &[23], revision_text(DBG_LOCALS)))
        else {
            panic!("breakpoints")
        };
        assert_eq!(adapter.call(Command::ConfigurationDone), Ok(Reply::Done));
        let Event::Stopped(_) = adapter.event() else {
            panic!("stopped")
        };
        let text = insert_line(6, "    Dim extra2 As Long");
        let Ok(Reply::Edited { .. }) = adapter.call(Command::ApplyEdits {
            edits: vec![ModuleEdit { module: 1, text }],
        }) else {
            panic!("edit")
        };
        let mut line = 0;
        for _ in 0..3 {
            assert_eq!(adapter.call(Command::StepOver), Ok(Reply::Done));
            let Event::Stopped(stopped) = adapter.event() else {
                panic!("stopped")
            };
            line = stopped.location.unwrap().line;
        }
        log.push(format!("line {line}"));
        // This harness has no output tap: `? x` is read as a watch.
        for (input, context) in [
            ("extra2", EvaluateContext::Watch),
            ("extra2 = 5", EvaluateContext::Repl),
            ("extra2", EvaluateContext::Watch),
            ("VarType(extra2)", EvaluateContext::Watch),
        ] {
            let reply = adapter.call(Command::Evaluate {
                expression: input.into(),
                frame: None,
                context,
            });
            log.push(match reply {
                Ok(Reply::Evaluate { value }) => format!("{input}: {}", value.value),
                other => format!("{input}: {other:?}"),
            });
        }
        let Ok(Reply::StackTrace { frames }) = adapter.call(Command::StackTrace) else {
            panic!("stack")
        };
        let locals = variables(adapter, frames[0].id);
        log.push(format!("last local {:?}", locals.last().unwrap()));
        assert_eq!(adapter.call(Command::Continue), Ok(Reply::Done));
        log
    });
    assert_eq!(outcome, RunOutcome::Completed);
    assert_eq!(
        log,
        [
            "line 18",
            "extra2: 0",
            "extra2 = 5: ",
            "extra2: 5",
            "VarType(extra2): 3",
            "last local (\"extra2\", \"5\", \"Long\")",
        ]
    );
}

/// Q8m: Set Next Statement moves the stop to a line of the stopped procedure and the next F8
/// runs that line, again if it had run; a line of another procedure gets the VBE's message and
/// the stop stays. A line in another text than the module's (an edit came between, cvr1 15:29
/// finding 11) is refused.
#[test]
fn set_next_statement_moves_the_stop_within_its_procedure() {
    let modules: Modules = &[("DbgLocals", ModuleKind::Procedural, DBG_LOCALS)];
    let projects: Projects = Box::leak(Box::new([("VBAProject", modules)]));
    let (log, outcome) = debug_closure(projects, |adapter| {
        let mut log = Vec::new();
        let Ok(Reply::Breakpoints { .. }) =
            adapter.call(breakpoints(1, &[23], revision_text(DBG_LOCALS)))
        else {
            panic!("breakpoints")
        };
        assert_eq!(adapter.call(Command::ConfigurationDone), Ok(Reply::Done));
        let Event::Stopped(_) = adapter.event() else {
            panic!("stopped")
        };
        let before_an_edit = revision_text("Sub Main()\r\nEnd Sub\r\n");
        for (line, revision) in [
            (16, None),
            (18, None),
            (22, Some(before_an_edit)),
            (22, Some(revision_text(DBG_LOCALS))),
        ] {
            match adapter.call(Command::SetNextStatement {
                module: 1,
                revision,
                line,
                column: None,
            }) {
                Ok(Reply::Done) => {
                    let Event::Stopped(stopped) = adapter.event() else {
                        panic!("stopped")
                    };
                    log.push(format!(
                        "{line}: {:?} at line {}",
                        stopped.reason,
                        stopped.location.unwrap().line
                    ));
                }
                Err(error) => log.push(format!("{line}: {}", error.message)),
                Ok(other) => panic!("unexpected {other:?}"),
            }
        }
        assert_eq!(adapter.call(Command::StepOver), Ok(Reply::Done));
        let Event::Stopped(stopped) = adapter.event() else {
            panic!("stopped")
        };
        let Ok(Reply::Evaluate { value }) = adapter.call(Command::Evaluate {
            expression: "t".into(),
            frame: None,
            context: EvaluateContext::Watch,
        }) else {
            panic!("evaluate")
        };
        log.push(format!(
            "{:?} at line {}: t = {}",
            stopped.reason,
            stopped.location.unwrap().line,
            value.value
        ));
        assert_eq!(adapter.call(Command::Continue), Ok(Reply::Done));
        log
    });
    assert_eq!(outcome, RunOutcome::Completed);
    let refused = "Set Next Statement can only apply to executable lines within current procedure.";
    assert_eq!(
        log,
        [
            format!("16: {refused}"),
            format!("18: {refused}"),
            "22: the statement is in the module's text from before an edit".to_string(),
            "22: Goto at line 22".to_string(),
            // The step lands on the breakpoint.
            "Breakpoint at line 23: t = \"abc!!\"".to_string(),
        ]
    );
}

const MODULE_WATCH: &str = "Public total As Long\r\nSub Main()\r\n    Dim i As Long\r\n    For i = 1 To 2\r\n        total = total + i\r\n    Next i\r\n    Bump\r\nEnd Sub\r\nSub Bump()\r\n    total = total + 100\r\nEnd Sub\r\n";

/// Q7f: a break watch whose context is a module (the Watch dialog's Module, All Procedures)
/// breaks in any procedure; a procedure's variable is not defined in that context. With the
/// (All Modules) context (an empty procedure) it breaks the same way.
#[test]
fn a_watch_in_a_module_context_breaks_in_any_procedure() {
    for context in ["Mod1", ""] {
        let (log, outcome) = debug(MODULE_WATCH, move |adapter| {
            let mut log = Vec::new();
            let watch = |expression: &str| calcvba_debug_wire::BreakWatch {
                procedure: context.into(),
                expression: expression.into(),
                kind: calcvba_debug_wire::WatchKind::WhenChanged,
            };
            let Ok(Reply::Breakpoints { breakpoints }) = adapter.call(Command::SetBreakWatches {
                watches: vec![watch("total"), watch("i")],
            }) else {
                panic!("watches")
            };
            for placed in breakpoints {
                log.push(format!("{} {:?}", placed.verified, placed.message));
            }
            assert_eq!(adapter.call(Command::ConfigurationDone), Ok(Reply::Done));
            loop {
                match adapter.event() {
                    Event::Stopped(stopped) => {
                        let Ok(Reply::Evaluate { value }) = adapter.call(Command::Evaluate {
                            expression: "total".into(),
                            frame: None,
                            context: EvaluateContext::Watch,
                        }) else {
                            panic!("evaluate")
                        };
                        log.push(format!(
                            "line {}: total = {}",
                            stopped.location.unwrap().line,
                            value.value
                        ));
                        assert_eq!(adapter.call(Command::Continue), Ok(Reply::Done));
                    }
                    Event::Exited { outcome } => {
                        adapter.events.insert(0, Event::Exited { outcome });
                        break;
                    }
                    _ => {}
                }
            }
            log
        });
        assert_eq!(outcome, RunOutcome::Completed);
        assert_eq!(
            log,
            [
                "true None",
                "false Some(\"<Expression not defined in context>\")",
                "line 6: total = 1",
                "line 6: total = 3",
                "line 11: total = 103",
            ],
            "context {context:?}"
        );
    }
}

const CONTEXTS: Modules = &[
    (
        "DbgWatch",
        ModuleKind::Procedural,
        "Option Explicit\r\nPublic total As Long\r\nPrivate held As Variant\r\nSub Main()\r\n    Dim i As Long\r\n    For i = 1 To 5\r\n        total = total + i\r\n    Next i\r\n    held = 1.5\r\n    Bump2\r\nEnd Sub\r\nSub Never()\r\nEnd Sub\r\n",
    ),
    (
        "DbgWatch2",
        ModuleKind::Procedural,
        "Option Explicit\r\nPrivate other As Long\r\nSub Bump2()\r\n    Dim b As New Bag\r\n    other = other + 1\r\n    total = total + 100\r\n    b.Take\r\nEnd Sub\r\n",
    ),
    (
        "Bag",
        ModuleKind::Class,
        "Private n As Long\r\nPublic Sub Take()\r\n    n = 7\r\n    Stop\r\nEnd Sub\r\n",
    ),
];

/// A watch in the Watch dialog's context (cvr1 15:29 finding 10; the VBE: jzs1 Q6d, Q7e-f,
/// jzs2 J9, J12d). A module's, (All Procedures), shows what the module sees wherever VBA is
/// stopped and in design mode, its Private variables too; a procedure's shows while that
/// procedure is anywhere on the call stack and is out of context otherwise. (All Modules)
/// shows what the project makes public.
#[test]
fn a_watch_shows_its_contexts_value_wherever_vba_is_stopped() {
    let projects: Projects = Box::leak(Box::new([("VBAProject", CONTEXTS)]));
    let (log, outcome) = debug_closure(projects, |adapter| {
        let mut log = Vec::new();
        let watch = |adapter: &mut Adapter, context: &str, expression: &str| {
            let reply = adapter.call(Command::EvaluateWatch {
                context: context.into(),
                expression: expression.into(),
            });
            match reply {
                Ok(Reply::Evaluate { value }) => {
                    format!(
                        "{context} {expression}: {} {}",
                        value.value, value.type_name
                    )
                }
                Err(error) => format!("{context} {expression}: {:?}", error.code),
                other => format!("{context} {expression}: {other:?}"),
            }
        };
        for (context, expression) in [
            ("DbgWatch", "total"),
            ("DbgWatch", "i"),
            ("DbgWatch.Main", "total"),
            ("Bag", "n"),
            ("", "total"),
            ("Nowhere", "total"),
        ] {
            log.push(watch(adapter, context, expression));
        }
        assert_eq!(adapter.call(Command::ConfigurationDone), Ok(Reply::Done));
        let Event::Stopped(_) = adapter.event() else {
            panic!("stopped in Take")
        };
        for (context, expression) in [
            ("DbgWatch", "total"),
            ("VBAProject.DbgWatch", "total * 2"),
            ("DbgWatch", "held"),
            ("DbgWatch", "other"),
            ("DbgWatch2", "other"),
            ("DbgWatch", "i"),
            ("DbgWatch.Main", "i"),
            ("vbaproject.dbgwatch.main", "i + total"),
            ("DbgWatch.Never", "total"),
            ("Bag", "n"),
            ("", "total + 1"),
            ("", "n"),
        ] {
            log.push(watch(adapter, context, expression));
        }
        assert_eq!(adapter.call(Command::Continue), Ok(Reply::Done));
        log
    });
    assert_eq!(outcome, RunOutcome::Completed);
    assert_eq!(
        log,
        [
            "DbgWatch total: 0 Long",
            "DbgWatch i: NotDefinedInContext",
            "DbgWatch.Main total: OutOfContext",
            "Bag n: OutOfContext",
            " total: 0 Long",
            "Nowhere total: BadRequest",
            "DbgWatch total: 115 Long",
            "VBAProject.DbgWatch total * 2: 230 Long",
            "DbgWatch held: 1.5 Variant/Double",
            "DbgWatch other: NotDefinedInContext",
            "DbgWatch2 other: 1 Long",
            "DbgWatch i: NotDefinedInContext",
            "DbgWatch.Main i: 6 Long",
            "vbaproject.dbgwatch.main i + total: 121 Long",
            "DbgWatch.Never total: OutOfContext",
            "Bag n: 7 Long",
            " total + 1: 116 Long",
            " n: NotDefinedInContext",
        ]
    );
}

const ALL_MODULES: Modules = &[
    (
        "Module1",
        ModuleKind::Procedural,
        "Public n As Long\r\nPrivate held As Long\r\nSub Main()\r\n    Dim n As Long, b As New Bag\r\n    n = 5\r\n    Module1.n = 9\r\n    Stop\r\n    b.Take\r\n    Stop\r\nEnd Sub\r\n",
    ),
    (
        "Bag",
        ModuleKind::Class,
        "Private n As Long\r\nPublic Sub Take()\r\n    n = 7\r\n    Stop\r\nEnd Sub\r\n",
    ),
];

/// A watch with the (All Modules) context sees the project's public names wherever VBA is
/// stopped, never the stopped procedure's variables nor a module's Private ones (the VBE:
/// rvf7 Q1 w4 and its extra rows).
#[test]
fn an_all_modules_watch_sees_the_projects_public_names() {
    let projects: Projects = Box::leak(Box::new([("VBAProject", ALL_MODULES)]));
    let (log, outcome) = debug_closure(projects, |adapter| {
        let mut log = Vec::new();
        let rows = |adapter: &mut Adapter| {
            ["n", "n + 0", "Module1.n", "b", "held", "Me"]
                .map(|expression| {
                    let reply = adapter.call(Command::EvaluateWatch {
                        context: String::new(),
                        expression: expression.into(),
                    });
                    match reply {
                        Ok(Reply::Evaluate { value }) => value.value,
                        Err(error) => error.message,
                        other => format!("{other:?}"),
                    }
                })
                .join(", ")
        };
        log.push(rows(adapter));
        assert_eq!(adapter.call(Command::ConfigurationDone), Ok(Reply::Done));
        for _ in 0..3 {
            let Event::Stopped(_) = adapter.event() else {
                panic!("stopped")
            };
            log.push(rows(adapter));
            assert_eq!(adapter.call(Command::Continue), Ok(Reply::Done));
        }
        log
    });
    assert_eq!(outcome, RunOutcome::Completed);
    let undefined = "<Expression not defined in context>, <Expression not defined in context>, <Variable not yet created in this context>";
    assert_eq!(
        log,
        [0, 9, 9, 9].map(|n| format!("{n}, {n}, {n}, {undefined}"))
    );
}

/// A break watch with the (All Modules) context breaks where the project's public variable
/// changes, not where a local or a Private variable of the same name does.
#[test]
fn an_all_modules_break_watch_breaks_on_the_projects_public_names() {
    let modules: Modules = &[(
        "Module1",
        ModuleKind::Procedural,
        "Public n As Long\r\nPrivate held As Long\r\nSub Main()\r\n    Dim n As Long, b As Long\r\n    n = 5\r\n    Module1.n = 9\r\n    n = 7\r\n    held = 1\r\nEnd Sub\r\n",
    )];
    let projects: Projects = Box::leak(Box::new([("VBAProject", modules)]));
    let (log, outcome) = debug_closure(projects, |adapter| {
        let watch = |expression: &str| calcvba_debug_wire::BreakWatch {
            procedure: String::new(),
            expression: expression.into(),
            kind: calcvba_debug_wire::WatchKind::WhenChanged,
        };
        let Ok(Reply::Breakpoints { breakpoints }) = adapter.call(Command::SetBreakWatches {
            watches: vec![watch("n"), watch("held"), watch("b")],
        }) else {
            panic!("watches")
        };
        let mut log: Vec<String> = breakpoints
            .iter()
            .map(|placed| format!("{} {:?}", placed.verified, placed.message))
            .collect();
        assert_eq!(adapter.call(Command::ConfigurationDone), Ok(Reply::Done));
        loop {
            match adapter.event() {
                Event::Stopped(stopped) => {
                    log.push(format!(
                        "{:?} {} {:?}",
                        stopped.reason,
                        stopped.location.unwrap().line,
                        stopped.watch == Some(breakpoints[0].id)
                    ));
                    assert_eq!(adapter.call(Command::Continue), Ok(Reply::Done));
                }
                Event::Exited { outcome } => {
                    adapter.events.insert(0, Event::Exited { outcome });
                    break;
                }
                _ => {}
            }
        }
        log
    });
    assert_eq!(outcome, RunOutcome::Completed);
    assert_eq!(
        log,
        [
            "true None",
            "false Some(\"<Expression not defined in context>\")",
            "false Some(\"<Expression not defined in context>\")",
            "Breakpoint 7 true",
        ]
    );
}

/// The Watch dialog spells a property's procedures `Size(Get)` and `Size(Let)`, each a context
/// of its own: the Let's shows the Let's variable while the Get it called is stopped (the VBE:
/// rvf7 Q3). `Size`, their name in the Call Stack, is whichever runs.
#[test]
fn a_watch_context_names_one_of_a_propertys_procedures() {
    let source = "Private held As Long\r\nProperty Get Size() As Long\r\n    Dim n As Long\r\n    n = 10 + held\r\n    Stop\r\n    Size = n\r\nEnd Property\r\nProperty Let Size(ByVal value As Long)\r\n    Dim n As Long\r\n    n = value\r\n    Stop\r\n    held = Size\r\nEnd Property\r\nSub Main()\r\n    Stop\r\n    Size = 3\r\nEnd Sub\r\n";
    let modules: Modules = Box::leak(Box::new([("Mod1", ModuleKind::Procedural, source)]));
    let projects: Projects = Box::leak(Box::new([("VBAProject", modules)]));
    let (log, outcome) = debug_closure(projects, |adapter| {
        let mut log = Vec::new();
        assert_eq!(adapter.call(Command::ConfigurationDone), Ok(Reply::Done));
        for _ in 0..3 {
            let Event::Stopped(_) = adapter.event() else {
                panic!("stopped")
            };
            for context in ["Mod1.Size", "VBAProject.Mod1.Size(Get)", "mod1.size(let)"] {
                let reply = adapter.call(Command::EvaluateWatch {
                    context: context.into(),
                    expression: "n".into(),
                });
                log.push(match reply {
                    Ok(Reply::Evaluate { value }) => value.value,
                    Err(error) => format!("{:?}", error.code),
                    other => format!("{other:?}"),
                });
            }
            assert_eq!(adapter.call(Command::Continue), Ok(Reply::Done));
        }
        log
    });
    assert_eq!(outcome, RunOutcome::Completed);
    let out = "OutOfContext";
    assert_eq!(log, [out, out, out, "3", out, "3", "10", "10", "3"]);
}

const PROPERTY_WATCH: &str = "Private held As Long\r\nProperty Get Size() As Long\r\n    Dim n As Long\r\n    n = 10 + held\r\n    Size = n\r\nEnd Property\r\nProperty Let Size(ByVal value As Long)\r\n    Dim n As Long\r\n    n = value\r\n    held = n\r\n    value = 0\r\n    held = held + 1\r\nEnd Property\r\nSub Main()\r\n    Size = 3\r\n    Debug.Print Size\r\nEnd Sub\r\n";

/// A break watch in one of a property's procedures breaks there alone; one whose context is
/// the property's name breaks in each of its procedures that has the names the watch uses. A
/// watch made from a frame names its frame's procedure.
#[test]
fn a_break_watch_in_a_property_breaks_in_its_context() {
    for (context, expected) in [
        (
            "Mod1.Size",
            [
                "true true false",
                "line 10: n",
                "line 12: value",
                "line 5: n",
            ]
            .as_slice(),
        ),
        (
            "Mod1.Size(Let)",
            &["true true false", "line 10: n", "line 12: value"],
        ),
        ("Proj.Mod1.Size(Get)", &["true false false", "line 5: n"]),
    ] {
        let (log, outcome) = debug(PROPERTY_WATCH, move |adapter| {
            let names = ["n", "value", "missing"];
            let Ok(Reply::Breakpoints { breakpoints }) = adapter.call(Command::SetBreakWatches {
                watches: names
                    .map(|expression| calcvba_debug_wire::BreakWatch {
                        procedure: context.into(),
                        expression: expression.into(),
                        kind: calcvba_debug_wire::WatchKind::WhenChanged,
                    })
                    .into(),
            }) else {
                panic!("watches")
            };
            let verified: Vec<String> = breakpoints
                .iter()
                .map(|placed| placed.verified.to_string())
                .collect();
            let mut log = vec![verified.join(" ")];
            assert_eq!(adapter.call(Command::ConfigurationDone), Ok(Reply::Done));
            loop {
                match adapter.event() {
                    Event::Stopped(stopped) => {
                        let line = stopped.location.unwrap().line;
                        let watch = breakpoints
                            .iter()
                            .position(|placed| Some(placed.id) == stopped.watch)
                            .unwrap();
                        log.push(format!("line {line}: {}", names[watch]));
                        let target = adapter.call(Command::WatchTarget {
                            reference: None,
                            variable: "n".into(),
                            frame: None,
                        });
                        let kind = if line == 5 { "Get" } else { "Let" };
                        assert_eq!(
                            target,
                            Ok(Reply::WatchTarget {
                                procedure: format!("Proj.Mod1.Size({kind})"),
                                expression: "n".into(),
                            })
                        );
                        assert_eq!(adapter.call(Command::Continue), Ok(Reply::Done));
                    }
                    Event::Exited { outcome } => {
                        adapter.events.insert(0, Event::Exited { outcome });
                        break;
                    }
                    _ => {}
                }
            }
            log
        });
        assert_eq!(outcome, RunOutcome::Completed);
        assert_eq!(log, expected, "{context}");
    }
}

const SIDE_EFFECT: &str = "Private hits As Long\r\nFunction Bump() As Boolean\r\n    hits = hits + 1\r\nEnd Function\r\nFunction Seen() As Long\r\n    Seen = hits\r\nEnd Function\r\nSub Main()\r\n    Dim i As Long\r\n    i = 1\r\n    i = 2\r\nEnd Sub\r\n";

/// cvr1 2026-12-09 finding 3: the break watches an adapter set go when it disconnects. A watch
/// that runs VBA (here one that counts its calls in a module variable) runs no more in the
/// host's later calls.
#[test]
fn break_watches_go_when_the_adapter_disconnects() {
    let modules: Modules = &[("Mod1", ModuleKind::Procedural, SIDE_EFFECT)];
    let projects: Projects = Box::leak(Box::new([("Proj", modules)]));
    let units = compile_closure(projects);
    let (manifest, program, map) = &units[0];
    let services = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[program], &services).unwrap();
    let pause = vm.enable_debugging(&[Some(map)]).unwrap();
    let (link, requests, replies) = Link::in_memory();
    let mut adapter = Adapter {
        requests,
        replies,
        pause: pause.clone(),
        next: 0,
        events: Vec::new(),
    };
    let sources = vec![ModuleSource {
        unit: 0,
        name: "Mod1".into(),
        path: None,
        text: SIDE_EFFECT.into(),
    }];
    let session = Rc::new(RefCell::new(Session::new(
        Some(link),
        vec![program],
        vec![Some(map)],
        sources,
        pause,
    )));
    session
        .borrow_mut()
        .set_compiler(Box::new(Manifests(vec![manifest.clone()])));
    let driver = std::thread::spawn(move || {
        let Ok(Reply::Breakpoints { breakpoints }) = adapter.call(Command::SetBreakWatches {
            watches: vec![calcvba_debug_wire::BreakWatch {
                procedure: "Mod1.Main".into(),
                expression: "Bump()".into(),
                kind: calcvba_debug_wire::WatchKind::WhenTrue,
            }],
        }) else {
            panic!("watches")
        };
        assert!(breakpoints[0].verified, "{breakpoints:?}");
        assert_eq!(adapter.call(Command::ConfigurationDone), Ok(Reply::Done));
        assert_eq!(adapter.call(Command::Disconnect), Ok(Reply::Done));
    });
    session.borrow_mut().configure(&mut vm);
    vm.set_debug_host(Some(Box::new(AgentHost(Rc::clone(&session)))))
        .unwrap();
    // Between calls, the host answers the adapter: it disconnects.
    while !session.borrow().detached() {
        session.borrow_mut().attention(&mut vm);
        std::thread::yield_now();
    }
    driver.join().unwrap();
    let func = |name: &str| {
        FuncId(
            program
                .funcs
                .iter()
                .position(|func| func.name.eq_ignore_ascii_case(name))
                .unwrap(),
        )
    };
    vm.invoke_function_values(func("Main"), Vec::new()).unwrap();
    let hits = vm.invoke_function_values(func("Seen"), Vec::new()).unwrap();
    assert_eq!(hits.as_i32(), Some(0), "the watch ran after the disconnect");
}

const WATCHED_WORK: &str = "Option Explicit\r\nPublic total As Long\r\nSub Main()\r\n    Stop\r\n    Work\r\n    Work\r\nEnd Sub\r\nSub Work()\r\n    Dim i As Long, j As Long\r\n    For i = 1 To 2\r\n        total = total + i\r\n    Next i\r\nEnd Sub\r\n";

/// cvr1 2026-12-09 finding 7: an edit keeps the break watches. Each is compiled again against
/// the edited code under the id the adapter has; one that no longer binds (its variable is
/// gone) is reported unverified.
#[test]
fn break_watches_bind_again_after_an_edit() {
    let (log, outcome) = debug(WATCHED_WORK, |adapter| {
        let mut log = Vec::new();
        let watch = |expression: &str, kind| calcvba_debug_wire::BreakWatch {
            procedure: "Mod1.Work".into(),
            expression: expression.into(),
            kind,
        };
        let Ok(Reply::Breakpoints { breakpoints }) = adapter.call(Command::SetBreakWatches {
            watches: vec![
                watch("total", calcvba_debug_wire::WatchKind::WhenChanged),
                watch("j = 1", calcvba_debug_wire::WatchKind::WhenTrue),
            ],
        }) else {
            panic!("watches")
        };
        let ids: Vec<u64> = breakpoints.iter().map(|placed| placed.id).collect();
        assert!(
            breakpoints.iter().all(|placed| placed.verified),
            "{breakpoints:?}"
        );
        let name = |id: u64| ["total", "j = 1"][ids.iter().position(|&known| known == id).unwrap()];
        assert_eq!(adapter.call(Command::ConfigurationDone), Ok(Reply::Done));
        let Event::Stopped(stopped) = adapter.event() else {
            panic!("stopped")
        };
        assert_eq!(stopped.reason, StopReason::Stop);
        let edited = WATCHED_WORK.replace("Dim i As Long, j As Long", "Dim i As Long");
        let Ok(Reply::Edited { changed, .. }) = adapter.call(Command::ApplyEdits {
            edits: vec![ModuleEdit {
                module: 1,
                text: edited,
            }],
        }) else {
            panic!("edit")
        };
        log.push(format!("edited {changed:?}"));
        assert_eq!(adapter.call(Command::Continue), Ok(Reply::Done));
        loop {
            match adapter.event() {
                Event::Breakpoint { breakpoint } => log.push(format!(
                    "{}: verified {} {:?}",
                    name(breakpoint.id),
                    breakpoint.verified,
                    breakpoint.message
                )),
                Event::Stopped(stopped) => {
                    let Ok(Reply::Evaluate { value }) = adapter.call(Command::Evaluate {
                        expression: "total".into(),
                        frame: None,
                        context: EvaluateContext::Watch,
                    }) else {
                        panic!("evaluate")
                    };
                    log.push(format!(
                        "{} at line {}: total = {}",
                        stopped.watch.map_or("no watch", name),
                        stopped.location.unwrap().line,
                        value.value
                    ));
                    assert_eq!(adapter.call(Command::Continue), Ok(Reply::Done));
                }
                Event::Exited { outcome } => {
                    adapter.events.insert(0, Event::Exited { outcome });
                    break;
                }
                _ => {}
            }
        }
        log
    });
    assert_eq!(outcome, RunOutcome::Completed);
    assert_eq!(
        log,
        [
            "edited [\"Mod1.Work\"]",
            "j = 1: verified false Some(\"<Expression not defined in context>\")",
            "total at line 12: total = 1",
            "total at line 12: total = 3",
            "total at line 12: total = 4",
            "total at line 12: total = 6",
        ]
    );
}

/// RUN-ON-WINDOWS J10's module DbgHeld, its `HeldMain` as `Main`, lines as there.
const HELD: &str = "Option Explicit\r\nSub Main()\r\n    Dim i As Long, s As String\r\n    s = \"a\"\r\n    For i = 1 To 3\r\n        s = s & i\r\n    Next\r\n    With New Collection\r\n        .Add s\r\n        Debug.Print .Count; s\r\n    End With\r\nEnd Sub\r\n";

/// Run `source` with a breakpoint on `line`; at the `stop`th stop there apply `edited`, then
/// step to the end: the edit's reply, and each line a step stops on with `s` there.
fn edit_then_step(source: &'static str, line: u32, stop: usize, edited: String) -> Vec<String> {
    let (log, outcome) = debug(source, move |adapter| {
        let mut log = Vec::new();
        let Ok(Reply::Breakpoints { .. }) =
            adapter.call(breakpoints(1, &[line], revision_text(source)))
        else {
            panic!("breakpoints")
        };
        assert_eq!(adapter.call(Command::ConfigurationDone), Ok(Reply::Done));
        for _ in 1..stop {
            let Event::Stopped(_) = adapter.event() else {
                panic!("stopped")
            };
            assert_eq!(adapter.call(Command::Continue), Ok(Reply::Done));
        }
        let Event::Stopped(_) = adapter.event() else {
            panic!("stopped")
        };
        match adapter.call(Command::ApplyEdits {
            edits: vec![ModuleEdit {
                module: 1,
                text: edited,
            }],
        }) {
            Ok(Reply::Edited { changed, .. }) => log.push(format!("edited {changed:?}")),
            other => {
                log.push(format!("{other:?}"));
                let Ok(Reply::Breakpoints { .. }) =
                    adapter.call(breakpoints(1, &[], revision_text(source)))
                else {
                    panic!("breakpoints")
                };
                assert_eq!(adapter.call(Command::Continue), Ok(Reply::Done));
                return log;
            }
        }
        loop {
            assert_eq!(adapter.call(Command::StepOver), Ok(Reply::Done));
            match adapter.event() {
                Event::Stopped(stopped) => {
                    let Ok(Reply::Evaluate { value }) = adapter.call(Command::Evaluate {
                        expression: "s".into(),
                        frame: None,
                        context: EvaluateContext::Watch,
                    }) else {
                        panic!("evaluate")
                    };
                    log.push(format!(
                        "{} {}",
                        stopped.location.unwrap().line,
                        value.value
                    ));
                }
                Event::Exited { outcome } => {
                    adapter.events.insert(0, Event::Exited { outcome });
                    break;
                }
                _ => {}
            }
        }
        log
    });
    assert_eq!(outcome, RunOutcome::Completed, "{log:?}");
    log
}

/// An edit while VBA is stopped inside a `For` or a `With` goes on as in the VBE, with no
/// reset prompt (RUN-ON-WINDOWS J10): the loop's and the receiver's state survive it.
#[test]
fn an_edit_inside_a_for_or_with_goes_on() {
    let edited = |from: &str, to: &str| {
        assert!(HELD.contains(from));
        HELD.replace(from, to)
    };
    // a) A line that already ran changes: no effect; the loop runs on.
    assert_eq!(
        edit_then_step(HELD, 6, 1, edited("s = \"a\"", "s = \"b\"")),
        [
            "edited [\"Mod1.Main\"]",
            "7 \"a1\"",
            "6 \"a1\"",
            "7 \"a12\"",
            "6 \"a12\"",
            "7 \"a123\"",
            "8 \"a123\"",
            "9 \"a123\"",
            "10 \"a123\"",
            "11 \"a123\"",
            "12 \"a123\"",
        ]
    );
    // b) The stopped line itself, at the second stop: the edited line runs.
    assert_eq!(
        edit_then_step(HELD, 6, 2, edited("s = s & i\r\n", "s = s & i & \"-\"\r\n")),
        [
            "edited [\"Mod1.Main\"]",
            "7 \"a12-\"",
            "6 \"a12-\"",
            "7 \"a12-3-\"",
            "8 \"a12-3-\"",
            "9 \"a12-3-\"",
            "10 \"a12-3-\"",
            "11 \"a12-3-\"",
            "12 \"a12-3-\"",
        ]
    );
    // c) Stopped in the With: its object is still the receiver (`.Count` runs).
    assert_eq!(
        edit_then_step(HELD, 9, 1, edited("s = \"a\"", "s = \"c\"")),
        [
            "edited [\"Mod1.Main\"]",
            "10 \"a123\"",
            "11 \"a123\"",
            "12 \"a123\"",
        ]
    );
    // d) A new Dim above: the stop moves with its line.
    assert_eq!(
        edit_then_step(
            HELD,
            6,
            1,
            edited(
                "    Dim i As Long, s As String\r\n",
                "    Dim i As Long, s As String\r\n    Dim extra As Long\r\n"
            )
        ),
        [
            "edited [\"Mod1.Main\"]",
            "8 \"a1\"",
            "7 \"a1\"",
            "8 \"a12\"",
            "7 \"a12\"",
            "8 \"a123\"",
            "9 \"a123\"",
            "10 \"a123\"",
            "11 \"a123\"",
            "12 \"a123\"",
            "13 \"a123\"",
        ]
    );
}

const HELD_EACH: &str = "Option Explicit\r\nSub Main()\r\n    Dim v As Variant, s As String\r\n    s = \"a\"\r\n    For Each v In Array(1, 2, 3)\r\n        s = s & v\r\n    Next\r\nEnd Sub\r\n";

#[test]
fn changing_an_active_for_header_keeps_the_limit_and_steps_the_new_counter() {
    const FOR: &str = "Option Explicit\r\nSub Main()\r\n    Dim i As Long, j As Long, s As String\r\n    For i = 1 To 3\r\n        s = s & i & j\r\n    Next\r\nEnd Sub\r\n";
    // Excel 20625 (dc-yf0aw). i stays 1, j starts at its current value of 0.
    assert_eq!(
        edit_then_step(
            FOR,
            5,
            1,
            FOR.replace("For i = 1 To 3", "For j = 2 To i + 4")
        ),
        [
            "edited [\"Mod1.Main\"]",
            "6 \"10\"",
            "5 \"10\"",
            "6 \"1011\"",
            "5 \"1011\"",
            "6 \"101112\"",
            "5 \"101112\"",
            "6 \"10111213\"",
            "7 \"10111213\"",
        ]
    );
}

#[test]
fn changing_an_active_for_each_source_keeps_the_original_enumerator() {
    assert_eq!(
        edit_then_step(
            HELD_EACH,
            6,
            2,
            HELD_EACH.replace("Array(1, 2, 3)", "Array(Len(s), 5)")
        ),
        [
            "edited [\"Mod1.Main\"]",
            "7 \"a12\"",
            "6 \"a12\"",
            "7 \"a123\"",
            "8 \"a123\"",
        ]
    );
}

#[test]
fn changing_an_active_with_header_needs_reset() {
    const WITH: &str = "Option Explicit\r\nSub Main()\r\n    Dim a As New Collection, b As New Collection, s As String\r\n    With a\r\n        s = CStr(.Count)\r\n    End With\r\nEnd Sub\r\n";
    const GLOBAL_WITH: &str = "Option Explicit\r\nPrivate a As New Collection\r\nSub Main()\r\n    Dim s As String\r\n    With a\r\n        s = CStr(.Count)\r\n    End With\r\nEnd Sub\r\n";
    for (original, line, before, after) in [
        (WITH, 5, "With a", "With b"),
        (
            GLOBAL_WITH,
            6,
            "    Dim s As String",
            "    Dim a As Collection, s As String",
        ),
    ] {
        let result = edit_then_step(original, line, 1, original.replace(before, after));
        assert_eq!(result.len(), 1, "{before} changed to {after}: {result:?}");
        assert!(
            result[0].contains("NeedsReset"),
            "{before} changed to {after}: {result:?}"
        );
    }

    assert_eq!(
        edit_then_step(WITH, 5, 1, WITH.replace("CStr(.Count)", "CStr(.Count + 7)")),
        ["edited [\"Mod1.Main\"]", "6 \"7\"", "7 \"7\""]
    );
    assert_eq!(
        edit_then_step(
            WITH,
            5,
            1,
            WITH.replace("    Dim a", "    Dim extra As Long\r\n    Dim a")
        ),
        ["edited [\"Mod1.Main\"]", "7 \"0\"", "8 \"0\""]
    );
}

/// A `For Each` goes on after an edit as J10's `For` does, its enumerator and lock moved to
/// the new code (RUN-ON-WINDOWS J10e asks the VBE). An edit that takes the stop out of the
/// `For` it is in needs a reset (J10f asks the VBE).
#[test]
fn an_edit_inside_a_for_each_goes_on() {
    assert_eq!(
        edit_then_step(
            HELD_EACH,
            6,
            1,
            HELD_EACH.replace(
                "    s = \"a\"\r\n",
                "    s = \"a\"\r\n    s = s & \"!\"\r\n"
            )
        ),
        [
            "edited [\"Mod1.Main\"]",
            "8 \"a1\"",
            "7 \"a1\"",
            "8 \"a12\"",
            "7 \"a12\"",
            "8 \"a123\"",
            "9 \"a123\"",
        ]
    );
    let unlooped = HELD
        .replace("    For i = 1 To 3\r\n", "")
        .replace("    Next\r\n", "");
    let refused = edit_then_step(HELD, 6, 1, unlooped);
    assert_eq!(refused.len(), 1);
    assert!(
        refused[0].contains("NeedsReset")
            && refused[0].contains("the For, For Each or With block it is stopped in changes"),
        "{refused:?}"
    );
}

const APP_STOPS: &str =
    "Sub Main()\r\n    Dim r As Long\r\n    Stop\r\n    r = Twice(21)\r\n    Stop\r\nEnd Sub\r\n";
const LIB_TIMES_3: &str =
    "Function Twice(v As Long) As Long\r\n    Twice = v * 3\r\nEnd Function\r\n";

/// cvr1 finding 6: an edit of several projects goes on with all of them or none. When one
/// project's edit does not compile, or needs a reset, the others keep their code.
#[test]
fn an_edit_that_fails_in_one_project_changes_no_project() {
    let projects: Projects = &[
        (
            "LibProj",
            &[("Module1", ModuleKind::Procedural, LIB_MODULE1)],
        ),
        ("AppProj", &[("Module1", ModuleKind::Procedural, APP_STOPS)]),
    ];
    let (log, outcome) = debug_closure(projects, |adapter| {
        let mut log = Vec::new();
        assert_eq!(adapter.call(Command::ConfigurationDone), Ok(Reply::Done));
        let Event::Stopped(_) = adapter.event() else {
            panic!("stopped")
        };
        // A new procedure in the app (a reset, Q8i), then a text that does not compile.
        let added = format!("{APP_STOPS}Sub Extra()\r\nEnd Sub\r\n");
        for app in [added.as_str(), "Sub Main(\r\n"] {
            let result = adapter.call(Command::ApplyEdits {
                edits: vec![
                    ModuleEdit {
                        module: 1,
                        text: LIB_TIMES_3.into(),
                    },
                    ModuleEdit {
                        module: 2,
                        text: app.into(),
                    },
                ],
            });
            log.push(format!("{:?}", result.map_err(|error| error.code)));
            let Ok(Reply::Source { text }) = adapter.call(Command::Source { module: 1 }) else {
                panic!("source")
            };
            assert_eq!(text, LIB_MODULE1);
        }
        assert_eq!(adapter.call(Command::Continue), Ok(Reply::Done));
        let Event::Stopped(_) = adapter.event() else {
            panic!("stopped")
        };
        let Ok(Reply::Evaluate { value }) = adapter.call(Command::Evaluate {
            expression: "r".into(),
            frame: None,
            context: EvaluateContext::Watch,
        }) else {
            panic!("evaluate")
        };
        log.push(format!("r = {}", value.value));
        assert_eq!(adapter.call(Command::Continue), Ok(Reply::Done));
        log
    });
    assert_eq!(outcome, RunOutcome::Completed);
    assert_eq!(
        log,
        [
            "Err(NeedsReset)",
            "Err(Compile)",
            // The library's old Twice.
            "r = 42"
        ]
    );
}

const DIVIDE: &str = "Sub Main()\r\n    Dim x As Long\r\n    x = 1\r\n    x = x / 0\r\nEnd Sub\r\n";

#[test]
fn an_unhandled_error_stops_at_its_statement_when_error_trapping_asks() {
    let (log, outcome) = debug(DIVIDE, |adapter| {
        assert_eq!(
            adapter.call(Command::SetErrorTrapping {
                trapping: calcvba_debug_wire::ErrorTrapping::BreakOnUnhandledErrors,
            }),
            Ok(Reply::Done)
        );
        assert_eq!(adapter.call(Command::ConfigurationDone), Ok(Reply::Done));
        let Event::Stopped(stopped) = adapter.event() else {
            panic!("stopped")
        };
        let error = stopped.error.expect("error info");
        let log = format!(
            "{:?} line {} error {} {}",
            stopped.reason,
            stopped.location.unwrap().line,
            error.number,
            error.description
        );
        assert_eq!(adapter.call(Command::Terminate), Ok(Reply::Done));
        log
    });
    assert_eq!(log, "Error line 4 error 11 Division by zero");
    assert_eq!(outcome, RunOutcome::Terminated);
}

/// The errors `source` stops at under Break on All Errors, with the explanation each carries, on
/// a host of `mode`. Each stop is skipped with Set Next Statement to the lines in `skip_to`.
fn explained_stops(
    mode: calcvba_hal::PolicyMode,
    source: &'static str,
    skip_to: &'static [u32],
) -> Vec<(i32, Option<String>)> {
    let services = calcvba_hal::PolicyHost::with_mode(
        Arc::new(NullHostServices::new(HostPolicy::default())),
        mode,
    )
    .into_host();
    let modules: Modules = Box::leak(Box::new([("Mod1", ModuleKind::Procedural, source)]));
    let projects: Projects = Box::leak(Box::new([("Proj", modules)]));
    let (stops, outcome) = debug_closure_on(&*services, projects, None, move |adapter| {
        assert_eq!(
            adapter.call(Command::SetErrorTrapping {
                trapping: calcvba_debug_wire::ErrorTrapping::BreakOnAllErrors,
            }),
            Ok(Reply::Done)
        );
        assert_eq!(adapter.call(Command::ConfigurationDone), Ok(Reply::Done));
        let mut stops = Vec::new();
        for &line in skip_to {
            let Event::Stopped(stopped) = adapter.event() else {
                panic!("stopped")
            };
            let module = stopped.location.unwrap().module;
            let error = stopped.error.expect("error info");
            stops.push((error.number, error.explanation));
            assert_eq!(
                adapter.call(Command::SetNextStatement {
                    module,
                    revision: None,
                    line,
                    column: None,
                }),
                Ok(Reply::Done)
            );
            let Event::Stopped(moved) = adapter.event() else {
                panic!("moved")
            };
            assert_eq!(moved.reason, StopReason::Goto);
            assert_eq!(adapter.call(Command::Continue), Ok(Reply::Done));
        }
        stops
    });
    assert_eq!(outcome, RunOutcome::Completed);
    stops
}

/// dc-63dlo: an error stop about an object outside the project says who decided. An error of the
/// project's own has no such record, also when an outside object failed with that number before.
#[test]
fn an_error_stop_explains_an_outside_object_and_no_other_error() {
    const SOURCE: &str = "Sub Main()\r\n    Dim o As Object\r\n    Set o = CreateObject(\"No.Such.Class\")\r\n    Err.Raise 429\r\n    Err.Raise 1000\r\n    Set o = Nothing\r\nEnd Sub\r\n";
    for (mode, decided) in [
        (calcvba_hal::PolicyMode::Full, "decided by CalcVBA"),
        (calcvba_hal::PolicyMode::Safe, "decided by the policy"),
    ] {
        let stops = explained_stops(mode, SOURCE, &[4, 5, 6]);
        let numbers: Vec<i32> = stops.iter().map(|stop| stop.0).collect();
        assert_eq!(numbers, [429, 429, 1000], "{stops:?}");
        let explanation = stops[0].1.as_deref().expect("the outside object's record");
        assert!(explanation.contains("No.Such.Class"), "{explanation}");
        assert!(explanation.contains(decided), "{explanation}");
        assert_eq!((&stops[1].1, &stops[2].1), (&None, &None));
    }
}

/// Stay stopped until the host's pump has run a few times: how often it runs in a given time
/// depends on the system's timer.
fn wait_for_pumps(pumped: &AtomicU32) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while pumped.load(Ordering::Relaxed) < 5 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn an_adapter_attaches_to_a_running_loop_and_the_host_pumps_while_stopped() {
    let modules: Modules = &[("Mod1", ModuleKind::Procedural, LOOP)];
    let (program, map) = compile(modules);
    let services = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&program], &services).unwrap();
    let pause = vm.enable_debugging(&[Some(&map)]).unwrap();
    let (links, incoming) = std::sync::mpsc::channel();
    let pumped = Arc::new(AtomicU32::new(0));
    let mut session = Session::new(
        None,
        vec![&program],
        vec![Some(&map)],
        Vec::new(),
        pause.clone(),
    );
    session.adopt_from(incoming);
    {
        let pumped = Arc::clone(&pumped);
        session.set_pump(
            Box::new(move || {
                pumped.fetch_add(1, Ordering::Relaxed);
            }),
            Duration::from_millis(2),
        );
    }
    let session = Rc::new(RefCell::new(session));
    let stopped_pumps = Arc::clone(&pumped);
    let driver = std::thread::spawn(move || {
        // The loop runs with no adapter; then one attaches, as the listener thread would.
        std::thread::sleep(Duration::from_millis(20));
        let (link, requests, replies) = Link::in_memory();
        links.send(link).unwrap();
        pause.request();
        let mut adapter = Adapter {
            requests,
            replies,
            pause,
            next: 0,
            events: Vec::new(),
        };
        assert_eq!(adapter.call(Command::Pause), Ok(Reply::Done));
        let Event::Stopped(stopped) = adapter.event() else {
            panic!("stopped")
        };
        assert_eq!(stopped.reason, StopReason::Pause);
        wait_for_pumps(&stopped_pumps);
        let Ok(Reply::Evaluate { value }) = adapter.call(Command::Evaluate {
            expression: "i".into(),
            frame: None,
            context: EvaluateContext::Watch,
        }) else {
            panic!("evaluate")
        };
        assert!(value.value.parse::<i64>().unwrap() > 0);
        assert_eq!(adapter.call(Command::Terminate), Ok(Reply::Done));
    });
    vm.set_debug_host(Some(Box::new(AgentHost(Rc::clone(&session)))))
        .unwrap();
    let main = FuncId(
        program
            .funcs
            .iter()
            .position(|func| func.name.eq_ignore_ascii_case("Main"))
            .unwrap(),
    );
    let _ = vm.invoke_function_values(main, Vec::new());
    assert!(vm.debug_take_terminated());
    driver.join().unwrap();
    let pumped = pumped.load(Ordering::Relaxed);
    assert!(pumped >= 5, "pumped {pumped} times");
}

#[test]
fn a_silent_connection_does_not_hold_up_the_next_adapter() {
    // cvr1 finding 17: the handshake has a deadline.
    use calcvba_debug_agent::Listener;
    use calcvba_debug_wire::{Hello, Message, PROTOCOL, RunState, read_message, write_message};
    use std::io::BufReader;
    use std::net::TcpStream;
    let mut listener = Listener::bind("127.0.0.1:0", Some("t0k".into())).unwrap();
    listener.set_handshake_timeout(Duration::from_millis(200));
    let addr = listener.local_addr().unwrap();
    let hello = Hello {
        protocol: PROTOCOL,
        pid: std::process::id(),
        host: "test".into(),
        program: "p".into(),
        token: None,
        state: RunState::Configuring,
        modules: Vec::new(),
        supports_watch_context: false,
    };
    let (done, accepted) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let link = listener.accept(hello, std::sync::Arc::new(|| {}));
        let _ = done.send(link.is_ok());
    });
    // Connects and says nothing.
    let _silent = TcpStream::connect(addr).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    let mut adapter = TcpStream::connect(addr).unwrap();
    write_message(
        &mut adapter,
        &Message::Attach {
            protocol: PROTOCOL,
            token: Some("t0k".into()),
        },
    )
    .unwrap();
    assert_eq!(accepted.recv_timeout(Duration::from_secs(5)), Ok(true));
    let mut input = BufReader::new(adapter);
    assert!(matches!(
        read_message(&mut input).unwrap(),
        Some(Message::Hello(_))
    ));
}

/// The deadline is the whole handshake's, not each read's, and an attach message may come in
/// pieces.
#[test]
fn a_slow_peer_has_until_the_deadline_to_attach() {
    use calcvba_debug_agent::Listener;
    use calcvba_debug_wire::{Hello, Message, PROTOCOL, RunState, read_message, write_message};
    use std::io::{BufReader, Write};
    use std::net::TcpStream;
    let mut listener = Listener::bind("127.0.0.1:0", None).unwrap();
    listener.set_handshake_timeout(Duration::from_secs(1));
    let addr = listener.local_addr().unwrap();
    let hello = Hello {
        protocol: PROTOCOL,
        pid: std::process::id(),
        host: "test".into(),
        program: "p".into(),
        token: None,
        state: RunState::Configuring,
        modules: Vec::new(),
        supports_watch_context: false,
    };
    let (done, accepted) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let link = listener.accept(hello, std::sync::Arc::new(|| {}));
        let _ = done.send(link.is_ok());
        link
    });
    // Sends empty lines without a pause, never a message.
    let mut endless = TcpStream::connect(addr).unwrap();
    std::thread::spawn(move || while endless.write_all(&[b'\n'; 1024]).is_ok() {});
    std::thread::sleep(Duration::from_millis(20));
    let mut adapter = TcpStream::connect(addr).unwrap();
    let mut attach = Vec::new();
    write_message(
        &mut attach,
        &Message::Attach {
            protocol: PROTOCOL,
            token: None,
        },
    )
    .unwrap();
    // The first piece waits for the endless one's deadline, the second is read later.
    let (first, second) = attach.split_at(attach.len() / 2);
    adapter.write_all(first).unwrap();
    assert!(accepted.recv_timeout(Duration::from_millis(1300)).is_err());
    adapter.write_all(second).unwrap();
    assert_eq!(accepted.recv_timeout(Duration::from_secs(5)), Ok(true));
    assert!(matches!(
        read_message(&mut BufReader::new(adapter)).unwrap(),
        Some(Message::Hello(_))
    ));
}

#[path = "agent/hosted.rs"]
mod hosted;

/// A process has one rendezvous file: one attach point at a time.
static ONE_ATTACH_POINT: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A host that turns its debugger off (DNA Calc's Debug VBA switch, the XLL's `xlAutoClose`)
/// closes the agent's port with it: no adapter is greeted by a debugger that is gone, and an
/// add-in unloaded afterwards leaves no thread of the agent's waiting in its code.
#[test]
fn dropping_the_attach_point_closes_its_port() {
    use calcvba_debug_agent::AttachPoint;
    use calcvba_debug_wire::{Hello, PROTOCOL, RunState};
    let _one = ONE_ATTACH_POINT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let hello = Hello {
        protocol: PROTOCOL,
        pid: std::process::id(),
        host: "turns-off".into(),
        program: "Book1.xlsm".into(),
        token: None,
        state: RunState::Idle,
        modules: Vec::new(),
        supports_watch_context: false,
    };
    let (point, incoming) = AttachPoint::open(hello, std::sync::Arc::new(|| {})).unwrap();
    let addr = point.local_addr();
    // Peers that hang up before or during their handshake leave the port open for the next.
    for said in ["", "{\n"] {
        let mut gone = std::net::TcpStream::connect(addr).unwrap();
        std::io::Write::write_all(&mut gone, said.as_bytes()).unwrap();
    }
    // One that says nothing doesn't hold up the host's thread, which closes the port.
    let silent = std::net::TcpStream::connect(addr).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    drop(incoming);
    let started = std::time::Instant::now();
    drop(point);
    assert!(started.elapsed() < Duration::from_secs(5));
    drop(silent);
    let connected = std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(2));
    assert!(
        connected.is_err(),
        "{addr} still accepts connections after its attach point was dropped"
    );
}

/// The IDE's side of an adapter (`calcvba_dap::serve`) running in this process over pipes.
struct Ide {
    to_adapter: std::io::PipeWriter,
    messages: Receiver<serde_json::Value>,
    seq: i64,
    events: Vec<serde_json::Value>,
}

impl Ide {
    fn start() -> Self {
        use calcvba_dap::framing::read_dap;
        let (adapter_in, to_adapter) = std::io::pipe().unwrap();
        let (from_adapter, adapter_out) = std::io::pipe().unwrap();
        std::thread::spawn(move || {
            let config = calcvba_dap::AdapterConfig {
                host: "calcvba-cli".into(),
                host_args: Vec::new(),
            };
            calcvba_dap::serve(adapter_in, adapter_out, config).unwrap();
        });
        let (tx, messages) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut input = std::io::BufReader::new(from_adapter);
            while let Ok(Some(message)) = read_dap(&mut input) {
                if tx.send(message).is_err() {
                    return;
                }
            }
        });
        Self {
            to_adapter,
            messages,
            seq: 0,
            events: Vec::new(),
        }
    }

    /// The whole response to a request, failed or not.
    fn response(&mut self, command: &str, arguments: serde_json::Value) -> serde_json::Value {
        self.seq += 1;
        let request = serde_json::json!({
            "seq": self.seq, "type": "request", "command": command, "arguments": arguments,
        });
        calcvba_dap::framing::write_dap(&mut self.to_adapter, &request).unwrap();
        loop {
            let message = self.next();
            if message["type"] == "response" && message["request_seq"] == self.seq {
                return message;
            }
            self.events.push(message);
        }
    }

    fn request(&mut self, command: &str, arguments: serde_json::Value) -> serde_json::Value {
        let message = self.response(command, arguments);
        assert_eq!(message["success"], true, "{command}: {message}");
        message["body"].clone()
    }

    fn next(&mut self) -> serde_json::Value {
        self.messages
            .recv_timeout(Duration::from_secs(20))
            .expect("a message from the adapter")
    }

    fn event(&mut self, name: &str) -> serde_json::Value {
        if let Some(index) = self.events.iter().position(|e| e["event"] == name) {
            return self.events.remove(index)["body"].clone();
        }
        loop {
            let message = self.next();
            if message["type"] == "event" && message["event"] == name {
                return message["body"].clone();
            }
            self.events.push(message);
        }
    }
}

/// DNA Calc's shape (dah1): the host's owning thread idles in its own task loop between calls.
/// An IDE attaches by process id through the rendezvous file while no VBA runs; the waker posts
/// to the loop, which lets the session answer; a later call stops at the breakpoint and the
/// host's pump runs while it is stopped.
#[test]
fn an_ide_attaches_by_process_id_to_an_idle_host_and_a_later_call_stops() {
    use calcvba_debug_agent::{AttachPoint, Waker, module_infos};
    use calcvba_debug_wire::{Hello, PROTOCOL, RunState, rendezvous_path};
    use serde_json::json;

    enum Task {
        Attention,
        Run,
        Quit,
    }
    let _one = ONE_ATTACH_POINT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let modules: Modules = &[("Mod1", ModuleKind::Procedural, CALLS)];
    let (program, map) = compile(modules);
    let services = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&program], &services).unwrap();
    let pause = vm.enable_debugging(&[Some(&map)]).unwrap();
    let (tasks, queue) = std::sync::mpsc::channel::<Task>();
    let waker: Waker = {
        let pause = pause.clone();
        let tasks = tasks.clone();
        Arc::new(move || {
            pause.request();
            let _ = tasks.send(Task::Attention);
        })
    };
    let sources = vec![ModuleSource {
        unit: 0,
        name: "Mod1".into(),
        path: None,
        text: CALLS.into(),
    }];
    let hello = Hello {
        protocol: PROTOCOL,
        pid: std::process::id(),
        host: "idle-host".into(),
        program: "Book1.xlsm".into(),
        token: None,
        state: RunState::Idle,
        modules: module_infos(&[&program], &sources),
        supports_watch_context: false,
    };
    let (point, incoming) = AttachPoint::open(hello, waker).unwrap();
    assert!(rendezvous_path(std::process::id()).exists());
    let mut session = Session::new(None, vec![&program], vec![Some(&map)], sources, pause);
    session.adopt_from(incoming);
    let pumped = Arc::new(AtomicU32::new(0));
    {
        let pumped = Arc::clone(&pumped);
        session.set_pump(
            Box::new(move || {
                pumped.fetch_add(1, Ordering::Relaxed);
            }),
            Duration::from_millis(2),
        );
    }
    let session = Rc::new(RefCell::new(session));
    vm.set_debug_host(Some(Box::new(AgentHost(Rc::clone(&session)))))
        .unwrap();
    let (ran, runs) = std::sync::mpsc::channel::<()>();
    let stopped_pumps = Arc::clone(&pumped);
    let ide = std::thread::spawn(move || {
        let mut ide = Ide::start();
        let capabilities = ide.request("initialize", json!({"adapterID": "calcvba"}));
        assert_eq!(capabilities["supportsLoadedSourcesRequest"], true);
        ide.request("attach", json!({"processId": std::process::id()}));
        ide.event("initialized");
        let loaded = ide.request("loadedSources", json!({}));
        assert_eq!(
            loaded["sources"],
            json!([{"name": "Mod1", "sourceReference": 1, "origin": "Proj",
                "adapterData": {"project": "Proj", "module": "Mod1"}}])
        );
        // A workbook module has no file: the IDE gets its text by source reference.
        let set = ide.request(
            "setBreakpoints",
            json!({"source": {"sourceReference": 1}, "breakpoints": [{"line": 2}]}),
        );
        assert_eq!(set["breakpoints"][0]["verified"], true, "{set}");
        ide.request("configurationDone", json!({}));
        tasks.send(Task::Run).unwrap();
        let stopped = ide.event("stopped");
        assert_eq!(stopped["reason"], "breakpoint");
        let stack = ide.request("stackTrace", json!({"threadId": 1}));
        let top = &stack["stackFrames"][0];
        assert_eq!(top["name"], "Proj.Mod1.Twice");
        assert_eq!(top["line"], 2);
        assert_eq!(
            top["source"],
            json!({"name": "Mod1", "sourceReference": 1, "origin": "Proj",
                "adapterData": {"project": "Proj", "module": "Mod1"}})
        );
        let text = ide.request("source", json!({"sourceReference": 1}));
        assert_eq!(text["content"], CALLS);
        wait_for_pumps(&stopped_pumps);
        ide.request("continue", json!({"threadId": 1}));
        runs.recv_timeout(Duration::from_secs(20)).unwrap();
        // Detached, the next call runs through without stopping.
        ide.request("disconnect", json!({}));
        tasks.send(Task::Run).unwrap();
        runs.recv_timeout(Duration::from_secs(20)).unwrap();
        tasks.send(Task::Quit).unwrap();
    });
    let main = FuncId(
        program
            .funcs
            .iter()
            .position(|func| func.name.eq_ignore_ascii_case("Main"))
            .unwrap(),
    );
    let mut runs_done = 0;
    loop {
        let task = match queue.recv_timeout(Duration::from_millis(100)) {
            Ok(task) => task,
            // The IDE's thread failed: its join below reports why.
            Err(_) if ide.is_finished() => break,
            Err(_) => continue,
        };
        match task {
            Task::Attention => {
                session.borrow_mut().attention(&mut vm);
            }
            Task::Run => {
                vm.invoke_function_values(main, Vec::new()).unwrap();
                runs_done += 1;
                ran.send(()).unwrap();
            }
            Task::Quit => break,
        }
    }
    ide.join().unwrap();
    assert_eq!(runs_done, 2);
    let pumped = pumped.load(Ordering::Relaxed);
    assert!(pumped >= 5, "pumped {pumped} times");
    drop(point);
    assert!(!rendezvous_path(std::process::id()).exists());
}

/// A newer adapter may send a command this agent does not know (DNA Calc pins CalcVBA by
/// revision): the agent refuses that request and keeps the link.
#[test]
fn an_unknown_command_is_refused_and_the_link_stays() {
    use calcvba_debug_agent::Listener;
    use calcvba_debug_wire::{Hello, PROTOCOL, RunState, read_message, write_message};
    use std::io::{BufReader, Write};
    use std::net::TcpStream;
    let (program, map) = compile(&[("Mod1", ModuleKind::Procedural, CALLS)]);
    let services = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&program], &services).unwrap();
    let pause = vm.enable_debugging(&[Some(&map)]).unwrap();
    let listener = Listener::bind("127.0.0.1:0", None).unwrap();
    let addr = listener.local_addr().unwrap();
    let hello = Hello {
        protocol: PROTOCOL,
        pid: std::process::id(),
        host: "test".into(),
        program: "p".into(),
        token: None,
        state: RunState::Idle,
        modules: Vec::new(),
        supports_watch_context: false,
    };
    let (links, accepted) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let link = listener.accept(hello, std::sync::Arc::new(|| {})).unwrap();
        links.send(link).unwrap();
    });
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    write_message(
        &mut stream,
        &Message::Attach {
            protocol: PROTOCOL,
            token: None,
        },
    )
    .unwrap();
    let mut input = BufReader::new(stream.try_clone().unwrap());
    assert!(matches!(
        read_message(&mut input),
        Ok(Some(Message::Hello(_)))
    ));
    let link = accepted.recv_timeout(Duration::from_secs(5)).unwrap();
    let mut session = Session::new(
        Some(link),
        vec![&program],
        vec![Some(&map)],
        Vec::new(),
        pause,
    );
    stream
        .write_all(
            b"{\"type\":\"request\",\"id\":41,\"command\":{\"name\":\"fromTheFuture\",\"x\":1}}\n",
        )
        .unwrap();
    write_message(
        &mut stream,
        &Message::Request(Request {
            id: 42,
            command: Command::ConfigurationDone,
        }),
    )
    .unwrap();
    // The commands arrive on another thread: look for them until both are answered.
    let (answers, answered) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for _ in 0..2 {
            answers.send(read_message(&mut input)).unwrap();
        }
    });
    let mut answer = || {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            session.attention(&mut vm);
            match answered.recv_timeout(Duration::from_millis(20)) {
                Ok(answer) => return answer,
                Err(_) => assert!(Instant::now() < deadline, "no answer"),
            }
        }
    };
    let Ok(Some(Message::Response(refused))) = answer() else {
        panic!("a response")
    };
    assert_eq!(refused.id, 41);
    assert_eq!(refused.error.unwrap().code, ErrorCode::Unsupported);
    let Ok(Some(Message::Response(done))) = answer() else {
        panic!("a response")
    };
    assert_eq!((done.id, done.into_result()), (42, Ok(Reply::Done)));
    assert!(!session.detached());
}

/// A newer agent may send a reply or event this adapter does not know: the adapter fails that
/// one request, skips the event and keeps the session.
#[test]
fn a_reply_the_adapter_cannot_read_fails_only_its_request() {
    use calcvba_debug_wire::{Hello, PROTOCOL, Response, RunState, read_message, write_message};
    use serde_json::json;
    use std::io::{BufReader, Write};
    use std::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let agent = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut input = BufReader::new(stream.try_clone().unwrap());
        assert!(matches!(
            read_message(&mut input),
            Ok(Some(Message::Attach { .. }))
        ));
        let hello = Hello {
            protocol: PROTOCOL,
            pid: 1,
            host: "newer".into(),
            program: "p".into(),
            token: None,
            state: RunState::Paused,
            modules: Vec::new(),
            supports_watch_context: false,
        };
        write_message(&mut stream, &Message::Hello(hello)).unwrap();
        for round in 0..2 {
            let Ok(Some(Message::Request(request))) = read_message(&mut input) else {
                panic!("a request")
            };
            assert_eq!(request.command, Command::StackTrace);
            if round == 0 {
                stream
                    .write_all(b"{\"type\":\"event\",\"event\":{\"kind\":\"fromTheFuture\"}}\n")
                    .unwrap();
                let line = format!(
                    "{{\"type\":\"response\",\"id\":{},\"body\":{{\"kind\":\"fromTheFuture\"}}}}\n",
                    request.id
                );
                stream.write_all(line.as_bytes()).unwrap();
            } else {
                let reply = Reply::StackTrace { frames: Vec::new() };
                write_message(
                    &mut stream,
                    &Message::Response(Response::ok(request.id, reply)),
                )
                .unwrap();
            }
        }
    });
    let mut ide = Ide::start();
    ide.request("initialize", json!({"adapterID": "calcvba"}));
    ide.request("attach", json!({"port": port}));
    let failed = ide.response("stackTrace", json!({"threadId": 1}));
    assert_eq!(failed["success"], false, "{failed}");
    let stack = ide.request("stackTrace", json!({"threadId": 1}));
    assert_eq!(stack["stackFrames"], json!([]));
    agent.join().unwrap();
}

/// The VBE's Reset in a host that stays loaded (DNA Calc): `terminate` while no VBA runs resets
/// the project and leaves the next call alone; `terminate` at a stop ends that run. The host
/// learns of each reset (`Session::take_reset`), the IDE gets `continued`, and the session
/// stays attached with its breakpoints.
#[test]
fn terminate_resets_a_host_that_stays_loaded_and_the_session_goes_on() {
    use calcvba_debug_agent::{Listener, Waker, module_infos};
    use calcvba_debug_wire::{Hello, PROTOCOL, RunState};
    use serde_json::json;

    enum Task {
        Attention,
        Run,
        Quit,
    }
    /// What the host saw: a reset while idle, or a run's end (terminated, reset).
    #[derive(Debug, PartialEq)]
    enum Seen {
        IdleReset,
        Ran { terminated: bool, reset: bool },
    }
    let (program, map) = compile(&[("Mod1", ModuleKind::Procedural, CALLS)]);
    let services = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&program], &services).unwrap();
    let pause = vm.enable_debugging(&[Some(&map)]).unwrap();
    let (tasks, queue) = std::sync::mpsc::channel::<Task>();
    let waker: Waker = {
        let pause = pause.clone();
        let tasks = tasks.clone();
        Arc::new(move || {
            pause.request();
            let _ = tasks.send(Task::Attention);
        })
    };
    let sources = vec![ModuleSource {
        unit: 0,
        name: "Mod1".into(),
        path: None,
        text: CALLS.into(),
    }];
    let hello = Hello {
        protocol: PROTOCOL,
        pid: std::process::id(),
        host: "stays-loaded".into(),
        program: "Book1.xlsm".into(),
        token: None,
        state: RunState::Idle,
        modules: module_infos(&[&program], &sources),
        supports_watch_context: false,
    };
    let listener = Listener::bind("127.0.0.1:0", Some("tok".into())).unwrap();
    let port = listener.local_addr().unwrap().port();
    let incoming = listener.serve(hello, waker).unwrap();
    let mut session = Session::new(None, vec![&program], vec![Some(&map)], sources, pause);
    session.adopt_from(incoming);
    let session = Rc::new(RefCell::new(session));
    vm.set_debug_host(Some(Box::new(AgentHost(Rc::clone(&session)))))
        .unwrap();
    let (seen_tx, seen) = std::sync::mpsc::channel::<Seen>();
    let ide = std::thread::spawn(move || {
        let wait = || seen.recv_timeout(Duration::from_secs(20)).unwrap();
        let mut ide = Ide::start();
        ide.request("initialize", json!({"adapterID": "calcvba"}));
        ide.request("attach", json!({"port": port, "token": "tok"}));
        ide.event("initialized");
        ide.request(
            "setBreakpoints",
            json!({"source": {"sourceReference": 1}, "breakpoints": [{"line": 2}]}),
        );
        ide.request("configurationDone", json!({}));
        // Reset while the host is idle.
        ide.request("terminate", json!({}));
        assert_eq!(wait(), Seen::IdleReset);
        // The next call runs and stops at the breakpoint.
        tasks.send(Task::Run).unwrap();
        assert_eq!(ide.event("stopped")["reason"], "breakpoint");
        ide.request("terminate", json!({}));
        ide.event("continued");
        assert_eq!(
            wait(),
            Seen::Ran {
                terminated: true,
                reset: true
            }
        );
        // Still attached, breakpoints kept, in the VM the reset linked.
        tasks.send(Task::Run).unwrap();
        assert_eq!(ide.event("stopped")["reason"], "breakpoint");
        ide.request("continue", json!({"threadId": 1}));
        assert_eq!(
            wait(),
            Seen::Ran {
                terminated: false,
                reset: false
            }
        );
        assert!(ide.events.iter().all(|e| e["event"] != "terminated"));
        ide.request("disconnect", json!({}));
        tasks.send(Task::Quit).unwrap();
    });
    let main = FuncId(
        program
            .funcs
            .iter()
            .position(|func| func.name.eq_ignore_ascii_case("Main"))
            .unwrap(),
    );
    // The host resets as `calcvba_host::Session::reset` does: a fresh VM from the same programs,
    // which takes the debugger over (breakpoints, front end, the waker's pause flag).
    fn reset<'h>(
        mut old: Vm3<'h>,
        program: &'h CalcProgram,
        services: &'h NullHostServices,
    ) -> Vm3<'h> {
        let mut next = Vm3::link(&[program], services).unwrap();
        old.debug_hand_over(&mut next).unwrap();
        next
    }
    loop {
        let task = match queue.recv_timeout(Duration::from_millis(100)) {
            Ok(task) => task,
            Err(_) if ide.is_finished() => break,
            Err(_) => continue,
        };
        match task {
            Task::Attention => {
                session.borrow_mut().attention(&mut vm);
                if session.borrow_mut().take_reset() {
                    vm = reset(vm, &program, &services);
                    seen_tx.send(Seen::IdleReset).unwrap();
                }
            }
            Task::Run => {
                let _ = vm.invoke_function_values(main, Vec::new());
                let terminated = vm.debug_take_terminated();
                let reset_asked = session.borrow_mut().take_reset();
                if reset_asked {
                    vm = reset(vm, &program, &services);
                }
                seen_tx
                    .send(Seen::Ran {
                        terminated,
                        reset: reset_asked,
                    })
                    .unwrap();
            }
            Task::Quit => break,
        }
    }
    ide.join().unwrap();
}
