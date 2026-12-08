//! A test client driving the calcvba-service process over stdio, through
//! open -> diagnostics -> symbol -> references -> rename -> compile -> run on the
//! sample project examples/native/classes. Run with `--nocapture` to see the
//! timings.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::Instant;

use serde_json::{Value, json};

struct Client {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    stdout: BufReader<std::process::ChildStdout>,
    next: u64,
    log: Vec<(String, f64, f64, f64)>,
}

impl Client {
    fn start() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_calcvba-service"))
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
