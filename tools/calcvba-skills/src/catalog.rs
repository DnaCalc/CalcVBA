//! The command catalog: every command's id, summary and parameters, the one
//! source for CLI parsing, input validation, `describe-command` and the MCP
//! tools' JSON schemas (as RoslynSkills' `CommandInputSchemaCatalog`).

use std::sync::OnceLock;

use serde_json::{Map, Value, json};

use crate::envelope::CommandError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ty {
    Str,
    Int,
    Bool,
    StrList,
    Obj,
    ObjList,
}

impl Ty {
    fn name(self) -> &'static str {
        match self {
            Ty::Str => "string",
            Ty::Int => "integer",
            Ty::Bool => "boolean",
            Ty::StrList => "string[]",
            Ty::Obj => "object",
            Ty::ObjList => "object[]",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Param {
    pub name: &'static str,
    pub ty: Ty,
    pub doc: &'static str,
    pub required: bool,
    pub values: &'static [&'static str],
    pub aliases: &'static [&'static str],
}

impl Param {
    pub const fn new(name: &'static str, ty: Ty, doc: &'static str) -> Self {
        Self {
            name,
            ty,
            doc,
            required: false,
            values: &[],
            aliases: &[],
        }
    }
    pub const fn req(mut self) -> Self {
        self.required = true;
        self
    }
    const fn one_of(mut self, values: &'static [&'static str]) -> Self {
        self.values = values;
        self
    }
    const fn alias(mut self, aliases: &'static [&'static str]) -> Self {
        self.aliases = aliases;
        self
    }
}

const fn s(name: &'static str, doc: &'static str) -> Param {
    Param::new(name, Ty::Str, doc)
}
const fn i(name: &'static str, doc: &'static str) -> Param {
    Param::new(name, Ty::Int, doc)
}
const fn b(name: &'static str, doc: &'static str) -> Param {
    Param::new(name, Ty::Bool, doc)
}
const fn strs(name: &'static str, doc: &'static str) -> Param {
    Param::new(name, Ty::StrList, doc)
}

#[derive(Debug, Clone)]
pub struct Command {
    pub id: &'static str,
    pub summary: &'static str,
    pub mutates: bool,
    pub params: Vec<Param>,
    /// The CLI's positional forms, chosen by the number of positionals.
    pub positional: &'static [&'static [&'static str]],
    pub example: &'static str,
}

fn workspace() -> Param {
    s(
        "workspace_path",
        "Project file (.basproj/.vbp), a folder with one, a folder of .bas/.cls/.frm files, or an Office file (.xlsm, .xlam, .xlsb, .xls, .docm, ...). Default: CALCVBA_WORKSPACE or the current folder.",
    )
    .alias(&["workspace"])
}

fn symbol_anchor() -> Vec<Param> {
    vec![
        s(
            "symbol",
            "Module.Member[.Child], Project.Module.Member, a unique member name, or Module.Proc.Local.",
        )
        .alias(&["name"]),
        s("file_path", "A module file (or module name) for a line/column anchor.").alias(&["file"]),
        i("line", "1-based file line of the anchor."),
        i("column", "1-based column of the anchor (on the name)."),
    ]
}

fn with_workspace(mut params: Vec<Param>) -> Vec<Param> {
    params.push(workspace());
    params
}

fn build() -> Vec<Command> {
    vec![
        Command {
            id: "workspace.info",
            summary: "Projects and modules of the workspace: kind, file, line count, SHA-256, error count.",
            mutates: false,
            params: with_workspace(vec![]),
            positional: &[&[], &["workspace_path"]],
            example: "vbacli workspace.info --workspace examples/skills/Orders",
        },
        Command {
            id: "ctx.outline",
            summary: "Module outline (procedures, properties, types, enums, constants, variables) with symbols, lines and signatures.",
            mutates: false,
            params: with_workspace(vec![
                s("module", "Module name or file; default every module.")
                    .alias(&["file_path", "file"]),
                s("name_contains", "Case-insensitive member-name filter."),
                strs(
                    "kinds",
                    "Only these kinds (sub, function, property_get, property_let, property_set, declare, event, type, enum, const, variable).",
                ),
                b(
                    "include_children",
                    "Include Type fields and Enum members (default true).",
                ),
                i("max_items", "Maximum members per module."),
            ]),
            positional: &[&[], &["module"]],
            example: "vbacli ctx.outline Order",
        },
        Command {
            id: "ctx.member_source",
            summary: "The source of a member by symbol (all accessors of a property), with lines and the file's SHA-256.",
            mutates: false,
            params: with_workspace(
                [
                    symbol_anchor(),
                    vec![
                        s(
                            "mode",
                            "member (whole declaration) or body (between header and End line).",
                        )
                        .one_of(&["member", "body"]),
                        b(
                            "include_line_numbers",
                            "Prefix lines with their file line numbers (default false).",
                        ),
                        i("max_chars", "Truncate the text after this many characters."),
                    ],
                ]
                .concat(),
            ),
            positional: &[
                &["symbol"],
                &["file_path", "line"],
                &["file_path", "line", "column"],
            ],
            example: "vbacli ctx.member_source Pricing.LinePrice",
        },
        Command {
            id: "ctx.read_window",
            summary: "Lines of a module file, with the file's SHA-256 and the member enclosing the window.",
            mutates: false,
            params: with_workspace(vec![
                s("file_path", "Module file or module name.")
                    .req()
                    .alias(&["file", "module"]),
                i("start_line", "1-based first line (default 1)."),
                i("end_line", "1-based last line (inclusive)."),
                i(
                    "line_count",
                    "Lines to return when end_line is absent (default 100).",
                ),
                b(
                    "include_line_numbers",
                    "Prefix lines with line numbers (default true).",
                ),
            ]),
            positional: &[
                &["file_path"],
                &["file_path", "start_line"],
                &["file_path", "start_line", "end_line"],
            ],
            example: "vbacli ctx.read_window Main.bas 1 20",
        },
        Command {
            id: "ctx.search_text",
            summary: "Search module text, case-insensitive by default as VBA is, filtered by syntax (code, comments, strings, identifiers, declarations, invocations).",
            mutates: false,
            params: with_workspace(vec![
                s("pattern", "Text or regex to find.").alias(&["query"]),
                strs("patterns", "Several patterns in one call."),
                s("mode", "literal (default) or regex.").one_of(&["literal", "regex"]),
                s("syntax_filter", "Where a match must start (default any).").one_of(&[
                    "any",
                    "code",
                    "comments",
                    "strings",
                    "identifiers",
                    "declarations",
                    "invocations",
                ]),
                b("whole_word", "Match whole words only."),
                b("case_sensitive", "Match case (default false)."),
                s("module", "Search one module (name or file).").alias(&["file_path", "file"]),
                i("max_results", "Maximum matches (default 100)."),
            ]),
            positional: &[&["pattern"]],
            example: "vbacli ctx.search_text LinePrice --syntax-filter invocations",
        },
        Command {
            id: "diag.get_diagnostics",
            summary: "The compiler's diagnostics: every module's syntax errors, then the project's first compile error, as Debug > Compile reports it.",
            mutates: false,
            params: with_workspace(vec![
                s(
                    "module",
                    "Only diagnostics located in this module (name or file).",
                )
                .alias(&["file_path", "file"]),
                b(
                    "all",
                    "Every compile error the binder finds, not only the first that Debug > Compile shows (default false).",
                ),
                i("max_diagnostics", "Maximum diagnostics (default 50)."),
            ]),
            positional: &[&[], &["module"]],
            example: "vbacli diag.get_diagnostics",
        },
        Command {
            id: "nav.find_symbol",
            summary: "What a symbol or the name at file/line/column is: kind, declaration as written, definition location (library members are external).",
            mutates: false,
            params: with_workspace(symbol_anchor()),
            positional: &[&["symbol"], &["file_path", "line", "column"]],
            example: "vbacli nav.find_symbol Main.bas 10 49",
        },
        Command {
            id: "nav.find_references",
            summary: "Every use of a declaration, found by the compiler's name resolution (not text matching), with the member each is in.",
            mutates: false,
            params: with_workspace(
                [
                    symbol_anchor(),
                    vec![
                        b(
                            "include_declaration",
                            "Include the declaration itself (default false).",
                        ),
                        i("max_results", "Maximum references (default 200)."),
                    ],
                ]
                .concat(),
            ),
            positional: &[&["symbol"], &["file_path", "line", "column"]],
            example: "vbacli nav.find_references Pricing.LinePrice",
        },
        Command {
            id: "nav.call_hierarchy",
            summary: "Who uses a declaration (incoming: the members whose code names it, with sites) and what a procedure calls (outgoing), to max_depth levels.",
            mutates: false,
            params: with_workspace(
                [
                    symbol_anchor(),
                    vec![
                        s("direction", "incoming, outgoing or both (default both).")
                            .one_of(&["incoming", "outgoing", "both"]),
                        i("max_depth", "Levels to follow, 1-4 (default 1)."),
                    ],
                ]
                .concat(),
            ),
            positional: &[&["symbol"], &["file_path", "line", "column"]],
            example: "vbacli nav.call_hierarchy Pricing.LinePrice --direction incoming --max-depth 3",
        },
        Command {
            id: "ctx.symbol_context",
            summary: "One call: a declaration's source, its references and the members using it, what it calls, and its module's diagnostics.",
            mutates: false,
            params: with_workspace(
                [
                    symbol_anchor(),
                    vec![
                        i(
                            "max_definition_lines",
                            "Lines of each definition (default 60).",
                        ),
                        i("max_references", "Maximum references (default 50)."),
                    ],
                ]
                .concat(),
            ),
            positional: &[&["symbol"], &["file_path", "line", "column"]],
            example: "vbacli ctx.symbol_context Order.AddLine",
        },
        Command {
            id: "ctx.completions",
            summary: "The names the compiler accepts at a caret: after `x.` the members of x's type (project classes, VBA library, type libraries), after As/New the types, else every name in scope.",
            mutates: false,
            params: with_workspace(vec![
                s("file_path", "Module file or module name.").req().alias(&["file", "module"]),
                i("line", "1-based file line of the caret.").req(),
                i("column", "1-based column of the caret (after the `.` for members).").req(),
                s("prefix", "Only names starting with this (case-insensitive)."),
                i("max_results", "Maximum names (default 100)."),
            ]),
            positional: &[&["file_path", "line", "column"]],
            example: "vbacli ctx.completions Main.bas 8 11",
        },
        Command {
            id: "query.batch",
            summary: "Several read-only commands on the same workspace in one call; each result has its own ok, data or errors, and execute_ms.",
            mutates: false,
            params: with_workspace(vec![
                Param::new(
                    "queries",
                    Ty::ObjList,
                    "[{command_id, input}] of read-only commands; input omits workspace_path.",
                )
                .req(),
                b("continue_on_error", "Run the rest after a failed query (default true)."),
            ]),
            positional: &[&[]],
            example: "vbacli query.batch --input '{\"queries\":[{\"command_id\":\"ctx.outline\",\"input\":{\"module\":\"Main\"}},{\"command_id\":\"diag.get_diagnostics\"}]}'",
        },
        Command {
            id: "edit.rename_symbol",
            summary: "Rename a declaration and every use, checked first (every renamed name must still resolve to it, nothing else may start to, and a project that compiled must still compile). Dry run unless apply=true.",
            mutates: true,
            params: with_workspace(
                [
                    symbol_anchor(),
                    vec![
                        s("new_name", "The new name.").req(),
                        b("apply", "Write the files (default false: report the edits only)."),
                        i("max_diagnostics", "Maximum diagnostics after the edit (default 20)."),
                    ],
                ]
                .concat(),
            ),
            positional: &[&["symbol", "new_name"], &["file_path", "line", "column", "new_name"]],
            example: "vbacli edit.rename_symbol Pricing.LinePrice LineAmount --apply",
        },
        Command {
            id: "edit.transaction",
            summary: "Atomic text edits across module files: all operations or none, SHA-256 preconditions, LF text matched against CRLF files, the compiler's diagnostics after the edit. apply=false is a dry run.",
            mutates: true,
            params: with_workspace(vec![
                Param::new(
                    "operations",
                    Ty::ObjList,
                    "Ordered edits, each {kind, ...}: replace_text {file_path, old_text, new_text, replace_all?}; insert_text {file_path, anchor_text, insert_text, position: before|after}; replace_span {file_path, start_line, start_column, end_line, end_column, new_text, expected_text?}; set_content {file_path, new_content}; replace_member {symbol, new_text, member_kind?}; insert_member {file_path, new_text, after?|before?: symbol}; delete_member {symbol, member_kind?}. Any may add expected_sha256. file_path takes a module name too.",
                )
                .req(),
                Param::new(
                    "expected_file_hashes",
                    Ty::Obj,
                    "{file or module: sha256} the files must still have.",
                ),
                b("apply", "Write the files (default true)."),
                b(
                    "pretty_list",
                    "Pretty-list the changed lines as the VBE lists code given to it: keyword case, spacing, and one spelling per name, a declaration re-casing its name in every module (default true).",
                ),
                b("include_diagnostics", "Compile after the edit and report (default true)."),
                i("max_diagnostics", "Maximum diagnostics after the edit (default 20)."),
            ]),
            positional: &[&[]],
            example: "vbacli edit.transaction --input '{\"operations\":[{\"kind\":\"replace_text\",\"file_path\":\"Pricing\",\"old_text\":\"0.2\",\"new_text\":\"0.21\"}]}'",
        },
    ]
}

pub fn commands() -> &'static [Command] {
    static CATALOG: OnceLock<Vec<Command>> = OnceLock::new();
    CATALOG.get_or_init(build)
}

/// A command by id; `nav_find_references` and `nav-find-references` name
/// `nav.find_references` too.
pub fn find(id: &str) -> Option<&'static Command> {
    let wanted = normalize_id(id);
    commands().iter().find(|c| normalize_id(c.id) == wanted)
}

fn normalize_id(id: &str) -> String {
    id.trim()
        .to_ascii_lowercase()
        .replace(['_', '-'], "")
        .replace('.', "")
}

fn param<'a>(command: &'a Command, name: &str) -> Option<&'a Param> {
    let name = name.replace('-', "_");
    command
        .params
        .iter()
        .find(|p| p.name == name || p.aliases.iter().any(|a| *a == name))
}

/// The input with aliases resolved to parameter names and values checked
/// against their types; strings are accepted for numbers, booleans and
/// lists (comma-separated), as a CLI or a loose client sends them.
pub fn normalize_input(
    command: &Command,
    input: &Value,
) -> Result<Map<String, Value>, CommandError> {
    let empty = Map::new();
    let object = match input {
        Value::Object(map) => map,
        Value::Null => &empty,
        _ => return Err(CommandError::invalid("input must be a JSON object")),
    };
    let mut out = Map::new();
    for (key, value) in object {
        let Some(p) = param(command, key) else {
            return Err(CommandError::invalid(format!(
                "unknown parameter `{key}` for {}; parameters: {}",
                command.id,
                command
                    .params
                    .iter()
                    .map(|p| match p.aliases {
                        [] => p.name.to_string(),
                        aliases => format!("{} (or {})", p.name, aliases.join(", ")),
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        };
        if value.is_null() {
            continue;
        }
        let value = coerce(p, value)?;
        out.insert(p.name.to_string(), value);
    }
    for p in &command.params {
        if p.required && !out.contains_key(p.name) {
            return Err(CommandError::invalid(format!(
                "{} needs `{}` ({})",
                command.id, p.name, p.doc
            )));
        }
    }
    Ok(out)
}

fn coerce(p: &Param, value: &Value) -> Result<Value, CommandError> {
    let bad =
        || CommandError::invalid(format!("`{}` must be {}, not {value}", p.name, p.ty.name()));
    let value = match p.ty {
        Ty::Str => match value {
            Value::String(_) => value.clone(),
            Value::Number(n) => json!(n.to_string()),
            _ => return Err(bad()),
        },
        Ty::Int => match value {
            Value::Number(n) if n.is_i64() => value.clone(),
            Value::String(text) => json!(text.trim().parse::<i64>().map_err(|_| bad())?),
            _ => return Err(bad()),
        },
        Ty::Bool => match value {
            Value::Bool(_) => value.clone(),
            Value::String(text) => match text.trim().to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" | "" => json!(true),
                "false" | "0" | "no" => json!(false),
                _ => return Err(bad()),
            },
            _ => return Err(bad()),
        },
        Ty::StrList => match value {
            Value::Array(items) if items.iter().all(Value::is_string) => value.clone(),
            Value::String(text) => json!(
                text.split(',')
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .collect::<Vec<_>>()
            ),
            _ => return Err(bad()),
        },
        Ty::Obj => match value {
            Value::Object(_) => value.clone(),
            Value::String(text) => serde_json::from_str(text).map_err(|_| bad())?,
            _ => return Err(bad()),
        },
        Ty::ObjList => match value {
            Value::Array(items) if items.iter().all(Value::is_object) => value.clone(),
            Value::Object(_) => json!([value]),
            Value::String(text) => serde_json::from_str(text).map_err(|_| bad())?,
            _ => return Err(bad()),
        },
    };
    if !p.values.is_empty() {
        let text = value.as_str().unwrap_or_default();
        let Some(canonical) = p.values.iter().find(|v| v.eq_ignore_ascii_case(text)) else {
            return Err(CommandError::invalid(format!(
                "`{}` must be one of {}, not `{text}`",
                p.name,
                p.values.join(", ")
            )));
        };
        return Ok(json!(canonical));
    }
    Ok(value)
}

/// A JSON Schema for a command's input, optionally limited to some
/// parameters and without descriptions (to keep MCP tool lists small).
pub fn input_schema(command: &Command, only: Option<&[&str]>, descriptions: bool) -> Value {
    let mut properties = Map::new();
    let mut required = Vec::new();
    for p in &command.params {
        if only.is_some_and(|names| !names.contains(&p.name)) {
            continue;
        }
        let mut schema = match p.ty {
            Ty::Str => json!({"type": "string"}),
            Ty::Int => json!({"type": "integer"}),
            Ty::Bool => json!({"type": "boolean"}),
            Ty::StrList => json!({"type": "array", "items": {"type": "string"}}),
            Ty::Obj => json!({"type": "object"}),
            Ty::ObjList => json!({"type": "array", "items": {"type": "object"}}),
        };
        if !p.values.is_empty() {
            schema["enum"] = json!(p.values);
        }
        if descriptions {
            schema["description"] = json!(p.doc);
        }
        properties.insert(p.name.to_string(), schema);
        if p.required {
            required.push(p.name);
        }
    }
    let mut schema = json!({"type": "object", "properties": properties});
    if !required.is_empty() {
        schema["required"] = json!(required);
    }
    schema
}

/// `describe-command` output.
pub fn describe(command: &Command) -> Value {
    json!({
        "id": command.id,
        "summary": command.summary,
        "mutates_state": command.mutates,
        "params": command.params.iter().map(|p| {
            let mut entry = json!({
                "name": p.name,
                "type": p.ty.name(),
                "required": p.required,
                "description": p.doc,
            });
            if !p.values.is_empty() {
                entry["enum"] = json!(p.values);
            }
            if !p.aliases.is_empty() {
                entry["aliases"] = json!(p.aliases);
            }
            entry
        }).collect::<Vec<_>>(),
        "positional": command.positional,
        "example": command.example,
    })
}

/// `list-commands` output.
pub fn list(ids_only: bool) -> Value {
    if ids_only {
        json!({
            "total": commands().len(),
            "command_ids": commands().iter().map(|c| c.id).collect::<Vec<_>>(),
        })
    } else {
        json!({
            "total": commands().len(),
            "commands": commands().iter().map(|c| json!({
                "id": c.id,
                "summary": c.summary,
                "mutates_state": c.mutates,
            })).collect::<Vec<_>>(),
        })
    }
}
