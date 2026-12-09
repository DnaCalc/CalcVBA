//! `workspace.info`: what was loaded.

use serde_json::{Value, json};

use super::Args;
use super::diag;
use crate::envelope::CommandError;
use crate::session::{Session, Target, display_path, text_lines};

pub fn workspace_info(session: &mut Session, _args: &Args) -> Result<Value, CommandError> {
    let found = diag::collect(session);
    let mut projects = Vec::new();
    for project in &session.projects {
        let modules: Vec<Value> = session
            .modules()
            .into_iter()
            .filter(|m| session.ws.module_project(*m) == Some(*project))
            .map(|module| {
                let errors = found
                    .iter()
                    .filter(|d| {
                        d.module == Some(module)
                            && d.severity == calcvba_language_service::DiagnosticSeverity::Error
                    })
                    .count();
                let mut entry = json!({
                    "name": session.module_name(module),
                    "kind": session.module_kind_name(module),
                    "file": session.file_display(module),
                    "lines": session.file(module).map(|f| text_lines(&f.text).count()),
                    "sha256": session.file(module).map(|f| f.sha256()),
                });
                if session.file(module).is_none() {
                    entry["editable"] = json!(false);
                }
                if errors > 0 {
                    entry["errors"] = json!(errors);
                }
                entry
            })
            .collect();
        let mut entry = json!({
            "name": session.ws.project_name(*project),
            "modules": modules,
        });
        let unavailable = session.unavailable_libraries(*project);
        if !unavailable.is_empty() {
            entry["unavailable_libraries"] = json!(unavailable);
        }
        projects.push(entry);
    }
    let errors = found
        .iter()
        .filter(|d| d.severity == calcvba_language_service::DiagnosticSeverity::Error)
        .count();
    Ok(json!({
        "workspace": display_path(session.target.path()),
        "kind": match session.target { Target::ProjectFile(_) => "project_file", Target::Folder(_) => "folder", Target::OfficeFile(_) => "office_file" },
        "projects": projects,
        "error_count": errors,
    }))
}
