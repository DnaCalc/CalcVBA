//! The command line's argument mapping and the MCP server's protocol.

use crate::common;

use calcvba_skills::{Sessions, catalog, cli, mcp};
use common::*;
use serde_json::{Value, json};

fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn positionals_follow_the_command_forms() {
    let (id, input) = cli::parse("ctx.read_window", &args(&["Main.bas", "3", "9"])).unwrap();
    assert_eq!(id, "ctx.read_window");
    assert_eq!(
        input,
        json!({"file_path": "Main.bas", "start_line": "3", "end_line": "9"})
    );
    let (_, input) = cli::parse(
        "ctx.search_text",
        &args(&["Total", "--whole-word", "--syntax-filter", "declarations"]),
    )
    .unwrap();
    assert_eq!(
        input,
        json!({"pattern": "Total", "whole_word": "true", "syntax_filter": "declarations"})
    );
    // A boolean flag does not swallow a following positional.
    let (_, input) = cli::parse("ctx.search_text", &args(&["--whole-word", "Total"])).unwrap();
    assert_eq!(input, json!({"pattern": "Total", "whole_word": "true"}));
    let error = cli::parse("ctx.read_window", &args(&["a", "b", "c", "d"])).unwrap_err();
    assert_eq!(error.code, "invalid_args");
}

#[test]
fn run_takes_json_input_and_flags_override_it() {
    let (id, input) = cli::parse(
        "run",
        &args(&[
            "ctx.outline",
            "--input",
            r#"{"module":"Main","max_items":1}"#,
            "--max-items",
            "2",
        ]),
    )
    .unwrap();
    assert_eq!(id, "ctx.outline");
    assert_eq!(input, json!({"module": "Main", "max_items": "2"}));
}

#[test]
fn every_command_describes_itself() {
    for command in catalog::commands() {
        let described = catalog::describe(command);
        assert_eq!(described["id"], command.id);
        assert!(!command.summary.is_empty());
        for form in command.positional {
            for name in *form {
                assert!(
                    command.params.iter().any(|p| p.name == *name),
                    "{}: positional {name} is not a parameter",
                    command.id
                );
            }
        }
    }
    let mut sessions = Sessions::default();
    let listed = calcvba_skills::run(
        &mut sessions,
        "list-commands",
        &json!({"ids_only": true}),
        "test",
    );
    assert_eq!(listed["ok"], true);
    assert_eq!(listed["data"]["total"], catalog::commands().len());
}

fn call(sessions: &mut Sessions, id: i64, method: &str, params: Value) -> Value {
    mcp::handle(
        sessions,
        &json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}),
    )
    .unwrap()
}

#[test]
fn mcp_initializes_lists_slim_tools_and_calls_them() {
    let mut sessions = Sessions::default();
    let init = call(
        &mut sessions,
        1,
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}),
    );
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    let instructions = init["result"]["instructions"].as_str().unwrap();
    assert!(
        instructions.contains("vba_outline({module"),
        "{instructions}"
    );
    assert!(
        mcp::handle(
            &mut sessions,
            &json!({"jsonrpc": "2.0", "method": "notifications/initialized"})
        )
        .is_none()
    );
    let tools = call(&mut sessions, 2, "tools/list", json!({}));
    let names: Vec<_> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    assert!(names.contains(&"vba_outline".to_string()), "{names:?}");
    assert_eq!(names.last().unwrap(), "vba_run");
    let workspace = sample().to_string_lossy().to_string();
    let result = call(
        &mut sessions,
        3,
        "tools/call",
        json!({"name": "vba_outline", "arguments": {"module": "Pricing", "workspace_path": workspace}}),
    );
    assert_eq!(result["result"]["isError"], false);
    let envelope: Value =
        serde_json::from_str(result["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        envelope["data"]["modules"][0]["members"][1]["symbol"],
        "Pricing.LinePrice"
    );
    assert_eq!(envelope["transport"]["mode"], "mcp");
    let again = call(
        &mut sessions,
        4,
        "tools/call",
        json!({"name": "vba_run", "arguments": {"command_id": "ctx.outline", "input": {"module": "Pricing", "workspace_path": workspace}}}),
    );
    let envelope: Value =
        serde_json::from_str(again["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(envelope["transport"]["workspace"], "warm");
    let unknown = call(
        &mut sessions,
        5,
        "tools/call",
        json!({"name": "nope", "arguments": {}}),
    );
    assert_eq!(unknown["error"]["code"], -32602);
}

#[test]
fn mcp_serves_line_and_content_length_framing() {
    let request = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
    let lines = format!("{request}\n");
    let mut out = Vec::new();
    assert_eq!(mcp::serve(lines.as_bytes(), &mut out), 0);
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "{\"id\":1,\"jsonrpc\":\"2.0\",\"result\":{}}\n"
    );
    let framed = format!("Content-Length: {}\r\n\r\n{request}", request.len());
    let mut out = Vec::new();
    assert_eq!(mcp::serve(framed.as_bytes(), &mut out), 0);
    let text = String::from_utf8(out).unwrap();
    assert!(text.starts_with("Content-Length: 36\r\n\r\n{"), "{text}");
}
