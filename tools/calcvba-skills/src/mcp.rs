//! The slim MCP server: a dozen focused tools plus `vba_run` for any
//! command, over stdio JSON-RPC (newline-delimited, or Content-Length
//! framed when the client frames). The tools run in calcvba-service when it
//! can start ([`crate::service`]), else in this process; either way the
//! workspace stays loaded between calls and is reloaded when its files
//! change on disk.

use std::io::{BufRead, Write};

use serde_json::{Value, json};

use crate::catalog;
use crate::commands;
use crate::service::Router;
use crate::session::Sessions;

const PROTOCOL_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// A slim tool: its name, the command behind it and the parameters it shows.
struct SlimTool {
    name: &'static str,
    command: &'static str,
    description: &'static str,
    params: &'static [&'static str],
}

const SLIM_TOOLS: &[SlimTool] = &[
    SlimTool {
        name: "vba_workspace",
        command: "workspace.info",
        description: "Projects and modules of the VBA workspace: files, line counts, SHA-256, error counts.",
        params: &["workspace_path"],
    },
    SlimTool {
        name: "vba_outline",
        command: "ctx.outline",
        description: "Module outline with symbols (Module.Member), kinds, lines and signatures.",
        params: &[
            "module",
            "name_contains",
            "kinds",
            "include_children",
            "max_items",
            "workspace_path",
        ],
    },
    SlimTool {
        name: "vba_member",
        command: "ctx.member_source",
        description: "Source of a member by symbol or file/line (all accessors of a property), with the file's sha256.",
        params: &[
            "symbol",
            "file_path",
            "line",
            "column",
            "mode",
            "include_line_numbers",
            "max_chars",
            "workspace_path",
        ],
    },
    SlimTool {
        name: "vba_read",
        command: "ctx.read_window",
        description: "Lines of a module file with the file's sha256 and the members in the window.",
        params: &[
            "file_path",
            "start_line",
            "end_line",
            "line_count",
            "include_line_numbers",
            "workspace_path",
        ],
    },
    SlimTool {
        name: "vba_search",
        command: "ctx.search_text",
        description: "Case-insensitive search with a syntax filter (code, comments, strings, identifiers, declarations, invocations).",
        params: &[
            "pattern",
            "patterns",
            "mode",
            "syntax_filter",
            "whole_word",
            "case_sensitive",
            "module",
            "max_results",
            "workspace_path",
        ],
    },
    SlimTool {
        name: "vba_diagnostics",
        command: "diag.get_diagnostics",
        description: "The compiler's syntax errors and first compile error per project, with file/line/column.",
        params: &["module", "max_diagnostics", "workspace_path"],
    },
    SlimTool {
        name: "vba_symbol",
        command: "nav.find_symbol",
        description: "What a symbol or the name at file/line/column is: kind, declaration, definition location.",
        params: &["symbol", "file_path", "line", "column", "workspace_path"],
    },
    SlimTool {
        name: "vba_references",
        command: "nav.find_references",
        description: "Every use of a declaration, resolved by the compiler's name lookup (not text matching).",
        params: &[
            "symbol",
            "file_path",
            "line",
            "column",
            "include_declaration",
            "max_results",
            "workspace_path",
        ],
    },
    SlimTool {
        name: "vba_context",
        command: "ctx.symbol_context",
        description: "One call: a symbol's declaration source, references and its module's diagnostics.",
        params: &[
            "symbol",
            "file_path",
            "line",
            "column",
            "max_definition_lines",
            "max_references",
            "workspace_path",
        ],
    },
    SlimTool {
        name: "vba_rename",
        command: "edit.rename_symbol",
        description: "Rename a declaration and every use, checked by re-resolving and compiling; apply=true writes the files.",
        params: &[
            "symbol",
            "file_path",
            "line",
            "column",
            "new_name",
            "apply",
            "workspace_path",
        ],
    },
    SlimTool {
        name: "vba_edit",
        command: "edit.transaction",
        description: "Atomic, SHA-256-checked text edits across module files with diagnostics after the edit; apply=false is a dry run.",
        params: &[
            "operations",
            "expected_file_hashes",
            "apply",
            "include_diagnostics",
            "max_diagnostics",
            "workspace_path",
        ],
    },
];

/// The server instructions: a parameter cheat-sheet so a client can call
/// the tools without reading their schemas first.
pub fn instructions() -> String {
    let mut text = String::from(
        "CalcVBA compiler tools for VBA projects (.basproj/.vbp, a folder of .bas/.cls/.frm, or an Office file such as .xlsm, whose modules are Book.xlsm/Module1.bas). \
Pass workspace_path unless the server's folder is the project. Symbols are Module.Member \
(Project.Module.Member, Module.Type.Field, Module.Proc.Local; a unique member name alone works). \
Lines/columns are 1-based file positions. Results are one envelope: ok, data, errors[{code,message}], timings. Cheat-sheet: ",
    );
    let tools: Vec<String> = available_tools()
        .map(|t| format!("{}({{{}}})", t.name, t.params.join(", ")))
        .collect();
    text.push_str(&tools.join("; "));
    text.push_str(
        "; vba_run({command_id, input}) runs any command (list-commands, describe-command, and every id in list-commands). \
vba_edit operations: replace_text{file_path, old_text, new_text, replace_all?}, insert_text{file_path, anchor_text, insert_text, position: before|after}, \
replace_span{file_path, start_line, start_column, end_line, end_column, new_text, expected_text?}, set_content{file_path, new_content}, \
replace_member{symbol, new_text, member_kind?}, insert_member{file_path, new_text, after?|before?: symbol}, delete_member{symbol}; \
each may carry expected_sha256 (the sha256 vba_member/vba_read return). file_path takes a module name too. \
Edits and renames report diagnostics_after: the compiler's errors after the change.",
    );
    text
}

fn available_tools() -> impl Iterator<Item = &'static SlimTool> {
    SLIM_TOOLS
        .iter()
        .filter(|t| catalog::find(t.command).is_some())
}

pub fn tool_list() -> Value {
    let mut tools: Vec<Value> = available_tools()
        .map(|t| {
            let command = catalog::find(t.command).expect("filtered");
            json!({
                "name": t.name,
                "description": t.description,
                "inputSchema": catalog::input_schema(command, Some(t.params), false),
                "annotations": { "readOnlyHint": !command.mutates },
            })
        })
        .collect();
    tools.push(json!({
        "name": "vba_run",
        "description": "Run any CalcVBASkills command by id (see list-commands).",
        "inputSchema": {
            "type": "object",
            "properties": {
                "command_id": {"type": "string"},
                "input": {"type": "object"},
            },
            "required": ["command_id"],
        },
        "annotations": { "readOnlyHint": false },
    }));
    json!({ "tools": tools })
}

/// What runs the tools' commands: the warm service through a [`Router`], or
/// [`Sessions`] in this process.
pub trait Runner {
    fn run(&mut self, command_id: &str, input: &Value) -> Value;
}

impl Runner for Sessions {
    fn run(&mut self, command_id: &str, input: &Value) -> Value {
        commands::run(self, command_id, input, "mcp")
    }
}

impl Runner for Router {
    fn run(&mut self, command_id: &str, input: &Value) -> Value {
        Router::run(self, command_id, input)
    }
}

/// Serve MCP on `input`/`output` until the input closes; returns the exit code.
pub fn serve(mut input: impl BufRead, mut output: impl Write) -> i32 {
    let mut router = Router::from_env("mcp");
    loop {
        let (message, framed) = match read_message(&mut input) {
            Ok(Some(m)) => m,
            Ok(None) => return 0,
            Err(_) => return 1,
        };
        let response = match serde_json::from_str::<Value>(&message) {
            Ok(request) => handle(&mut router, &request),
            Err(e) => Some(error_response(
                Value::Null,
                -32700,
                &format!("parse error: {e}"),
            )),
        };
        if let Some(response) = response {
            let text = serde_json::to_string(&response).unwrap_or_default();
            let written = if framed {
                write!(output, "Content-Length: {}\r\n\r\n{text}", text.len())
            } else {
                writeln!(output, "{text}")
            };
            if written.and_then(|_| output.flush()).is_err() {
                return 1;
            }
        }
    }
}

/// One message: a JSON line, or a Content-Length framed body.
fn read_message(input: &mut impl BufRead) -> std::io::Result<Option<(String, bool)>> {
    loop {
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(length) = trimmed
            .get(..15)
            .filter(|p| p.eq_ignore_ascii_case("content-length:"))
            .and_then(|_| trimmed[15..].trim().parse::<usize>().ok())
        else {
            return Ok(Some((trimmed.to_string(), false)));
        };
        // Skip the remaining headers up to the blank line.
        loop {
            let mut header = String::new();
            if input.read_line(&mut header)? == 0 || header.trim().is_empty() {
                break;
            }
        }
        let mut body = vec![0u8; length];
        input.read_exact(&mut body)?;
        return Ok(Some((String::from_utf8_lossy(&body).to_string(), true)));
    }
}

fn error_response(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn result_response(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

/// The response to one request; `None` for a notification.
pub fn handle(runner: &mut impl Runner, request: &Value) -> Option<Value> {
    let id = request.get("id").cloned();
    let method = request.get("method").and_then(Value::as_str).unwrap_or("");
    let params = request.get("params").cloned().unwrap_or(json!({}));
    let id = id?;
    Some(match method {
        "initialize" => {
            let requested = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(PROTOCOL_VERSIONS[0]);
            let version = PROTOCOL_VERSIONS
                .iter()
                .find(|v| **v == requested)
                .copied()
                .unwrap_or(PROTOCOL_VERSIONS[0]);
            result_response(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {"listChanged": false}},
                    "serverInfo": {"name": "calcvba-skills", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": instructions(),
                }),
            )
        }
        "ping" => result_response(id, json!({})),
        "tools/list" => result_response(id, tool_list()),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let arguments = params.get("arguments").cloned().unwrap_or(json!({}));
            let (command_id, input) = if name == "vba_run" {
                (
                    arguments
                        .get("command_id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    arguments.get("input").cloned().unwrap_or(json!({})),
                )
            } else if let Some(tool) = available_tools().find(|t| t.name == name) {
                (tool.command.to_string(), arguments)
            } else {
                return Some(error_response(
                    id,
                    -32602,
                    &format!("unknown tool `{name}`; call one of tools/list or vba_run"),
                ));
            };
            let envelope = runner.run(&command_id, &input);
            let is_error = envelope["ok"].as_bool() != Some(true);
            result_response(
                id,
                json!({
                    "content": [{"type": "text", "text": serde_json::to_string(&envelope).unwrap_or_default()}],
                    "isError": is_error,
                }),
            )
        }
        _ if method.starts_with("notifications/") => return None,
        _ => error_response(id, -32601, &format!("method `{method}` not found")),
    })
}
