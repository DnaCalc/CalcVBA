//! Diagnostics: the compiler's own, in file coordinates.

use calcvba_diagnostics::DiagnosticPhase;
use calcvba_language_service::{Diagnostic, DiagnosticSeverity, ModuleId, ProjectId, TextRange};
use calcvba_symbol::CatalogTypeLibResolver;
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
fn found(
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

/// Every diagnostic of every project in the workspace, as Debug > Compile
/// reports them: each module's syntax error, then the first compile error.
pub(crate) fn collect(session: &Session) -> Vec<Found> {
    let mut out = Vec::new();
    for project in &session.projects {
        for d in session.ws.compile_diagnostics(*project) {
            out.push(found(session, *project, d.module, d.range, &d.diagnostic));
        }
    }
    out
}

/// Every compile error the binder finds in each project, past the first
/// (`calcvba_bind::analyze_program`). A project with a syntax error reports
/// its syntax errors only, as nothing past them binds.
pub(crate) fn collect_all(session: &Session) -> Vec<Found> {
    let mut out = Vec::new();
    for project in &session.projects {
        let first = session.ws.compile_diagnostics(*project);
        if first
            .iter()
            .any(|d| d.diagnostic.phase == DiagnosticPhase::Syntax)
        {
            for d in first {
                out.push(found(session, *project, d.module, d.range, &d.diagnostic));
            }
            continue;
        }
        let model = calcvba_bind::analyze_program(
            &session.ws.compiler_manifest(*project),
            &CatalogTypeLibResolver,
            session.ws.portability_mode(*project),
        );
        for error in &model.errors {
            let (module, range) = match &error.site {
                Some(site) => {
                    let module = session.ws.module_by_name(*project, &site.module);
                    let range =
                        module.map(|m| name_range(session, m, site.span.start, site.span.end));
                    (module, range)
                }
                None => (None, None),
            };
            out.push(found(
                session,
                *project,
                module,
                range,
                &error.to_diagnostic(),
            ));
        }
    }
    out
}

/// A site's span, or the name starting at an empty one.
fn name_range(session: &Session, module: ModuleId, start: u32, end: u32) -> TextRange {
    if end > start {
        return TextRange::new(start, end);
    }
    let text = session.ws.module_text(module).unwrap_or("");
    let rest = text.get(start as usize..).unwrap_or("");
    let len = rest
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    TextRange::new(start, start + len as u32)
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
    data["note"] = json!(if all {
        "Every compile error the binder finds (all=true); the VBE's Debug > Compile stops at the first. A project with a syntax error lists its syntax errors only."
    } else {
        "Each module's syntax errors, then the first compile error of each project, as Debug > Compile stops at it; fix and re-run to see the next, or pass all=true."
    });
    Ok(data)
}
