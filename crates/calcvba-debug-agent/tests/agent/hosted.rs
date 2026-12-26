//! The agent in a `calcvba-host` session (`SessionDebugger`), the shape DNA Calc's recalculation
//! and Excel through the XLL share: the owner thread idles between calls, an IDE attaches by
//! process id, and a call the host makes stops in place at a breakpoint while the host's pump
//! runs. Excel's answers (dba1 D1, ~/codex-runs/dba1/windows-answers): the cell keeps its old
//! value while stopped (the call has not returned), F5 gives the new value, Reset gives
//! `#VALUE!` (the call ends as `End` ends it).

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use calcvba_debug_agent::SessionDebugger;
use calcvba_debug_agent::hosted::Options;
use calcvba_debug_wire::rendezvous_path;
use calcvba_host::{Backend, BoundProcedure, Error, Module, OwnedSession, ProcedureKind};
use calcvba_runtime::Variant;
use calcvba_symbol::manifest as sym;
use serde_json::json;

use super::{Ide, ONE_ATTACH_POINT};

/// Line 5 is `Scale = x * factor`; `Calls` counts its calls in a Static.
const UDFS: &str = "Attribute VB_Name = \"Udfs\"\r\nPublic Function Scale(ByVal x As Double) As Double\r\n    Dim factor As Double\r\n    factor = 3\r\n    Scale = x * factor\r\nEnd Function\r\n\r\nPublic Function Calls() As Long\r\n    Static count As Long\r\n    count = count + 1\r\n    Calls = count\r\nEnd Function\r\n";

fn session() -> Rc<OwnedSession> {
    let manifest = sym::SymbolProjectManifest {
        project_name: "VBAProject".into(),
        project_kind: sym::ProjectKind::Library,
        modules: vec![sym::ModuleUnit {
            module_name: "Udfs".into(),
            module_kind: sym::ModuleKind::Procedural,
            attributes: sym::ModuleAttributes::named("Udfs"),
            source: UDFS.into(),
        }],
        references: vec![],
        reference_projects: vec![],
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    let module = Module::load_project_for_debugging(
        &manifest,
        Arc::new(calcvba_symbol::CatalogTypeLibResolver),
        calcvba_host::portability::Mode::Native,
    )
    .unwrap();
    Rc::new(module.into_session(Backend::Interpreter).unwrap())
}

fn bind(session: &OwnedSession, name: &str) -> BoundProcedure {
    session.bind("Udfs", name, ProcedureKind::Function).unwrap()
}

/// What the IDE does at the stop.
#[derive(Clone, Copy, PartialEq, Eq)]
enum AtStop {
    Continue,
    Reset,
}

/// What the IDE saw.
#[derive(Debug)]
struct Seen {
    reason: serde_json::Value,
    frame: serde_json::Value,
    source: serde_json::Value,
    locals: Vec<(String, String)>,
}

/// The IDE: attach by process id, set the breakpoint on `Scale = x * factor`, tell the owner
/// thread it may call, then read the stop and continue or reset.
fn ide(at_stop: AtStop, ready: Sender<()>) -> Seen {
    let mut ide = Ide::start();
    ide.request("initialize", json!({"adapterID": "calcvba"}));
    ide.request("attach", json!({"processId": std::process::id()}));
    ide.event("initialized");
    let set = ide.request(
        "setBreakpoints",
        json!({"source": {"sourceReference": 1}, "breakpoints": [{"line": 5}]}),
    );
    assert_eq!(set["breakpoints"][0]["verified"], true, "{set}");
    ide.request("configurationDone", json!({}));
    ready.send(()).unwrap();
    let stopped = ide.event("stopped");
    let stack = ide.request("stackTrace", json!({"threadId": 1}));
    let frame = stack["stackFrames"][0].clone();
    let scopes = ide.request("scopes", json!({"frameId": frame["id"]}));
    let locals = scopes["scopes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|scope| scope["name"] == "Locals")
        .expect("a Locals scope")["variablesReference"]
        .clone();
    let variables = ide.request("variables", json!({"variablesReference": locals}));
    let locals = variables["variables"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| {
            (
                v["name"].as_str().unwrap().to_string(),
                v["value"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    // Leave the owner thread waiting long enough to run its pump.
    std::thread::sleep(Duration::from_millis(50));
    match at_stop {
        AtStop::Continue => {
            ide.request("continue", json!({"threadId": 1}));
        }
        AtStop::Reset => {
            ide.request("terminate", json!({}));
        }
    }
    ide.request("disconnect", json!({}));
    Seen {
        reason: stopped["reason"].clone(),
        source: frame["source"].clone(),
        frame,
        locals,
    }
}

/// The owner thread's message loop: let the agent answer between calls until `done`.
fn idle_until(debugger: &SessionDebugger, woken: &Receiver<()>, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(Instant::now() < deadline, "the adapter did not get there");
        if woken.recv_timeout(Duration::from_millis(20)).is_ok() {
            assert!(debugger.idle(), "no VBA runs between calls");
        }
    }
}

/// Debug one call of `Scale(7)`: the IDE does `at_stop` there. The pump calls into the stopped
/// session once. Returns the call's result, what the IDE saw and the pump's call.
fn debug_one_call(
    session: &Rc<OwnedSession>,
    at_stop: AtStop,
) -> (Result<Variant, Error>, Seen, Vec<Result<Variant, Error>>) {
    let _one = ONE_ATTACH_POINT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (wake, woken) = mpsc::channel();
    let competing = Rc::new(RefCell::new(Vec::new()));
    let pump = {
        // The agent lives in the session: the pump holds it weakly.
        let session: Weak<OwnedSession> = Rc::downgrade(session);
        let competing = Rc::clone(&competing);
        move || {
            if competing.borrow().is_empty()
                && let Some(session) = session.upgrade()
            {
                let call = session.call_bound(
                    &bind(&session, "Scale"),
                    &[Variant::from_f64(1.0)],
                    u64::MAX,
                );
                competing.borrow_mut().push(call);
            }
        }
    };
    let debugger = SessionDebugger::listen(
        Rc::clone(session),
        Options {
            host: "test-host".into(),
            program: "Book1.xlsm".into(),
            wake: Some(Arc::new(move || {
                let _ = wake.send(());
            })),
            pump: Some((Box::new(pump), Duration::from_millis(2))),
            ..Options::default()
        },
    )
    .unwrap();
    assert!(debugger.rendezvous().exists());
    assert!(rendezvous_path(std::process::id()).exists());
    let (ready, configured) = mpsc::channel();
    let ide = std::thread::spawn(move || ide(at_stop, ready));
    idle_until(&debugger, &woken, || configured.try_recv().is_ok());
    // The host's call: it stops at the breakpoint on this thread until the IDE continues.
    let result = session.call_bound(&bind(session, "Scale"), &[Variant::from_f64(7.0)], u64::MAX);
    // The adapter's disconnect reaches the agent between calls.
    idle_until(&debugger, &woken, || ide.is_finished());
    let seen = ide.join().unwrap();
    drop(debugger);
    assert!(!rendezvous_path(std::process::id()).exists());
    let competing = competing.take();
    (result, seen, competing)
}

#[test]
fn a_call_into_the_session_stops_at_a_breakpoint_and_returns_after_continue() {
    let session = session();
    let (result, seen, competing) = debug_one_call(&session, AtStop::Continue);
    assert_eq!(result.unwrap().as_f64(), Some(21.0));
    assert_eq!(seen.reason, "breakpoint", "{seen:?}");
    // As the VBE's Call Stack names it: project, module, procedure.
    assert_eq!(seen.frame["name"], "VBAProject.Udfs.Scale", "{seen:?}");
    assert_eq!(seen.frame["line"], 5, "{seen:?}");
    assert_eq!(seen.source["name"], "Udfs", "{seen:?}");
    let local = |name: &str| {
        seen.locals
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.clone())
    };
    assert_eq!(local("x").as_deref(), Some("7"), "{seen:?}");
    assert_eq!(local("factor").as_deref(), Some("3"), "{seen:?}");
    // The pump ran while VBA was stopped, and its call into the stopped session ran no VBA.
    assert_eq!(competing.len(), 1, "the pump ran while VBA was stopped");
    assert!(
        matches!(competing[0], Err(Error::Reentry)),
        "{:?}",
        competing[0]
    );
    // Detached, the session runs calls through.
    let value = session
        .call_bound(
            &bind(&session, "Scale"),
            &[Variant::from_f64(2.0)],
            u64::MAX,
        )
        .unwrap();
    assert_eq!(value.as_f64(), Some(6.0));
}

#[test]
fn the_vbes_reset_at_a_stop_ends_the_call_and_resets_the_project() {
    let session = session();
    let calls = bind(&session, "Calls");
    assert_eq!(
        session.call_bound(&calls, &[], u64::MAX).unwrap().as_i32(),
        Some(1)
    );
    assert_eq!(
        session.call_bound(&calls, &[], u64::MAX).unwrap().as_i32(),
        Some(2)
    );
    let (result, seen, _) = debug_one_call(&session, AtStop::Reset);
    assert_eq!(seen.reason, "breakpoint", "{seen:?}");
    // The call gives no value: a worksheet shows #VALUE! (Excel, dba1 D1 d).
    assert!(matches!(result, Err(Error::Ended)), "{result:?}");
    // Reset clears Static locals, as End does.
    assert_eq!(
        session.call_bound(&calls, &[], u64::MAX).unwrap().as_i32(),
        Some(1)
    );
}

/// One file both projects of a linked closure include (cvr1 12:19 findings 3 and 5): line 5 is
/// `Scale = x * factor`, line 6 changes `factor`. `Scale(7)` is 21.
const TOOLS: &str = "Attribute VB_Name = \"Tools\"\r\nPublic Function Scale(ByVal x As Double) As Double\r\n    Dim factor As Double\r\n    factor = 3\r\n    Scale = x * factor\r\n    factor = factor + 1\r\n    Scale = Scale + factor - 4\r\nEnd Function\r\n";

fn tools() -> sym::ModuleUnit {
    sym::ModuleUnit {
        module_name: "Tools".into(),
        module_kind: sym::ModuleKind::Procedural,
        attributes: sym::ModuleAttributes::named("Tools"),
        source: TOOLS.into(),
    }
}

/// Project Root, which references project Lib; each has module Tools from the same file.
/// Lib comes first in link order, so a lookup by file or by module name alone finds Lib's.
fn linked_session() -> Rc<OwnedSession> {
    linked_projects(vec![tools()], vec![tools()])
}

/// Project Root with modules `root`, which references project Lib with modules `lib`.
fn linked_projects(root: Vec<sym::ModuleUnit>, lib: Vec<sym::ModuleUnit>) -> Rc<OwnedSession> {
    let lib_modules = lib.clone();
    let lib = sym::SymbolProjectManifest {
        project_name: "Lib".into(),
        project_kind: sym::ProjectKind::Library,
        modules: lib,
        references: vec![],
        reference_projects: vec![],
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    let root = sym::SymbolProjectManifest {
        project_name: "Root".into(),
        project_kind: sym::ProjectKind::Library,
        modules: root,
        references: vec![sym::ProjectReference::Project {
            referenced_project_name: "Lib".into(),
        }],
        reference_projects: vec![sym::ReferencedProjectManifest {
            project_name: "Lib".into(),
            project_kind: sym::ProjectKind::Library,
            modules: lib_modules,
            conditional_constants: Default::default(),
            conditional_compilation_target: None,
        }],
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    let module = Module::load_project_graph_for_debugging(
        &[lib, root],
        Arc::new(calcvba_symbol::CatalogTypeLibResolver),
        calcvba_host::portability::Mode::Native,
    )
    .unwrap();
    Rc::new(module.into_session(Backend::Interpreter).unwrap())
}

/// Debug one call of Root's `Tools.Scale(7)` with both projects' Tools read from one file:
/// `ide` drives the adapter on its own thread (the file's path, the IDE, a sender for when the
/// call may start). Returns the call's result and what `ide` returned.
fn debug_linked_call<T: Send + 'static>(
    tag: &str,
    ide: impl FnOnce(String, Ide, Sender<()>) -> T + Send + 'static,
) -> (Result<Variant, Error>, T) {
    debug_linked_call_in(linked_session(), TOOLS, tag, ide)
}

/// [`debug_linked_call`] in `session`, whose Tools modules read `text`.
fn debug_linked_call_in<T: Send + 'static>(
    session: Rc<OwnedSession>,
    text: &str,
    tag: &str,
    ide: impl FnOnce(String, Ide, Sender<()>) -> T + Send + 'static,
) -> (Result<Variant, Error>, T) {
    let _one = ONE_ATTACH_POINT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let dir =
        std::env::temp_dir().join(format!("calcvba-agent-linked-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("Tools.bas");
    std::fs::write(&file, text).unwrap();
    let path = file.to_string_lossy().into_owned();
    let (wake, woken) = mpsc::channel();
    let debugger = SessionDebugger::listen(
        Rc::clone(&session),
        Options {
            host: "test-host".into(),
            program: "Root".into(),
            paths: vec![
                ("Tools".into(), path.clone()),
                ("Lib.Tools".into(), path.clone()),
            ],
            wake: Some(Arc::new(move || {
                let _ = wake.send(());
            })),
            pump: Some((Box::new(|| {}), Duration::from_millis(2))),
            ..Options::default()
        },
    )
    .unwrap();
    let (ready, configured) = mpsc::channel();
    let ide = std::thread::spawn(move || ide(path, Ide::start(), ready));
    idle_until(&debugger, &woken, || {
        configured.try_recv().is_ok() || ide.is_finished()
    });
    let result = session.call_bound(&bind_scale(&session), &[Variant::from_f64(7.0)], u64::MAX);
    idle_until(&debugger, &woken, || ide.is_finished());
    let seen = ide.join();
    drop(debugger);
    let _ = std::fs::remove_dir_all(&dir);
    (result, seen.expect("the IDE's thread"))
}

fn bind_scale(session: &OwnedSession) -> BoundProcedure {
    session
        .bind("Tools", "Scale", ProcedureKind::Function)
        .unwrap()
}

/// The source `loadedSources` gives for the module of project `project`.
fn loaded_source(ide: &mut Ide, project: &str) -> serde_json::Value {
    let sources = ide.request("loadedSources", json!({}));
    sources["sources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|source| source["origin"] == project)
        .unwrap_or_else(|| panic!("no source of {project}: {sources}"))
        .clone()
}

/// cvr1 12:19 finding 3: Root and Lib both include Tools.bas, and Lib's copy comes first. A
/// DAP source names its module (`adapterData`), so a breakpoint set from Root's source and an
/// edit sent for the stack frame's source go to Root's copy, the one running; the file's path
/// alone names two modules and is refused. Before, both went to Lib's copy: the call never
/// stopped, and an edit at a stop in Root changed Lib's code.
#[test]
fn a_file_two_linked_projects_include_is_debugged_in_the_project_its_source_names() {
    let edited = TOOLS.replace("Scale = x * factor\r\n", "Scale = x * factor + 100\r\n");
    let edit = edited.clone();
    let (result, (root, bare, set, frame, lib_text, root_text)) =
        debug_linked_call("source", move |path, mut ide, ready| {
            ide.request("initialize", json!({"adapterID": "calcvba"}));
            ide.request("attach", json!({"processId": std::process::id()}));
            ide.event("initialized");
            let root = loaded_source(&mut ide, "Root");
            let lib = loaded_source(&mut ide, "Lib");
            let bare = ide.request(
                "setBreakpoints",
                json!({"source": {"path": path}, "breakpoints": [{"line": 5}]}),
            );
            let set = ide.request(
                "setBreakpoints",
                json!({"source": root, "breakpoints": [{"line": 5}]}),
            );
            ide.request("configurationDone", json!({}));
            ready.send(()).unwrap();
            ide.event("stopped");
            let stack = ide.request("stackTrace", json!({"threadId": 1}));
            let frame = stack["stackFrames"][0].clone();
            ide.request(
                "applyEdits",
                json!({"edits": [{"source": frame["source"], "text": edit}]}),
            );
            let lib_text = ide.request("source", json!({"source": lib}))["content"].clone();
            let root_text = ide.request("source", json!({"source": root}))["content"].clone();
            ide.request("continue", json!({"threadId": 1}));
            ide.request("disconnect", json!({}));
            (root, bare, set, frame, lib_text, root_text)
        });
    assert_eq!(root["adapterData"]["project"], "Root", "{root}");
    assert_eq!(root["adapterData"]["module"], "Tools", "{root}");
    assert_eq!(bare["breakpoints"][0]["verified"], false, "{bare}");
    let message = bare["breakpoints"][0]["message"].as_str().unwrap_or("");
    assert!(
        message.contains("Lib") && message.contains("Root"),
        "{bare}"
    );
    assert_eq!(set["breakpoints"][0]["verified"], true, "{set}");
    assert_eq!(frame["name"], "Root.Tools.Scale", "{frame}");
    assert_eq!(frame["line"], 5, "{frame}");
    assert_eq!(
        frame["source"]["adapterData"], root["adapterData"],
        "{frame}"
    );
    assert_eq!(lib_text, TOOLS, "Lib's copy is not the one that stopped");
    assert_eq!(root_text, edited.as_str());
    // The run went on in the edited line: 7 * 3 + 100 + 4 - 4.
    assert_eq!(result.unwrap().as_f64(), Some(121.0));
}

/// cvr1 12:19 finding 5: Root and Lib both have `Tools.Scale`, Lib's first in link order. A
/// break watch on Root's local `factor`, made from Root's frame, names Root's procedure, binds
/// there and stops the run when line 6 changes `factor`; the context `Tools.Scale` alone names
/// two procedures and is refused, as is `Tools` (All Procedures). Before, the watch bound to
/// Lib's procedure and the run went on without stopping.
#[test]
fn a_break_watch_from_a_frame_binds_in_that_frames_project() {
    let (result, (info, older, set, stopped, line)) =
        debug_linked_call("watch", move |_, mut ide, ready| {
            ide.request("initialize", json!({"adapterID": "calcvba"}));
            ide.request("attach", json!({"processId": std::process::id()}));
            ide.event("initialized");
            let root = loaded_source(&mut ide, "Root");
            ide.request(
                "setBreakpoints",
                json!({"source": root, "breakpoints": [{"line": 5}]}),
            );
            ide.request("configurationDone", json!({}));
            ready.send(()).unwrap();
            ide.event("stopped");
            let stack = ide.request("stackTrace", json!({"threadId": 1}));
            let frame = stack["stackFrames"][0]["id"].clone();
            let scopes = ide.request("scopes", json!({"frameId": frame}));
            let locals = scopes["scopes"][0]["variablesReference"].clone();
            let info = ide.request(
                "dataBreakpointInfo",
                json!({"variablesReference": locals, "name": "factor", "frameId": frame}),
            );
            let older = ide.request(
                "setDataBreakpoints",
                json!({"breakpoints": [
                    {"dataId": "changes:Tools.Scale:factor"},
                    {"dataId": "changes:Tools:factor"},
                ]}),
            );
            let set = ide.request(
                "setDataBreakpoints",
                json!({"breakpoints": [{"dataId": info["dataId"]}]}),
            );
            ide.request("continue", json!({"threadId": 1}));
            let stopped = ide.event("stopped");
            let stack = ide.request("stackTrace", json!({"threadId": 1}));
            let line = stack["stackFrames"][0]["line"].clone();
            ide.request("setDataBreakpoints", json!({"breakpoints": []}));
            ide.request("continue", json!({"threadId": 1}));
            ide.request("disconnect", json!({}));
            (info, older, set, stopped, line)
        });
    assert_eq!(info["dataId"], "changes:Root.Tools.Scale:factor", "{info}");
    for refused in older["breakpoints"].as_array().unwrap() {
        assert_eq!(refused["verified"], false, "{older}");
        let message = refused["message"].as_str().unwrap_or("");
        assert!(
            message.contains("Lib") && message.contains("Root"),
            "{older}"
        );
    }
    assert_eq!(set["breakpoints"][0]["verified"], true, "{set}");
    assert_eq!(stopped["reason"], "data breakpoint", "{stopped}");
    // Line 6 changed factor: the run stops at the next statement.
    assert_eq!(line, 7);
    assert_eq!(result.unwrap().as_f64(), Some(21.0));
}

/// Tools as both projects include it: the project's own module says what `Base` and `Reach` do.
const SHARED: &str = "Attribute VB_Name = \"Tools\"\r\nPrivate calls As Long\r\nPublic Function Scale(ByVal x As Double) As Double\r\n    Dim factor As Long\r\n    factor = Base()\r\n    calls = calls + factor * 10\r\n    Scale = Reach(x) * factor\r\nEnd Function\r\n";

/// cvr1 15:29 finding 10: a host with both copies of Tools on the call stack, Lib's called by
/// Root's. A breakpoint by its source's module stops in Lib's copy; a watch's context names its
/// project and is evaluated in that project's copy: a procedure's in its own frame, a module's
/// in its own variables. The same context without the project names two and is refused.
#[test]
fn a_watch_context_names_its_project_with_both_linked_copies_on_the_stack() {
    let unit = |name: &str, source: &str| sym::ModuleUnit {
        module_name: name.into(),
        module_kind: sym::ModuleKind::Procedural,
        attributes: sym::ModuleAttributes::named(name),
        source: source.into(),
    };
    let session = linked_projects(
        vec![
            unit("Tools", SHARED),
            unit(
                "Own",
                "Public Function Base() As Long\r\n    Base = 3\r\nEnd Function\r\nPublic Function Reach(ByVal x As Double) As Double\r\n    Reach = Lib.Tools.Scale(x)\r\nEnd Function\r\n",
            ),
        ],
        vec![
            unit("Tools", SHARED),
            unit(
                "Own",
                "Public Function Base() As Long\r\n    Base = 2\r\nEnd Function\r\nPublic Function Reach(ByVal x As Double) As Double\r\n    Reach = x\r\nEnd Function\r\n",
            ),
        ],
    );
    let (result, (names, watches)) =
        debug_linked_call_in(session, SHARED, "stack", move |_, mut ide, ready| {
            let initialized = ide.request("initialize", json!({"adapterID": "calcvba"}));
            assert_eq!(initialized["supportsWatchContext"], false, "{initialized}");
            ide.request("attach", json!({"processId": std::process::id()}));
            let capabilities = ide.event("capabilities");
            assert_eq!(
                capabilities["capabilities"]["supportsWatchContext"], true,
                "{capabilities}"
            );
            ide.event("initialized");
            let lib = loaded_source(&mut ide, "Lib");
            ide.request(
                "setBreakpoints",
                json!({"source": lib, "breakpoints": [{"line": 7}]}),
            );
            ide.request("configurationDone", json!({}));
            ready.send(()).unwrap();
            ide.event("stopped");
            let stack = ide.request("stackTrace", json!({"threadId": 1}));
            let names: Vec<String> = stack["stackFrames"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|frame| frame["presentationHint"] != "label")
                .map(|frame| {
                    format!(
                        "{} {}",
                        frame["name"].as_str().unwrap(),
                        frame["source"]["origin"].as_str().unwrap_or("-")
                    )
                })
                .collect();
            let mut watches = Vec::new();
            for (context, expression) in [
                ("Root.Tools.Scale", "factor"),
                ("Lib.Tools.Scale", "factor"),
                ("Tools.Scale", "factor"),
                ("Root.Tools", "calls"),
                ("Lib.Tools", "calls + 1"),
                ("Root.Tools", "factor"),
                ("Root.Own.Base", "1"),
            ] {
                let reply = ide.response(
                    "evaluate",
                    json!({"expression": expression, "context": "watch", "watchContext": context}),
                );
                watches.push(format!(
                    "{context} {expression}: {}",
                    if reply["success"] == true {
                        &reply["body"]["result"]
                    } else {
                        &reply["body"]["error"]["variables"]["code"]
                    }
                    .as_str()
                    .unwrap_or("?")
                ));
            }
            ide.request("continue", json!({"threadId": 1}));
            ide.request("disconnect", json!({}));
            (names, watches)
        });
    assert_eq!(
        names,
        [
            "Lib.Tools.Scale Lib",
            "Root.Own.Reach Root",
            "Root.Tools.Scale Root"
        ]
    );
    assert_eq!(
        watches,
        [
            "Root.Tools.Scale factor: 3",
            "Lib.Tools.Scale factor: 2",
            "Tools.Scale factor: badRequest",
            "Root.Tools calls: 30",
            "Lib.Tools calls + 1: 21",
            "Root.Tools factor: notDefinedInContext",
            "Root.Own.Base 1: outOfContext",
        ]
    );
    assert_eq!(result.unwrap().as_f64(), Some(42.0));
}

/// DNA Calc compiles a workbook's module from the workbook, with other line ends and lines of its
/// own at the end, while the editor has the module's exported file. With the file's text in
/// `Options::texts` a breakpoint set by the file's path binds and stops, and an edit of the file's
/// text keeps the host's lines.
#[test]
fn a_breakpoint_in_a_modules_exported_file_binds_in_a_host_that_compiled_other_line_ends() {
    let _one = ONE_ATTACH_POINT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let session = session();
    let file =
        std::env::temp_dir().join(format!("calcvba-agent-export-{}.bas", std::process::id()));
    // `Calls` is the host's own: the file ends above it.
    let (authored, _) = UDFS.split_once("Public Function Calls").unwrap();
    let text = authored.replace("\r\n", "\n");
    let edit = text.replace("Scale = x * factor", "Scale = x * factor + 100");
    let (taken, edits) = mpsc::channel();
    std::fs::write(&file, &text).unwrap();
    let path = file.to_string_lossy().into_owned();
    let (wake, woken) = mpsc::channel();
    let debugger = SessionDebugger::listen(
        Rc::clone(&session),
        Options {
            host: "test-host".into(),
            program: "Book1.xlsm".into(),
            paths: vec![("Udfs".into(), path.clone())],
            texts: vec![("Udfs".into(), text)],
            wake: Some(Arc::new(move || {
                let _ = wake.send(());
            })),
            pump: Some((Box::new(|| {}), Duration::from_millis(2))),
            on_edit: Some(Box::new(move |module: &str, text: &str| {
                taken.send((module.to_owned(), text.to_owned())).unwrap();
            })),
        },
    )
    .unwrap();
    let (ready, configured) = mpsc::channel();
    let new = edit.clone();
    let ide = std::thread::spawn(move || {
        let mut ide = Ide::start();
        ide.request("initialize", json!({"adapterID": "calcvba"}));
        ide.request("attach", json!({"processId": std::process::id()}));
        ide.event("initialized");
        let set = ide.request(
            "setBreakpoints",
            json!({"source": {"path": path}, "breakpoints": [{"line": 5}]}),
        );
        ide.request("configurationDone", json!({}));
        ready.send(()).unwrap();
        ide.event("stopped");
        let stack = ide.request("stackTrace", json!({"threadId": 1}));
        ide.request(
            "applyEdits",
            json!({"edits": [{"source": stack["stackFrames"][0]["source"], "text": new}]}),
        );
        ide.request("disconnect", json!({}));
        (set, stack["stackFrames"][0].clone(), path)
    });
    idle_until(&debugger, &woken, || {
        configured.try_recv().is_ok() || ide.is_finished()
    });
    let result = session.call_bound(
        &bind(&session, "Scale"),
        &[Variant::from_f64(7.0)],
        u64::MAX,
    );
    idle_until(&debugger, &woken, || ide.is_finished());
    let (set, frame, path) = ide.join().unwrap();
    drop(debugger);
    let _ = std::fs::remove_file(&file);
    assert_eq!(set["breakpoints"][0]["verified"], true, "{set}");
    assert_eq!(frame["line"], 5, "{frame}");
    assert_eq!(frame["source"]["path"], path, "{frame}");
    // The run went on in the edited line: 7 * 3 + 100.
    assert_eq!(result.unwrap().as_f64(), Some(121.0));
    assert_eq!(edits.try_recv(), Ok(("Udfs".to_owned(), edit)));
    let calls = session.call_bound(&bind(&session, "Calls"), &[], u64::MAX);
    assert_eq!(calls.unwrap().as_i32(), Some(1));
}
