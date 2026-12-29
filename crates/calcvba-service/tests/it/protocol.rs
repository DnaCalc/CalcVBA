//! The protocol, driven in process through `Server::handle`.

use calcvba_service::Server;
use calcvba_service::protocol::COMMANDS;
use serde_json::{Value, json};

const MODULE1: &str = "Option Explicit\r
Public Function Twice(ByVal x As Long) As Long\r
    Twice = x * 2\r
End Function\r
\r
Sub Main()\r
    Dim s As String, total As Long\r
    s = \"héllo 𝄞\": total = Twice(2)\r
    Debug.Print s, total\r
End Sub\r
";

const COUNTER: &str = "Option Explicit\r
Private n As Long\r
Public Sub Bump(ByVal by As Long)\r
    n = n + by\r
End Sub\r
";

struct Session {
    server: Server,
    next: u64,
}

impl Session {
    fn new() -> Self {
        Self {
            server: Server::new(),
            next: 0,
        }
    }

    fn started() -> Self {
        let mut session = Self::new();
        session.ok(
            "initialize",
            json!({"protocol": "1.0", "client": {"name": "test"}}),
        );
        session.ok(
            "workspace.open_inline",
            json!({"project": {"name": "VBAProject", "modules": [
                {"name": "Module1", "kind": "standard", "text": MODULE1},
                {"name": "Counter", "kind": "class", "text": COUNTER},
            ]}}),
        );
        session
    }

    fn call(&mut self, command: &str, args: Value) -> Value {
        self.next += 1;
        let request = json!({"id": self.next, "command": command, "args": args});
        let reply = self.server.handle(&request.to_string());
        let response: Value = serde_json::from_str(&reply.line).unwrap();
        assert_eq!(response["id"], json!(self.next));
        assert_eq!(response["command"], json!(command));
        assert_eq!(response["protocol"], json!("1.10"));
        assert!(response["timings"]["execute_ms"].as_f64().is_some());
        assert!(response["timings"]["total_ms"].as_f64().is_some());
        response
    }

    fn ok(&mut self, command: &str, args: Value) -> Value {
        let response = self.call(command, args);
        assert_eq!(response["ok"], json!(true), "{response}");
        assert_eq!(response["errors"], json!([]));
        response["data"].clone()
    }

    fn error(&mut self, command: &str, args: Value) -> Value {
        let response = self.call(command, args);
        assert_eq!(response["ok"], json!(false), "{response}");
        assert_eq!(response["data"], Value::Null);
        response["errors"][0].clone()
    }
}

/// 1-based line and column of the `n`th `needle` in `text`, columns in UTF-16 units.
fn at(text: &str, needle: &str, n: usize) -> Value {
    let offset = text.match_indices(needle).nth(n).unwrap().0;
    let before = &text[..offset];
    let line = before.matches('\n').count() + 1;
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    let column = text[line_start..offset].encode_utf16().count() + 1;
    json!({"line": line, "column": column})
}

#[test]
fn malformed_lines_and_the_handshake() {
    let mut session = Session::new();
    let reply = session.server.handle("not json");
    let response: Value = serde_json::from_str(&reply.line).unwrap();
    assert_eq!(response["id"], Value::Null);
    assert_eq!(response["errors"][0]["code"], json!("invalid_request"));
    let reply = session.server.handle(r#"{"command": "ping"}"#);
    let response: Value = serde_json::from_str(&reply.line).unwrap();
    assert_eq!(response["errors"][0]["code"], json!("invalid_request"));

    assert_eq!(
        session.error("ping", json!({}))["code"],
        json!("not_initialized")
    );
    assert_eq!(
        session.error("initialize", json!({"protocol": "2.0"}))["code"],
        json!("protocol_mismatch")
    );
    // An earlier minor version is answered with this one.
    let data = session.ok("initialize", json!({"protocol": "1.3"}));
    assert_eq!(data["protocol"], json!("1.10"));
    assert_eq!(data["workspace"], json!("private"));
    assert_eq!(data["server"]["name"], json!("calcvba-service"));
    assert_eq!(data["position_encoding"], json!("utf-16"));
    assert_eq!(data["commands"], json!(COMMANDS));
    assert_eq!(session.ok("ping", json!({})), json!({"pong": true}));
    assert_eq!(
        session.error("frobnicate", json!({}))["code"],
        json!("unknown_command")
    );
    let response = session.call("shutdown", json!({}));
    assert_eq!(response["ok"], json!(true));
}

#[test]
fn every_catalogue_command_is_served() {
    let mut session = Session::started();
    for command in COMMANDS {
        let response = session.call(command, json!({}));
        let code = response["errors"][0]["code"].as_str().unwrap_or("");
        assert_ne!(code, "unknown_command", "{command}");
    }
}

#[test]
fn workspace_status_and_module_edits() {
    let mut session = Session::started();
    let status = session.ok("workspace.status", json!({}));
    let modules = &status["projects"][0]["modules"];
    assert_eq!(modules[0]["name"], json!("Module1"));
    assert_eq!(modules[1]["kind"], json!("class"));
    assert_eq!(modules[0]["line_count"], json!(11));

    // Incremental changes, each against the text the one before left.
    let info = session.ok(
        "module.change",
        json!({"module": "Module1", "version": 5, "changes": [
            {"range": {"start": {"line": 1, "column": 1}, "end": {"line": 1, "column": 16}}, "text": "'"},
            {"range": {"start": {"line": 1, "column": 2}, "end": {"line": 1, "column": 2}}, "text": " note"},
        ]}),
    );
    assert_eq!(info["version"], json!(5));
    let text = session.ok("module.text", json!({"module": "Module1"}));
    assert!(
        text["text"]
            .as_str()
            .unwrap()
            .starts_with("' note\r\nPublic Function")
    );

    session.ok(
        "module.add",
        json!({"project": "VBAProject", "name": "Module2", "text": "Sub B()\r\nEnd Sub\r\n"}),
    );
    assert_eq!(
        session.error("module.add", json!({"name": "module2", "text": ""}))["code"],
        json!("duplicate_module")
    );
    session.ok("module.remove", json!({"module": "Module2"}));
    assert_eq!(
        session.error("module.text", json!({"module": "Module2"}))["code"],
        json!("module_not_found")
    );
}

#[test]
fn positions_count_utf16_units_by_default_and_bytes_on_request() {
    let mut session = Session::started();
    // `total` after a string holding a non-ASCII letter and a surrogate pair.
    let position = at(MODULE1, "total = Twice", 0);
    let data = session.ok(
        "symbol.at",
        json!({"module": "Module1", "position": position}),
    );
    assert_eq!(
        data["symbol"]["symbol_id"],
        json!("variable:vbaproject.module1.main.total")
    );
    assert_eq!(data["range"]["start"]["line"], position["line"]);
    assert_eq!(data["range"]["start"]["column"], position["column"]);
    let utf16_offset = MODULE1[..MODULE1.find("total = Twice").unwrap()]
        .encode_utf16()
        .count();
    assert_eq!(data["range"]["start"]["offset"], json!(utf16_offset));
    let by_offset = session.ok(
        "symbol.at",
        json!({"module": "Module1", "position": {"offset": utf16_offset}}),
    );
    assert_eq!(by_offset["symbol"], data["symbol"]);
    assert_eq!(
        session.error(
            "symbol.at",
            json!({"module": "Module1", "position": {"line": 99, "column": 1}})
        )["code"],
        json!("position_out_of_range")
    );

    // 1.9: a rejected declaration is named, and hides no other.
    assert_eq!(
        session.ok("symbol.declared", json!({"module": "Counter"}))["declaration_errors"],
        json!([])
    );
    let mut rejected = Session::new();
    rejected.ok("initialize", json!({}));
    rejected.ok(
        "workspace.open_inline",
        json!({"project": {"name": "P", "modules": [{"name": "Module1",
            "text": "Private WithEvents c As Collection\r\nPublic Sub Main()\r\nEnd Sub\r\n"}]}}),
    );
    let declared = rejected.ok("symbol.declared", json!({"module": "Module1"}));
    assert_eq!(declared["symbols"].as_array().unwrap().len(), 1);
    assert_eq!(
        declared["symbols"][0]["symbol_id"],
        json!("sub:p.module1.main")
    );
    let errors = declared["declaration_errors"].as_array().unwrap();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(
        errors[0]["code"],
        json!("SYM-E-WITHEVENTS-ONLY-VALID-IN-OBJECT-MODULE")
    );
    assert_eq!(errors[0]["range"]["start"]["line"], json!(1));

    let mut bytes = Session::new();
    bytes.ok("initialize", json!({"position_encoding": "utf-8"}));
    bytes.ok(
        "workspace.open_inline",
        json!({"project": {"name": "P", "modules": [{"name": "Module1", "text": MODULE1}]}}),
    );
    let byte_offset = MODULE1.find("total = Twice").unwrap();
    let data = bytes.ok(
        "symbol.at",
        json!({"module": "Module1", "position": {"offset": byte_offset}}),
    );
    assert_eq!(data["symbol"]["name"], json!("total"));
    assert_eq!(data["range"]["start"]["offset"], json!(byte_offset));

    // A column past a later line's end is out of range in either encoding,
    // up to the largest 32-bit column (cvr1 finding 15: the byte column was
    // added to the line start before the check, overflowing or wrapping
    // into another line).
    for column in [80, u64::from(u32::MAX) - 2, u64::from(u32::MAX)] {
        let position = json!({"line": 2, "column": column});
        for session in [&mut bytes, &mut session] {
            assert_eq!(
                session.error(
                    "symbol.at",
                    json!({"module": "Module1", "position": position})
                )["code"],
                json!("position_out_of_range"),
                "{position}"
            );
        }
    }
}

#[test]
fn symbols_references_and_hover() {
    let mut session = Session::started();
    let data = session.ok(
        "symbol.at",
        json!({"module": "Module1", "position": at(MODULE1, "Twice(2)", 0)}),
    );
    let symbol = &data["symbol"];
    assert_eq!(
        symbol["symbol_id"],
        json!("function:vbaproject.module1.twice")
    );
    assert_eq!(symbol["kind"], json!("function"));
    assert_eq!(symbol["type"], json!("Long"));
    assert_eq!(
        symbol["signature"],
        json!("Public Function Twice(ByVal x As Long) As Long")
    );
    assert_eq!(symbol["declaration"]["module"], json!("Module1"));

    let refs = session.ok(
        "symbol.references",
        json!({"symbol_id": "function:VBAProject.Module1.Twice"}),
    );
    let references = refs["references"].as_array().unwrap();
    assert_eq!(references.len(), 3);
    assert_eq!(
        references
            .iter()
            .filter(|r| r["is_declaration"] == json!(true))
            .count(),
        1
    );
    let without = session.ok(
        "symbol.references",
        json!({"symbol_id": "function:VBAProject.Module1.Twice", "include_declaration": false}),
    );
    assert_eq!(without["references"].as_array().unwrap().len(), 2);

    let found = session.ok("symbol.find", json!({"name": "bump"}));
    assert_eq!(
        found["symbols"][0]["symbol_id"],
        json!("sub:vbaproject.counter.bump")
    );
    let declared = session.ok("symbol.declared", json!({"module": "Counter"}));
    let ids: Vec<&str> = declared["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["symbol_id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        [
            "field:vbaproject.counter.n",
            "sub:vbaproject.counter.bump",
            "parameter:vbaproject.counter.bump.by"
        ]
    );
    let definition = session.ok(
        "symbol.definition",
        json!({"module": "Module1", "position": at(MODULE1, "Twice(2)", 0)}),
    );
    assert_eq!(
        definition["symbol"]["declaration"]["range"]["start"]["line"],
        json!(2)
    );
    assert_eq!(
        session.error(
            "symbol.references",
            json!({"symbol_id": "sub:VBAProject.Module1.Nope"})
        )["code"],
        json!("symbol_not_found")
    );

    let hover = session.ok(
        "hover",
        json!({"module": "Module1", "position": at(MODULE1, "total\r\nEnd Sub", 0)}),
    );
    assert_eq!(hover["kind"], json!("variable"));
    assert_eq!(hover["text"], json!("Dim total As Long"));
}

#[test]
fn completion_outline_classification_and_tree() {
    let mut session = Session::started();
    let items = session.ok(
        "completion",
        json!({"module": "Module1", "position": at(MODULE1, "Debug.Print", 0)}),
    );
    let labels: Vec<&str> = items["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["label"].as_str().unwrap())
        .collect();
    assert!(labels.contains(&"total") && labels.contains(&"Twice") && labels.contains(&"MsgBox"));

    let outline = session.ok("outline", json!({"module": "Module1"}));
    let names: Vec<&str> = outline["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Twice", "Main"]);
    assert_eq!(outline["items"][0]["kind"], json!("function"));

    let classes = session.ok(
        "syntax.classify",
        json!({"module": "Module1", "range": {
        "start": {"line": 3, "column": 1}, "end": {"line": 4, "column": 1}}}),
    );
    let spans: Vec<&str> = classes["spans"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["class"].as_str().unwrap())
        .collect();
    assert_eq!(
        spans,
        ["function", "operator", "parameter", "operator", "number"]
    );

    // With trivia the tree is lossless: its tokens spell the module text.
    let tree = session.ok("syntax.tree", json!({"module": "Module1", "trivia": true}));
    fn spell(node: &Value, out: &mut String) {
        if let Some(text) = node.get("text").and_then(Value::as_str) {
            out.push_str(text);
        }
        for child in node["children"].as_array().into_iter().flatten() {
            spell(child, out);
        }
    }
    let mut spelled = String::new();
    spell(&tree["root"], &mut spelled);
    assert_eq!(spelled, MODULE1);
    assert_eq!(tree["root"]["kind"], json!("SourceFile"));
}

#[test]
fn diagnostics_compile_and_snapshots() {
    let mut session = Session::started();
    assert_eq!(
        session.ok("diagnostics", json!({})),
        json!({"diagnostics": []})
    );
    let compiled = session.ok("compile", json!({"project": "VBAProject"}));
    assert_eq!(compiled["ok"], json!(true));

    let before = session.call("ping", json!({}))["snapshot"]
        .as_u64()
        .unwrap();
    let broken = MODULE1.replace("total = Twice(2)", "total = Thrice(2)");
    let response = session.call(
        "module.set_text",
        json!({"module": "Module1", "text": broken}),
    );
    let after = response["snapshot"].as_u64().unwrap();
    assert!(after > before);
    let compiled = session.ok("compile", json!({}));
    assert_eq!(compiled["ok"], json!(false));
    let diagnostic = &compiled["diagnostics"][0];
    assert_eq!(diagnostic["severity"], json!("error"));
    assert_eq!(diagnostic["module"], json!("Module1"));
    assert_eq!(diagnostic["range"]["start"]["line"], json!(8));

    // An edit made against an old snapshot is refused.
    let error = session.error(
        "module.set_text",
        json!({"module": "Module1", "text": MODULE1, "if_snapshot": before}),
    );
    assert_eq!(error["code"], json!("stale_snapshot"));
    assert_eq!(error["details"]["current"], json!(after));
    session.ok(
        "module.set_text",
        json!({"module": "Module1", "text": MODULE1, "if_snapshot": after}),
    );
}

#[test]
fn rename_returns_checked_edits_and_applies_on_request() {
    let mut session = Session::started();
    let before = session.call("ping", json!({}))["snapshot"].clone();
    for (name, apply) in [("Double", false), ("dOuBlE", true), ("LongPtr", true)] {
        let error = session.error(
            "edit.rename",
            json!({"symbol_id": "function:VBAProject.Module1.Twice", "new_name": name, "apply": apply}),
        );
        assert_eq!(error["code"], "rename_refused");
        assert_eq!(error["details"]["reason"], "invalid_name");
    }
    assert_eq!(session.call("ping", json!({}))["snapshot"], before);
    let data = session.ok(
        "edit.rename",
        json!({"symbol_id": "function:VBAProject.Module1.Twice", "new_name": "Doubled"}),
    );
    let edits = data["changes"][0]["edits"].as_array().unwrap();
    assert_eq!(data["changes"][0]["module"], json!("Module1"));
    assert_eq!(edits.len(), 3);
    assert!(data.get("snapshot_after").is_none());
    let text = session.ok("module.text", json!({"module": "Module1"}));
    assert_eq!(text["text"], json!(MODULE1));

    let error = session.error(
        "edit.rename",
        json!({"symbol_id": "function:VBAProject.Module1.Twice", "new_name": "1x"}),
    );
    assert_eq!(error["code"], json!("rename_refused"));
    assert_eq!(error["details"]["reason"], json!("invalid_name"));
    let error = session.error(
        "edit.rename",
        json!({"module": "Module1", "position": at(MODULE1, "total = Twice", 0), "new_name": "s"}),
    );
    assert_eq!(error["details"]["reason"], json!("conflict"));
    let error = session.error(
        "edit.rename",
        json!({"module": "Module1", "position": at(MODULE1, "Print", 0), "new_name": "x"}),
    );
    assert_eq!(error["details"]["reason"], json!("not_renamable"));

    let applied = session.call(
        "edit.rename",
        json!({"module": "Module1", "position": at(MODULE1, "Twice(2)", 0), "new_name": "Doubled", "apply": true}),
    );
    assert_eq!(applied["ok"], json!(true));
    let read = applied["snapshot"].as_u64().unwrap();
    let after = applied["data"]["snapshot_after"].as_u64().unwrap();
    assert!(after > read);
    let text = session.ok("module.text", json!({"module": "Module1"}));
    assert_eq!(text["text"], json!(MODULE1.replace("Twice", "Doubled")));
    assert_eq!(session.ok("compile", json!({}))["ok"], json!(true));
}

/// Pretty listing as the VBE does it (dc-jz14k.5): `edit.pretty_list`
/// lists lines when asked (an editor, when the caret leaves a line), and
/// `pretty_list: true` lists the text a module command gives, as
/// `AddFromString`, `InsertLines` and `ReplaceLine` do.
#[test]
fn pretty_listing_of_lines_and_of_given_text() {
    let mut session = Session::started();
    let end_sub = at(MODULE1, "End Sub", 0);
    session.ok(
        "module.change",
        json!({"module": "Module1", "changes": [{"range": {"start": end_sub, "end": end_sub}, "text": "    total=twice(1)+1\r\n"}]}),
    );
    let typed = MODULE1.replacen("End Sub\r\n", "    total=twice(1)+1\r\nEnd Sub\r\n", 1);
    assert_eq!(
        session.ok("module.text", json!({"module": "Module1"}))["text"],
        json!(typed)
    );
    let line = json!({"start": end_sub, "end": end_sub});
    let data = session.ok(
        "edit.pretty_list",
        json!({"module": "Module1", "range": line}),
    );
    assert_eq!(data["changes"][0]["module"], json!("Module1"));
    assert_eq!(data["changes"][0]["edits"].as_array().unwrap().len(), 4);
    assert!(data.get("snapshot_after").is_none());
    let applied = session.ok(
        "edit.pretty_list",
        json!({"module": "Module1", "range": line, "apply": true}),
    );
    assert!(applied["snapshot_after"].as_u64().is_some());
    let listed = typed.replace("total=twice(1)+1", "total = Twice(1) + 1");
    assert_eq!(
        session.ok("module.text", json!({"module": "Module1"}))["text"],
        json!(listed)
    );

    // A new module given its text: listed, and its declaration of TOTAL
    // re-cases `total` across the project.
    let info = session.ok(
        "module.add",
        json!({"project": "VBAProject", "name": "Probe2", "kind": "standard", "pretty_list": true,
               "text": "Sub other()\r\ndim TOTAL as long\r\ntwice 3\r\nend sub"}),
    );
    assert_eq!(info["name"], json!("Probe2"));
    let changed: Vec<&Value> = info["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| &c["module"])
        .collect();
    assert_eq!(changed, vec![&json!("Module1"), &json!("Probe2")]);
    assert_eq!(
        session.ok("module.text", json!({"module": "Probe2"}))["text"],
        json!("Sub other()\r\nDim TOTAL As Long\r\nTwice 3\r\nEnd Sub")
    );
    assert_eq!(
        session.ok("module.text", json!({"module": "Module1"}))["text"],
        json!(listed.replace("total", "TOTAL"))
    );

    // ReplaceLine through module.change: only the changed line is listed.
    let line2 = at("Sub other()\r\nDim TOTAL As Long", "Dim", 0);
    let line2_end = json!({"line": 2, "column": 18});
    let info = session.ok(
        "module.change",
        json!({"module": "Probe2", "pretty_list": true,
               "changes": [{"range": {"start": line2, "end": line2_end}, "text": "dim Total as long"}]}),
    );
    assert_eq!(info["changes"].as_array().unwrap().len(), 2);
    assert_eq!(
        session.ok("module.text", json!({"module": "Probe2"}))["text"],
        json!("Sub other()\r\nDim Total As Long\r\nTwice 3\r\nEnd Sub")
    );
    assert_eq!(
        session.ok("module.text", json!({"module": "Module1"}))["text"],
        json!(listed.replace("total", "Total"))
    );

    // Without pretty_list a module command keeps the text as given.
    let info = session.ok(
        "module.set_text",
        json!({"module": "Probe2", "text": "sub other()\r\nend sub"}),
    );
    assert!(info.get("changes").is_none());
    assert_eq!(
        session.ok("module.text", json!({"module": "Probe2"}))["text"],
        json!("sub other()\r\nend sub")
    );
}

/// Changes with lines between them list their own lines, as the VBE lists
/// each `ReplaceLine` and `InsertLines` it is given; the lines between stay
/// as written.
#[test]
fn given_changes_list_only_their_own_lines() {
    let mut session = Session::started();
    session.ok(
        "module.add",
        json!({"project": "VBAProject", "name": "Probe3", "kind": "standard",
               "text": "Sub p()\r\nx=1\r\ny=2\r\nz=3\r\nEnd Sub"}),
    );
    let pos = |line: u32, column: u32| json!({"line": line, "column": column});
    session.ok(
        "module.change",
        json!({"module": "Probe3", "pretty_list": true, "changes": [
            {"range": {"start": pos(2, 1), "end": pos(2, 4)}, "text": "x=10"},
            {"range": {"start": pos(4, 1), "end": pos(4, 4)}, "text": "z=30"},
            {"range": {"start": pos(3, 1), "end": pos(3, 1)}, "text": "w=5\r\n"}]}),
    );
    assert_eq!(
        session.ok("module.text", json!({"module": "Probe3"}))["text"],
        json!("Sub p()\r\nx = 10\r\nw = 5\r\ny=2\r\nz = 30\r\nEnd Sub")
    );

    // A whole text: the lines that differ from the module's are listed.
    session.ok(
        "module.set_text",
        json!({"module": "Probe3", "pretty_list": true,
               "text": "Sub p()\r\nx = 10\r\nw=6\r\ny=2\r\nz = 30\r\nq=1\r\nEnd Sub"}),
    );
    assert_eq!(
        session.ok("module.text", json!({"module": "Probe3"}))["text"],
        json!("Sub p()\r\nx = 10\r\nw = 6\r\ny=2\r\nz = 30\r\nq = 1\r\nEnd Sub")
    );
}

// cvr1 finding 13: the editor's list has every compile error; `compile`
// stops at the first, as Debug > Compile does.
#[test]
fn diagnostics_list_every_compile_error_and_compile_the_first() {
    let mut session = Session::started();
    let broken = MODULE1
        .replace("total = Twice(2)", "total = Thrice(2)")
        .replace("Debug.Print s, total", "Debug.Print s, totl");
    session.ok(
        "module.set_text",
        json!({"module": "Module1", "text": broken}),
    );
    let listed = session.ok("diagnostics", json!({}));
    let messages: Vec<_> = listed["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| (d["range"]["start"]["line"].clone(), d["message"].clone()))
        .collect();
    assert_eq!(messages.len(), 2, "{listed:#}");
    assert_eq!(messages[0].0, json!(8));
    assert_eq!(messages[1].0, json!(9));
    assert_eq!(messages[1].1, json!("Variable not defined: totl"));
    let compiled = session.ok("compile", json!({}));
    assert_eq!(compiled["ok"], json!(false));
    assert_eq!(compiled["diagnostics"].as_array().unwrap().len(), 1);
    assert_eq!(compiled["diagnostics"][0], listed["diagnostics"][0]);
}

// cvr1 finding 18: a conditional-compilation error is placed at its
// directive, in `diagnostics`, `compile` and the events, for every module
// whose directives fail.
#[test]
fn directive_errors_are_placed_at_their_directive() {
    let open_if = "Option Explicit\r\n#If Win64 Then\r\nSub A()\r\nEnd Sub\r\n";
    let stray_else = "Sub B()\r\nEnd Sub\r\n  #Else\r\n#End If\r\n";
    let mut session = Session::new();
    session.ok("initialize", json!({"events": ["diagnostics"]}));
    session.ok(
        "workspace.open_inline",
        json!({"project": {"name": "P", "modules": [
            {"name": "A", "text": open_if},
            {"name": "B", "text": stray_else},
        ]}}),
    );
    let placed = |diagnostics: &Value, module: &str| -> Value {
        let found = diagnostics
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["module"] == json!(module))
            .unwrap_or_else(|| panic!("no diagnostic in {module}: {diagnostics}"));
        assert_eq!(found["severity"], json!("error"), "{found}");
        found["range"].clone()
    };
    let at_open_if = json!({
        "start": {"line": 2, "column": 1, "offset": 17},
        "end": {"line": 2, "column": 15, "offset": 31},
    });
    let at_else = json!({
        "start": {"line": 3, "column": 3, "offset": 20},
        "end": {"line": 3, "column": 8, "offset": 25},
    });
    let listed = session.ok("diagnostics", json!({}))["diagnostics"].clone();
    assert_eq!(placed(&listed, "A"), at_open_if);
    assert_eq!(placed(&listed, "B"), at_else);
    let module_b = session.ok("diagnostics", json!({"module": "B"}))["diagnostics"].clone();
    assert_eq!(placed(&module_b, "B"), at_else);
    // The editor's list has each failing directive of a module.
    let lines: Vec<_> = module_b
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["range"]["start"]["line"].clone())
        .collect();
    assert_eq!(lines, [json!(3), json!(4)], "{module_b}");
    let compiled = session.ok("compile", json!({}));
    assert_eq!(compiled["ok"], json!(false));
    assert_eq!(compiled["diagnostics"][0]["module"], json!("A"));
    assert_eq!(compiled["diagnostics"][0]["range"], at_open_if);
    let events = take_events(&mut session);
    assert_eq!(events.len(), 1, "{events:?}");
    let evented = &events[0]["data"]["diagnostics"];
    assert_eq!(placed(evented, "A"), at_open_if);
    assert_eq!(placed(evented, "B"), at_else);
}

// cvr1 finding 15: the tree keeps directives and inactive code; the
// compiler's view is asked for by name.
#[test]
fn syntax_tree_is_the_document_and_the_compiler_view_on_request() {
    const CONDITIONAL: &str = "#Const FAST = 1\r
#If FAST Then\r
Public Function Speed() As Long\r
    Speed = 2\r
End Function\r
#Else\r
Public Function Speed() As Long\r
    Speed = 1\r
End Function\r
#End If\r
";
    let mut session = Session::started();
    session.ok(
        "module.add",
        json!({"project": "VBAProject", "name": "Speeds", "kind": "standard", "text": CONDITIONAL}),
    );
    fn walk(node: &Value, text: &mut String, kinds: &mut Vec<(String, String)>) {
        if let Some(t) = node.get("text").and_then(Value::as_str) {
            text.push_str(t);
            kinds.push((node["kind"].as_str().unwrap().to_string(), t.to_string()));
        }
        for child in node["children"].as_array().into_iter().flatten() {
            walk(child, text, kinds);
        }
    }
    let tree = session.ok("syntax.tree", json!({"module": "Speeds", "trivia": true}));
    let (mut text, mut kinds) = (String::new(), Vec::new());
    walk(&tree["root"], &mut text, &mut kinds);
    assert_eq!(text, CONDITIONAL);
    let of = |kind: &str| -> Vec<String> {
        kinds
            .iter()
            .filter(|(k, _)| k == kind)
            .map(|(_, t)| t.clone())
            .collect()
    };
    assert_eq!(
        of("Directive"),
        ["#Const FAST = 1", "#If FAST Then", "#Else", "#End If"]
    );
    assert_eq!(
        of("InactiveText"),
        [
            "Public Function Speed() As Long",
            "Speed = 1",
            "End Function"
        ]
    );
    // Without trivia the directives and inactive lines are still there.
    let bare = session.ok("syntax.tree", json!({"module": "Speeds"}));
    let (mut text, mut kinds) = (String::new(), Vec::new());
    walk(&bare["root"], &mut text, &mut kinds);
    assert!(kinds.iter().any(|(k, _)| k == "Directive"));
    assert!(kinds.iter().any(|(k, _)| k == "InactiveText"));

    // The compiler's view: the text the parser saw, excluded lines blanked.
    let compiler = session.ok(
        "syntax.tree",
        json!({"module": "Speeds", "trivia": true, "view": "compiler"}),
    );
    let (mut seen, mut kinds) = (String::new(), Vec::new());
    walk(&compiler["root"], &mut seen, &mut kinds);
    assert_eq!(seen.len(), CONDITIONAL.len());
    assert!(!seen.contains("#If"));
    assert!(!kinds.iter().any(|(k, _)| k == "Directive"));
    let excluded = compiler["excluded"].as_array().unwrap();
    assert_eq!(excluded.len(), 7);
    assert_eq!(excluded[0]["kind"], json!("directive"));
    assert_eq!(excluded[4]["kind"], json!("inactive"));
    assert_eq!(excluded[0]["range"]["start"]["line"], json!(1));

    let error = session.error("syntax.tree", json!({"module": "Speeds", "view": "raw"}));
    assert_eq!(error["code"], json!("invalid_args"));
}

#[test]
fn signature_help_names_the_callee_and_the_current_parameter() {
    let mut session = Session::started();
    // Just after `Twice(` in `total = Twice(2)`.
    let position = at(MODULE1, "2)", 0);
    let help = session.ok(
        "signature.help",
        json!({"module": "Module1", "position": position}),
    );
    assert_eq!(
        help["label"],
        json!("Public Function Twice(ByVal x As Long) As Long")
    );
    assert_eq!(
        help["parameters"],
        json!([{"name": "x", "label": "ByVal x As Long", "optional": false, "param_array": false}])
    );
    assert_eq!(help["active_parameter"], json!(0));
    let error = session.error(
        "signature.help",
        json!({"module": "Module1", "position": at(MODULE1, "Option", 0)}),
    );
    assert_eq!(error["code"], json!("symbol_not_found"));
}

#[test]
fn an_office_file_opens_and_a_project_closes() {
    let mut session = Session::new();
    session.ok(
        "initialize",
        json!({"protocol": "1.0", "client": {"name": "test"}}),
    );
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../calcvba-office/tests/fixtures/collection/workbook.xlsm"
    );
    let opened = session.ok("workspace.open", json!({"path": path}));
    let projects = opened["projects"].as_array().unwrap();
    assert_eq!(projects.len(), 1);
    let name = projects[0]["name"].as_str().unwrap().to_string();
    let status = session.ok("workspace.status", json!({}));
    assert_eq!(status["projects"].as_array().unwrap().len(), 1);
    // The second open of the same file is the project already open.
    let again = session.ok("workspace.open", json!({"path": path}));
    assert_eq!(again["projects"], opened["projects"]);
    let status = session.ok("workspace.status", json!({}));
    assert_eq!(status["projects"].as_array().unwrap().len(), 1);

    assert_eq!(
        session.ok("workspace.close", json!({"project": name})),
        json!({"closed": true})
    );
    let status = session.ok("workspace.status", json!({}));
    assert_eq!(status["projects"], json!([]));
    let error = session.error("workspace.close", json!({"project": name}));
    assert_eq!(error["code"], json!("project_not_found"));
}

#[test]
fn type_info_and_type_members() {
    let mut session = Session::started();
    let info = session.ok(
        "type.info",
        json!({"module": "Module1", "position": at(MODULE1, "total\r\nEnd Sub", 0)}),
    );
    assert_eq!(info["type"], json!("Long"));
    let members = session.ok("type.members", json!({"type": "Counter"}));
    assert_eq!(members["type"], json!("Counter"));
    assert_eq!(
        members["members"],
        json!([{"label": "Bump", "kind": "sub", "symbol_id": "sub:vbaproject.counter.bump"}])
    );
    // The type of the expression at a position.
    let members = session.ok(
        "type.members",
        json!({"module": "Module1", "position": at(MODULE1, "s, total", 0)}),
    );
    assert_eq!(members["type"], json!("String"));
    assert_eq!(members["members"], json!([]));
    let error = session.error("type.members", json!({"type": "Nope"}));
    assert_eq!(error["code"], json!("symbol_not_found"));
    let error = session.error(
        "type.info",
        json!({"module": "Module1", "position": at(MODULE1, "Option", 0)}),
    );
    assert_eq!(error["code"], json!("symbol_not_found"));
}

#[test]
fn run_returns_debug_print_output_and_the_result() {
    let mut session = Session::started();
    let ran = session.ok("run", json!({"module": "Module1", "procedure": "Main"}));
    let output = ran["output"].as_array().unwrap();
    assert_eq!(output.len(), 1, "{ran}");
    let line = output[0].as_str().unwrap();
    // `Debug.Print s, total`: the `,` moves to the next 14-column print zone, and the
    // number prints with its sign space and a trailing space.
    assert_eq!(line, "héllo 𝄞        4 ", "{ran}");
    assert_eq!(ran["result"], Value::Null);
    assert_eq!(ran["error"], Value::Null);
    let ran = session.ok(
        "run",
        json!({"module": "Module1", "procedure": "Twice", "arguments": [21]}),
    );
    assert_eq!(ran["output"], json!([]));
    assert_eq!(ran["result"], json!({"vartype": "Long", "text": "42"}));
    // Module state lasts from run to run until an edit, as in the VBE.
    session.ok(
        "module.add",
        json!({"project": "VBAProject", "name": "Tally", "kind": "standard", "text":
            "Private n As Long\r\nPublic Function Count() As Long\r\n    n = n + 1\r\n    Count = n\r\nEnd Function\r\n\
             Public Sub Fails()\r\n    Debug.Print \"before\"\r\n    Debug.Print 1 / 0\r\nEnd Sub\r\n"}),
    );
    for expected in ["1", "2"] {
        let ran = session.ok("run", json!({"module": "Tally", "procedure": "Count"}));
        assert_eq!(ran["result"]["text"], json!(expected));
    }
    let ran = session.ok("run", json!({"module": "Tally", "procedure": "Fails"}));
    assert_eq!(ran["output"], json!(["before"]));
    assert_eq!(ran["error"]["number"], json!(11));
    session.ok(
        "module.change",
        json!({"module": "Tally", "changes": [{"range": {"start": {"line": 1, "column": 1},
            "end": {"line": 1, "column": 1}}, "text": "'\r\n"}]}),
    );
    let ran = session.ok("run", json!({"module": "Tally", "procedure": "Count"}));
    assert_eq!(ran["result"]["text"], json!("1"));
    // The JIT runs the same procedure.
    let ran = session.ok(
        "run",
        json!({"module": "Module1", "procedure": "Twice", "arguments": [5], "backend": "jit"}),
    );
    assert_eq!(ran["result"], json!({"vartype": "Long", "text": "10"}));
    let error = session.error("run", json!({"module": "Module1", "procedure": "Nope"}));
    assert_eq!(error["code"], json!("symbol_not_found"));
    let error = session.error(
        "run",
        json!({"module": "Module1", "procedure": "Twice", "backend": "fast"}),
    );
    assert_eq!(error["code"], json!("invalid_args"));
    session.ok(
        "module.set_text",
        json!({"module": "Tally", "text": "Sub Broken()\r\n    x = \r\nEnd Sub\r\n"}),
    );
    let error = session.error("run", json!({"module": "Module1", "procedure": "Main"}));
    assert_eq!(error["code"], json!("compile_failed"));
}

#[test]
fn diagnostics_events_follow_the_responses_that_change_them() {
    let mut session = Session::new();
    let data = session.ok(
        "initialize",
        json!({"protocol": "1.0", "events": ["diagnostics"]}),
    );
    assert_eq!(data["events"], json!(["diagnostics"]));
    assert!(session.server.events().is_empty());
    session.ok(
        "workspace.open_inline",
        json!({"project": {"name": "VBAProject", "modules": [
            {"name": "Module1", "kind": "standard", "text": MODULE1},
        ]}}),
    );
    let events = take_events(&mut session);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["event"], json!("diagnostics"));
    assert_eq!(events[0]["protocol"], json!("1.10"));
    assert_eq!(events[0]["data"]["project"], json!("VBAProject"));
    assert_eq!(events[0]["data"]["diagnostics"], json!([]));
    let snapshot = events[0]["snapshot"].as_u64().unwrap();
    // An edit that breaks the code: its diagnostics follow the response.
    session.ok(
        "module.set_text",
        json!({"module": "Module1", "text": "Sub Main()\r\n    x = \r\nEnd Sub\r\n"}),
    );
    let events = take_events(&mut session);
    assert_eq!(events.len(), 1, "{events:?}");
    assert!(events[0]["snapshot"].as_u64().unwrap() > snapshot);
    assert_eq!(
        events[0]["data"]["diagnostics"][0]["module"],
        json!("Module1")
    );
    // A query, and an edit that leaves the diagnostics as they were: none.
    session.ok("diagnostics", json!({"project": "VBAProject"}));
    assert!(session.server.events().is_empty());
    session.ok(
        "module.set_text",
        json!({"module": "Module1", "text": "Sub Main()\r\n    x = \r\nEnd Sub\r\n'\r\n"}),
    );
    assert!(session.server.events().is_empty());
    // A closed project's diagnostics are cleared.
    session.ok("workspace.close", json!({"project": "VBAProject"}));
    let events = take_events(&mut session);
    assert_eq!(events[0]["data"]["project"], json!("VBAProject"));
    assert_eq!(events[0]["data"]["diagnostics"], json!([]));
    // Without the subscription there are none.
    let mut quiet = Session::started();
    quiet.ok(
        "module.set_text",
        json!({"module": "Module1", "text": "Sub Main()\r\n    x = \r\nEnd Sub\r\n"}),
    );
    assert!(quiet.server.events().is_empty());
    let error = session.error("initialize", json!({"events": ["everything"]}));
    assert_eq!(error["code"], json!("invalid_args"));
}

fn take_events(session: &mut Session) -> Vec<Value> {
    session
        .server
        .events()
        .iter()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

// cvr1 finding 24: the IDE's rename is vbacli's: a member's `Attribute
// Name.VB_...` line is one of its sites, a type-declaration character
// stays, a keyword is not a valid name, and two names that would become
// one are a conflict.
#[test]
fn rename_renames_attribute_lines_and_keeps_type_characters() {
    let shapes = "Option Explicit\r
Public Function Area(ByVal w As Double) As Double\r
Attribute Area.VB_Description = \"The area\"\r
    Area = w * w\r
End Function\r
Sub Main()\r
    Dim s$\r
    s$ = \"x\"\r
    Debug.Print s, Area(2)\r
End Sub\r
Sub Other()\r
    Dim a As Long, b As Long\r
    a = 1\r
    b = 2\r
End Sub\r
";
    let mut session = Session::new();
    session.ok("initialize", json!({}));
    session.ok(
        "workspace.open_inline",
        json!({"project": {"name": "P", "modules": [{"name": "Shapes", "text": shapes}]}}),
    );
    session.ok(
        "edit.rename",
        json!({"module": "Shapes", "position": at(shapes, "Area(ByVal", 0), "new_name": "Surface", "apply": true}),
    );
    session.ok(
        "edit.rename",
        json!({"module": "Shapes", "position": at(shapes, "s$\r", 0), "new_name": "t", "apply": true}),
    );
    let text = session.ok("module.text", json!({"module": "Shapes"}));
    let renamed = shapes
        .replace("Area", "Surface")
        .replace("Dim s$", "Dim t$")
        .replace("s$ = ", "t$ = ")
        .replace("Print s,", "Print t,");
    assert_eq!(text["text"], json!(renamed));
    let keyword = session.error(
        "edit.rename",
        json!({"module": "Shapes", "position": at(&renamed, "w As", 0), "new_name": "Next"}),
    );
    assert_eq!(
        keyword["details"]["reason"],
        json!("invalid_name"),
        "{keyword}"
    );
    let merged = session.error(
        "edit.rename",
        json!({"module": "Shapes", "position": at(&renamed, "a = 1", 0), "new_name": "b"}),
    );
    assert_eq!(merged["details"]["reason"], json!("conflict"), "{merged}");
    assert!(
        merged["message"]
            .as_str()
            .unwrap()
            .contains("already declared"),
        "{merged}"
    );
}

/// The VBE's Add Watch refuses text that is not an expression with "Invalid watch expression"
/// (dk3 Q1). A name the project does not define is a watch: it shows `<Out of context>`.
#[test]
fn watch_check_refuses_text_that_is_not_an_expression() {
    let mut session = Session::started();
    for expression in [
        "x",
        "x + 1",
        "a = b",
        "Len(s) * 2",
        "obj.Items(1).Name",
        "Not found",
        "UndefinedName",
        "  counter  ",
    ] {
        let data = session.ok("watch.check", json!({"expression": expression}));
        assert_eq!(data, json!({"valid": true}), "{expression}");
    }
    for expression in [
        "1 +",
        "x y",
        "(1",
        "Dim x",
        "Set a = b",
        "Debug.Print x",
        "x\r\ny",
        "",
    ] {
        let data = session.ok("watch.check", json!({"expression": expression}));
        assert_eq!(
            data,
            json!({"valid": false, "message": "Invalid watch expression"}),
            "{expression:?}"
        );
    }
    let error = session.error("watch.check", json!({}));
    assert_eq!(error["code"], json!("invalid_args"), "{error}");
}

const LIBRARY_USER: &str = "Public Const Limit = 3\r\nPublic Type Pair\r\n    Count As Long\r\nEnd Type\r\n\
                            Public Sub Main(ByVal countdown As Long)\r\n    Const Counted = 1\r\n    \
                            Dim counter As Long\r\nEnd Sub\r\nPublic Function CountRows() As Long\r\nEnd Function\r\n";

/// A session with a project that references Excel, and stdole.
fn library_session() -> Session {
    let mut session = Session::new();
    session.ok("initialize", json!({}));
    session.ok(
        "workspace.open_inline",
        json!({"project": {"name": "P", "modules": [
            {"name": "Module1", "text": LIBRARY_USER},
            {"name": "Empty", "text": ""},
            {"name": "Other", "text": "Public Sub Another()\r\nEnd Sub\r\n"}]}}),
    );
    session.ok(
        "project.set_references",
        json!({"project": "P", "references": [
            {"kind": "type_library", "include": "Excel", "guid": "{00020813-0000-0000-C000-000000000046}"},
            {"kind": "type_library", "include": "stdole", "guid": "{00020430-0000-0000-C000-000000000046}",
             "version_major": 2, "version_minor": 0}]}),
    );
    session
}

/// Asks until no library is still being read.
fn settled(session: &mut Session, command: &str, args: Value) -> Value {
    for _ in 0..1_200 {
        let data = session.ok(command, args.clone());
        let pending = &data["pending"];
        if pending.is_null() || pending.as_array().is_some_and(|names| names.is_empty()) {
            return data;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("a library stays pending");
}

fn names(list: &Value) -> Vec<&str> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|item| item["name"].as_str().unwrap())
        .collect()
}

#[test]
fn a_referenced_library_lists_its_types_and_members() {
    let mut session = library_session();
    let data = settled(&mut session, "library.types", json!({"library": "stdole"}));
    assert_eq!(data["library"]["version"], json!("2.0"));
    assert_eq!(
        data["library"]["guid"],
        json!("{00020430-0000-0000-C000-000000000046}")
    );
    assert!(names(&data["types"]).contains(&"StdFont"), "{data}");
    let data = settled(
        &mut session,
        "library.members",
        json!({"library": "STDOLE", "type": "stdfont"}),
    );
    assert_eq!(data["type"], json!("StdFont"));
    let members = data["members"].as_array().unwrap();
    let bold = members.iter().find(|m| m["name"] == "Bold").expect("Bold");
    assert_eq!(bold["kind"], json!("property"));
    assert_eq!(bold["accessors"], json!(["get", "let"]));
    assert_eq!(bold["type"], json!("Boolean"));

    let data = settled(
        &mut session,
        "library.members",
        json!({"library": "Excel", "type": "XlDirection"}),
    );
    let members = data["members"].as_array().unwrap();
    let up = members.iter().find(|m| m["name"] == "xlUp").expect("xlUp");
    assert_eq!(up["kind"], json!("enum_member"));
    assert_eq!(up["value"], json!("-4162"));
    assert_eq!(up["type"], json!("Long"));

    // Pages give the whole list, once.
    let whole = session.ok("library.types", json!({"library": "Excel", "limit": 2000}));
    let mut paged = Vec::new();
    let mut args = json!({"library": "Excel", "limit": 100});
    loop {
        let data = session.ok("library.types", args.clone());
        paged.extend(data["types"].as_array().unwrap().clone());
        match data.get("next_cursor") {
            Some(cursor) => args["cursor"] = cursor.clone(),
            None => break,
        }
    }
    assert!(paged.len() > 100);
    assert_eq!(json!(paged), whole["types"]);

    // VBA's own library is the compiler's, and always there.
    let vba = session.ok("library.types", json!({"library": "VBA"}));
    assert!(names(&vba["types"]).contains(&"Strings"));
    assert!(vba["library"].get("guid").is_none());

    // The same cursor after the references change.
    session.ok(
        "project.set_references",
        json!({"project": "P", "references": []}),
    );
    assert_eq!(
        session.error("library.types", args)["code"],
        json!("library_not_found")
    );
    let stale =
        session.ok("library.types", json!({"library": "VBA", "limit": 1}))["next_cursor"].clone();
    session.ok(
        "project.set_references",
        json!({"project": "P", "references": [{"kind": "type_library", "include": "stdole"}]}),
    );
    assert_eq!(
        session.error("library.types", json!({"library": "VBA", "cursor": stale}))["code"],
        json!("invalid_args")
    );
}

#[test]
fn libraries_that_are_missing_or_share_a_name_are_reported() {
    let mut session = library_session();
    assert_eq!(
        session.error("library.types", json!({"library": "Scripting"}))["code"],
        json!("library_not_found")
    );
    let unknown = settled(&mut session, "library.types", json!({"library": "stdole"}));
    assert!(unknown["types"].is_array());
    assert_eq!(
        session.error(
            "library.members",
            json!({"library": "stdole", "type": "Nothing"})
        )["code"],
        json!("symbol_not_found")
    );
    let lib = |digit: &str| {
        json!({"kind": "type_library", "include": "Lib", "version_major": 1, "version_minor": 0,
               "guid": format!("{{1967BEAC-A012-4000-8000-0000000009{digit}}}")})
    };
    session.ok(
        "project.set_references",
        json!({"project": "P", "references": [lib("01"), lib("02")]}),
    );
    assert_eq!(
        session.error("library.types", json!({"library": "Lib"}))["code"],
        json!("invalid_args")
    );
    // One of the two is asked for, and is on no computer.
    let args = json!({"library": "Lib", "guid": "1967beac-a012-4000-8000-000000000902"});
    let found = settled(
        &mut session,
        "symbol.search",
        json!({"text": "li", "library": "Lib", "guid": "1967beac-a012-4000-8000-000000000902"}),
    );
    assert_eq!(found["unavailable"][0]["library"], json!("Lib"));
    assert_eq!(
        session.error("library.types", args)["code"],
        json!("library_unavailable")
    );
}

#[test]
fn a_projects_members_and_a_search_leave_out_local_names() {
    let mut session = library_session();
    let data = session.ok("project.members", json!({}));
    assert_eq!(names(&data["modules"]), ["Module1", "Empty", "Other"]);
    assert_eq!(
        names(&data["modules"][0]["symbols"]),
        ["Limit", "Pair", "Count", "Main", "CountRows"]
    );
    assert_eq!(data["modules"][0]["declaration_errors"], json!([]));
    // In pages of one or two symbols, the same symbols in the same order.
    for limit in 1..=6 {
        let (mut args, mut paged) = (json!({"limit": limit}), Vec::new());
        let mut empty = 0;
        loop {
            let data = session.ok("project.members", args.clone());
            empty += names(&data["modules"])
                .iter()
                .filter(|name| **name == "Empty")
                .count();
            for module in data["modules"].as_array().unwrap() {
                for symbol in names(&module["symbols"]) {
                    paged.push(symbol.to_string());
                }
            }
            match data.get("next_cursor") {
                Some(cursor) => args["cursor"] = cursor.clone(),
                None => break,
            }
        }
        assert_eq!(
            paged,
            ["Limit", "Pair", "Count", "Main", "CountRows", "Another"],
            "pages of {limit}"
        );
        assert_eq!(empty, 1, "pages of {limit}");
    }

    let data = session.ok(
        "symbol.search",
        json!({"text": "COUNT", "scope": "project"}),
    );
    assert_eq!(names(&data["matches"]), ["Count", "CountRows"]);
    assert_eq!(
        data["matches"][1]["symbol_id"],
        json!("function:p.module1.countrows")
    );
    let data = session.ok(
        "symbol.search",
        json!({"text": "count", "scope": "project", "whole_word": true}),
    );
    assert_eq!(names(&data["matches"]), ["Count"]);
    let data = settled(
        &mut session,
        "symbol.search",
        json!({"text": "xlup", "whole_word": true}),
    );
    assert_eq!(data["matches"][0]["library"], json!("Excel"));
    assert_eq!(data["matches"][0]["type"], json!("XlDirection"));
    assert_eq!(
        session.error("symbol.search", json!({"text": "x"}))["code"],
        json!("invalid_args")
    );
    // The pages of a search are the search.
    let whole = session.ok("symbol.search", json!({"text": "font", "limit": 2000}));
    let (mut args, mut paged) = (json!({"text": "font", "limit": 50}), Vec::new());
    loop {
        let data = session.ok("symbol.search", args.clone());
        paged.extend(data["matches"].as_array().unwrap().clone());
        match data.get("next_cursor") {
            Some(cursor) => args["cursor"] = cursor.clone(),
            None => break,
        }
    }
    assert_eq!(json!(paged), whole["matches"]);
}
