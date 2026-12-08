//! Rename a declaration and every use of it, from the binder's semantic
//! model: the sites are the declaration and every name the compiler binds to
//! it (a `For` counter and the name after `Next` included). Before anything is
//! written the renamed texts are bound again, and the rename is refused when
//! the new name does not parse, adds a compile error, or changes what any
//! name in the workspace binds to.

use std::collections::{BTreeMap, BTreeSet};

use calcvba_bind::SemanticSymbol;
use calcvba_language_service::{Location, ModuleId, TextEdit, TextRange};
use calcvba_symbol::model::fold_identifier;
use regex::RegexBuilder;
use serde_json::{Value, json};

use super::edit::{commit, not_editable};
use super::{Args, diag, nav};
use crate::envelope::{CommandError, code};
use crate::semantic::{self, kind_name};
use crate::session::Session;

fn refused(reason: &str, message: impl Into<String>, key: &str) -> CommandError {
    CommandError::new(code::RENAME_REFUSED, message)
        .with_details(json!({"reason": reason, "key": key}))
}

/// A VBA identifier: a letter, then letters, digits and underscores, at most
/// 255 characters. Whether a keyword may be the name is left to the parser.
fn validate_identifier(name: &str, key: &str) -> Result<(), CommandError> {
    let mut chars = name.chars();
    let valid = chars.next().is_some_and(char::is_alphabetic)
        && chars.all(|c| c.is_alphanumeric() || c == '_');
    if !valid {
        return Err(refused(
            "invalid_name",
            format!("`{name}` is not a valid identifier"),
            key,
        ));
    }
    if name.chars().count() > 255 {
        return Err(refused(
            "invalid_name",
            "an identifier has at most 255 characters",
            key,
        ));
    }
    Ok(())
}

/// The name within a bound token: past a `[` and before a `]` or a
/// type-declaration character.
fn name_part(session: &Session, location: &Location) -> TextRange {
    let text = session.ws.module_text(location.module).unwrap_or("");
    let token = text
        .get(location.range.start as usize..location.range.end as usize)
        .unwrap_or("");
    let lead = u32::from(token.starts_with('['));
    let len = token[lead as usize..]
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(token.len() - lead as usize) as u32;
    TextRange::new(
        location.range.start + lead,
        location.range.start + lead + len,
    )
}

/// `Attribute <name>.VB_...` lines of a module-level member (they name it
/// inside its procedure or after its declaration).
fn attribute_sites(session: &Session, module: ModuleId, name: &str) -> Vec<TextRange> {
    let text = session.ws.module_text(module).unwrap_or("");
    let Ok(pattern) = RegexBuilder::new(&format!(
        r"(?m)^[ \t]*Attribute[ \t]+({})\.VB_",
        regex::escape(name)
    ))
    .case_insensitive(true)
    .build() else {
        return Vec::new();
    };
    pattern
        .captures_iter(text)
        .filter_map(|c| c.get(1))
        .map(|m| TextRange::new(m.start() as u32, m.end() as u32))
        .collect()
}

/// Every name the binder bound in the workspace's own modules: the symbol key
/// at each name's start.
fn bound_names(session: &Session) -> BTreeMap<(ModuleId, u32), String> {
    let mut out = BTreeMap::new();
    for &project in &session.projects {
        let model = session.model(project);
        for reference in &model.references {
            if let Some(module) = semantic::location_module(session, &reference.location) {
                out.insert(
                    (module, reference.location.span.start),
                    reference.symbol.as_str().to_string(),
                );
            }
        }
    }
    out
}

/// A key after the rename: the renamed symbol's own key and the keys under
/// it (its parameters and locals, a property accessor's scope).
fn renamed_key(key: &str, old: &str, new: &str) -> String {
    if key == old {
        return new.to_string();
    }
    for separator in ['.', ' '] {
        if let Some(rest) = key.strip_prefix(old)
            && rest.starts_with(separator)
        {
            return format!("{new}{rest}");
        }
    }
    key.to_string()
}

/// Where `offset` of `module` moves to once `edits` are made.
fn moved(edits: &[TextEdit], module: ModuleId, offset: u32) -> u32 {
    let mut shift: i64 = 0;
    for edit in edits.iter().filter(|e| e.module == module) {
        if edit.range.end <= offset {
            shift += edit.new_text.len() as i64 - i64::from(edit.range.len());
        }
    }
    (i64::from(offset) + shift) as u32
}

fn place(session: &Session, module: ModuleId, offset: u32) -> String {
    let (line, column) = session.file_position(module, offset);
    format!("{}:{line}:{column}", session.module_name(module))
}

/// The renamed project, bound again: refuse when a name no longer parses, a
/// compile error is added or any name binds to something else.
fn check(
    session: &mut Session,
    symbol: &SemanticSymbol,
    new_key: &str,
    new_name: &str,
    edits: &[TextEdit],
    new_texts: &BTreeMap<ModuleId, String>,
) -> Result<(), CommandError> {
    let key = symbol.key.as_str();
    let edited: BTreeSet<ModuleId> = edits.iter().map(|e| e.module).collect();
    let syntax_errors = |session: &Session, module: ModuleId| {
        session
            .ws
            .module_parse(module)
            .map(|p| {
                p.parse
                    .errors()
                    .iter()
                    .map(|e| e.message.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };
    let syntax_before: BTreeMap<ModuleId, usize> = edited
        .iter()
        .map(|m| (*m, syntax_errors(session, *m).len()))
        .collect();
    let names_before = bound_names(session);
    let errors_before = diag::collect_all(session);

    let mut originals = BTreeMap::new();
    for (module, text) in new_texts {
        let file = session
            .file(*module)
            .ok_or_else(|| not_editable(session, *module))?;
        originals.insert(*module, file.text.clone());
        session.set_file_text(*module, text.clone());
    }
    let mut syntax_after = None;
    for module in &edited {
        let errors = syntax_errors(session, *module);
        if errors.len() > syntax_before[module] {
            syntax_after = errors.into_iter().next();
            break;
        }
    }
    let names_after = bound_names(session);
    let errors_after = diag::collect_all(session);
    for (module, text) in originals {
        session.set_file_text(module, text);
    }

    if let Some(message) = syntax_after {
        return Err(refused(
            "invalid_name",
            format!("`{new_name}` cannot be used as this name: {message}"),
            key,
        ));
    }
    let added = super::edit::introduced(&errors_before, &errors_after);
    if let Some(first) = added.first() {
        return Err(refused(
            "breaks_compile",
            format!(
                "the project would no longer compile: {} ({}:{})",
                first["message"].as_str().unwrap_or_default(),
                first["module"].as_str().unwrap_or("?"),
                first["line"]
            ),
            key,
        )
        .with_details(json!({"reason": "breaks_compile", "key": key, "new_errors": added})));
    }
    let expected: BTreeMap<(ModuleId, u32), String> = names_before
        .iter()
        .map(|((module, offset), k)| {
            (
                (*module, moved(edits, *module, *offset)),
                renamed_key(k, key, new_key),
            )
        })
        .collect();
    for ((module, offset), k) in &expected {
        match names_after.get(&(*module, *offset)) {
            Some(found) if found == k => {}
            found => {
                return Err(refused(
                    "conflict",
                    format!(
                        "`{}` at {} would bind to {} instead of {k}",
                        new_name,
                        place(session, *module, *offset),
                        found.map_or("nothing", String::as_str)
                    ),
                    key,
                ));
            }
        }
    }
    if let Some(((module, offset), k)) = names_after
        .iter()
        .find(|(at, _)| !expected.contains_key(at))
    {
        return Err(refused(
            "conflict",
            format!(
                "a name at {} would start binding to {k}",
                place(session, *module, *offset)
            ),
            key,
        ));
    }
    Ok(())
}

pub fn rename_symbol(session: &mut Session, args: &Args) -> Result<Value, CommandError> {
    let new_name = args.str("new_name").unwrap_or_default().to_string();
    let anchor = nav::anchor(session, args)?;
    let symbol = nav::target_symbol(session, &anchor)?;
    let key = symbol.key.as_str().to_string();
    validate_identifier(&new_name, &key)?;
    if semantic::module_of(session, &symbol).is_some() || kind_name(&symbol) == "project" {
        return Err(refused(
            "not_renamable",
            "a module is renamed by its file and `Attribute VB_Name`; rename those, then its uses",
            &key,
        ));
    }
    let Some(declared) = semantic::declaration(session, &symbol) else {
        return Err(refused(
            "not_renamable",
            format!(
                "`{}` ({}) is not declared in this workspace's source",
                symbol.name,
                kind_name(&symbol)
            ),
            &key,
        ));
    };
    let mut sites: BTreeSet<Location> = semantic::uses(session, &symbol).into_iter().collect();
    sites.insert(declared);
    let mut ranges: BTreeSet<(ModuleId, TextRange)> = sites
        .iter()
        .map(|l| (l.module, name_part(session, l)))
        .collect();
    // A module-level member: three segments, project.module.member.
    if key.split('.').count() == 3 {
        let old = symbol.name.as_str();
        for range in attribute_sites(session, declared.module, old) {
            ranges.insert((declared.module, range));
        }
    }
    let edits: Vec<TextEdit> = ranges
        .into_iter()
        .map(|(module, range)| TextEdit {
            module,
            range,
            new_text: new_name.clone(),
        })
        .collect();
    let new_key = match key.rsplit_once('.') {
        Some((parent, last)) => {
            let colon = if last.ends_with(':') { ":" } else { "" };
            format!("{parent}.{}{colon}", fold_identifier(&new_name))
        }
        None => fold_identifier(&new_name),
    };
    let same_name = new_key == key;
    if !same_name
        && let Some(existing) = session.projects.iter().find_map(|p| {
            session
                .model(*p)
                .symbols
                .iter()
                .find(|s| s.key.as_str() == new_key)
                .cloned()
        })
    {
        let at = semantic::declaration(session, &existing)
            .map(|l| place(session, l.module, l.range.start))
            .unwrap_or_else(|| "a library".to_string());
        return Err(refused(
            "conflict",
            format!("`{new_name}` is already declared in this scope ({at})"),
            &key,
        ));
    }

    let mut by_module: BTreeMap<ModuleId, Vec<&TextEdit>> = BTreeMap::new();
    for edit in &edits {
        by_module.entry(edit.module).or_default().push(edit);
    }
    let mut new_texts = BTreeMap::new();
    let mut changes = Vec::new();
    for (module, module_edits) in by_module {
        let file = session
            .file(module)
            .ok_or_else(|| not_editable(session, module))?;
        let mut text = file.text.clone();
        let mut sites = Vec::new();
        for edit in &module_edits {
            let mut site = session.location(module, edit.range);
            site["text"] = json!(session.line_text_at(module, edit.range.start).trim());
            sites.push(site);
        }
        for edit in module_edits.iter().rev() {
            let (Some(start), Some(end)) = (
                session.file_offset(module, edit.range.start),
                session.file_offset(module, edit.range.end),
            ) else {
                return Err(not_editable(session, module));
            };
            text.replace_range(start..end, &edit.new_text);
        }
        // A rename keeps line numbers: show each edited line once, as it
        // becomes, with the columns edited on it.
        let lines: Vec<&str> = text.lines().collect();
        let mut edited_lines: Vec<Value> = Vec::new();
        for site in sites {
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
                "text": site["text"],
                "after": lines.get(line - 1).map(|l| l.trim()).unwrap_or(""),
            }));
        }
        changes.push(json!({
            "module": session.qualified_module(module),
            "file": session.file_display(module),
            "edits": edited_lines,
        }));
        new_texts.insert(module, text);
    }
    if !same_name {
        check(session, &symbol, &new_key, &new_name, &edits, &new_texts)?;
    }
    let late_bound: Vec<Value> = late_bound_uses(session, &symbol.name);

    let apply = args.flag("apply", false);
    let max = args.int("max_diagnostics").unwrap_or(20).max(1) as usize;
    let mut outcome = commit(session, new_texts, apply, true, max)?;
    outcome["symbol"] = json!(
        anchor
            .decls
            .first()
            .map(|d| d.symbol(session))
            .unwrap_or_else(|| key.clone())
    );
    outcome["key"] = json!(key);
    outcome["old_name"] = json!(symbol.name);
    outcome["new_name"] = json!(new_name);
    outcome["edit_count"] = json!(edits.len());
    outcome["changes"] = json!(changes);
    if !late_bound.is_empty() {
        outcome["late_bound_uses"] = json!(late_bound);
        outcome["note"] = json!(
            "late_bound_uses call a member of this name on an Object or Variant at run time; they are not renamed"
        );
    }
    Ok(outcome)
}

/// Calls by name at run time (on `Object` or `Variant` values) that may mean
/// the renamed member.
fn late_bound_uses(session: &Session, name: &str) -> Vec<Value> {
    let key = format!("*.{}", fold_identifier(name));
    let mut out = Vec::new();
    for &project in &session.projects {
        let model = session.model(project);
        for reference in &model.references {
            if reference.symbol.as_str() != key {
                continue;
            }
            if let Some(module) = semantic::location_module(session, &reference.location) {
                let span = reference.location.span;
                let mut site = session.location(module, TextRange::new(span.start, span.end));
                site["text"] = json!(session.line_text_at(module, span.start).trim());
                out.push(site);
            }
        }
    }
    out
}
