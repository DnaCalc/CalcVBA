//! Diagnostics: the compiler's own, in file coordinates.

use calcvba_language_service::{DiagnosticSeverity, ModuleId};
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

/// Every diagnostic of every project in the workspace.
pub(crate) fn collect(session: &Session) -> Vec<Found> {
    let mut out = Vec::new();
    for project in &session.projects {
        for d in session.ws.diagnostics(*project) {
            let mut entry = json!({
                "severity": d.diagnostic.severity.as_str(),
                "code": d.diagnostic.code.as_str(),
                "message": d.diagnostic.message,
                "project": session.ws.project_name(*project),
            });
            if let Some(number) = d.diagnostic.vba_error_number {
                entry["vba_error"] = json!(number);
            }
            match (d.module, d.range) {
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
            out.push(Found {
                module: d.module,
                severity: d.diagnostic.severity,
                json: entry,
            });
        }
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
    let mut found = collect(session);
    if let Some(module) = module {
        found.retain(|d| d.module == Some(module));
    }
    let max = args.int("max_diagnostics").unwrap_or(50).max(1) as usize;
    let mut data = summary(&found, max);
    data["note"] = json!(
        "Each module's syntax errors, then the first compile error of each project, as Debug > Compile stops at it; fix and re-run to see the next."
    );
    Ok(data)
}
