//! Rename a declaration and every use of it. The rename is the language
//! service's (`Solution::rename_symbol`, the one calcvba-service's
//! `edit.rename` answers from): the sites the binder binds to the
//! declaration, its `Attribute Name.VB_...` lines, and the checks that refuse
//! a name that does not parse, adds a compile error or changes what any name
//! binds to. This command finds the symbol, shows the edits in file
//! coordinates and writes them through the edit transaction.

use std::collections::BTreeMap;

use calcvba_language_service::{ModuleId, RenameError, TextEdit};
use serde_json::{Value, json};

use super::edit::{commit, not_editable};
use super::{Args, diag, nav};
use crate::envelope::{CommandError, code};
use crate::semantic::{self, kind_name};
use crate::session::{Session, text_lines};

fn refused(reason: &str, message: impl Into<String>, key: &str) -> CommandError {
    CommandError::new(code::RENAME_REFUSED, message)
        .with_details(json!({"reason": reason, "key": key}))
}

/// The file texts `edits` make, by module.
fn file_texts(
    session: &Session,
    edits: &[TextEdit],
) -> Result<BTreeMap<ModuleId, String>, CommandError> {
    let mut by_module: BTreeMap<ModuleId, Vec<&TextEdit>> = BTreeMap::new();
    for edit in edits {
        by_module.entry(edit.module).or_default().push(edit);
    }
    let mut out = BTreeMap::new();
    for (module, module_edits) in by_module {
        let file = session
            .file(module)
            .ok_or_else(|| not_editable(session, module))?;
        let mut text = file.text.clone();
        for edit in module_edits.iter().rev() {
            let (Some(start), Some(end)) = (
                session.file_offset(module, edit.range.start),
                session.file_offset(module, edit.range.end),
            ) else {
                return Err(not_editable(session, module));
            };
            text.replace_range(start..end, &edit.new_text);
        }
        out.insert(module, text);
    }
    Ok(out)
}

/// The refusal for `error`, in this tool's words and file coordinates.
fn refusal(
    session: &mut Session,
    error: RenameError,
    symbol: &calcvba_bind::SemanticSymbol,
    key: &str,
) -> CommandError {
    match error {
        RenameError::NotRenamable if semantic::module_of(session, symbol).is_some() => refused(
            "not_renamable",
            "a module is renamed by its file and `Attribute VB_Name`; rename those, then its uses",
            key,
        ),
        RenameError::NotRenamable => refused(
            "not_renamable",
            format!(
                "`{}` ({}) is not declared in this workspace's source",
                symbol.name,
                kind_name(symbol)
            ),
            key,
        ),
        RenameError::InvalidName(message) => refused("invalid_name", message, key),
        RenameError::Conflict(message) => refused("conflict", message, key),
        RenameError::BreaksCompile {
            message,
            new_errors,
            edits,
        } => {
            // Place the errors in the renamed files.
            let new_errors = match file_texts(session, &edits) {
                Ok(texts) => {
                    let originals: Vec<(ModuleId, String)> = texts
                        .keys()
                        .filter_map(|m| session.file(*m).map(|f| (*m, f.text.clone())))
                        .collect();
                    for (module, text) in texts {
                        session.set_file_text(module, text);
                    }
                    let found: Vec<Value> = new_errors
                        .iter()
                        .filter_map(|d| {
                            let project = d.module.and_then(|m| session.ws.module_project(m))?;
                            Some(
                                diag::found(session, project, d.module, d.range, &d.diagnostic)
                                    .json,
                            )
                        })
                        .collect();
                    for (module, text) in originals {
                        session.set_file_text(module, text);
                    }
                    found
                }
                Err(_) => Vec::new(),
            };
            refused("breaks_compile", message, key).with_details(
                json!({"reason": "breaks_compile", "key": key, "new_errors": new_errors}),
            )
        }
    }
}

pub fn rename_symbol(session: &mut Session, args: &Args) -> Result<Value, CommandError> {
    let new_name = args.str("new_name").unwrap_or_default().to_string();
    let anchor = nav::anchor(session, args)?;
    let symbol = nav::target_symbol(session, &anchor)?;
    let key = symbol.key.as_str().to_string();
    // The key names its project as the anchor's project does.
    let renamed = match session.ws.module_project(anchor.module) {
        Some(project) => session.ws.rename_symbol_in(project, &key, &new_name),
        None => session.ws.rename_symbol(&key, &new_name),
    };
    let plan = match renamed {
        Ok(plan) => plan,
        Err(error) => return Err(refusal(session, error, &symbol, &key)),
    };
    let new_texts = file_texts(session, &plan.edits)?;

    // A rename keeps line numbers: show each edited line once, as it
    // becomes, with the columns edited on it.
    let mut changes = Vec::new();
    for (module, text) in &new_texts {
        let lines: Vec<&str> = text_lines(text).collect();
        let mut edited_lines: Vec<Value> = Vec::new();
        for edit in plan.edits.iter().filter(|e| e.module == *module) {
            let site = session.location(*module, edit.range);
            if let Some(last) = edited_lines.last_mut()
                && last["line"] == site["line"]
            {
                if let Some(columns) = last["columns"].as_array_mut() {
                    columns.push(site["column"].clone());
                }
                continue;
            }
            let line = site["line"].as_u64().unwrap_or(1) as usize;
            edited_lines.push(json!({
                "line": site["line"],
                "columns": [site["column"]],
                "text": session.line_text_at(*module, edit.range.start).trim(),
                "after": lines.get(line - 1).map(|l| l.trim()).unwrap_or(""),
            }));
        }
        changes.push(json!({
            "module": session.qualified_module(*module),
            "file": session.file_display(*module),
            "edits": edited_lines,
        }));
    }
    let late_bound: Vec<Value> = plan
        .late_bound
        .iter()
        .map(|l| {
            let mut site = session.location(l.module, l.range);
            site["text"] = json!(session.line_text_at(l.module, l.range.start).trim());
            site
        })
        .collect();

    let apply = args.flag("apply", false);
    let max = args.int("max_diagnostics").unwrap_or(20).max(1) as usize;
    let mut outcome = commit(session, new_texts, apply, true, max, true)?;
    outcome["symbol"] = json!(
        anchor
            .decls
            .first()
            .map(|d| d.symbol(session))
            .unwrap_or_else(|| key.clone())
    );
    outcome["key"] = json!(key);
    outcome["old_name"] = json!(plan.old_name);
    outcome["new_name"] = json!(new_name);
    outcome["edit_count"] = json!(plan.edits.len());
    outcome["changes"] = json!(changes);
    if !late_bound.is_empty() {
        outcome["late_bound_uses"] = json!(late_bound);
        outcome["note"] = json!(
            "late_bound_uses call a member of this name on an Object or Variant at run time; they are not renamed"
        );
    }
    Ok(outcome)
}
