//! Command dispatch: validate the input against the catalog, acquire the
//! workspace, run the command and wrap the result in the envelope.

mod ctx;
mod diag;
mod edit;
mod info;
mod nav;
mod rename;

pub use edit::{
    WriteLock, write_checked, write_checked_shared, write_checked_to, write_destination, write_new,
};

use std::time::Instant;

use serde_json::{Map, Value, json};

use crate::catalog;
use crate::envelope::{CommandError, Timings, Transport, code, envelope};
use crate::session::{Session, Sessions};

/// A command's validated input.
pub struct Args(pub Map<String, Value>);

impl Args {
    pub fn str(&self, key: &str) -> Option<&str> {
        self.0.get(key).and_then(Value::as_str)
    }
    pub fn int(&self, key: &str) -> Option<i64> {
        self.0.get(key).and_then(Value::as_i64)
    }
    pub fn flag(&self, key: &str, default: bool) -> bool {
        self.0.get(key).and_then(Value::as_bool).unwrap_or(default)
    }
    pub fn strs(&self, key: &str) -> Vec<String> {
        match self.0.get(key) {
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect(),
            _ => Vec::new(),
        }
    }
    pub fn value(&self, key: &str) -> Option<&Value> {
        self.0.get(key)
    }
}

/// Commands that describe the tool itself rather than a workspace.
pub const META_COMMANDS: &[&str] = &["list-commands", "describe-command", "quickstart"];

/// Run `command_id` with `input` and return its envelope.
pub fn run(sessions: &mut Sessions, command_id: &str, input: &Value, mode: &'static str) -> Value {
    let start = Instant::now();
    let mut transport = Transport {
        mode,
        workspace: None,
    };
    let finish = |id: &str, result, load_ms: f64, execute_ms: f64, transport: &Transport| {
        let timings = Timings {
            load_ms,
            execute_ms,
            total_ms: start.elapsed().as_secs_f64() * 1000.0,
        };
        envelope(id, result, timings, transport)
    };
    if let Some(result) = meta(command_id, input) {
        let execute_ms = start.elapsed().as_secs_f64() * 1000.0;
        return finish(command_id, result, 0.0, execute_ms, &transport);
    }
    let Some(command) = catalog::find(command_id) else {
        let error = CommandError::new(
            code::UNKNOWN_COMMAND,
            format!("unknown command `{command_id}`; run list-commands"),
        );
        return finish(command_id, Err(error), 0.0, 0.0, &transport);
    };
    let args = match catalog::normalize_input(command, input) {
        Ok(map) => Args(map),
        Err(error) => return finish(command.id, Err(error), 0.0, 0.0, &transport),
    };
    let acquired = match sessions.acquire(args.str("workspace_path")) {
        Ok(acquired) => acquired,
        Err(error) => {
            let load_ms = start.elapsed().as_secs_f64() * 1000.0;
            return finish(command.id, Err(error), load_ms, 0.0, &transport);
        }
    };
    transport.workspace = Some(acquired.state);
    let load_ms = acquired.load_ms;
    let execute_start = Instant::now();
    let result = execute(command.id, acquired.session, &args);
    let execute_ms = execute_start.elapsed().as_secs_f64() * 1000.0;
    finish(command.id, result, load_ms, execute_ms, &transport)
}

fn execute(id: &str, session: &mut Session, args: &Args) -> Result<Value, CommandError> {
    match id {
        "workspace.info" => info::workspace_info(session, args),
        "ctx.outline" => ctx::outline(session, args),
        "ctx.member_source" => ctx::member_source(session, args),
        "ctx.read_window" => ctx::read_window(session, args),
        "ctx.search_text" => ctx::search_text(session, args),
        "diag.get_diagnostics" => diag::get_diagnostics(session, args),
        "nav.find_symbol" => nav::find_symbol(session, args),
        "nav.find_references" => nav::find_references(session, args),
        "ctx.symbol_context" => nav::symbol_context(session, args),
        "edit.rename_symbol" => rename::rename_symbol(session, args),
        "edit.transaction" => edit::transaction(session, args),
        "ctx.completions" => nav::completions(session, args),
        "nav.call_hierarchy" => nav::call_hierarchy(session, args),
        "query.batch" => batch(session, args),
        _ => Err(CommandError::new(
            code::UNKNOWN_COMMAND,
            format!("`{id}` is in the catalog but has no implementation"),
        )),
    }
}

/// Several read-only commands on one workspace in one call.
fn batch(session: &mut Session, args: &Args) -> Result<Value, CommandError> {
    let Some(Value::Array(queries)) = args.value("queries") else {
        return Err(CommandError::invalid(
            "`queries` must be an array of {command_id, input}",
        ));
    };
    let continue_on_error = args.flag("continue_on_error", true);
    let mut results = Vec::new();
    for (index, query) in queries.iter().enumerate() {
        let id = query
            .get("command_id")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let start = Instant::now();
        let result = match catalog::find(id) {
            None => Err(CommandError::new(
                code::UNKNOWN_COMMAND,
                format!("query {index}: unknown command `{id}`"),
            )),
            Some(command) if command.mutates || command.id == "query.batch" => {
                Err(CommandError::invalid(format!(
                    "query {index}: {} cannot run in a batch (it edits, or is a batch)",
                    command.id
                )))
            }
            Some(command) => {
                let mut input = query.get("input").cloned().unwrap_or(json!({}));
                if let Some(fields) = input.as_object_mut() {
                    fields.remove("workspace_path");
                    fields.remove("workspace");
                }
                catalog::normalize_input(command, &input)
                    .and_then(|map| execute(command.id, session, &Args(map)))
            }
        };
        let execute_ms = crate::envelope::round_ms(start.elapsed().as_secs_f64() * 1000.0);
        let failed = result.is_err();
        results.push(match result {
            Ok(data) => json!({"command_id": id, "ok": true, "data": data, "execute_ms": execute_ms}),
            Err(error) => json!({"command_id": id, "ok": false, "errors": [error.to_json()], "execute_ms": execute_ms}),
        });
        if failed && !continue_on_error {
            break;
        }
    }
    let failed = results.iter().filter(|r| r["ok"] == json!(false)).count();
    Ok(json!({ "results": results, "failed": failed }))
}

fn meta(command_id: &str, input: &Value) -> Option<Result<Value, CommandError>> {
    match command_id {
        "list-commands" => {
            let ids_only = input
                .get("ids_only")
                .is_some_and(|v| v.as_bool().unwrap_or(v.as_str() == Some("true")));
            Some(Ok(catalog::list(ids_only)))
        }
        "describe-command" => {
            let id = input
                .get("command_id")
                .or_else(|| input.get("id"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            Some(match catalog::find(id) {
                Some(command) => Ok(catalog::describe(command)),
                None => Err(CommandError::new(
                    code::UNKNOWN_COMMAND,
                    format!("unknown command `{id}`; run list-commands"),
                )),
            })
        }
        "quickstart" => Some(Ok(json!({ "text": crate::QUICKSTART }))),
        _ => None,
    }
}
