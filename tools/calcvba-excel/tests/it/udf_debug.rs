//! A recalculation that calls a worksheet function stops at a breakpoint under the debugger,
//! inside the XLL call, as the VBE stops a VBA worksheet function (dba1 D1): the cell gets no
//! value while stopped, F5 gives the new value, Reset gives `#VALUE!`. The test thread plays
//! Excel's calculation thread: it idles in its message loop until the IDE is set up, then
//! calls the function as the recalculation does; the pump calls the function again while
//! stopped, as a host might from its message loop, and gets `#VALUE!` with no VBA run.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use calcvba_debug_wire::rendezvous_path;
use calcvba_excel::udf::{DebugOptions, Run, UdfHost};
use calcvba_excel::xloper::{XLERR_VALUE, XlValue};
use serde_json::{Value, json};

use crate::ide::Ide;
use crate::udf_calls::{UDFS, host};

/// A process has one rendezvous file: one debugger at a time.
static ONE_DEBUGGER: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// `Twice = x * 2`.
const LINE: u32 = 3;

#[derive(Clone, Copy, PartialEq, Eq)]
enum AtStop {
    Continue,
    Reset,
}

#[derive(Debug)]
struct Seen {
    hello_host: Value,
    reason: Value,
    frame: Value,
    locals: Vec<(String, String)>,
    watch: Value,
}

fn ide(at_stop: AtStop, ready: Sender<()>) -> Seen {
    let mut ide = Ide::start();
    ide.request("initialize", json!({"adapterID": "calcvba"}));
    ide.request("attach", json!({"processId": std::process::id()}));
    ide.event("initialized");
    let sources = ide.request("loadedSources", json!({}));
    let set = ide.request(
        "setBreakpoints",
        json!({"source": {"sourceReference": 1}, "breakpoints": [{"line": LINE}]}),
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
    let watch = ide.request(
        "evaluate",
        json!({"expression": "x + 1", "frameId": frame["id"], "context": "watch"}),
    )["result"]
        .clone();
    // Leave the calculation thread waiting long enough to run its pump.
    std::thread::sleep(Duration::from_millis(50));
    match at_stop {
        AtStop::Continue => ide.request("continue", json!({"threadId": 1})),
        AtStop::Reset => ide.request("terminate", json!({})),
    };
    ide.request("disconnect", json!({}));
    Seen {
        hello_host: sources["sources"][0]["origin"].clone(),
        reason: stopped["reason"].clone(),
        frame,
        locals,
        watch,
    }
}

/// Excel's message loop between calls: the agent answers when woken, until `done`.
fn idle_until(host: &UdfHost, woken: &Receiver<()>, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(Instant::now() < deadline, "the adapter did not get there");
        if woken.recv_timeout(Duration::from_millis(20)).is_ok() {
            assert!(host.idle(), "no VBA runs between recalculations");
        }
    }
}

/// Recalculate `=Twice(A1)` with A1 = 5 under the debugger; the IDE does `at_stop` at the
/// breakpoint. Returns the cell's value, what the IDE saw and what the repaint's call gave.
fn recalculate(at_stop: AtStop) -> (XlValue, Seen, Vec<XlValue>) {
    let _one = ONE_DEBUGGER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let host = Rc::new(host(&[("Udfs", UDFS)], Run::Debugging));
    let twice = host
        .functions()
        .iter()
        .position(|f| f.name == "Twice")
        .unwrap();
    let (wake, woken) = mpsc::channel();
    let repaints = Rc::new(RefCell::new(Vec::new()));
    let pump = {
        // The host owns the agent, which owns the pump: the pump holds the host weakly.
        let host: Weak<UdfHost> = Rc::downgrade(&host);
        let repaints = Rc::clone(&repaints);
        move || {
            if repaints.borrow().is_empty()
                && let Some(host) = host.upgrade()
            {
                let value = host.call(twice, &[XlValue::Num(1.0)]);
                repaints.borrow_mut().push(value);
            }
        }
    };
    host.listen(DebugOptions {
        program: "Book1.xlsx".into(),
        paths: Vec::new(),
        wake: Some(Arc::new(move || {
            let _ = wake.send(());
        })),
        pump: Some((Box::new(pump), Duration::from_millis(2))),
    })
    .unwrap();
    assert!(host.debugging());
    assert_eq!(
        host.rendezvous().as_deref(),
        Some(rendezvous_path(std::process::id()).as_path())
    );
    let (ready, configured) = mpsc::channel();
    let ide = std::thread::spawn(move || ide(at_stop, ready));
    idle_until(&host, &woken, || configured.try_recv().is_ok());
    // The recalculation's call: it stops at the breakpoint until the IDE continues.
    let value = host.call(twice, &[XlValue::Num(5.0)]);
    idle_until(&host, &woken, || ide.is_finished());
    let seen = ide.join().unwrap();
    host.stop_debugging().unwrap();
    assert!(!host.debugging());
    assert!(!rendezvous_path(std::process::id()).exists());
    // Without the debugger the function runs through.
    assert_eq!(host.call(twice, &[XlValue::Num(2.0)]), XlValue::Num(4.0));
    let repaints = repaints.take();
    (value, seen, repaints)
}

#[test]
fn a_recalculation_stops_in_a_worksheet_function_and_continue_gives_the_cell_its_value() {
    let (value, seen, repaints) = recalculate(AtStop::Continue);
    assert_eq!(value, XlValue::Num(10.0));
    assert_eq!(seen.hello_host, "VBAProject", "{seen:?}");
    assert_eq!(seen.reason, "breakpoint", "{seen:?}");
    assert_eq!(seen.frame["name"], "VBAProject.Udfs.Twice", "{seen:?}");
    assert_eq!(seen.frame["line"], LINE, "{seen:?}");
    let local = |name: &str| {
        seen.locals
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.clone())
    };
    // The VBE's Locals at this stop (dba1 D1 a): x = 5, Twice = 0.
    assert_eq!(local("x").as_deref(), Some("5"), "{seen:?}");
    assert_eq!(local("Twice").as_deref(), Some("0"), "{seen:?}");
    assert_eq!(seen.watch, "6", "{seen:?}");
    // Excel repainted while stopped; its call into the stopped project ran no VBA.
    assert_eq!(repaints, [XlValue::Err(XLERR_VALUE)]);
}

#[test]
fn the_vbes_reset_at_a_stop_in_a_worksheet_function_gives_value_error() {
    let (value, seen, _) = recalculate(AtStop::Reset);
    assert_eq!(seen.reason, "breakpoint", "{seen:?}");
    // dba1 D1 d: B1 = #VALUE! after Run > Reset.
    assert_eq!(value, XlValue::Err(XLERR_VALUE));
}

/// RUN-ON-WINDOWS X1 steps 5-8 (xll1): one IDE stays attached over three recalculations of
/// `=Twice(A1)`. F5 at the first stop gives 10; the VBE's Reset at the second gives
/// `#VALUE!` (dba1 D1 d); the breakpoint still holds after the Reset, and the third stops
/// there again and gives 14.
#[test]
fn the_breakpoint_holds_after_reset_and_the_next_recalculation_stops_there() {
    let _one = ONE_DEBUGGER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let host = Rc::new(host(&[("Udfs", UDFS)], Run::Debugging));
    let twice = host
        .functions()
        .iter()
        .position(|f| f.name == "Twice")
        .unwrap();
    let (wake, woken) = mpsc::channel();
    host.listen(DebugOptions {
        program: "Book1.xlsx".into(),
        paths: Vec::new(),
        wake: Some(Arc::new(move || {
            let _ = wake.send(());
        })),
        pump: Some((Box::new(|| {}), Duration::from_millis(2))),
    })
    .unwrap();
    let (ready, configured) = mpsc::channel();
    let ide = std::thread::spawn(move || {
        let mut ide = Ide::start();
        ide.request("initialize", json!({"adapterID": "calcvba"}));
        ide.request("attach", json!({"processId": std::process::id()}));
        ide.event("initialized");
        let set = ide.request(
            "setBreakpoints",
            json!({"source": {"sourceReference": 1}, "breakpoints": [{"line": LINE}]}),
        );
        assert_eq!(set["breakpoints"][0]["verified"], true, "{set}");
        ide.request("configurationDone", json!({}));
        ready.send(()).unwrap();
        let mut seen = Vec::new();
        for at_stop in [AtStop::Continue, AtStop::Reset, AtStop::Continue] {
            let stopped = ide.event("stopped");
            let stack = ide.request("stackTrace", json!({"threadId": 1}));
            let frame = stack["stackFrames"][0].clone();
            let x = ide.request(
                "evaluate",
                json!({"expression": "x", "frameId": frame["id"], "context": "watch"}),
            )["result"]
                .clone();
            seen.push((stopped["reason"].clone(), frame["line"].clone(), x));
            match at_stop {
                AtStop::Continue => ide.request("continue", json!({"threadId": 1})),
                AtStop::Reset => ide.request("terminate", json!({})),
            };
        }
        ide.request("disconnect", json!({}));
        seen
    });
    idle_until(&host, &woken, || configured.try_recv().is_ok());
    let values: Vec<XlValue> = [5.0, 6.0, 7.0]
        .into_iter()
        .map(|a1| host.call(twice, &[XlValue::Num(a1)]))
        .collect();
    idle_until(&host, &woken, || ide.is_finished());
    let seen = ide.join().unwrap();
    host.stop_debugging().unwrap();
    assert_eq!(
        values,
        [
            XlValue::Num(10.0),
            XlValue::Err(XLERR_VALUE),
            XlValue::Num(14.0)
        ]
    );
    let stop = |x: &str| (json!("breakpoint"), json!(LINE), json!(x));
    assert_eq!(seen, [stop("5"), stop("6"), stop("7")]);
}

/// RUN-ON-WINDOWS X1's project (xll1 windows/project): `XllDebug.bas` with CRLF line ends,
/// read through a `.basproj` that references Excel, as `CALCVBA_XLL_PROJECT` names it. X1's
/// module also has `SheetCount`, which reads `Application`: Excel's type library resolves from
/// the registry on Windows and is not here.
const XLL_DEBUG_BAS: &str = "Attribute VB_Name = \"XllDebug\"\r\n\
Option Explicit\r\n\
\r\n\
Public Function Twice(ByVal x As Double) As Double\r\n\
    Twice = x * 2\r\n\
End Function\r\n\
\r\n\
Public Function SlowTwice(ByVal x As Double) As Double\r\n\
    Dim i As Long\r\n\
    For i = 1 To 20000000\r\n\
    Next i\r\n\
    SlowTwice = x * 2\r\n\
End Function\r\n";

const XLL_DEBUG_BASPROJ: &str = "<Project>\r\n\
  <PropertyGroup><ProjectName>VBAProject</ProjectName><OutputType>Library</OutputType></PropertyGroup>\r\n\
  <ItemGroup>\r\n\
    <Module Include=\"XllDebug.bas\"/>\r\n\
    <COMReference Include=\"Excel\"><Guid>{00020813-0000-0000-C000-000000000046}</Guid><VersionMajor>1</VersionMajor><VersionMinor>9</VersionMinor><Lcid>0</Lcid></COMReference>\r\n\
  </ItemGroup>\r\n\
</Project>\r\n";

/// A new temporary folder of this test's own, named as the adapter names the files in it: its
/// canonical path, on Windows without the `\\?\` prefix.
fn temp_folder(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("calcvba-excel-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    match dir.to_str().unwrap().strip_prefix(r"\\?\") {
        Some(plain) => PathBuf::from(plain),
        None => dir,
    }
}

/// Whether `paths`, the files [`UdfHost::load_file`] read the modules from, has `module` read
/// from `file`.
fn has_file(paths: &[(String, String)], module: &str, file: &str) -> bool {
    let canonical = |path: &str| Path::new(path).canonicalize().unwrap();
    paths
        .iter()
        .any(|(name, path)| name == module && canonical(path) == canonical(file))
}

/// X1 steps 2-6: the IDE finds the module by its file, sets the breakpoint on that file's
/// line 5 (`Twice = x * 2`), and the recalculation stops there.
#[test]
fn the_ide_breaks_on_a_line_of_the_file_the_project_file_names() {
    let _one = ONE_DEBUGGER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let dir = temp_folder("x1");
    std::fs::write(dir.join("XllDebug.bas"), XLL_DEBUG_BAS).unwrap();
    std::fs::write(dir.join("XllDebug.basproj"), XLL_DEBUG_BASPROJ).unwrap();
    let (host, paths) = UdfHost::load_file(
        &dir.join("XllDebug.basproj"),
        Arc::new(calcvba_symbol::CatalogTypeLibResolver),
        None,
        Run::Debugging,
    )
    .unwrap();
    let names: Vec<&str> = host.functions().iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["Twice", "SlowTwice"]);
    let file = dir.join("XllDebug.bas").to_string_lossy().into_owned();
    assert_eq!(paths.len(), 1, "{paths:?}");
    assert!(has_file(&paths, "XllDebug", &file), "{paths:?}");
    let (wake, woken) = mpsc::channel();
    host.listen(DebugOptions {
        program: dir.join("XllDebug.basproj").to_string_lossy().into_owned(),
        paths,
        wake: Some(Arc::new(move || {
            let _ = wake.send(());
        })),
        pump: Some((Box::new(|| {}), Duration::from_millis(2))),
    })
    .unwrap();
    let (ready, configured) = mpsc::channel();
    let ide = std::thread::spawn(move || {
        let mut ide = Ide::start();
        ide.request("initialize", json!({"adapterID": "calcvba"}));
        ide.request("attach", json!({"processId": std::process::id()}));
        ide.event("initialized");
        let sources = ide.request("loadedSources", json!({}));
        let source = sources["sources"]
            .as_array()
            .unwrap()
            .iter()
            // A module read from a file is the file: the IDE shows its name.
            .find(|source| source["name"] == "XllDebug.bas")
            .unwrap_or_else(|| panic!("{sources}"))
            .clone();
        let path = source["path"].clone();
        let set = ide.request(
            "setBreakpoints",
            json!({"source": {"path": path}, "breakpoints": [{"line": 5}]}),
        );
        ide.request("configurationDone", json!({}));
        ready.send(()).unwrap();
        let stopped = ide.event("stopped");
        let stack = ide.request("stackTrace", json!({"threadId": 1}));
        ide.request("continue", json!({"threadId": 1}));
        ide.request("disconnect", json!({}));
        (path, set, stopped, stack["stackFrames"][0].clone())
    });
    idle_until(&host, &woken, || configured.try_recv().is_ok());
    let value = host.call(0, &[XlValue::Num(5.0)]);
    idle_until(&host, &woken, || ide.is_finished());
    let (path, set, stopped, frame) = ide.join().unwrap();
    host.stop_debugging().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(path, json!(file));
    assert_eq!(set["breakpoints"][0]["verified"], true, "{set}");
    assert_eq!(set["breakpoints"][0]["line"], 5, "{set}");
    assert_eq!(stopped["reason"], "breakpoint", "{stopped}");
    assert_eq!(frame["name"], "VBAProject.XllDebug.Twice", "{frame}");
    assert_eq!(frame["line"], 5, "{frame}");
    assert_eq!(frame["source"]["path"], json!(file), "{frame}");
    assert_eq!(value, XlValue::Num(10.0));
}

/// bd-jctdw: a project that references another VBA project, under the debugger. The IDE
/// breaks on `Quarter = Half(Half(x))` in the project's own App.bas; the recalculation stops
/// there and, continued, calls into the referenced project and gives 2.5.
#[test]
fn a_project_that_references_another_stops_in_its_own_function() {
    let _one = ONE_DEBUGGER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let dir = temp_folder("refdebug");
    crate::udf_calls::write_app_and_lib(&dir);
    let (host, paths) = UdfHost::load_file(
        &dir.join("App.basproj"),
        Arc::new(calcvba_symbol::CatalogTypeLibResolver),
        None,
        Run::Debugging,
    )
    .unwrap();
    let file = dir.join("App.bas").to_string_lossy().into_owned();
    assert!(has_file(&paths, "AppCode", &file), "{paths:?}");
    let (wake, woken) = mpsc::channel();
    host.listen(DebugOptions {
        program: dir.join("App.basproj").to_string_lossy().into_owned(),
        paths,
        wake: Some(Arc::new(move || {
            let _ = wake.send(());
        })),
        pump: Some((Box::new(|| {}), Duration::from_millis(2))),
    })
    .unwrap();
    let (ready, configured) = mpsc::channel();
    let path = file.clone();
    let ide = std::thread::spawn(move || {
        let mut ide = Ide::start();
        ide.request("initialize", json!({"adapterID": "calcvba"}));
        ide.request("attach", json!({"processId": std::process::id()}));
        ide.event("initialized");
        let set = ide.request(
            "setBreakpoints",
            json!({"source": {"path": path}, "breakpoints": [{"line": 3}]}),
        );
        ide.request("configurationDone", json!({}));
        ready.send(()).unwrap();
        let stopped = ide.event("stopped");
        let stack = ide.request("stackTrace", json!({"threadId": 1}));
        let frame = stack["stackFrames"][0].clone();
        let x = ide.request(
            "evaluate",
            json!({"expression": "x", "frameId": frame["id"], "context": "watch"}),
        )["result"]
            .clone();
        ide.request("continue", json!({"threadId": 1}));
        ide.request("disconnect", json!({}));
        (set, stopped, frame, x)
    });
    idle_until(&host, &woken, || configured.try_recv().is_ok());
    let value = host.call(0, &[XlValue::Num(10.0)]);
    idle_until(&host, &woken, || ide.is_finished());
    let (set, stopped, frame, x) = ide.join().unwrap();
    host.stop_debugging().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(set["breakpoints"][0]["verified"], true, "{set}");
    assert_eq!(stopped["reason"], "breakpoint", "{stopped}");
    assert_eq!(frame["name"], "VBAProject.AppCode.Quarter", "{frame}");
    assert_eq!(frame["line"], 3, "{frame}");
    assert_eq!(frame["source"]["path"], json!(file), "{frame}");
    assert_eq!(x, "10");
    assert_eq!(value, XlValue::Num(2.5));
}

/// bd-jctdw: under the debugger a breakpoint in the referenced project stops there, as the
/// VBE stops in any open project. The IDE breaks on `Half = x / 2` in MathLib's Lib.bas; the
/// recalculation of =Quarter(10) stops in Half twice (x = 10, then 5), each frame named in the
/// referenced project and shown from its file, with Quarter below it, and gives 2.5.
/// Before, the referenced project ran without stopping.
#[test]
fn a_breakpoint_in_a_referenced_project_stops_there() {
    let _one = ONE_DEBUGGER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let dir = temp_folder("refstop");
    crate::udf_calls::write_app_and_lib(&dir);
    let (host, paths) = UdfHost::load_file(
        &dir.join("App.basproj"),
        Arc::new(calcvba_symbol::CatalogTypeLibResolver),
        None,
        Run::Debugging,
    )
    .unwrap();
    let lib = dir.join("Lib.bas").to_string_lossy().into_owned();
    let app = dir.join("App.bas").to_string_lossy().into_owned();
    assert!(has_file(&paths, "MathLib.LibCode", &lib), "{paths:?}");
    let (wake, woken) = mpsc::channel();
    host.listen(DebugOptions {
        program: dir.join("App.basproj").to_string_lossy().into_owned(),
        paths,
        wake: Some(Arc::new(move || {
            let _ = wake.send(());
        })),
        pump: Some((Box::new(|| {}), Duration::from_millis(2))),
    })
    .unwrap();
    let (ready, configured) = mpsc::channel();
    let path = lib.clone();
    let ide = std::thread::spawn(move || {
        let mut ide = Ide::start();
        ide.request("initialize", json!({"adapterID": "calcvba"}));
        ide.request("attach", json!({"processId": std::process::id()}));
        ide.event("initialized");
        let set = ide.request(
            "setBreakpoints",
            json!({"source": {"path": path}, "breakpoints": [{"line": 3}]}),
        );
        ide.request("configurationDone", json!({}));
        ready.send(()).unwrap();
        let mut stops = Vec::new();
        for _ in 0..2 {
            let stopped = ide.event("stopped");
            let stack = ide.request("stackTrace", json!({"threadId": 1}));
            let frames = stack["stackFrames"].clone();
            let x = ide.request(
                "evaluate",
                json!({"expression": "x", "frameId": frames[0]["id"], "context": "watch"}),
            )["result"]
                .clone();
            ide.request("continue", json!({"threadId": 1}));
            stops.push((stopped, frames, x));
        }
        ide.request("disconnect", json!({}));
        (set, stops)
    });
    idle_until(&host, &woken, || configured.try_recv().is_ok());
    let value = host.call(0, &[XlValue::Num(10.0)]);
    idle_until(&host, &woken, || ide.is_finished());
    let (set, stops) = ide.join().unwrap();
    host.stop_debugging().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(set["breakpoints"][0]["verified"], true, "{set}");
    for ((stopped, frames, x), expected) in stops.iter().zip(["10", "5"]) {
        assert_eq!(stopped["reason"], "breakpoint", "{stopped}");
        assert_eq!(frames[0]["name"], "MathLib.LibCode.Half", "{frames}");
        assert_eq!(frames[0]["line"], 3, "{frames}");
        assert_eq!(frames[0]["source"]["path"], json!(lib), "{frames}");
        // The VBE's Call Stack has a `[<Non-Basic Code>]` row below each VBA procedure's
        // (jzs1 Q5b, Q6a).
        assert_eq!(frames[1]["name"], "[<Non-Basic Code>]", "{frames}");
        assert_eq!(frames[2]["name"], "VBAProject.AppCode.Quarter", "{frames}");
        assert_eq!(frames[2]["source"]["path"], json!(app), "{frames}");
        assert_eq!(x, expected);
    }
    assert_eq!(value, XlValue::Num(2.5));
}
