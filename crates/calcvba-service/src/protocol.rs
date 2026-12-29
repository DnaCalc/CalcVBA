//! Protocol constants: version, error codes, the command catalogue.

/// The protocol version this service speaks (`major.minor`).
pub const PROTOCOL_VERSION: &str = "1.10";

/// The service's name in the handshake.
pub const SERVER_NAME: &str = "calcvba-service";

/// What this service can do beside its commands, by name: `initialize`
/// returns them, so that a client asks for a name and compares no versions.
pub const CAPABILITIES: &[&str] = &["class_headers", "same_project_names"];

/// Error codes (the protocol document's table).
pub mod codes {
    pub const INVALID_REQUEST: &str = "invalid_request";
    pub const NOT_INITIALIZED: &str = "not_initialized";
    pub const PROTOCOL_MISMATCH: &str = "protocol_mismatch";
    pub const UNKNOWN_COMMAND: &str = "unknown_command";
    pub const INVALID_ARGS: &str = "invalid_args";
    pub const PROJECT_NOT_FOUND: &str = "project_not_found";
    pub const AMBIGUOUS_PROJECT: &str = "ambiguous_project";
    pub const MODULE_NOT_FOUND: &str = "module_not_found";
    pub const POSITION_OUT_OF_RANGE: &str = "position_out_of_range";
    pub const SYMBOL_NOT_FOUND: &str = "symbol_not_found";
    pub const LIBRARY_NOT_FOUND: &str = "library_not_found";
    pub const LIBRARY_UNAVAILABLE: &str = "library_unavailable";
    pub const STALE_SNAPSHOT: &str = "stale_snapshot";
    pub const LOAD_FAILED: &str = "load_failed";
    pub const DUPLICATE_PROJECT: &str = "duplicate_project";
    pub const DUPLICATE_MODULE: &str = "duplicate_module";
    pub const RENAME_REFUSED: &str = "rename_refused";
    pub const COMPILE_FAILED: &str = "compile_failed";
    pub const RUN_FAILED: &str = "run_failed";
    pub const NOT_EDITABLE: &str = "not_editable";
    pub const HASH_MISMATCH: &str = "hash_mismatch";
    pub const PATH_CHANGED: &str = "path_changed";
    pub const CONFLICTING_EDITS: &str = "conflicting_edits";
    pub const IO_ERROR: &str = "io_error";
    pub const INTERNAL_ERROR: &str = "internal_error";
}

/// Every command the service serves, in the document's order.
pub const COMMANDS: &[&str] = &[
    "initialize",
    "shutdown",
    "ping",
    "workspace.open",
    "workspace.open_inline",
    "workspace.close",
    "workspace.status",
    "project.set_references",
    "reference.available",
    "module.text",
    "module.add",
    "module.rename",
    "module.remove",
    "module.set_text",
    "module.change",
    "module.save",
    "syntax.tree",
    "syntax.classify",
    "watch.check",
    "outline",
    "diagnostics",
    "symbol.at",
    "symbol.declared",
    "symbol.find",
    "symbol.search",
    "symbol.definition",
    "symbol.references",
    "completion",
    "hover",
    "signature.help",
    "type.info",
    "type.members",
    "library.types",
    "library.members",
    "project.members",
    "edit.rename",
    "edit.pretty_list",
    "compile",
    "run",
    "skills.call",
];
