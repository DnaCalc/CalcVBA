//! Diagnostics: the compiler's own, in file coordinates.

use calcvba_language_service::{Diagnostic, DiagnosticSeverity, ModuleId, ProjectId, TextRange};
use serde_json::{Value, json};

use super::Args;
use crate::envelope::CommandError;
use crate::session::Session;

/// A diagnostic as agents see it.
pub(crate) struct Found {
    pub module: Option<ModuleId>,
    pub severity: DiagnosticSeverity,
    pub json: Value,
}

/// A diagnostic as agents see it, located in file coordinates.
pub(crate) fn found(
    session: &Session,
    project: ProjectId,
    module: Option<ModuleId>,
    range: Option<TextRange>,
    diagnostic: &Diagnostic,
) -> Found {
    let mut entry = json!({
        "severity": diagnostic.severity.as_str(),
        "code": diagnostic.code.as_str(),
        "message": diagnostic.message,
        "project": session.ws.project_name(project),
    });
    if let Some(number) = diagnostic.vba_error_number {
        entry["vba_error"] = json!(number);
    }
    match (module, range) {
        (Some(module), Some(range)) => {
            let location = session.location(module, range);
            for key in ["module", "file", "line", "column", "end_line", "end_column"] {
                entry[key] = location[key].clone();
            }
            entry["line_text"] = json!(session.line_text_at(module, range.start).trim());
        }
        (Some(module), None) => {
            entry["module"] = json!(session.qualified_module(module));
            entry["file"] = session.file_display(module);
        }
        _ => {}
    }
    Found {
        module,
        severity: diagnostic.severity,
        json: entry,
    }
}

/// Errors a name from a library this tool cannot load would raise.
const LIBRARY_NAME_CODES: &[&str] = &[
    "BIND-E-UNRESOLVED-NAME",
    "BIND-E-METHOD-OR-DATA-MEMBER-NOT-FOUND",
    "BIND-E-USER-DEFINED-TYPE-NOT-DEFINED",
    "BIND-E-VARIABLE-NOT-DEFINED",
    "BIND-E-SUB-OR-FUNCTION-NOT-DEFINED",
];

/// Mark the errors of `project` that may name a member of a library this
/// tool cannot load (they need not be errors in Office).
fn mark_library_names(session: &Session, project: ProjectId, found: &mut [Found]) {
    if session.unavailable_libraries(project).is_empty() {
        return;
    }
    for d in found {
        if d.json["code"]
            .as_str()
            .is_some_and(|c| LIBRARY_NAME_CODES.contains(&c))
        {
            d.json["possible_library_name"] = json!(true);
        }
    }
}

/// Every diagnostic of every project in the workspace, as Debug > Compile
/// reports them: each module's syntax error, then the first compile error.
pub(crate) fn collect(session: &Session) -> Vec<Found> {
    let mut out = Vec::new();
    for project in &session.projects {
        let start = out.len();
        for d in session.ws.compile_diagnostics(*project) {
            out.push(found(session, *project, d.module, d.range, &d.diagnostic));
        }
        mark_library_names(session, *project, &mut out[start..]);
    }
    out
}

/// The editor diagnostics, including errors the binder finds after recovery.
pub(crate) fn collect_all(session: &Session) -> Vec<Found> {
    let mut out = Vec::new();
    for project in &session.projects {
        let start = out.len();
        for d in session.ws.diagnostics(*project) {
            out.push(found(session, *project, d.module, d.range, &d.diagnostic));
        }
        mark_library_names(session, *project, &mut out[start..]);
    }
    out
}

/// `error_count`, `warning_count` and up to `max` diagnostics.
pub(crate) fn summary(found: &[Found], max: usize) -> Value {
    let errors = found
        .iter()
        .filter(|d| d.severity == DiagnosticSeverity::Error)
        .count();
    let warnings = found
        .iter()
        .filter(|d| d.severity == DiagnosticSeverity::Warning)
        .count();
    json!({
        "error_count": errors,
        "warning_count": warnings,
        "diagnostics": found.iter().take(max).map(|d| d.json.clone()).collect::<Vec<_>>(),
    })
}

pub fn get_diagnostics(session: &mut Session, args: &Args) -> Result<Value, CommandError> {
    let module = match args.str("module") {
        Some(name) => Some(session.find_module(name)?),
        None => None,
    };
    let all = args.flag("all", false);
    let mut found = if all {
        collect_all(session)
    } else {
        collect(session)
    };
    if let Some(module) = module {
        found.retain(|d| d.module == Some(module));
    }
    let max = args.int("max_diagnostics").unwrap_or(50).max(1) as usize;
    let mut data = summary(&found, max);
    let unavailable: Vec<String> = session
        .projects
        .iter()
        .flat_map(|p| session.unavailable_libraries(*p))
        .collect();
    data["note"] = json!(if all {
        "Editor diagnostics (all=true) include recovered syntax and binding errors. Debug > Compile stops at the first compile error."
    } else {
        "Each module's syntax errors, then the first compile error of each project, as Debug > Compile stops at it; fix and re-run to see the next, or pass all=true."
    });
    if !unavailable.is_empty() {
        data["unavailable_libraries"] = json!(unavailable);
        data["library_note"] = json!(
            "These libraries cannot be loaded here, so names from them do not bind: an error marked possible_library_name may name one of their members and compile in Office. Check new_errors after an edit instead."
        );
    }
    Ok(data)
}
