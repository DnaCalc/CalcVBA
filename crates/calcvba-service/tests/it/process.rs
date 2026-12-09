//! A test client driving the calcvba-service process over stdio, through
//! open -> diagnostics -> symbol -> references -> rename -> compile -> run on the
//! sample project examples/native/classes. Run with `--nocapture` to see the
//! timings.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::Instant;

use serde_json::{Value, json};

/// The calcvba-service executable Cargo built, or the one beside this test
/// executable when that path is not on this host (a test built on another
/// host and copied over with the service, as the cross-built Windows runs are).
fn service_exe() -> std::path::PathBuf {
    let built = std::path::PathBuf::from(env!("CARGO_BIN_EXE_calcvba-service"));
    if built.exists() {
        return built;
    }
    let beside = std::env::current_exe().expect("this test executable");
    beside.with_file_name(built.file_name().expect("an executable name"))
}

struct Client {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    stdout: BufReader<std::process::ChildStdout>,
    next: u64,
    log: Vec<(String, f64, f64, f64)>,
}

impl Client {
    fn start() -> Self {
        let mut child = Command::new(service_exe())
            .arg("--stdio")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("start calcvba-service");
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            stdin,
            stdout,
            next: 0,
            log: Vec::new(),
        }
    }

    fn call(&mut self, command: &str, args: Value) -> Value {
        self.next += 1;
        let request = json!({"id": self.next, "command": command, "args": args});
        let sent = Instant::now();
        writeln!(self.stdin, "{request}").unwrap();
        self.stdin.flush().unwrap();
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        let roundtrip = sent.elapsed().as_secs_f64() * 1000.0;
        let response: Value = serde_json::from_str(&line).expect("a JSON response line");
        assert_eq!(response["id"], json!(self.next));
        assert_eq!(response["ok"], json!(true), "{command}: {response}");
        self.log.push((
            command.to_string(),
            response["timings"]["execute_ms"].as_f64().unwrap(),
            response["timings"]["total_ms"].as_f64().unwrap(),
            roundtrip,
        ));
        response
    }
}

impl Client {
    /// The next line the service writes, as JSON.
    fn next_line(&mut self) -> Value {
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).expect("a JSON line")
    }
}

/// 1-based line and UTF-16 column of the first `needle` in `text`.
fn at(text: &str, needle: &str) -> Value {
    let offset = text.find(needle).unwrap_or_else(|| panic!("{needle}"));
    let before = &text[..offset];
    let line = before.matches('\n').count() + 1;
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    json!({"line": line, "column": text[line_start..offset].encode_utf16().count() + 1})
}

#[test]
fn a_client_drives_open_diagnostics_symbol_references_rename_compile() {
    let project = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/native/classes/NativeClasses.basproj"
    );
    let mut client = Client::start();
    let started = Instant::now();

    let init = client.call(
        "initialize",
        json!({"protocol": "1.0", "client": {"name": "process-test"}}),
    );
    assert_eq!(init["data"]["position_encoding"], json!("utf-16"));

    let open = client.call("workspace.open", json!({"path": project}));
    let info = &open["data"]["projects"][0];
    assert_eq!(info["name"], json!("NativeClasses"));
    let modules: Vec<&str> = info["modules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["name"].as_str().unwrap())
        .collect();
    assert_eq!(modules, ["Counts", "Counter"]);

    let diagnostics = client.call("diagnostics", json!({"project": "NativeClasses"}));
    assert_eq!(diagnostics["data"]["diagnostics"], json!([]));

    let counts = client.call("module.text", json!({"module": "Counts"}));
    let text = counts["data"]["text"].as_str().unwrap().to_string();
    let symbol = client.call(
        "symbol.at",
        json!({"module": "Counts", "position": at(&text, "Bump(delta)")}),
    );
    let id = symbol["data"]["symbol"]["symbol_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(id, "function:nativeclasses.counter.bump");
    assert_eq!(
        symbol["data"]["symbol"]["declaration"]["module"],
        json!("Counter")
    );

    let references = client.call("symbol.references", json!({"symbol_id": id}));
    let modules: Vec<&str> = references["data"]["references"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["module"].as_str().unwrap())
        .collect();
    // The use in Counts; the declaration and the result assignment in Counter.
    assert_eq!(modules, ["Counts", "Counter", "Counter"]);

    let rename = client.call(
        "edit.rename",
        json!({"symbol_id": id, "new_name": "Advance", "apply": true}),
    );
    let changes = rename["data"]["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 2);
    assert!(
        rename["data"]["snapshot_after"].as_u64().unwrap() > rename["snapshot"].as_u64().unwrap()
    );
    let renamed = client.call(
        "symbol.at",
        json!({"module": "Counts", "position": at(&text, "Bump(delta)")}),
    );
    assert_eq!(
        renamed["data"]["symbol"]["symbol_id"],
        json!("function:nativeclasses.counter.advance")
    );

    let compile = client.call("compile", json!({"project": "NativeClasses"}));
    assert_eq!(compile["data"]["ok"], json!(true), "{compile}");

    // A run's Debug.Print output comes back in the response; stdout carries
    // only response lines, so the next response still parses.
    client.call(
        "module.add",
        json!({"project": "NativeClasses", "name": "Probe", "kind": "standard",
            "text": "Public Sub Hello()\r\n    Debug.Print \"hello\"\r\nEnd Sub\r\n"}),
    );
    let ran = client.call("run", json!({"module": "Probe", "procedure": "Hello"}));
    assert_eq!(ran["data"]["output"], json!(["hello"]), "{ran}");
    let ran = client.call(
        "run",
        json!({"module": "Counts", "procedure": "ClassSuite"}),
    );
    assert_eq!(ran["data"]["result"]["vartype"], json!("String"), "{ran}");
    let suite = ran["data"]["result"]["text"].as_str().unwrap();
    assert!(!suite.starts_with("fault:"), "{suite}");
    client.call("ping", json!({}));

    client.call("shutdown", json!({}));
    let status = client.child.wait().unwrap();
    assert!(status.success());

    let wall = started.elapsed().as_secs_f64() * 1000.0;
    eprintln!("command               execute_ms   total_ms  roundtrip_ms");
    for (command, execute, total, roundtrip) in &client.log {
        eprintln!("{command:<20} {execute:>11.3} {total:>10.3} {roundtrip:>13.3}");
    }
    eprintln!("whole session (process start to exit): {wall:.1} ms");
}

#[test]
fn a_diagnostics_event_follows_the_response_to_an_edit() {
    let mut client = Client::start();
    client.call(
        "initialize",
        json!({"protocol": "1.0", "events": ["diagnostics"]}),
    );
    client.call(
        "workspace.open_inline",
        json!({"project": {"name": "P", "modules": [
            {"name": "M", "kind": "standard", "text": "Sub Main()\r\nEnd Sub\r\n"}]}}),
    );
    let event = client.next_line();
    assert_eq!(event["event"], json!("diagnostics"), "{event}");
    assert_eq!(event["data"]["diagnostics"], json!([]));
    client.call(
        "module.set_text",
        json!({"module": "M", "text": "Sub Main()\r\n    x = \r\nEnd Sub\r\n"}),
    );
    let event = client.next_line();
    assert_eq!(event["data"]["project"], json!("P"), "{event}");
    assert_eq!(event["data"]["diagnostics"].as_array().unwrap().len(), 1);
    // A query moves nothing: its response is the next line.
    client.call("ping", json!({}));
    client.call("shutdown", json!({}));
    assert!(client.child.wait().unwrap().success());
}

/// A service process the test started, stopped if the test fails first.
struct Service(std::process::Child);

impl Drop for Service {
    fn drop(&mut self) {
        if let Ok(None) = self.0.try_wait() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

type Stream = (Box<dyn std::io::Read + Send>, Box<dyn Write + Send>);

/// Connect to the service listening at `endpoint`, waiting for it to listen.
/// [`Connection`] reads on a thread of its own while the test writes, so this
/// is the service's own client connection: a pipe opened with
/// `std::fs::OpenOptions` is a synchronous handle, and on Windows its first
/// write waited behind the pending read for good (dc-jz14k.21).
fn connect(endpoint: &str) -> Stream {
    for _ in 0..400 {
        if let Ok(stream) = calcvba_service::connect(endpoint) {
            return stream;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    panic!("the service is not listening at {endpoint}");
}

/// A listening service at an endpoint of its own (a socket in a fresh
/// folder, or a pipe), the endpoint and that folder.
fn listening(name: &str) -> (Service, String, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "calcvba-service-test-{}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let endpoint = if cfg!(windows) {
        format!(
            r"\\.\pipe\calcvba-service-test-{}-{name}",
            std::process::id()
        )
    } else {
        dir.join("service.sock").to_string_lossy().to_string()
    };
    let service = Service(
        Command::new(service_exe())
            .arg("--listen")
            .arg(&endpoint)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("start calcvba-service"),
    );
    (service, endpoint, dir)
}

/// One connection to a listening service. A thread reads its lines, so a
/// service that stops answering fails the test instead of hanging it.
struct Connection {
    lines: std::sync::mpsc::Receiver<String>,
    writer: Box<dyn Write + Send>,
    next: u64,
}

impl Connection {
    fn open(endpoint: &str) -> Self {
        let (reader, writer) = connect(endpoint);
        let (tx, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(reader).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Self {
            lines,
            writer,
            next: 0,
        }
    }

    fn call(&mut self, command: &str, args: Value) -> Value {
        self.next += 1;
        let request = json!({"id": self.next, "command": command, "args": args});
        writeln!(self.writer, "{request}").unwrap();
        let response = self.line();
        assert_eq!(response["id"], json!(self.next), "{response}");
        assert_eq!(response["ok"], json!(true), "{command}: {response}");
        response["data"].clone()
    }

    fn line(&mut self) -> Value {
        let line = self
            .lines
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("a line from the service within 30 s");
        serde_json::from_str(&line).expect("a JSON line")
    }
}

#[test]
fn listening_clients_share_the_workspace_and_each_gets_its_events() {
    let (mut service, endpoint, dir) = listening("shared");
    let mut watcher = Connection::open(&endpoint);
    let mut editor = Connection::open(&endpoint);
    watcher.call("initialize", json!({"events": ["diagnostics"]}));
    editor.call("initialize", json!({"position_encoding": "utf-8"}));
    // The editor's edits are the watcher's events.
    editor.call(
        "workspace.open_inline",
        json!({"project": {"name": "Shared", "modules": [
            {"name": "M", "kind": "standard", "text": "Sub Main()\r\n    x = \r\nEnd Sub\r\n"}]}}),
    );
    let event = watcher.line();
    assert_eq!(event["event"], json!("diagnostics"), "{event}");
    assert_eq!(event["data"]["project"], json!("Shared"));
    assert_eq!(event["data"]["diagnostics"].as_array().unwrap().len(), 1);
    let status = watcher.call("workspace.status", json!({}));
    assert_eq!(status["projects"][0]["name"], json!("Shared"), "{status}");
    // Each connection keeps its own settings.
    let text = "Sub Main()\r\n    s = \"é\": total = 1\r\nEnd Sub\r\n";
    editor.call("module.set_text", json!({"module": "M", "text": text}));
    let event = watcher.line();
    assert_eq!(event["data"]["diagnostics"], json!([]), "{event}");
    let after_e = json!({"line": 2, "column": 15});
    let utf8 = editor.call("symbol.at", json!({"module": "M", "position": after_e}));
    let utf16 = watcher.call(
        "symbol.at",
        json!({"module": "M", "position": {"line": 2, "column": 14}}),
    );
    assert_eq!(utf8["symbol"]["name"], json!("total"), "{utf8}");
    assert_eq!(utf16["symbol"]["name"], json!("total"), "{utf16}");
    // A shutdown ends the service and removes its socket.
    editor.call("shutdown", json!({}));
    assert!(service.0.wait().unwrap().success());
    assert!(!std::path::Path::new(&endpoint).exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_client_that_stops_reading_does_not_stall_the_others() {
    let (mut service, endpoint, dir) = listening("stalled");
    // A client that asks for diagnostics events and then reads nothing.
    let (stalled_reader, mut stalled_writer) = connect(&endpoint);
    let mut stalled_reader = BufReader::new(stalled_reader);
    writeln!(
        stalled_writer,
        "{}",
        json!({"id": 1, "command": "initialize", "args": {"events": ["diagnostics"]}})
    )
    .unwrap();
    let mut line = String::new();
    stalled_reader.read_line(&mut line).unwrap();
    assert!(line.contains("\"ok\":true"), "{line}");
    let mut editor = Connection::open(&endpoint);
    editor.call("initialize", json!({}));
    let text = |errors: usize| {
        let mut text = String::from("Sub Main()\r\n");
        for _ in 0..errors {
            text.push_str("    x = \r\n");
        }
        text + "End Sub\r\n"
    };
    editor.call(
        "workspace.open_inline",
        json!({"project": {"name": "P", "modules": [
            {"name": "M", "kind": "standard", "text": text(1)}]}}),
    );
    // Each edit moves the diagnostics: an event for the stalled client,
    // more than its connection holds. Every call is answered within the
    // line timeout: the service does not wait for the stalled client.
    let edits = 1500;
    for i in 0..edits {
        editor.call(
            "module.set_text",
            json!({"module": "M", "text": text(1 + i % 2)}),
        );
    }
    editor.call("ping", json!({}));
    // The service gave up on the stalled client and ended its connection:
    // reading now comes to an end (after what was already sent, on Unix)
    // well short of every event.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut received = Vec::new();
        let _ = std::io::Read::read_to_end(&mut stalled_reader, &mut received);
        let _ = tx.send(received);
    });
    let received = rx
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("the stalled connection ends");
    let events = received.split(|b| *b == b'\n').count();
    assert!(events < edits, "{events} events");
    editor.call("shutdown", json!({}));
    assert!(service.0.wait().unwrap().success());
    let _ = std::fs::remove_dir_all(&dir);
}
