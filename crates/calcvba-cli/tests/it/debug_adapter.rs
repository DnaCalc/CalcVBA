//! The debugger prototype across processes: an IDE-side DAP client talks to `calcvba-cli dap`
//! (the adapter process), which attaches to or launches a standalone `calcvba-cli debug` host
//! whose in-process agent stops the VBA running in that host.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use calcvba_dap::framing::{read_dap, write_dap};
use serde_json::{Value, json};

const CLI: &str = env!("CARGO_BIN_EXE_calcvba-cli");

const DEMO: &str = "Attribute VB_Name = \"Demo\"\r\nFunction Twice(v As Long) As Long\r\n    Twice = v * 2\r\nEnd Function\r\n\r\nSub Main()\r\n    Dim r As Long\r\n    r = 20\r\n    r = Twice(r) + 2\r\n    Debug.Print \"r is \" & r\r\nEnd Sub\r\n";

fn demo_file(tag: &str) -> PathBuf {
    module_file(tag, DEMO)
}

/// A new temporary folder of this test's own, named as the adapter names the files in it: its
/// canonical path, on Windows without the `\\?\` prefix. Its name is one Windows takes too (no
/// `:`, as an `Instant`'s `{:?}` has there).
fn temp_folder(tag: &str) -> PathBuf {
    static FOLDERS: AtomicU32 = AtomicU32::new(0);
    let folder = std::env::temp_dir().join(format!(
        "calcvba-dap-{tag}-{}-{}",
        std::process::id(),
        FOLDERS.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let folder = folder.canonicalize().unwrap();
    match folder.to_str().unwrap().strip_prefix(r"\\?\") {
        Some(plain) => PathBuf::from(plain),
        None => folder,
    }
}

fn module_file(tag: &str, text: &str) -> PathBuf {
    let folder = temp_folder(tag);
    let path = folder.join("Demo.bas");
    std::fs::write(&path, text).unwrap();
    path
}

/// The IDE's side of the adapter's stdio.
struct Client {
    adapter: Child,
    stdin: ChildStdin,
    messages: Receiver<Value>,
    seq: i64,
    events: Vec<Value>,
}

impl Client {
    fn start() -> Self {
        Self::start_with(|_| {})
    }

    fn start_with(configure: impl FnOnce(&mut Command)) -> Self {
        let mut adapter = Command::new(CLI);
        adapter
            .arg("dap")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        configure(&mut adapter);
        let mut adapter = adapter.spawn().expect("start the adapter");
        let stdin = adapter.stdin.take().unwrap();
        let stdout = adapter.stdout.take().unwrap();
        let (tx, messages) = mpsc::channel();
        std::thread::spawn(move || {
            let mut input = BufReader::new(stdout);
            while let Ok(Some(message)) = read_dap(&mut input) {
                if tx.send(message).is_err() {
                    return;
                }
            }
        });
        Self {
            adapter,
            stdin,
            messages,
            seq: 0,
            events: Vec::new(),
        }
    }

    fn send(&mut self, command: &str, arguments: Value) -> i64 {
        self.seq += 1;
        let message =
            json!({"seq": self.seq, "type": "request", "command": command, "arguments": arguments});
        write_dap(&mut self.stdin, &message).unwrap();
        self.seq
    }

    fn next(&mut self) -> Value {
        self.messages
            .recv_timeout(Duration::from_secs(60))
            .expect("a message from the adapter")
    }

    fn request(&mut self, command: &str, arguments: Value) -> Value {
        let message = self.response(command, arguments);
        assert_eq!(message["success"], true, "{command}: {message}");
        message["body"].clone()
    }

    /// The whole response, failed or not.
    fn response(&mut self, command: &str, arguments: Value) -> Value {
        let seq = self.send(command, arguments);
        loop {
            let message = self.next();
            if message["type"] == "response" && message["request_seq"] == seq {
                return message;
            }
            self.events.push(message);
        }
    }

    fn event(&mut self, name: &str) -> Value {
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

    fn finish(mut self) {
        let _ = self.request("disconnect", json!({}));
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if self.adapter.try_wait().unwrap().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.adapter.kill();
        panic!("the adapter did not exit after disconnect");
    }
}

fn median_micros(mut samples: Vec<Duration>) -> u128 {
    samples.sort();
    samples[samples.len() / 2].as_micros()
}

#[test]
fn the_adapter_attaches_to_a_standalone_host_and_stops_at_a_breakpoint() {
    let path = demo_file("attach");
    let started = Instant::now();
    let mut host = Command::new(CLI)
        .args(["debug", path.to_str().unwrap(), "--listen"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start the host");
    // The host compiles, listens and says so before it waits.
    let mut stderr = BufReader::new(host.stderr.take().unwrap());
    let mut line = String::new();
    stderr.read_line(&mut line).unwrap();
    assert!(
        line.contains("waits for a debugger on 127.0.0.1:"),
        "{line}"
    );
    let listening = started.elapsed();

    let mut client = Client::start();
    let capabilities = client.request(
        "initialize",
        json!({"adapterID": "calcvba", "linesStartAt1": true}),
    );
    assert_eq!(capabilities["supportsConfigurationDoneRequest"], true);
    let attach_started = Instant::now();
    client.request("attach", json!({"processId": host.id()}));
    client.event("initialized");
    let attached = attach_started.elapsed();

    // Lines in an edited buffer the host did not compile bind nothing (cvr1 finding 16).
    let edited = client.request(
        "setBreakpoints",
        json!({"source": {"path": path.to_str().unwrap()}, "breakpoints": [{"line": 3}], "sourceModified": true}),
    );
    assert_eq!(edited["breakpoints"][0]["verified"], false);
    assert_eq!(
        edited["breakpoints"][0]["message"],
        "the module was compiled from different text; recompile to bind"
    );
    let breakpoints = client.request(
        "setBreakpoints",
        json!({"source": {"path": path.to_str().unwrap()}, "breakpoints": [{"line": 3}, {"line": 5}]}),
    );
    assert_eq!(breakpoints["breakpoints"][0]["verified"], true);
    assert_eq!(breakpoints["breakpoints"][0]["line"], 3);
    assert_eq!(breakpoints["breakpoints"][0]["column"], 5);
    assert_eq!(breakpoints["breakpoints"][1]["verified"], false);

    // The host compiled Demo before the editor saved a new first line.
    std::fs::write(&path, format!("' added on disk\r\n{DEMO}")).unwrap();
    let loaded = client.request("loadedSources", json!({}));
    let mut running = loaded["sources"][0].clone();
    let source = client.request("source", json!({"source": running}));
    assert_eq!(source["content"], DEMO);
    assert_eq!(source["revision"], calcvba_debug_wire::revision_text(DEMO));
    let ordinary = client.request(
        "setBreakpoints",
        json!({"source": {"path": path}, "breakpoints": [{"line": 4}]}),
    );
    assert_eq!(ordinary["breakpoints"][0]["verified"], false);
    running["adapterData"]["positionRevision"] = source["revision"].clone();
    let mapped = client.request(
        "setBreakpoints",
        json!({"source": running, "breakpoints": [{"line": 3}]}),
    );
    assert_eq!(mapped["breakpoints"][0]["verified"], true, "{mapped}");

    let run_started = Instant::now();
    client.request("configurationDone", json!({}));
    let stopped = client.event("stopped");
    let to_breakpoint = run_started.elapsed();
    assert_eq!(stopped["reason"], "breakpoint");
    assert_eq!(stopped["threadId"], 1);
    let targets = client.request("gotoTargets", json!({"source": running, "line": 3}));
    assert_eq!(targets["targets"][0]["line"], 3, "{targets}");

    let threads = client.request("threads", json!({}));
    assert_eq!(threads["threads"][0]["id"], 1);
    let stack = client.request("stackTrace", json!({"threadId": 1}));
    let frames = stack["stackFrames"].as_array().unwrap().clone();
    // The VBE's Call Stack has a `[<Non-Basic Code>]` row below each procedure.
    assert_eq!(frames.len(), 4);
    assert_eq!(frames[0]["name"], "VBAProject.Demo.Twice");
    assert_eq!(frames[0]["line"], 3);
    assert_eq!(
        PathBuf::from(frames[0]["source"]["path"].as_str().unwrap()),
        path
    );
    assert_eq!(frames[1]["name"], "[<Non-Basic Code>]");
    assert_eq!(frames[1]["presentationHint"], "label");
    let frames: Vec<Value> = frames
        .into_iter()
        .filter(|frame| frame["presentationHint"] != "label")
        .collect();
    assert_eq!(frames[1]["name"], "VBAProject.Demo.Main");
    assert_eq!(frames[1]["line"], 9);

    let scopes = client.request("scopes", json!({"frameId": frames[0]["id"]}));
    let locals = scopes["scopes"][0]["variablesReference"].clone();
    let variables = client.request("variables", json!({"variablesReference": locals}));
    let shown: Vec<String> = variables["variables"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| {
            format!(
                "{} = {} As {}",
                v["name"].as_str().unwrap(),
                v["value"].as_str().unwrap(),
                v["type"].as_str().unwrap()
            )
        })
        .collect();
    assert_eq!(
        shown,
        [
            "Demo =  As Demo/Demo",
            "v = 20 As Long",
            "Twice = 0 As Long"
        ]
    );
    let hover = client.request(
        "evaluate",
        json!({"expression": "r", "frameId": frames[1]["id"], "context": "hover"}),
    );
    assert_eq!(hover["result"], "20");
    // Watches and Immediate lines compile in the stopped frame.
    let watch = client.request(
        "evaluate",
        json!({"expression": "r * 2 + 3", "frameId": frames[1]["id"], "context": "watch"}),
    );
    assert_eq!(watch["result"], "43");
    let printed = client.request(
        "evaluate",
        json!({"expression": "? v * 3", "frameId": frames[0]["id"], "context": "repl"}),
    );
    assert_eq!(printed["result"], "");
    // `?` is `Debug.Print`: a number prints with its sign space and a trailing space.
    assert_eq!(client.event("output")["output"], " 60 \n");

    // Round trips through IDE -> adapter -> agent -> adapter -> IDE while stopped.
    let mut threads_rt = Vec::new();
    let mut stack_rt = Vec::new();
    let mut variables_rt = Vec::new();
    for _ in 0..50 {
        let t = Instant::now();
        client.request("threads", json!({}));
        threads_rt.push(t.elapsed());
        let t = Instant::now();
        let stack = client.request("stackTrace", json!({"threadId": 1}));
        stack_rt.push(t.elapsed());
        let frame = stack["stackFrames"][0]["id"].clone();
        let scopes = client.request("scopes", json!({"frameId": frame}));
        let t = Instant::now();
        client.request(
            "variables",
            json!({"variablesReference": scopes["scopes"][0]["variablesReference"]}),
        );
        variables_rt.push(t.elapsed());
    }
    // Step and breakpoint latency: a step out stops at the caller's next statement.
    let t = Instant::now();
    client.request("stepOut", json!({"threadId": 1}));
    let stepped = client.event("stopped");
    let step_rt = t.elapsed();
    assert_eq!(stepped["reason"], "step");
    let stack = client.request("stackTrace", json!({"threadId": 1}));
    assert_eq!(stack["stackFrames"][0]["line"], 10);

    client.request("continue", json!({"threadId": 1}));
    let output = client.event("output");
    assert_eq!(output["output"], "r is 42\n");
    client.event("terminated");
    client.finish();
    assert!(host.wait().unwrap().success());
    eprintln!(
        "debug round trips (median of 50, microseconds): threads {} (adapter only), stackTrace {}, variables {}; stepOut->stopped {} us; host listening after {} ms, attach {} ms, configurationDone->breakpoint stop {} ms",
        median_micros(threads_rt),
        median_micros(stack_rt),
        median_micros(variables_rt),
        step_rt.as_micros(),
        listening.as_millis(),
        attached.as_millis(),
        to_breakpoint.as_millis()
    );
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn negotiated_module_watches_work_without_a_frame_and_with_a_shadow() {
    let folder = temp_folder("watch-context");
    let project = folder.join("WatchProbe.basproj");
    std::fs::write(
        &project,
        r#"<Project Sdk="CalcVBA.Sdk/0.1.0">
<PropertyGroup><ProjectName>WatchProbe</ProjectName><OutputType>Exe</OutputType></PropertyGroup>
<ItemGroup><Module Include="Demo.bas"/><Module Include="Values.bas"/></ItemGroup>
</Project>"#,
    )
    .unwrap();
    std::fs::write(
        folder.join("Demo.bas"),
        "Public Sub Main()\r\nValues.Seed\r\nStop\r\nValues.Shadow\r\nEnd Sub\r\n",
    )
    .unwrap();
    std::fs::write(
        folder.join("Values.bas"),
        "Private counter As Long\r\nPublic Sub Seed()\r\ncounter = 42\r\nEnd Sub\r\n\
         Public Sub Shadow()\r\nDim counter As Long\r\ncounter = 7\r\nStop\r\nEnd Sub\r\n",
    )
    .unwrap();
    let mut client = Client::start();
    let initialize = client.request("initialize", json!({"adapterID": "calcvba"}));
    assert_eq!(initialize["supportsWatchContext"], false);
    client.request("launch", json!({"program": project}));
    assert_eq!(
        client.event("capabilities")["capabilities"]["supportsWatchContext"],
        true
    );
    client.event("initialized");
    client.request("configurationDone", json!({}));
    for (procedure, shadow) in [
        ("WatchProbe.Demo.Main", None),
        ("WatchProbe.Values.Shadow", Some("7")),
    ] {
        client.event("stopped");
        let stack = client.request("stackTrace", json!({"threadId": 1}));
        assert_eq!(stack["stackFrames"][0]["name"], procedure);
        if let Some(expected) = shadow {
            let frame = client.request(
                "evaluate",
                json!({"context": "watch", "expression": "counter"}),
            );
            assert_eq!(frame["result"], expected);
        }
        let scoped = client.request(
            "evaluate",
            json!({"context": "watch", "watchContext": "WatchProbe.Values", "expression": "counter"}),
        );
        assert_eq!(scoped["result"], "42", "{scoped}");
        client.request("continue", json!({"threadId": 1}));
    }
    client.event("terminated");
    client.finish();
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn the_adapter_launches_a_host_that_stops_on_entry_and_runs_to_its_exit() {
    let path = demo_file("launch");
    let mut client = Client::start();
    // As DNA Kode's client does today: requests back to back, without waiting.
    client.send("initialize", json!({"adapterID": 42}));
    client.send(
        "launch",
        json!({"program": path.to_str().unwrap(), "stopOnEntry": true, "cwd": path.parent().unwrap()}),
    );
    client.event("initialized");
    client.request(
        "setBreakpoints",
        json!({"source": {"path": path.to_str().unwrap()}, "breakpoints": []}),
    );
    client.request("setExceptionBreakpoints", json!({"filters": ["unhandled"]}));
    client.request("configurationDone", json!({}));
    let stopped = client.event("stopped");
    assert_eq!(stopped["reason"], "entry");
    let stack = client.request("stackTrace", json!({"threadId": 1}));
    assert_eq!(stack["stackFrames"][0]["name"], "VBAProject.Demo.Main");
    // The VBE's first stop is the procedure's declaration line.
    assert_eq!(stack["stackFrames"][0]["line"], 6);
    for _ in 0..2 {
        client.request("next", json!({"threadId": 1}));
        assert_eq!(client.event("stopped")["reason"], "step");
    }
    client.request("stepIn", json!({"threadId": 1}));
    assert_eq!(client.event("stopped")["reason"], "step");
    let stack = client.request("stackTrace", json!({"threadId": 1}));
    assert_eq!(stack["stackFrames"][0]["name"], "VBAProject.Demo.Twice");
    client.request("continue", json!({"threadId": 1}));
    let exited = client.event("exited");
    assert_eq!(exited["exitCode"], 0);
    client.event("terminated");
    client.finish();
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// The VBE's Immediate window and Watches in design mode (RUN-ON-WINDOWS Q7 after Reset, Q7f):
/// before the run starts, a watch reads a function's value and an Immediate line runs a
/// procedure, whose output reaches the IDE.
#[test]
fn the_immediate_window_and_watches_run_before_the_run_starts() {
    let path = demo_file("design");
    let mut client = Client::start();
    client.request("initialize", json!({"adapterID": "calcvba"}));
    client.send("launch", json!({"program": path.to_str().unwrap()}));
    client.event("initialized");
    let watch = client.request(
        "evaluate",
        json!({"expression": "Twice(4)", "context": "watch"}),
    );
    assert_eq!(
        (&watch["result"], &watch["type"]),
        (&json!("8"), &json!("Long"))
    );
    client.request("evaluate", json!({"expression": "Main", "context": "repl"}));
    assert_eq!(client.event("output")["output"], "r is 42\n");
    // A procedure the line calls stops at its breakpoint, over the Immediate window's row.
    let set = client.request(
        "setBreakpoints",
        json!({"source": {"path": path.to_str().unwrap()}, "breakpoints": [{"line": 3}]}),
    );
    assert_eq!(set["breakpoints"][0]["verified"], true);
    let line = client.send("evaluate", json!({"expression": "Main", "context": "repl"}));
    assert_eq!(client.event("stopped")["reason"], "breakpoint");
    let stack = client.request("stackTrace", json!({"threadId": 1}));
    let names: Vec<&str> = stack["stackFrames"]
        .as_array()
        .unwrap()
        .iter()
        .map(|frame| frame["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "VBAProject.Demo.Twice",
            "[<Non-Basic Code>]",
            "VBAProject.Demo.Main",
            "[<Debug Window>]"
        ]
    );
    let v = client.request(
        "evaluate",
        json!({"expression": "v", "context": "watch", "frameId": stack["stackFrames"][0]["id"]}),
    );
    assert_eq!(v["result"], "20");
    client.request("continue", json!({"threadId": 1}));
    assert_eq!(client.event("output")["output"], "r is 42\n");
    loop {
        let message = client.next();
        if message["type"] == "response" && message["request_seq"] == line {
            assert_eq!(message["success"], true, "{message}");
            break;
        }
        client.events.push(message);
    }
    client.request(
        "setBreakpoints",
        json!({"source": {"path": path.to_str().unwrap()}, "breakpoints": []}),
    );
    client.request("configurationDone", json!({}));
    assert_eq!(client.event("output")["output"], "r is 42\n");
    assert_eq!(client.event("exited")["exitCode"], 0);
    client.event("terminated");
    client.finish();
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// A design-mode host for the Immediate window (dk3; jzs2 J12): launched with `designMode`, the
/// host runs nothing at `configurationDone` and stays in the VBE's design mode: Immediate lines
/// and watches run in the project (its Public names), module variables keep their values from
/// line to line, a line stops at a breakpoint in what it calls, a run-time error fails only its
/// line, and the VBE's Reset (`terminate`) ends the host.
#[test]
fn a_design_mode_host_runs_immediate_lines_until_the_reset() {
    let path = module_file(
        "design-host",
        "Attribute VB_Name = \"Demo\"\r\nPublic counter As Long\r\n\r\nFunction Twice(v As Long) As Long\r\n    Twice = v * 2\r\nEnd Function\r\n\r\nSub Bump()\r\n    counter = counter + 1\r\nEnd Sub\r\n",
    );
    let mut client = Client::start();
    client.request("initialize", json!({"adapterID": "calcvba"}));
    client.send(
        "launch",
        json!({"program": path.to_str().unwrap(), "designMode": true}),
    );
    client.event("initialized");
    client.request("configurationDone", json!({}));
    let watch = |client: &mut Client, expression: &str| {
        client.request(
            "evaluate",
            json!({"expression": expression, "context": "watch"}),
        )["result"]
            .clone()
    };
    client.request("evaluate", json!({"expression": "Bump", "context": "repl"}));
    client.request("evaluate", json!({"expression": "Bump", "context": "repl"}));
    assert_eq!(watch(&mut client, "counter"), "2");
    assert_eq!(watch(&mut client, "Twice(21)"), "42");

    let set = client.request(
        "setBreakpoints",
        json!({"source": {"path": path.to_str().unwrap()}, "breakpoints": [{"line": 5}]}),
    );
    assert_eq!(set["breakpoints"][0]["verified"], true);
    let line = client.send(
        "evaluate",
        json!({"expression": "Call Bump: counter = Twice(counter)", "context": "repl"}),
    );
    assert_eq!(client.event("stopped")["reason"], "breakpoint");
    client.request("continue", json!({"threadId": 1}));
    loop {
        let message = client.next();
        if message["type"] == "response" && message["request_seq"] == line {
            assert_eq!(message["success"], true, "{message}");
            break;
        }
        client.events.push(message);
    }
    assert_eq!(watch(&mut client, "counter"), "6");

    let failed = client.response(
        "evaluate",
        json!({"expression": "? 1 / 0", "context": "repl"}),
    );
    assert_eq!(failed["success"], false, "{failed}");
    assert!(
        failed["message"]
            .as_str()
            .unwrap_or_default()
            .contains("Division by zero"),
        "{failed}"
    );
    assert_eq!(watch(&mut client, "counter"), "6");

    client.request("terminate", json!({}));
    assert_eq!(client.event("exited")["exitCode"], 0);
    client.event("terminated");
    client.finish();
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

const APP_MAIN: &str = "Attribute VB_Name = \"Main\"\r\nSub Run()\r\n    Dim c As New Counter\r\n    c.Add 5\r\n#If FLAVOR = 2 Then\r\n    Debug.Print \"flavor 2: \" & Twice(21) & \" \" & c.Total\r\n#Else\r\n    Debug.Print \"other flavor\"\r\n#End If\r\nEnd Sub\r\n";

const APP_COUNTER: &str = "VERSION 1.0 CLASS\r\nBEGIN\r\n  MultiUse = -1  'True\r\nEND\r\nAttribute VB_Name = \"Counter\"\r\nAttribute VB_GlobalNameSpace = False\r\nAttribute VB_Creatable = False\r\nAttribute VB_PredeclaredId = False\r\nAttribute VB_Exposed = False\r\nOption Explicit\r\nPublic Total As Long\r\nPublic Sub Add(ByVal n As Long)\r\n    Total = Total + n\r\nEnd Sub\r\n";

/// `App/App.basproj` (constant FLAVOR = 2, a class file with its export header) referencing
/// `Lib/Lib.basproj`; returns the folder.
fn app_and_lib_projects(tag: &str) -> PathBuf {
    let folder = temp_folder(tag);
    for (name, text) in [
        (
            "Lib/LibCode.bas",
            "Attribute VB_Name = \"LibCode\"\r\nPublic Function Twice(ByVal x As Long) As Long\r\n    Twice = x * 2\r\nEnd Function\r\n",
        ),
        (
            "Lib/Lib.basproj",
            "<Project><PropertyGroup><ProjectName>Lib</ProjectName><OutputType>Library</OutputType></PropertyGroup><ItemGroup><Module Include=\"LibCode.bas\"/></ItemGroup></Project>",
        ),
        ("App/Main.bas", APP_MAIN),
        ("App/Counter.cls", APP_COUNTER),
        (
            "App/App.basproj",
            "<Project><PropertyGroup><ProjectName>App</ProjectName><OutputType>Library</OutputType><DefineConstants>FLAVOR=2</DefineConstants></PropertyGroup><ItemGroup><ProjectReference Include=\"../Lib/Lib.basproj\"/><Module Include=\"Main.bas\"/><ClassModule Include=\"Counter.cls\"/></ItemGroup></Project>",
        ),
    ] {
        let path = folder.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    folder
}

/// A `.basproj` launched through the adapter (cvr1 2339 finding 7, dk3): the host compiles the
/// project's closure with its references and conditional constants, as calcvba-service does,
/// a class file keeps its export header (lines are the file's), and breakpoints by path bind in
/// the project and the project it references.
#[test]
fn a_basproj_launch_runs_the_project_with_its_references_and_constants() {
    let folder = app_and_lib_projects("basproj");
    let project = folder.join("App").join("App.basproj");
    let counter = folder.join("App").join("Counter.cls");
    let lib = folder.join("Lib").join("LibCode.bas");
    let mut client = Client::start();
    client.request("initialize", json!({"adapterID": "calcvba"}));
    client.send(
        "launch",
        json!({"program": project.to_str().unwrap(), "entry": "Main.Run"}),
    );
    client.event("initialized");
    for (path, line) in [(&counter, 13), (&lib, 3)] {
        let set = client.request(
            "setBreakpoints",
            json!({"source": {"path": path.to_str().unwrap()}, "breakpoints": [{"line": line}]}),
        );
        assert_eq!(set["breakpoints"][0]["verified"], true, "{path:?}: {set}");
    }
    client.request("configurationDone", json!({}));
    for (path, line, name) in [
        (&counter, 13, "App.Counter.Add"),
        (&lib, 3, "Lib.LibCode.Twice"),
    ] {
        assert_eq!(client.event("stopped")["reason"], "breakpoint");
        let stack = client.request("stackTrace", json!({"threadId": 1}));
        let top = &stack["stackFrames"][0];
        assert_eq!(top["name"], name, "{stack}");
        assert_eq!(top["line"], line, "{stack}");
        assert_eq!(top["source"]["path"], path.to_str().unwrap(), "{stack}");
        client.request("continue", json!({"threadId": 1}));
    }
    assert_eq!(client.event("output")["output"], "flavor 2: 42 5\n");
    assert_eq!(client.event("exited")["exitCode"], 0);
    client.event("terminated");
    client.finish();

    // The editor's unsaved text runs (`sourceTexts`), and a breakpoint binds in it.
    let main = folder.join("App").join("Main.bas");
    let edited = APP_MAIN.replace("    c.Add 5\r\n", "    c.Add 5\r\n    c.Add 1\r\n");
    let mut client = Client::start();
    client.request("initialize", json!({"adapterID": "calcvba"}));
    client.send(
        "launch",
        json!({"program": project.to_str().unwrap(), "entry": "Main.Run", "stopOnEntry": true,
            "sourceTexts": [{"path": main.to_str().unwrap(), "text": edited}]}),
    );
    client.event("initialized");
    let set = client.request(
        "setBreakpoints",
        json!({"source": {"path": main.to_str().unwrap()}, "breakpoints": [{"line": 5}]}),
    );
    assert_eq!(set["breakpoints"][0]["verified"], true, "{set}");
    client.request("configurationDone", json!({}));
    assert_eq!(client.event("stopped")["reason"], "entry");
    client.request("continue", json!({"threadId": 1}));
    assert_eq!(client.event("stopped")["reason"], "breakpoint");
    // An edit gives a class file's whole text, its export header too.
    let counter_text = APP_COUNTER.replace("Total + n", "Total + n * 10");
    let edited = client.request(
        "applyEdits",
        json!({"edits": [{"source": {"path": counter.to_str().unwrap()}, "text": counter_text}]}),
    );
    assert_eq!(edited["changed"], json!(["Counter.Add"]), "{edited}");
    client.request("continue", json!({"threadId": 1}));
    assert_eq!(client.event("output")["output"], "flavor 2: 42 15\n");
    assert_eq!(client.event("exited")["exitCode"], 0);
    client.event("terminated");
    client.finish();
    let _ = std::fs::remove_dir_all(&folder);
}

/// An `OutputType=Exe` project debugs from its startup procedure with no `entry` (cvr1 15:29
/// finding 8): the Sub Main the loader resolves, or the project's `EntryPoint`, stopped in and
/// shown as the project's own procedure, though another module has a `Main` of its own.
#[test]
fn an_executable_project_starts_in_its_own_startup_procedure() {
    let folder = temp_folder("exe");
    let write = |name: &str, text: &str| std::fs::write(folder.join(name), text).unwrap();
    write(
        "App.bas",
        "Attribute VB_Name = \"App\"\r\nPublic runs As Long\r\nPublic Sub Main()\r\n    runs = runs + 1\r\n    Debug.Print \"Main\" & runs\r\n    If runs < 2 Then Again\r\nEnd Sub\r\n",
    );
    write(
        "Other.bas",
        "Attribute VB_Name = \"Other\"\r\nPublic Sub Again()\r\n    Main\r\nEnd Sub\r\n\r\nPublic Sub Boot()\r\n    Debug.Print \"Boot\"\r\nEnd Sub\r\n",
    );
    write(
        "Third.bas",
        "Attribute VB_Name = \"Third\"\r\nPrivate Sub Main()\r\nEnd Sub\r\n\r\nPublic Sub Work(ByVal n As Long)\r\nEnd Sub\r\n",
    );
    let project = |entry_point: &str| {
        format!(
            "<Project><PropertyGroup><ProjectName>Exe</ProjectName><OutputType>Exe</OutputType>{entry_point}</PropertyGroup><ItemGroup><Module Include=\"App.bas\"/><Module Include=\"Other.bas\"/><Module Include=\"Third.bas\"/></ItemGroup></Project>"
        )
    };
    write("Exe.basproj", &project(""));
    write(
        "Boot.basproj",
        &project("<EntryPoint>Other.Boot</EntryPoint>"),
    );
    for (file, entry, stop, line, outputs) in [
        (
            "Exe.basproj",
            None,
            "Exe.App.Main",
            3,
            &["Main1\n", "Main2\n"][..],
        ),
        ("Boot.basproj", None, "Exe.Other.Boot", 6, &["Boot\n"][..]),
        // A bare name is the one procedure the host can run: Third's Main is Private.
        (
            "Boot.basproj",
            Some("Main"),
            "Exe.App.Main",
            3,
            &["Main1\n", "Main2\n"][..],
        ),
    ] {
        let mut client = Client::start();
        client.request("initialize", json!({"adapterID": "calcvba"}));
        let mut launch = json!({"program": folder.join(file), "stopOnEntry": true});
        if let Some(entry) = entry {
            launch["entry"] = json!(entry);
        }
        client.request("launch", launch);
        client.event("initialized");
        let loaded = client.request("loadedSources", json!({}));
        let names: Vec<&str> = loaded["sources"]
            .as_array()
            .unwrap()
            .iter()
            .map(|source| source["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["App.bas", "Other.bas", "Third.bas"], "{file}");
        client.request("configurationDone", json!({}));
        assert_eq!(client.event("stopped")["reason"], "entry");
        let stack = client.request("stackTrace", json!({"threadId": 1}));
        assert_eq!(stack["stackFrames"][0]["name"], stop, "{file}: {stack}");
        assert_eq!(stack["stackFrames"][0]["line"], line, "{file}: {stack}");
        // It and the `[<Non-Basic Code>]` row below it: no shim called it.
        assert_eq!(stack["totalFrames"], 2, "{file}: {stack}");
        client.request("continue", json!({"threadId": 1}));
        for output in outputs {
            assert_eq!(client.event("output")["output"], *output, "{file}");
        }
        assert_eq!(client.event("exited")["exitCode"], 0);
        client.event("terminated");
        client.finish();
    }
    let _ = std::fs::remove_dir_all(&folder);
}

/// The editor's unsaved text reaches the launched host through a pipe only the host reads: it
/// is never in a file another user could read or a crash leave behind (cvr1 15:29 finding 15).
#[cfg(unix)]
#[test]
fn a_launch_writes_no_file_of_the_editors_text() {
    let path = demo_file("texts");
    let folder = path.parent().unwrap();
    let temp = folder.join("tmp");
    std::fs::create_dir(&temp).unwrap();
    // A host that notes the temporary folder's files, and its arguments, and then is the CLI.
    let host = folder.join("host.sh");
    let seen = folder.join("seen.txt");
    let script = format!(
        "#!/bin/sh\nfind \"$TMPDIR\" -type f > '{0}'\necho \"$@\" >> '{0}'\nexec '{CLI}' \"$@\"\n",
        seen.display()
    );
    // Written by another process: a file this one has open for writing cannot be started.
    let mut writer = Command::new("sh")
        .args(["-c", "cat > \"$0\" && chmod +x \"$0\""])
        .arg(&host)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = writer.stdin.take().unwrap();
    stdin.write_all(script.as_bytes()).unwrap();
    drop(stdin);
    assert!(writer.wait().unwrap().success());
    // Larger than a pipe holds.
    let padding = "' a comment the host has not read yet\r\n".repeat(20_000);
    let edited = format!("{}{padding}", DEMO.replace("r = 20", "r = 4"));
    let mut client = Client::start_with(|adapter| {
        adapter.env("TMPDIR", &temp);
    });
    client.request("initialize", json!({"adapterID": "calcvba"}));
    let texts = json!([{"path": path, "text": edited}]);
    client.request(
        "launch",
        json!({"program": path, "hostPath": host, "sourceTexts": texts}),
    );
    client.event("initialized");
    client.request("configurationDone", json!({}));
    assert_eq!(client.event("output")["output"], "r is 10\n");
    assert_eq!(client.event("exited")["exitCode"], 0);
    client.event("terminated");

    // A host that ends without reading it fails the launch as any other.
    let failed = client.response(
        "launch",
        json!({"program": path, "hostPath": "/bin/false", "sourceTexts": texts}),
    );
    assert_eq!(failed["success"], false, "{failed}");
    client.finish();
    let seen = std::fs::read_to_string(&seen).unwrap();
    assert_eq!(seen.lines().count(), 1, "{seen}");
    assert!(seen.contains("--texts - "), "{seen}");
    let _ = std::fs::remove_dir_all(folder);
}

/// DNA Kode's Run Sub (cvr1 15:29 finding 14): the project file launched with the editors'
/// unsaved texts of its modules and of the projects it references, at the Sub the caret is in
/// (the VBE's Run Sub "runs the current procedure if the cursor is in a procedure", a Private
/// one too). Breakpoints, stops and edits are in the files the editors have.
#[test]
fn run_sub_launches_the_project_file_with_the_editors_texts() {
    let folder = app_and_lib_projects("run-sub");
    let project = folder.join("App").join("App.basproj");
    let main = folder.join("App").join("Main.bas");
    let counter = folder.join("App").join("Counter.cls");
    let lib = folder.join("Lib").join("LibCode.bas");
    let main_text = format!(
        "{APP_MAIN}\r\nPrivate Sub Hidden()\r\n    Run\r\n    Debug.Print Twice(1) & \" hidden\"\r\nEnd Sub\r\n"
    );
    let counter_text = APP_COUNTER.replace("Total + n", "Total + n * 10");
    let lib_text = "Attribute VB_Name = \"LibCode\"\r\nOption Explicit\r\n' Not saved.\r\nPublic Function Twice(ByVal x As Long) As Long\r\n    Twice = x * 3\r\nEnd Function\r\n";
    let texts: Vec<Value> = [
        (&main, main_text.as_str()),
        (&counter, &counter_text),
        (&lib, lib_text),
    ]
    .map(|(path, text)| json!({"path": path, "text": text}))
    .to_vec();
    let mut client = Client::start();
    client.request("initialize", json!({"adapterID": "calcvba"}));
    client.request(
        "launch",
        json!({"program": project, "entry": "Main.Hidden", "cwd": folder.join("App"),
            "stopOnEntry": true, "sourceTexts": texts}),
    );
    client.event("initialized");
    for (path, line) in [(&counter, 13), (&lib, 5), (&main, 15)] {
        let set = client.request(
            "setBreakpoints",
            json!({"source": {"path": path}, "breakpoints": [{"line": line}]}),
        );
        assert_eq!(set["breakpoints"][0]["verified"], true, "{path:?}: {set}");
    }
    client.request("configurationDone", json!({}));
    let stop = |client: &mut Client, reason: &str, name: &str, path: &PathBuf, line: u64| {
        assert_eq!(client.event("stopped")["reason"], reason);
        let stack = client.request("stackTrace", json!({"threadId": 1}));
        let top = &stack["stackFrames"][0];
        assert_eq!(top["name"], name, "{stack}");
        assert_eq!(top["line"], line, "{stack}");
        assert_eq!(top["source"]["path"], path.to_str().unwrap(), "{stack}");
    };
    stop(&mut client, "entry", "App.Main.Hidden", &main, 12);
    client.request("continue", json!({"threadId": 1}));
    stop(&mut client, "breakpoint", "App.Counter.Add", &counter, 13);
    // Edit and continue in the referenced project's file.
    let edited = client.request(
        "applyEdits",
        json!({"edits": [{"source": {"path": lib}, "text": lib_text.replace("x * 3", "x * 4")}]}),
    );
    assert_eq!(edited["changed"], json!(["LibCode.Twice"]), "{edited}");
    let set = client.request(
        "setBreakpoints",
        json!({"source": {"path": lib}, "breakpoints": [{"line": 5}]}),
    );
    assert_eq!(set["breakpoints"][0]["verified"], true, "{set}");
    client.request("continue", json!({"threadId": 1}));
    stop(&mut client, "breakpoint", "Lib.LibCode.Twice", &lib, 5);
    client.request(
        "setBreakpoints",
        json!({"source": {"path": lib}, "breakpoints": []}),
    );
    client.request("continue", json!({"threadId": 1}));
    assert_eq!(client.event("output")["output"], "flavor 2: 84 50\n");
    assert_eq!(client.event("output")["output"], "4 hidden\n");
    stop(&mut client, "breakpoint", "App.Main.Hidden", &main, 15);
    client.request("continue", json!({"threadId": 1}));
    assert_eq!(client.event("exited")["exitCode"], 0);
    client.event("terminated");
    client.finish();
    let _ = std::fs::remove_dir_all(&folder);
}

/// A `.basproj` in design mode (dk3, jzs2 J12): Immediate lines and watches run in the project
/// and the projects it references, and a line stops at a breakpoint in a referenced project.
#[test]
fn a_basproj_in_design_mode_runs_immediate_lines_in_its_references() {
    let folder = app_and_lib_projects("basproj-design");
    let project = folder.join("App").join("App.basproj");
    let lib = folder.join("Lib").join("LibCode.bas");
    let mut client = Client::start();
    client.request("initialize", json!({"adapterID": "calcvba"}));
    client.send(
        "launch",
        json!({"program": project.to_str().unwrap(), "designMode": true}),
    );
    client.event("initialized");
    client.request("configurationDone", json!({}));
    let twice = client.request(
        "evaluate",
        json!({"expression": "Twice(21)", "context": "watch"}),
    );
    assert_eq!(twice["result"], "42", "{twice}");
    let set = client.request(
        "setBreakpoints",
        json!({"source": {"path": lib.to_str().unwrap()}, "breakpoints": [{"line": 3}]}),
    );
    assert_eq!(set["breakpoints"][0]["verified"], true, "{set}");
    let line = client.send(
        "evaluate",
        json!({"expression": "Debug.Print Twice(5)", "context": "repl"}),
    );
    assert_eq!(client.event("stopped")["reason"], "breakpoint");
    let stack = client.request("stackTrace", json!({"threadId": 1}));
    assert_eq!(
        stack["stackFrames"][0]["name"], "Lib.LibCode.Twice",
        "{stack}"
    );
    client.request("continue", json!({"threadId": 1}));
    loop {
        let message = client.next();
        if message["type"] == "response" && message["request_seq"] == line {
            assert_eq!(message["success"], true, "{message}");
            break;
        }
        client.events.push(message);
    }
    // A number prints with its sign space and a trailing space, as `Debug.Print` does.
    assert_eq!(client.event("output")["output"], " 10 \n");
    client.request("terminate", json!({}));
    assert_eq!(client.event("exited")["exitCode"], 0);
    client.event("terminated");
    client.finish();
    let _ = std::fs::remove_dir_all(&folder);
}

/// Edit and continue through the adapter (dc-jz14k.4): the file changes on disk while VBA is
/// stopped, and `applyEdits` puts the new code into the run.
#[test]
fn an_edit_to_a_procedure_off_the_stack_runs_from_its_next_call() {
    let path = demo_file("edit");
    let mut client = Client::start();
    client.request("initialize", json!({"adapterID": "calcvba"}));
    client.send(
        "launch",
        json!({"program": path.to_str().unwrap(), "stopOnEntry": true}),
    );
    client.event("initialized");
    client.request("configurationDone", json!({}));
    assert_eq!(client.event("stopped")["reason"], "entry");
    let edit = json!({"edits": [{"source": {"path": path.to_str().unwrap()}}]});
    let loaded = client.request("loadedSources", json!({}));
    assert_eq!(
        loaded["sources"],
        json!([{"name": "Demo.bas", "path": path.to_str().unwrap(), "origin": "VBAProject",
            "adapterData": {"project": "VBAProject", "module": "Demo"}}])
    );

    // A new procedure needs a reset, as in the VBE (RUN-ON-WINDOWS Q8i).
    std::fs::write(&path, format!("{DEMO}Sub Extra()\r\nEnd Sub\r\n")).unwrap();
    let refused = client.response("applyEdits", edit.clone());
    assert_eq!(refused["success"], false);
    assert_eq!(
        refused["message"],
        "the edit needs a reset: procedures were added or removed"
    );
    // The IDE offers the VBE's reset prompt for this failure only ("This action will reset
    // your project, proceed anyway?", RUN-ON-WINDOWS Q8f, i, k, l), not for a compile error.
    assert_eq!(refused["body"]["error"]["variables"]["code"], "needsReset");
    std::fs::write(&path, DEMO.replace("v * 2", "v * * 2")).unwrap();
    let broken = client.response("applyEdits", edit.clone());
    assert_eq!(broken["success"], false);
    assert_eq!(broken["body"]["error"]["variables"]["code"], "compile");

    std::fs::write(&path, DEMO.replace("v * 2", "v * 3")).unwrap();
    let edited = client.request("applyEdits", edit);
    assert_eq!(edited["changed"], json!(["Demo.Twice"]));
    let changed = client.event("loadedSource");
    assert_eq!(changed["reason"], "changed");
    assert_eq!(changed["source"]["name"], "Demo.bas");
    let breakpoints = client.request(
        "setBreakpoints",
        json!({"source": {"path": path.to_str().unwrap()}, "breakpoints": [{"line": 3}]}),
    );
    assert_eq!(breakpoints["breakpoints"][0]["verified"], true);
    client.request("continue", json!({"threadId": 1}));
    let stopped = client.event("stopped");
    assert_eq!(stopped["reason"], "breakpoint");
    client.request("continue", json!({"threadId": 1}));
    assert_eq!(client.event("output")["output"], "r is 62\n");
    assert_eq!(client.event("exited")["exitCode"], 0);
    client.event("terminated");
    client.finish();
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// The VBE's Set Next Statement through DAP's gotoTargets and goto (dk3; RUN-ON-WINDOWS Q8m):
/// a line of the stopped procedure is where it goes on, run again if it had run; a line of
/// another procedure is refused with the VBE's message and the stop stays.
#[test]
fn goto_is_the_vbe_set_next_statement() {
    let path = demo_file("goto");
    let source = json!({"path": path.to_str().unwrap()});
    let mut client = Client::start();
    let capabilities = client.request("initialize", json!({"adapterID": "calcvba"}));
    assert_eq!(capabilities["supportsGotoTargetsRequest"], true);
    client.send(
        "launch",
        json!({"program": path.to_str().unwrap(), "stopOnEntry": true}),
    );
    client.event("initialized");
    client.request("configurationDone", json!({}));
    assert_eq!(client.event("stopped")["reason"], "entry");
    for _ in 0..2 {
        client.request("next", json!({"threadId": 1}));
        assert_eq!(client.event("stopped")["reason"], "step");
    }
    let line = |client: &mut Client| {
        client.request("stackTrace", json!({"threadId": 1}))["stackFrames"][0]["line"].clone()
    };
    let r = |client: &mut Client| {
        let frame =
            client.request("stackTrace", json!({"threadId": 1}))["stackFrames"][0]["id"].clone();
        client.request(
            "evaluate",
            json!({"expression": "r", "context": "watch", "frameId": frame}),
        )["result"]
            .clone()
    };
    assert_eq!(line(&mut client), 9);
    client.request("next", json!({"threadId": 1}));
    assert_eq!(client.event("stopped")["reason"], "step");
    assert_eq!(
        (line(&mut client), r(&mut client)),
        (json!(10), json!("42"))
    );

    // Back to `r = 20`: the next step runs it again.
    let targets = client.request("gotoTargets", json!({"source": source, "line": 8}));
    let target = &targets["targets"][0];
    assert_eq!(target["line"], 8, "{targets}");
    assert_eq!(target["label"], "r = 20", "{targets}");
    client.request("goto", json!({"threadId": 1, "targetId": target["id"]}));
    let stopped = client.event("stopped");
    assert_eq!(stopped["reason"], "goto");
    assert_eq!(line(&mut client), 8);
    client.request("next", json!({"threadId": 1}));
    assert_eq!(client.event("stopped")["reason"], "step");
    assert_eq!((line(&mut client), r(&mut client)), (json!(9), json!("20")));

    // A line of another procedure: the VBE's message, and the stop stays.
    let targets = client.request("gotoTargets", json!({"source": source, "line": 3}));
    let refused = client.response(
        "goto",
        json!({"threadId": 1, "targetId": targets["targets"][0]["id"]}),
    );
    assert_eq!(refused["success"], false, "{refused}");
    assert_eq!(
        refused["message"],
        "Set Next Statement can only apply to executable lines within current procedure."
    );
    assert_eq!(line(&mut client), 9);
    // A line with no statement has no target.
    let none = client.request("gotoTargets", json!({"source": source, "line": 7}));
    assert_eq!(none["targets"], json!([]), "{none}");

    client.request("continue", json!({"threadId": 1}));
    assert_eq!(client.event("output")["output"], "r is 42\n");
    assert_eq!(client.event("exited")["exitCode"], 0);
    client.event("terminated");
    client.finish();
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// Set Next Statement never uses a target from before an accepted edit (cvr1 15:29 finding
/// 11): the statement now on the target's line is another one. Its id is refused and names no
/// later target, in this stop or the next.
#[test]
fn a_goto_target_from_before_an_edit_is_refused() {
    let path = demo_file("goto-edit");
    let source = json!({"path": path.to_str().unwrap()});
    let mut client = Client::start();
    client.request("initialize", json!({"adapterID": "calcvba"}));
    client.send(
        "launch",
        json!({"program": path.to_str().unwrap(), "stopOnEntry": true}),
    );
    client.event("initialized");
    client.request("configurationDone", json!({}));
    assert_eq!(client.event("stopped")["reason"], "entry");
    for _ in 0..2 {
        client.request("next", json!({"threadId": 1}));
        assert_eq!(client.event("stopped")["reason"], "step");
    }
    let line = |client: &mut Client| {
        client.request("stackTrace", json!({"threadId": 1}))["stackFrames"][0]["line"].clone()
    };
    let target = |client: &mut Client, line: u32| {
        let targets = client.request("gotoTargets", json!({"source": source, "line": line}));
        assert_eq!(targets["targets"][0]["line"], line, "{targets}");
        targets["targets"][0]["id"].clone()
    };
    let refused = |client: &mut Client, id: &Value| {
        let goto = client.response("goto", json!({"threadId": 1, "targetId": id}));
        assert_eq!(goto["success"], false, "{id}: {goto}");
    };
    assert_eq!(line(&mut client), 9);
    let before = target(&mut client, 8);
    // Line 8 is another statement now, at the same column; `r = 20` is on line 9.
    let edited = DEMO.replace("    r = 20\r\n", "    r = 5\r\n    r = 20\r\n");
    client.request(
        "applyEdits",
        json!({"edits": [{"source": source, "text": edited}]}),
    );
    assert_eq!(line(&mut client), 10);
    refused(&mut client, &before);
    assert_eq!(line(&mut client), 10);
    let after = target(&mut client, 9);
    assert_ne!(after, before);
    refused(&mut client, &before);
    client.request("goto", json!({"threadId": 1, "targetId": after}));
    assert_eq!(client.event("stopped")["reason"], "goto");
    assert_eq!(line(&mut client), 9);

    // The next stop: the earlier stop's ids name none of its targets.
    let next = target(&mut client, 8);
    assert!(next != before && next != after, "{next}");
    refused(&mut client, &after);
    client.request("continue", json!({"threadId": 1}));
    assert_eq!(client.event("output")["output"], "r is 42\n");
    client.event("terminated");
    client.finish();
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// An accepted edit's text is where the client's lines are, also for a module the host read
/// from its file (cvr1 15:29 finding 12): breakpoints bind in it, a restart runs it, and a file
/// saved since is newer than both. An edit without text is the file's text.
#[test]
fn breakpoints_after_an_edit_of_a_saved_module_bind_in_the_edited_text() {
    let folder = app_and_lib_projects("edit-saved");
    let project = folder.join("App").join("App.basproj");
    let main = folder.join("App").join("Main.bas");
    let counter = folder.join("App").join("Counter.cls");
    let file = |path: &PathBuf| json!({"path": path.to_str().unwrap()});
    let mut client = Client::start();
    client.request("initialize", json!({"adapterID": "calcvba"}));
    client.request(
        "launch",
        json!({"program": project.to_str().unwrap(), "entry": "Main.Run"}),
    );
    client.event("initialized");
    let breakpoint = |client: &mut Client, source: &Value, line: u32| {
        client.request(
            "setBreakpoints",
            json!({"source": source, "breakpoints": [{"line": line}]}),
        )["breakpoints"][0]["verified"]
            .clone()
    };
    let top = |client: &mut Client| {
        assert_eq!(client.event("stopped")["reason"], "breakpoint");
        let stack = client.request("stackTrace", json!({"threadId": 1}));
        let top = &stack["stackFrames"][0];
        (top["name"].clone(), top["line"].clone())
    };
    assert_eq!(breakpoint(&mut client, &file(&main), 4), true);
    client.request("configurationDone", json!({}));
    assert_eq!(top(&mut client), (json!("App.Main.Run"), json!(4)));

    // Unsaved: Counter.Add gains a statement, and its old one moves to line 14.
    let edit = |counter_line: &str| {
        APP_COUNTER.replace(
            "    Total = Total + n\r\n",
            &format!("{counter_line}    Total = Total + n\r\n"),
        )
    };
    let one = edit("    Total = Total + 100\r\n");
    client.request(
        "applyEdits",
        json!({"edits": [{"source": file(&counter), "text": one}]}),
    );
    assert_eq!(breakpoint(&mut client, &file(&counter), 14), true);
    client.request("continue", json!({"threadId": 1}));
    assert_eq!(top(&mut client), (json!("App.Counter.Add"), json!(14)));

    // A restart runs the edit too, as the VBE's Reset keeps the code in its editor.
    client.request("restart", json!({}));
    assert_eq!(top(&mut client), (json!("App.Main.Run"), json!(4)));
    client.request("continue", json!({"threadId": 1}));
    assert_eq!(top(&mut client), (json!("App.Counter.Add"), json!(14)));
    client.request("continue", json!({"threadId": 1}));
    assert_eq!(client.event("output")["output"], "flavor 2: 42 105\n");
    client.event("terminated");
    client.finish();

    // An edit the client names by its module alone, then one of the text saved since.
    let mut client = Client::start();
    client.request("initialize", json!({"adapterID": "calcvba"}));
    client.request(
        "launch",
        json!({"program": project.to_str().unwrap(), "entry": "Main.Run",
            "sourceTexts": [{"path": counter.to_str().unwrap(), "text": APP_COUNTER}]}),
    );
    client.event("initialized");
    assert_eq!(breakpoint(&mut client, &file(&main), 4), true);
    client.request("configurationDone", json!({}));
    assert_eq!(top(&mut client), (json!("App.Main.Run"), json!(4)));
    let module =
        json!({"name": "Counter.cls", "adapterData": {"project": "App", "module": "Counter"}});
    client.request(
        "applyEdits",
        json!({"edits": [{"source": module, "text": one}]}),
    );
    assert_eq!(breakpoint(&mut client, &file(&counter), 14), true);
    assert_eq!(breakpoint(&mut client, &module, 14), true);
    // The client saves other text: its lines are in that, which the run does not have.
    let two = edit("    Total = Total + 1000\r\n    Total = Total + 1\r\n");
    std::fs::write(&counter, &two).unwrap();
    assert_eq!(breakpoint(&mut client, &file(&counter), 14), false);
    client.request("applyEdits", json!({"edits": [{"source": file(&counter)}]}));
    assert_eq!(breakpoint(&mut client, &file(&counter), 15), true);
    client.request("continue", json!({"threadId": 1}));
    assert_eq!(top(&mut client), (json!("App.Counter.Add"), json!(15)));
    client.request("restart", json!({}));
    assert_eq!(top(&mut client), (json!("App.Main.Run"), json!(4)));
    client.request("continue", json!({"threadId": 1}));
    assert_eq!(top(&mut client), (json!("App.Counter.Add"), json!(15)));
    client.request("continue", json!({"threadId": 1}));
    assert_eq!(client.event("output")["output"], "flavor 2: 42 1006\n");
    client.event("terminated");
    client.finish();
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn a_compile_error_fails_the_launch_with_the_hosts_message() {
    let path = demo_file("broken");
    std::fs::write(&path, "Sub Main()\r\n    x = = 1\r\nEnd Sub\r\n").unwrap();
    let mut client = Client::start();
    client.request("initialize", json!({"adapterID": "calcvba"}));
    let seq = client.send("launch", json!({"program": path.to_str().unwrap()}));
    let response = loop {
        let message = client.next();
        if message["type"] == "response" && message["request_seq"] == seq {
            break message;
        }
    };
    assert_eq!(response["success"], false);
    assert!(
        response["message"]
            .as_str()
            .unwrap()
            .contains("before its debug agent connected"),
        "{response}"
    );
    client.stdin.flush().unwrap();
    client.finish();
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

const SPIN: &str = "Attribute VB_Name = \"Spin\"\r\nSub Main()\r\n    Dim i As Long\r\n    Do\r\n        i = (i + 1) Mod 1000000\r\n    Loop\r\nEnd Sub\r\n";

#[test]
fn the_adapter_attaches_to_a_host_already_running_vba_and_pauses_it() {
    let path = demo_file("spin");
    std::fs::write(&path, SPIN).unwrap();
    let mut host = Command::new(CLI)
        .args(["debug", path.to_str().unwrap(), "--listen", "--no-wait"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start the host");
    let mut stderr = BufReader::new(host.stderr.take().unwrap());
    let mut line = String::new();
    stderr.read_line(&mut line).unwrap();
    assert!(
        line.contains("runs, open to a debugger on 127.0.0.1:"),
        "{line}"
    );
    // The VBA is running before anyone attaches.
    std::thread::sleep(Duration::from_millis(100));
    assert!(host.try_wait().unwrap().is_none());

    let mut client = Client::start();
    client.request("initialize", json!({"adapterID": "calcvba"}));
    client.request("attach", json!({"processId": host.id()}));
    client.event("initialized");
    client.request("configurationDone", json!({}));
    let mut pauses = Vec::new();
    for round in 0..10 {
        let t = Instant::now();
        client.request("pause", json!({"threadId": 1}));
        let stopped = client.event("stopped");
        pauses.push(t.elapsed());
        assert_eq!(stopped["reason"], "pause", "round {round}");
        let stack = client.request("stackTrace", json!({"threadId": 1}));
        assert_eq!(stack["stackFrames"][0]["name"], "VBAProject.Spin.Main");
        let line = stack["stackFrames"][0]["line"].as_u64().unwrap();
        assert!((4..=6).contains(&line), "line {line}");
        client.request("continue", json!({"threadId": 1}));
    }
    client.request("pause", json!({"threadId": 1}));
    client.event("stopped");
    client.request("terminate", json!({}));
    client.event("terminated");
    client.finish();
    assert!(host.wait().unwrap().success());
    eprintln!(
        "pause of running VBA -> stopped event (median of 10): {} us",
        median_micros(pauses)
    );
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

const ERRS: &str = "Attribute VB_Name = \"Errs\"\r\nSub Main()\r\n    Dim c As New Calc\r\n    Dim r As Long\r\n    On Error Resume Next\r\n    r = 1 \\ 0\r\n    r = c.Divide(1, 0)\r\n    On Error GoTo 0\r\n    r = c.Divide(2, 0)\r\nEnd Sub\r\n";
const CALC: &str = "Public Function Divide(a As Long, b As Long) As Long\r\n    Divide = a \\ b\r\nEnd Function\r\n";

/// The stops one run makes with these exception filters, as `Module:line breakMode`, until
/// the third stop (then terminate) or the end of the run.
fn error_stops(filters: Value) -> (Vec<String>, Value) {
    let path = demo_file("errors");
    std::fs::write(&path, ERRS).unwrap();
    let class = path.with_file_name("Calc.cls");
    std::fs::write(&class, CALC).unwrap();
    let mut client = Client::start();
    client.request("initialize", json!({"adapterID": "calcvba"}));
    client.send(
        "launch",
        json!({"program": path.to_str().unwrap(), "modules": [class.to_str().unwrap()]}),
    );
    client.event("initialized");
    client.request("setExceptionBreakpoints", json!({"filters": filters}));
    client.request("configurationDone", json!({}));
    let mut stops = Vec::new();
    let end = loop {
        let message = client.next();
        if message["type"] != "event" {
            continue;
        }
        match message["event"].as_str().unwrap() {
            "stopped" => {
                assert_eq!(message["body"]["reason"], "exception");
                let stack = client.request("stackTrace", json!({"threadId": 1}));
                let top = &stack["stackFrames"][0];
                let info = client.request("exceptionInfo", json!({"threadId": 1}));
                assert_eq!(info["exceptionId"], "11");
                assert_eq!(info["description"], "Division by zero");
                assert_eq!(
                    info["details"]["message"],
                    "Run-time error '11':\n\nDivision by zero"
                );
                stops.push(format!(
                    "{}:{} {}",
                    top["name"].as_str().unwrap(),
                    top["line"],
                    info["breakMode"].as_str().unwrap()
                ));
                if stops.len() == 3 {
                    client.request("terminate", json!({}));
                } else {
                    client.request("continue", json!({"threadId": 1}));
                }
            }
            "exited" => break message["body"].clone(),
            "output" => client.events.push(message),
            _ => {}
        }
    };
    client.event("terminated");
    client.finish();
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
    (stops, end)
}

/// dc-63dlo: the IDE's exception view says why a class could not be made; the message stays the
/// VBE dialog's.
#[test]
fn an_exception_about_an_outside_object_says_who_decided() {
    let path = module_file(
        "outside",
        "Attribute VB_Name = \"Demo\"\r\nSub Main()\r\n    Dim o As Object\r\n    Set o = CreateObject(\"No.Such.Class\")\r\nEnd Sub\r\n",
    );
    let mut client = Client::start();
    client.request("initialize", json!({"adapterID": "calcvba"}));
    client.send("launch", json!({"program": path.to_str().unwrap()}));
    client.event("initialized");
    client.request("setExceptionBreakpoints", json!({"filters": ["unhandled"]}));
    client.request("configurationDone", json!({}));
    assert_eq!(client.event("stopped")["reason"], "exception");
    let info = client.request("exceptionInfo", json!({"threadId": 1}));
    assert_eq!(info["exceptionId"], "429", "{info}");
    let description = info["description"].as_str().unwrap();
    let (error, why) = description.split_once('\n').expect(description);
    assert_eq!(
        info["details"]["message"],
        format!("Run-time error '429':\n\n{error}")
    );
    assert!(
        why.starts_with("create No.Such.Class (late bound): error 429"),
        "{why}"
    );
    assert!(why.contains(", decided by "), "{why}");
    client.request("terminate", json!({}));
    client.event("terminated");
    client.finish();
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// The VBE's Error Trapping options as exception filters (Tools > Options > General).
#[test]
fn exception_filters_are_the_vbe_error_trapping_options() {
    // Break on All Errors stops at a handled error too, and continuing runs its line again,
    // as the VBE does (jzs1 answers Q5c): the handler never gets it.
    let (stops, _) = error_stops(json!(["all"]));
    assert_eq!(stops, ["VBAProject.Errs.Main:6 always"; 3]);
    let (stops, _) = error_stops(json!(["classModule"]));
    assert_eq!(stops, ["VBAProject.Calc.Divide:2 unhandled"; 3]);
    // A class's unhandled error stops at the line that called into the class.
    let (stops, _) = error_stops(json!(["unhandled"]));
    assert_eq!(stops, ["VBAProject.Errs.Main:9 unhandled"; 3]);
    // Several filters: the widest option.
    let (stops, _) = error_stops(json!(["unhandled", "all"]));
    assert_eq!(stops[0], "VBAProject.Errs.Main:6 always");
    // No filter: the error ends the run.
    let (stops, exited) = error_stops(json!([]));
    assert!(stops.is_empty());
    assert_eq!(exited["exitCode"], 1);
}

#[test]
fn the_error_trapping_filters_say_what_each_option_does() {
    let mut client = Client::start();
    let capabilities = client.request("initialize", json!({"adapterID": "calcvba"}));
    assert_eq!(capabilities["supportsExceptionInfoRequest"], true);
    let filters: Vec<(String, String, bool)> = capabilities["exceptionBreakpointFilters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["filter"].as_str().unwrap().to_string(),
                f["label"].as_str().unwrap().to_string(),
                f["default"].as_bool().unwrap_or(false),
            )
        })
        .collect();
    assert_eq!(
        filters,
        [
            ("all".to_string(), "Break on All Errors".to_string(), false),
            (
                "classModule".to_string(),
                "Break in Class Module".to_string(),
                false
            ),
            (
                "unhandled".to_string(),
                "Break on Unhandled Errors".to_string(),
                true
            ),
        ]
    );
    for filter in capabilities["exceptionBreakpointFilters"]
        .as_array()
        .unwrap()
    {
        assert!(
            filter["description"].as_str().unwrap().len() > 40,
            "{filter}"
        );
    }
    client.finish();
}

const SHAPES: &str = "Attribute VB_Name = \"Shapes\"\r\nType Pt\r\n    x As Long\r\n    tag As String\r\nEnd Type\r\nDim n As Long\r\n\r\nSub Main()\r\n    Dim a(1 To 3) As Long\r\n    Dim m(0 To 1, 1 To 2)\r\n    Dim c As Counter\r\n    Dim p As Pt\r\n    Dim big(1 To 2000) As Long\r\n    Dim n As Long\r\n    a(2) = 7\r\n    m(1, 2) = \"x\"\r\n    Set c = New Counter\r\n    c.total = 4\r\n    p.x = 3\r\n    p.tag = \"q\"\r\n    big(1500) = 9\r\n    n = 1\r\n    SetN\r\n    Stop\r\nEnd Sub\r\n\r\nSub SetN()\r\n    n = 2\r\nEnd Sub\r\n";
const COUNTER: &str = "Public total As Long\r\nPublic label As String\r\n";

fn shown(variables: &Value) -> Vec<String> {
    variables["variables"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| {
            let mut line = format!(
                "{} = {} As {} [{}]",
                v["name"].as_str().unwrap(),
                v["value"].as_str().unwrap(),
                v["type"].as_str().unwrap(),
                v["evaluateName"].as_str().unwrap_or("-"),
            );
            if let Some(count) = v["indexedVariables"].as_u64() {
                line.push_str(&format!(" {count} elements"));
            }
            if v["variablesReference"] != 0 {
                line.push_str(" +");
            }
            line
        })
        .collect()
}

/// Arrays, class instances and user-defined types open to their elements and fields; each
/// variable carries the expression that names it, and a large array pages.
#[test]
fn variables_open_to_elements_and_fields_and_name_themselves() {
    let path = demo_file("shapes");
    std::fs::write(&path, SHAPES).unwrap();
    let class = path.with_file_name("Counter.cls");
    std::fs::write(&class, COUNTER).unwrap();
    let mut client = Client::start();
    client.request("initialize", json!({"adapterID": "calcvba"}));
    client.send(
        "launch",
        json!({"program": path.to_str().unwrap(), "modules": [class.to_str().unwrap()]}),
    );
    client.event("initialized");
    client.request("configurationDone", json!({}));
    assert_eq!(client.event("stopped")["reason"], "pause");
    let stack = client.request("stackTrace", json!({"threadId": 1}));
    let frame = stack["stackFrames"][0]["id"].clone();
    let scopes = client.request("scopes", json!({"frameId": frame}));
    let locals = client.request(
        "variables",
        json!({"variablesReference": scopes["scopes"][0]["variablesReference"]}),
    );
    assert_eq!(
        shown(&locals),
        [
            // The VBE's Locals window shows the module's variables in a row of their own.
            "Shapes =  As Shapes/Shapes [-] +",
            "a =  As Long(1 to 3) [a] 3 elements +",
            "m =  As Variant(0 to 1, 1 to 2) [m] 4 elements +",
            "c =  As Counter/Counter [c] +",
            "p =  As Pt [p] +",
            "big =  As Long(1 to 2000) [big] 2000 elements +",
            "n = 1 As Long [n]",
        ]
    );
    let module = client.request(
        "variables",
        json!({"variablesReference": locals["variables"][0]["variablesReference"]}),
    );
    // A local of the same name hides the module's variable: the module's name qualifies it
    // (the VBE compiles `Shapes.n` there and reaches the module's variable, dap1 P2).
    assert_eq!(shown(&module), ["n = 2 As Long [Shapes.n]"]);
    let named = client.request(
        "evaluate",
        json!({"expression": "Shapes.n * 10 + n", "context": "watch", "frameId": frame}),
    );
    assert_eq!(named["result"], "21");
    let open = |client: &mut Client, index: usize, extra: Value| {
        let mut arguments =
            json!({"variablesReference": locals["variables"][index]["variablesReference"]});
        for (key, value) in extra.as_object().unwrap() {
            arguments[key] = value.clone();
        }
        shown(&client.request("variables", arguments))
    };
    assert_eq!(
        open(&mut client, 1, json!({})),
        [
            "a(1) = 0 As Long [a(1)]",
            "a(2) = 7 As Long [a(2)]",
            "a(3) = 0 As Long [a(3)]"
        ]
    );
    assert_eq!(
        open(&mut client, 2, json!({})),
        [
            "m(0, 1) = Empty As Variant/Empty [m(0, 1)]",
            "m(1, 1) = Empty As Variant/Empty [m(1, 1)]",
            "m(0, 2) = Empty As Variant/Empty [m(0, 2)]",
            "m(1, 2) = \"x\" As Variant/String [m(1, 2)]",
        ]
    );
    assert_eq!(
        open(&mut client, 3, json!({})),
        [
            "total = 4 As Long [c.total]",
            "label = \"\" As String [c.label]"
        ]
    );
    assert_eq!(
        open(&mut client, 4, json!({})),
        ["x = 3 As Long [p.x]", "tag = \"q\" As String [p.tag]"]
    );
    // Without paging the first 1000 elements show; a client that pages asks for any range.
    assert_eq!(open(&mut client, 5, json!({})).len(), 1000);
    assert_eq!(
        open(&mut client, 5, json!({"start": 1499, "count": 2})),
        [
            "big(1500) = 9 As Long [big(1500)]",
            "big(1501) = 0 As Long [big(1501)]"
        ]
    );
    // An evaluated object opens the same way, named from the expression.
    let watch = client.request(
        "evaluate",
        json!({"expression": "c", "frameId": frame, "context": "watch"}),
    );
    let fields = client.request(
        "variables",
        json!({"variablesReference": watch["variablesReference"]}),
    );
    assert_eq!(shown(&fields)[0], "total = 4 As Long [c.total]");
    client.request("continue", json!({"threadId": 1}));
    client.event("terminated");
    client.finish();
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

const SETS: &str = "Attribute VB_Name = \"Sets\"\r\nType Pt\r\n    x As Long\r\nEnd Type\r\n\r\nSub Main()\r\n    Dim r As Long\r\n    Dim s As String\r\n    Dim p As Pt\r\n    Dim a(1 To 3) As Long\r\n    Dim c As Counter\r\n    Set c = New Counter\r\n    r = 1\r\n    Stop\r\n    Debug.Print CStr(r) & \",\" & s & \",\" & CStr(p.x) & \",\" & CStr(a(2)) & \",\" & CStr(a(3)) & \",\" & CStr(c.total)\r\nEnd Sub\r\n";

/// The Locals window's edits: setVariable assigns a value (a VBA expression) in the variable's
/// frame, to a variable or to an element or field under it; setExpression assigns to a watch.
#[test]
fn set_variable_assigns_in_the_frame_and_the_run_sees_it() {
    let path = demo_file("sets");
    std::fs::write(&path, SETS).unwrap();
    let class = path.with_file_name("Counter.cls");
    std::fs::write(&class, COUNTER).unwrap();
    let mut client = Client::start();
    let capabilities = client.request("initialize", json!({"adapterID": "calcvba"}));
    assert_eq!(capabilities["supportsSetVariable"], true);
    assert_eq!(capabilities["supportsSetExpression"], true);
    client.send(
        "launch",
        json!({"program": path.to_str().unwrap(), "modules": [class.to_str().unwrap()]}),
    );
    client.event("initialized");
    client.request("configurationDone", json!({}));
    client.event("stopped");
    let stack = client.request("stackTrace", json!({"threadId": 1}));
    let frame = stack["stackFrames"][0]["id"].clone();
    let scopes = client.request("scopes", json!({"frameId": frame}));
    let locals = scopes["scopes"][0]["variablesReference"].clone();
    let set = |client: &mut Client, reference: &Value, name: &str, value: &str| {
        client.response(
            "setVariable",
            json!({"variablesReference": reference, "name": name, "value": value}),
        )
    };
    let r = set(&mut client, &locals, "r", "41 + 1");
    assert_eq!(r["success"], true, "{r}");
    assert_eq!(
        (&r["body"]["value"], &r["body"]["type"]),
        (&json!("42"), &json!("Long"))
    );
    assert_eq!(
        set(&mut client, &locals, "s", "\"hi\"")["body"]["value"],
        "\"hi\""
    );
    // A value the variable's type cannot take is refused, as VBA refuses the assignment.
    let refused = set(&mut client, &locals, "r", "\"abc\"");
    assert_eq!(refused["success"], false);
    assert_eq!(refused["message"], "Run-time error '13': Type mismatch");
    // An object is not set from text; its fields are.
    let object = set(&mut client, &locals, "c", "Nothing");
    assert_eq!(object["success"], false);
    let variables = client.request("variables", json!({"variablesReference": locals}));
    let child = |name: &str| {
        variables["variables"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["name"] == name)
            .unwrap()["variablesReference"]
            .clone()
    };
    let (p, a, c) = (child("p"), child("a"), child("c"));
    // Opening a's elements before the edit: the edit is to the element under that reference.
    client.request("variables", json!({"variablesReference": a}));
    assert_eq!(set(&mut client, &p, "x", "5")["body"]["value"], "5");
    assert_eq!(set(&mut client, &a, "(2)", "8")["body"]["value"], "8");
    assert_eq!(set(&mut client, &c, "total", "9")["body"]["value"], "9");
    let watch = client.response(
        "setExpression",
        json!({"expression": "a(3)", "value": "a(2) \\ 2", "frameId": frame}),
    );
    assert_eq!(watch["body"]["value"], "4", "{watch}");
    client.request("continue", json!({"threadId": 1}));
    assert_eq!(client.event("output")["output"], "42,hi,5,8,4,9\n");
    client.event("terminated");
    client.finish();
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

const LINES: &str = "Attribute VB_Name = \"Lines\"\r\nSub Main()\r\n    Dim r As Long\r\n    r = 3: r = r + 1\r\n    If r > 2 Then\r\n        r = _\r\n            r * 2\r\n    End If\r\n    ' a comment\r\n    Debug.Print r\r\nEnd Sub\r\n";

/// breakpointLocations lists, line by line, the statement a line breakpoint there binds to:
/// the first statement that starts on the line, with its extent.
#[test]
fn breakpoint_locations_are_the_lines_a_breakpoint_binds_on() {
    let path = demo_file("lines");
    std::fs::write(&path, LINES).unwrap();
    let mut client = Client::start();
    let capabilities = client.request("initialize", json!({"adapterID": "calcvba"}));
    assert_eq!(capabilities["supportsBreakpointLocationsRequest"], true);
    client.send(
        "launch",
        json!({"program": path.to_str().unwrap(), "stopOnEntry": true}),
    );
    client.event("initialized");
    let source = json!({"path": path.to_str().unwrap()});
    let locations = |client: &mut Client, arguments: Value| {
        let body = client.request("breakpointLocations", arguments);
        body["breakpoints"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| {
                format!(
                    "{}:{}-{}:{}",
                    b["line"], b["column"], b["endLine"], b["endColumn"]
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        locations(
            &mut client,
            json!({"source": source, "line": 1, "endLine": 11})
        ),
        [
            "2:1-2:11",
            "4:5-4:10",
            "5:5-5:18",
            "6:9-7:18",
            "8:5-8:11",
            "10:5-10:18",
            "11:1-11:8"
        ]
    );
    // One line: its statement; a line with none, or a continuation line, has no location.
    assert_eq!(
        locations(&mut client, json!({"source": source, "line": 4})),
        ["4:5-4:10"]
    );
    for line in [3, 7, 9] {
        assert!(
            locations(&mut client, json!({"source": source, "line": line})).is_empty(),
            "line {line}"
        );
    }
    // The file changed on disk since the host compiled it: its lines are in no compiled text.
    std::fs::write(&path, LINES.replace("Sub Main()", "Sub Main()\r\n")).unwrap();
    assert!(
        locations(
            &mut client,
            json!({"source": source, "line": 1, "endLine": 11})
        )
        .is_empty()
    );
    std::fs::write(&path, LINES).unwrap();
    client.request("configurationDone", json!({}));
    client.event("stopped");
    client.request("continue", json!({"threadId": 1}));
    client.event("terminated");
    client.finish();
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// restart in a launch session: the VBE's Reset, then a fresh run of the files as they are on
/// disk now, with the client's breakpoints and exception filter, under the breakpoint ids the
/// client already has. The old host's exit does not end the session.
#[test]
fn restart_resets_and_runs_the_saved_files_again_with_the_same_breakpoints() {
    let path = demo_file("restart");
    let mut client = Client::start();
    let capabilities = client.request("initialize", json!({"adapterID": "calcvba"}));
    assert_eq!(capabilities["supportsRestartRequest"], true);
    client.send("launch", json!({"program": path.to_str().unwrap()}));
    client.event("initialized");
    let set = client.request(
        "setBreakpoints",
        json!({"source": {"path": path.to_str().unwrap()}, "breakpoints": [{"line": 3}]}),
    );
    let id = set["breakpoints"][0]["id"].clone();
    client.request("setExceptionBreakpoints", json!({"filters": ["unhandled"]}));
    client.request("configurationDone", json!({}));
    let stopped = client.event("stopped");
    assert_eq!(stopped["hitBreakpointIds"], json!([id]));
    let value = |client: &mut Client| {
        let stack = client.request("stackTrace", json!({"threadId": 1}));
        let frame = stack["stackFrames"][0]["id"].clone();
        client.request(
            "evaluate",
            json!({"expression": "v", "frameId": frame, "context": "watch"}),
        )["result"]
            .clone()
    };
    assert_eq!(value(&mut client), "20");

    // Saved while stopped; restart runs the new text from the start.
    std::fs::write(&path, DEMO.replace("r = 20", "r = 30")).unwrap();
    client.request("restart", json!({}));
    let stopped = client.event("stopped");
    assert_eq!(stopped["reason"], "breakpoint");
    assert_eq!(stopped["hitBreakpointIds"], json!([id]));
    assert_eq!(value(&mut client), "30");
    assert!(
        client
            .events
            .iter()
            .all(|e| e["event"] != "exited" && e["event"] != "terminated"),
        "{:?}",
        client.events
    );
    client.request("continue", json!({"threadId": 1}));
    assert_eq!(client.event("output")["output"], "r is 62\n");
    assert_eq!(client.event("exited")["exitCode"], 0);
    client.event("terminated");
    client.finish();
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn restart_is_refused_in_an_attach_session() {
    let path = demo_file("restart-attach");
    let mut host = Command::new(CLI)
        .args(["debug", path.to_str().unwrap(), "--listen"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start the host");
    let mut stderr = BufReader::new(host.stderr.take().unwrap());
    let mut line = String::new();
    stderr.read_line(&mut line).unwrap();
    let mut client = Client::start();
    client.request("initialize", json!({"adapterID": "calcvba"}));
    client.request("attach", json!({"processId": host.id()}));
    client.event("initialized");
    let refused = client.response("restart", json!({}));
    assert_eq!(refused["success"], false);
    assert_eq!(
        refused["message"],
        "restart needs a launch session; in an attach session terminate is the Reset"
    );
    client.request("configurationDone", json!({}));
    client.event("terminated");
    client.finish();
    assert!(host.wait().unwrap().success());
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

const TIPS: &str = "Attribute VB_Name = \"Tips\"\r\nType Pt\r\n    x As Long\r\nEnd Type\r\nDim calls As Long\r\n\r\nFunction Bump() As Long\r\n    calls = calls + 1\r\n    Bump = calls\r\nEnd Function\r\n\r\nSub Main()\r\n    Dim r As Long\r\n    Dim p As Pt\r\n    Dim a(1 To 3) As Long\r\n    Dim c As Counter\r\n    Dim i As Long\r\n    Set c = New Counter\r\n    r = 5: p.x = 3: a(2) = 7: c.total = 4: i = 2\r\n    Stop\r\nEnd Sub\r\n";

/// A hover is the VBE's Auto Data Tips, "the value of the variable over which your cursor is
/// placed" (Options dialog, Editor tab): a variable, or a field or element of one, read from
/// storage. A call or other expression shows no tip and runs nothing; a watch evaluates it.
#[test]
fn a_hover_shows_a_variable_and_runs_no_code() {
    let path = demo_file("tips");
    std::fs::write(&path, TIPS).unwrap();
    let class = path.with_file_name("Counter.cls");
    std::fs::write(&class, COUNTER).unwrap();
    let mut client = Client::start();
    client.request("initialize", json!({"adapterID": "calcvba"}));
    client.send(
        "launch",
        json!({"program": path.to_str().unwrap(), "modules": [class.to_str().unwrap()]}),
    );
    client.event("initialized");
    client.request("configurationDone", json!({}));
    client.event("stopped");
    let stack = client.request("stackTrace", json!({"threadId": 1}));
    let frame = stack["stackFrames"][0]["id"].clone();
    let mut hover = |text: &str| {
        let response = client.response(
            "evaluate",
            json!({"expression": text, "frameId": frame, "context": "hover"}),
        );
        if response["success"] == true {
            response["body"]["result"].as_str().unwrap().to_string()
        } else {
            "-".to_string()
        }
    };
    let tips: Vec<String> = [
        "r", "p.x", "a(2)", "a(i)", "c.total", "calls", "Bump()", "Bump", "r + 1", "calls",
    ]
    .iter()
    .map(|text| format!("{text} {}", hover(text)))
    .collect();
    assert_eq!(
        tips,
        [
            "r 5",
            "p.x 3",
            "a(2) 7",
            "a(i) 7",
            "c.total 4",
            "calls 0",
            "Bump() -",
            "Bump -",
            "r + 1 -",
            "calls 0",
        ]
    );
    // A watch runs the call.
    let watch = client.request(
        "evaluate",
        json!({"expression": "Bump()", "frameId": frame, "context": "watch"}),
    );
    assert_eq!(watch["result"], "1");
    client.request("continue", json!({"threadId": 1}));
    client.event("terminated");
    client.finish();
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

const WATCHES: &str = "Attribute VB_Name = \"Watches\"\r\nSub Main()\r\n    Dim total As Long\r\n    Dim i As Long\r\n    For i = 1 To 5\r\n        total = total + i\r\n    Next i\r\n    Debug.Print total\r\nEnd Sub\r\nSub Other()\r\n    Dim k As Long\r\n    k = 1\r\nEnd Sub\r\n";

/// The VBE's break watches (Add Watch, Watch Type Break When Value Changes / Is True) as DAP
/// data breakpoints, in the context of one procedure. An edit keeps them under their ids and
/// reports one that no longer binds (cvr1 2026-12-09 finding 7).
#[test]
fn data_breakpoints_are_the_vbe_break_watches() {
    let path = demo_file("watches");
    std::fs::write(&path, WATCHES).unwrap();
    let mut client = Client::start();
    let capabilities = client.request("initialize", json!({"adapterID": "calcvba"}));
    assert_eq!(capabilities["supportsDataBreakpoints"], true);
    client.send(
        "launch",
        json!({"program": path.to_str().unwrap(), "stopOnEntry": true}),
    );
    client.event("initialized");
    client.request("configurationDone", json!({}));
    client.event("stopped");
    let total = |client: &mut Client| {
        let stack = client.request("stackTrace", json!({"threadId": 1}));
        let frame = stack["stackFrames"][0]["id"].clone();
        client.request(
            "evaluate",
            json!({"expression": "total", "frameId": frame, "context": "watch"}),
        )["result"]
            .clone()
    };
    let stack = client.request("stackTrace", json!({"threadId": 1}));
    let scopes = client.request("scopes", json!({"frameId": stack["stackFrames"][0]["id"]}));
    let info = client.request(
        "dataBreakpointInfo",
        json!({"variablesReference": scopes["scopes"][0]["variablesReference"], "name": "total"}),
    );
    // The frame's project names the procedure (cvr1 12:19 finding 5); a context without it,
    // as `changes:Watches.Other:k` below, binds while one linked project has the procedure.
    assert_eq!(info["dataId"], "changes:VBAProject.Watches.Main:total");
    assert_eq!(info["accessTypes"], json!(["write"]));
    let set = client.request(
        "setDataBreakpoints",
        json!({"breakpoints": [
            {"dataId": info["dataId"], "accessType": "write"},
            {"dataId": "changes:Watches.Other:k"},
        ]}),
    );
    assert_eq!(set["breakpoints"][0]["verified"], true, "{set}");
    assert_eq!(set["breakpoints"][1]["verified"], true, "{set}");
    let id = set["breakpoints"][0]["id"].clone();
    for expected in ["1", "3"] {
        client.request("continue", json!({"threadId": 1}));
        let stopped = client.event("stopped");
        assert_eq!(stopped["reason"], "data breakpoint");
        assert_eq!(stopped["hitBreakpointIds"], json!([id]));
        assert_eq!(total(&mut client), expected);
    }
    // An edit to Other: the watch in Main goes on under its id; the one on Other's k, which
    // the edit removes, says it no longer binds.
    std::fs::write(
        &path,
        WATCHES.replace(
            "    Dim k As Long\r\n    k = 1\r\n",
            "    Debug.Print 1\r\n",
        ),
    )
    .unwrap();
    let edited = client.request(
        "applyEdits",
        json!({"edits": [{"source": {"path": path.to_str().unwrap()}}]}),
    );
    assert_eq!(edited["changed"], json!(["Watches.Other"]));
    let unbound = client.event("breakpoint");
    assert_eq!(unbound["reason"], "changed");
    assert_eq!(unbound["breakpoint"]["id"], set["breakpoints"][1]["id"]);
    assert_eq!(unbound["breakpoint"]["verified"], false);
    client.request("continue", json!({"threadId": 1}));
    let stopped = client.event("stopped");
    assert_eq!(stopped["hitBreakpointIds"], json!([id]));
    assert_eq!(total(&mut client), "6");
    // Break When Value Is True; a watch that does not compile, or names no procedure, binds
    // nothing and says why.
    let set = client.request(
        "setDataBreakpoints",
        json!({"breakpoints": [
            {"dataId": "true:Watches.Main:total > 6"},
            {"dataId": "true:Watches.Main:total +"},
            {"dataId": "true:Watches.Nowhere:total"},
        ]}),
    );
    let verified: Vec<bool> = set["breakpoints"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["verified"].as_bool().unwrap())
        .collect();
    assert_eq!(verified, [true, false, false]);
    assert!(
        set["breakpoints"][1]["message"]
            .as_str()
            .unwrap()
            .starts_with("Compile error")
    );
    client.request("continue", json!({"threadId": 1}));
    assert_eq!(client.event("stopped")["reason"], "data breakpoint");
    assert_eq!(total(&mut client), "10");
    client.request("setDataBreakpoints", json!({"breakpoints": []}));
    client.request("continue", json!({"threadId": 1}));
    assert_eq!(client.event("exited")["exitCode"], 0);
    client.event("terminated");
    client.finish();
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

const COUNTING: &str = "Attribute VB_Name = \"Counting\"\r\nPublic counter As Long\r\nSub Main()\r\n    Dim i As Long\r\n    For i = 1 To 5\r\n        Bump\r\n    Next i\r\n    Debug.Print counter\r\nEnd Sub\r\nPrivate Sub Bump()\r\n    counter = counter + 1\r\nEnd Sub\r\n";

/// cvr1 06:00 finding 10: the Watch dialog's (All Procedures) context, a module with no
/// procedure, is the data id `true:Module:expression` (and `changes:Module:expression`); the
/// empty context is (All Modules), which sees Public names only. A module-level counter that reaches the Break When True
/// threshold stops the run in the procedure that changed it, and Break When Value Changes on
/// the module stops at each change.
#[test]
fn a_module_wide_break_watch_stops_the_run() {
    let path = demo_file("module-watch");
    std::fs::write(&path, COUNTING).unwrap();
    let mut client = Client::start();
    client.request("initialize", json!({"adapterID": "calcvba"}));
    client.send(
        "launch",
        json!({"program": path.to_str().unwrap(), "stopOnEntry": true}),
    );
    client.event("initialized");
    client.request("configurationDone", json!({}));
    client.event("stopped");
    let at_stop = |client: &mut Client| {
        let stack = client.request("stackTrace", json!({"threadId": 1}));
        let top = &stack["stackFrames"][0];
        let value = client.request(
            "evaluate",
            json!({"expression": "counter", "frameId": top["id"], "context": "watch"}),
        )["result"]
            .clone();
        (top["name"].as_str().unwrap_or_default().to_string(), value)
    };
    let set = client.request(
        "setDataBreakpoints",
        json!({"breakpoints": [{"dataId": "true:Counting:counter >= 3"}]}),
    );
    assert_eq!(set["breakpoints"][0]["verified"], true, "{set}");
    let id = set["breakpoints"][0]["id"].clone();
    client.request("continue", json!({"threadId": 1}));
    let stopped = client.event("stopped");
    assert_eq!(stopped["reason"], "data breakpoint", "{stopped}");
    assert_eq!(stopped["hitBreakpointIds"], json!([id]));
    let (frame, value) = at_stop(&mut client);
    assert!(frame.contains("Bump"), "{frame}");
    assert_eq!(value, "3");
    // Break When Value Changes for (All Procedures), and for (All Modules).
    for data_id in ["changes:Counting:counter", "changes::counter"] {
        let set = client.request(
            "setDataBreakpoints",
            json!({"breakpoints": [{"dataId": data_id}]}),
        );
        assert_eq!(set["breakpoints"][0]["verified"], true, "{data_id}: {set}");
        client.request("continue", json!({"threadId": 1}));
        let stopped = client.event("stopped");
        assert_eq!(stopped["reason"], "data breakpoint", "{data_id}: {stopped}");
        assert_eq!(
            at_stop(&mut client).1,
            if data_id.contains("::") { "5" } else { "4" }
        );
    }
    client.request("setDataBreakpoints", json!({"breakpoints": []}));
    client.request("continue", json!({"threadId": 1}));
    assert_eq!(client.event("exited")["exitCode"], 0);
    client.event("terminated");
    client.finish();
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// cvr1 09:09 finding 7: an IDE sends the break watches its Watch window holds while it
/// configures the launch, before `configurationDone`, as DNA Kode's Run Sub does, with no stop
/// on entry. A watch with the (All Procedures) context, `true:Counting:counter >= 3`, and one
/// with (All Modules), `changes::counter`, arm before the run starts and stop it.
#[test]
fn module_and_project_break_watches_set_before_the_run_stop_it() {
    let path = demo_file("module-watch-launch");
    std::fs::write(&path, COUNTING).unwrap();
    for (data_id, value) in [
        ("true:Counting:counter >= 3", "3"),
        ("changes::counter", "1"),
    ] {
        let mut client = Client::start();
        client.request("initialize", json!({"adapterID": "calcvba"}));
        client.send("launch", json!({"program": path.to_str().unwrap()}));
        client.event("initialized");
        let set = client.request(
            "setDataBreakpoints",
            json!({"breakpoints": [{"dataId": data_id}]}),
        );
        assert_eq!(set["breakpoints"][0]["verified"], true, "{data_id}: {set}");
        client.request("configurationDone", json!({}));
        let stopped = client.event("stopped");
        assert_eq!(stopped["reason"], "data breakpoint", "{data_id}: {stopped}");
        assert_eq!(
            stopped["hitBreakpointIds"],
            json!([set["breakpoints"][0]["id"]]),
            "{data_id}"
        );
        let stack = client.request("stackTrace", json!({"threadId": 1}));
        let top = &stack["stackFrames"][0];
        assert!(
            top["name"].as_str().unwrap_or_default().contains("Bump"),
            "{data_id}: {top}"
        );
        let counter = client.request(
            "evaluate",
            json!({"expression": "counter", "frameId": top["id"], "context": "watch"}),
        );
        assert_eq!(counter["result"], value, "{data_id}");
        client.request("setDataBreakpoints", json!({"breakpoints": []}));
        client.request("continue", json!({"threadId": 1}));
        assert_eq!(client.event("exited")["exitCode"], 0, "{data_id}");
        client.event("terminated");
        client.finish();
    }
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// cvr1 06:00 finding 12: a watch on a name its context does not define is the VBE's
/// `<Expression not defined in context>`, which the Watch window shows as the value. The
/// adapter answers it as an evaluation failure whose error says so in its own code
/// (`variables.code: notDefinedInContext`), so an IDE maps it without reading the message;
/// a watch that does not compile keeps `evaluation`.
#[test]
fn an_undefined_watch_has_its_own_error_code() {
    let path = demo_file("undefined-watch");
    std::fs::write(&path, COUNTING).unwrap();
    let mut client = Client::start();
    client.request("initialize", json!({"adapterID": "calcvba"}));
    client.send(
        "launch",
        json!({"program": path.to_str().unwrap(), "stopOnEntry": true}),
    );
    client.event("initialized");
    client.request("configurationDone", json!({}));
    client.event("stopped");
    let stack = client.request("stackTrace", json!({"threadId": 1}));
    let frame = stack["stackFrames"][0]["id"].clone();
    let failed = |client: &mut Client, expression: &str| {
        let response = client.response(
            "evaluate",
            json!({"expression": expression, "frameId": frame, "context": "watch"}),
        );
        assert_eq!(response["success"], false, "{response}");
        (
            response["message"].as_str().unwrap_or_default().to_string(),
            response["body"]["error"]["variables"]["code"].clone(),
        )
    };
    assert_eq!(
        failed(&mut client, "nowhere + 1"),
        (
            "<Expression not defined in context>".to_string(),
            json!("notDefinedInContext")
        )
    );
    let (message, code) = failed(&mut client, "counter +");
    assert!(message.starts_with("Compile error"), "{message}");
    assert_eq!(code, json!("evaluation"));
    client.request("continue", json!({"threadId": 1}));
    assert_eq!(client.event("exited")["exitCode"], 0);
    client.event("terminated");
    client.finish();
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// A print list reaches the IDE as the host prints it (cvr1 0249 finding 13): every item in
/// order, with the separators of the host's own Immediate output (`calcvba-cli run` writes
/// Debug.Print to stderr), whether the items are joined by `;` or `,`, strings or numbers.
#[test]
fn a_print_list_reaches_the_ide_as_the_host_prints_it() {
    let path = module_file(
        "print-list",
        "Attribute VB_Name = \"Demo\"\r\nSub Main()\r\n    Dim r As Long\r\n    r = 42\r\n    Debug.Print \"r\"; \" is \"; CStr(r)\r\n    Debug.Print \"a\", \"b\"; r; -3\r\n    Debug.Print \"last\"\r\nEnd Sub\r\n",
    );
    let host = Command::new(CLI)
        .args(["run", path.to_str().unwrap()])
        .output()
        .expect("run the module without a debugger");
    assert!(host.status.success(), "{host:?}");
    let printed = String::from_utf8(host.stderr).unwrap();
    let lines: Vec<&str> = printed.lines().collect();
    assert_eq!(lines.len(), 3, "{printed:?}");
    // The Print method page: a semicolon puts the next item right after the last
    // character; a number prints with its sign space and a trailing space, and `,`
    // moves to the next 14-column print zone (dc-kp82z).
    assert_eq!(lines[0], "r is 42");
    assert_eq!(lines[1], "a             b 42 -3 ");
    // Each item appears once, in order, on its statement's line.
    for (line, items) in lines.iter().zip([
        &["r", " is ", "42"][..],
        &["a", "b", "42", "-3"][..],
        &["last"][..],
    ]) {
        let mut rest = *line;
        for item in items {
            let at = rest
                .find(item)
                .unwrap_or_else(|| panic!("{item:?} in {line:?}"));
            rest = &rest[at + item.len()..];
        }
    }

    let mut client = Client::start();
    client.request("initialize", json!({"adapterID": "calcvba"}));
    client.send("launch", json!({"program": path.to_str().unwrap()}));
    client.event("initialized");
    client.request("configurationDone", json!({}));
    let mut forwarded = String::new();
    loop {
        let message = client.next();
        if message["event"] == "exited" {
            assert_eq!(message["body"]["exitCode"], 0);
            break;
        }
        if message["event"] == "output" {
            assert_eq!(message["body"]["category"], "console", "{message}");
            forwarded.push_str(message["body"]["output"].as_str().unwrap());
        }
    }
    assert_eq!(forwarded, printed);
    client.event("terminated");
    client.finish();
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// A program under the debugger has the files, environment and components an ordinary run has.
#[test]
fn a_debugged_program_has_the_host_of_an_ordinary_run() {
    let source = "Attribute VB_Name = \"Demo\"\r\nSub Main()\r\n\
        Open Environ$(\"CALCVBA_DAP_PROBE\") For Output As #1\r\nPrint #1, \"x\"\r\nClose #1\r\n\
        Debug.Print CreateObject(\"Scripting.FileSystemObject\").FileExists(Environ$(\"CALCVBA_DAP_PROBE\"))\r\n\
        End Sub\r\n";
    let path = module_file("host", source);
    let folder = path.parent().unwrap();
    let project = folder.join("Demo.basproj");
    std::fs::write(
        &project,
        r#"<Project><PropertyGroup><OutputType>Exe</OutputType><ProjectName>Demo1</ProjectName><EntryPoint>Demo.Main</EntryPoint></PropertyGroup><ItemGroup><Module Include="Demo.bas"/></ItemGroup></Project>"#,
    )
    .unwrap();
    for program in [&path, &project] {
        let written = folder.join("written.txt");
        let _ = std::fs::remove_file(&written);
        let mut client = Client::start_with(|adapter| {
            adapter.env("CALCVBA_DAP_PROBE", &written);
        });
        client.request("initialize", json!({"adapterID": "calcvba"}));
        client.request("launch", json!({"program": program}));
        client.event("initialized");
        client.request("configurationDone", json!({}));
        assert_eq!(client.event("output")["output"], "True\n", "{program:?}");
        client.event("terminated");
        assert!(written.is_file());
        client.finish();
    }
    std::fs::remove_dir_all(folder).unwrap();
}
