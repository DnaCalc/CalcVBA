//! The result envelope every command returns, modelled on RoslynSkills'
//! `CommandEnvelope`: one flat object with `ok`, the command id, the payload
//! in `data`, coded errors and the call's timings.

use serde_json::{Map, Value, json};

/// The envelope's schema version.
pub const ENVELOPE_VERSION: &str = "1";

/// Error codes. Agents branch on these, so they are stable strings; the
/// codes calcvba-service also has (docs/design/calcvba-service-protocol.md)
/// are spelled as it spells them.
pub mod code {
    pub const INVALID_ARGS: &str = "invalid_args";
    pub const UNKNOWN_COMMAND: &str = "unknown_command";
    pub const WORKSPACE_NOT_FOUND: &str = "workspace_not_found";
    pub const LOAD_FAILED: &str = "load_failed";
    pub const MODULE_NOT_FOUND: &str = "module_not_found";
    /// Nothing resolves at the position, or no declaration has the name.
    pub const SYMBOL_NOT_FOUND: &str = "symbol_not_found";
    pub const SYMBOL_AMBIGUOUS: &str = "symbol_ambiguous";
    pub const POSITION_OUT_OF_RANGE: &str = "position_out_of_range";
    /// `details.reason`: not_renamable, invalid_name, conflict or breaks_compile.
    pub const RENAME_REFUSED: &str = "rename_refused";
    pub const HASH_MISMATCH: &str = "hash_mismatch";
    /// A module's file path names another file than the one the edit was made from (a link
    /// retargeted while it wrote): `details.expected_target`, `details.actual_target`.
    pub const PATH_CHANGED: &str = "path_changed";
    pub const TEXT_NOT_FOUND: &str = "text_not_found";
    pub const TEXT_AMBIGUOUS: &str = "text_ambiguous";
    pub const NOT_EDITABLE: &str = "not_editable";
    pub const UNSAVED_CHANGES: &str = "unsaved_changes";
    pub const CONFLICTING_EDITS: &str = "conflicting_edits";
    pub const IO_ERROR: &str = "io_error";
}

/// A coded command error.
#[derive(Debug, Clone, PartialEq)]
pub struct CommandError {
    pub code: &'static str,
    pub message: String,
    pub details: Option<Value>,
}

impl CommandError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: None,
        }
    }

    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(code::INVALID_ARGS, message)
    }

    pub fn to_json(&self) -> Value {
        let mut error = Map::new();
        error.insert("code".into(), json!(self.code));
        error.insert("message".into(), json!(self.message));
        if let Some(details) = &self.details {
            error.insert("details".into(), details.clone());
        }
        Value::Object(error)
    }
}

impl std::fmt::Display for CommandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for CommandError {}

/// How long a call took, in milliseconds. `load_ms` is the time spent
/// loading or refreshing the workspace before the command ran.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Timings {
    pub load_ms: f64,
    pub execute_ms: f64,
    pub total_ms: f64,
}

/// Where the call ran and what state the workspace was in.
#[derive(Debug, Clone, PartialEq)]
pub struct Transport {
    /// `cli` (one process per call) or `mcp` (a warm server).
    pub mode: &'static str,
    /// `cold` (loaded for this call), `warm` (reused unchanged),
    /// `reloaded` (files changed on disk since the last call) or `shared`
    /// (calcvba-service's workspace, where the project is open: an IDE's
    /// unsaved text included).
    pub workspace: Option<&'static str>,
}

pub fn envelope(
    command_id: &str,
    result: Result<Value, CommandError>,
    timings: Timings,
    transport: &Transport,
) -> Value {
    let (ok, data, errors) = match result {
        Ok(data) => (true, data, Vec::new()),
        Err(error) => (false, Value::Null, vec![error.to_json()]),
    };
    let mut transport_json = Map::new();
    transport_json.insert("mode".into(), json!(transport.mode));
    if let Some(state) = transport.workspace {
        transport_json.insert("workspace".into(), json!(state));
    }
    json!({
        "ok": ok,
        "command_id": command_id,
        "version": ENVELOPE_VERSION,
        "data": data,
        "errors": errors,
        "timings": {
            "load_ms": round_ms(timings.load_ms),
            "execute_ms": round_ms(timings.execute_ms),
            "total_ms": round_ms(timings.total_ms),
        },
        "transport": Value::Object(transport_json),
    })
}

/// Milliseconds to two decimals.
pub fn round_ms(ms: f64) -> f64 {
    (ms * 100.0).round() / 100.0
}
