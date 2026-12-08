//! Navigation: what a name is, where it is declared, where it is used and
//! what a procedure calls, all from the compiler's name resolution.

use std::collections::{BTreeSet, HashSet};

use calcvba_language_service::{Location, ModuleId, NameKind};
use serde_json::{Value, json};

use super::Args;
use super::ctx::{collect_invocations, file_lines};
use super::diag;
use crate::envelope::{CommandError, code};
use crate::session::Session;
use crate::symbols::{self, Decl};

/// A name to navigate from: a declaration by symbol, or the name at a
/// file position.
pub(crate) struct Anchor {
    pub module: ModuleId,
    /// Offsets of the name: one per declaration (several for property
    /// accessors), or the position given.
    pub offsets: Vec<u32>,
    pub decls: Vec<Decl>,
}

pub(crate) fn anchor(session: &Session, args: &Args) -> Result<Anchor, CommandError> {
    if let Some(symbol) = args.str("symbol") {
        let decls = symbols::resolve(session, symbol)?;
        let first = &decls[0];
        if first.kind == "module" {
            let (module, offset) = module_name_use(session, first.module).ok_or_else(|| {
                CommandError::new(
                    code::SYMBOL_NOT_FOUND,
                    format!("module {} is not named anywhere in code", first.name),
                )
            })?;
            return Ok(Anchor {
                module,
                offsets: vec![offset],
                decls,
            });
        }
        return Ok(Anchor {
            module: first.module,
            offsets: decls.iter().map(|d| d.selection.start).collect(),
            decls,
        });
    }
    let (Some(file), Some(line)) = (args.str("file_path"), args.int("line")) else {
        return Err(CommandError::invalid(
            "give `symbol` (Module.Member) or `file_path`, `line` and `column`",
        ));
    };
    let module = session.find_module(file)?;
    let Some(column) = args.int("column") else {
        return Err(CommandError::invalid(
            "a position needs `column` on the name",
        ));
    };
    let offset = session.module_offset(module, line, column)?;
    Ok(Anchor {
        module,
        offsets: vec![offset],
        decls: Vec::new(),
    })
}

/// Some use of `module`'s name in code that resolves to the module.
fn module_name_use(session: &Session, module: ModuleId) -> Option<(ModuleId, u32)> {
    let name = session.module_name(module).to_ascii_lowercase();
    for other in session.modules() {
        let text = session.ws.module_text(other)?.to_ascii_lowercase();
        for (at, _) in text.match_indices(&name) {
            let offset = at as u32;
            if let Some(hover) = session.ws.hover(other, offset)
                && matches!(hover.kind, NameKind::Module | NameKind::Class)
                && session.ws.definition(other, offset).map(|l| l.module) == Some(module)
            {
                return Some((other, offset));
            }
        }
    }
    None
}

pub fn name_kind(kind: NameKind) -> &'static str {
    match kind {
        NameKind::Project => "project",
        NameKind::Module => "module",
        NameKind::Class => "class",
        NameKind::Type => "type",
        NameKind::Enum => "enum",
        NameKind::EnumMember => "enum_member",
        NameKind::Sub => "sub",
        NameKind::Function => "function",
        NameKind::Property => "property",
        NameKind::Event => "event",
        NameKind::Declare => "declare",
        NameKind::Field => "field",
        NameKind::Variable => "variable",
        NameKind::Parameter => "parameter",
        NameKind::Const => "const",
        NameKind::Label => "label",
        NameKind::LibraryFunction => "library_function",
        NameKind::LibraryObject => "library_object",
        NameKind::LibraryConst => "library_const",
    }
}

/// The declaration a definition location names, for its symbol.
fn decl_at(session: &Session, location: &Location) -> Option<Decl> {
    if location.range.is_empty() && location.range.start == 0 {
        return Some(symbols::module_decl(session, location.module));
    }
    symbols::enclosing(session, location.module, location.range.start)
        .filter(|d| d.selection == location.range)
}

/// A reference or call site as agents see it: location, line text and the
/// member it is in.
fn site(session: &Session, location: &Location) -> Value {
    let mut entry = session.location(location.module, location.range);
    entry["text"] = json!(
        session
            .line_text_at(location.module, location.range.start)
            .trim()
    );
    if let Some(decl) = symbols::enclosing(session, location.module, location.range.start)
        .filter(|d| d.kind != "module" && d.selection != location.range)
    {
        entry["in"] = json!(decl.symbol(session));
    }
    entry
}

pub fn find_symbol(session: &mut Session, args: &Args) -> Result<Value, CommandError> {
    let anchor = anchor(session, args)?;
    let offset = anchor.offsets[0];
    let hover = session.ws.hover(anchor.module, offset);
    if anchor.decls.is_empty() && hover.is_none() {
        return Err(CommandError::new(
            code::SYMBOL_NOT_FOUND,
            "no name the compiler resolves at this position",
        ));
    }
    let definition = session.ws.definition(anchor.module, offset);
    let decl = anchor
        .decls
        .first()
        .cloned()
        .or_else(|| definition.as_ref().and_then(|d| decl_at(session, d)));
    let mut data = json!({});
    if let Some(hover) = &hover {
        data["kind"] = json!(name_kind(hover.kind));
        data["declaration"] = json!(hover.text);
        data["name"] = json!(
            session
                .ws
                .module_text(anchor.module)
                .and_then(|t| t.get(hover.range.start as usize..hover.range.end as usize))
                .unwrap_or_default()
        );
    }
    if let Some(decl) = &decl {
        data["symbol"] = json!(decl.symbol(session));
        data["name"] = json!(decl.name);
        data["declaration_kind"] = json!(decl.kind);
        if hover.is_none() {
            data["declaration"] = json!(decl.detail);
        }
        data["definition"] = session.location(decl.module, decl.selection);
        data["sha256"] = json!(session.file(decl.module).map(|f| f.sha256()));
        if anchor.decls.len() > 1 {
            data["accessors"] = json!(
                anchor
                    .decls
                    .iter()
                    .map(|d| json!({"kind": d.kind, "line": session.file_position(d.module, d.selection.start).0}))
                    .collect::<Vec<_>>()
            );
        }
    } else if let Some(definition) = &definition {
        data["definition"] = session.location(definition.module, definition.range);
    } else {
        data["external"] = json!(true);
    }
    Ok(data)
}

/// Every use of the anchor's declaration(s), declaration sites optional.
fn references_of(session: &Session, anchor: &Anchor, include_declaration: bool) -> Vec<Location> {
    let mut all = BTreeSet::new();
    for offset in &anchor.offsets {
        all.extend(
            session
                .ws
                .references(anchor.module, *offset, include_declaration),
        );
    }
    if !include_declaration {
        for decl in &anchor.decls {
            all.remove(&Location {
                module: decl.module,
                range: decl.selection,
            });
        }
    }
    all.into_iter().collect()
}

pub fn find_references(session: &mut Session, args: &Args) -> Result<Value, CommandError> {
    let anchor = anchor(session, args)?;
    if anchor.decls.is_empty() && session.ws.hover(anchor.module, anchor.offsets[0]).is_none() {
        return Err(CommandError::new(
            code::SYMBOL_NOT_FOUND,
            "no name the compiler resolves at this position",
        ));
    }
    let max = args.int("max_results").unwrap_or(200).max(1) as usize;
    let references = references_of(session, &anchor, args.flag("include_declaration", false));
    let symbol = anchor.decls.first().map(|d| d.symbol(session)).or_else(|| {
        session
            .ws
            .definition(anchor.module, anchor.offsets[0])
            .and_then(|d| decl_at(session, &d))
            .map(|d| d.symbol(session))
    });
    Ok(json!({
        "symbol": symbol,
        "total": references.len(),
        "truncated": references.len() > max,
        "references": references.iter().take(max).map(|l| site(session, l)).collect::<Vec<_>>(),
    }))
}

/// The procedures, properties and library functions a declaration's body
/// calls, by the compiler's resolution of each call site.
fn calls_of(session: &Session, decl: &Decl) -> Vec<String> {
    let Some(parse) = session.ws.module_parse(decl.module) else {
        return Vec::new();
    };
    let Some(node) = parse
        .parse
        .syntax()
        .child_nodes()
        .into_iter()
        .find(|n| n.text_range().0 == decl.range.start)
    else {
        return Vec::new();
    };
    let mut offsets = HashSet::new();
    collect_invocations(node, &mut offsets);
    let mut offsets: Vec<u32> = offsets.into_iter().collect();
    offsets.sort();
    let mut out: Vec<String> = Vec::new();
    for offset in offsets {
        let Some(hover) = session.ws.hover(decl.module, offset) else {
            continue;
        };
        if matches!(
            hover.kind,
            NameKind::Variable | NameKind::Parameter | NameKind::Field | NameKind::Const
        ) {
            continue;
        }
        let name = match session.ws.definition(decl.module, offset) {
            Some(location) => match decl_at(session, &location) {
                Some(target) => target.symbol(session),
                None => hover.text.clone(),
            },
            None => format!("VBA.{}", hover.text),
        };
        if !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

pub fn symbol_context(session: &mut Session, args: &Args) -> Result<Value, CommandError> {
    let anchor = anchor(session, args)?;
    let decls = if anchor.decls.is_empty() {
        let offset = anchor.offsets[0];
        let definition = session.ws.definition(anchor.module, offset);
        match definition.and_then(|d| decl_at(session, &d)) {
            Some(decl) => vec![decl],
            None => {
                return Err(CommandError::new(
                    code::SYMBOL_NOT_FOUND,
                    "no source declaration for the name at this position",
                ));
            }
        }
    } else {
        anchor.decls.clone()
    };
    let first = &decls[0];
    let anchor = Anchor {
        module: first.module,
        offsets: decls.iter().map(|d| d.selection.start).collect(),
        decls: decls.clone(),
    };
    let max_lines = args.int("max_definition_lines").unwrap_or(60).max(1) as u32;
    let definitions: Vec<Value> = decls
        .iter()
        .map(|decl| {
            let (line, _) = session.file_position(decl.module, decl.range.start);
            let (end_line, _) = session.file_position(decl.module, decl.range.end);
            let last = end_line.min(line + max_lines - 1);
            let mut entry = json!({
                "kind": decl.kind,
                "line": line,
                "end_line": end_line,
                "text": file_lines(session, decl.module, line, last, false),
            });
            if last < end_line {
                entry["truncated"] = json!(true);
            }
            entry
        })
        .collect();
    let max_refs = args.int("max_references").unwrap_or(50).max(1) as usize;
    let references = if first.kind == "module" {
        Vec::new()
    } else {
        references_of(session, &anchor, false)
    };
    let mut used_in: Vec<String> = Vec::new();
    for reference in &references {
        if let Some(decl) = symbols::enclosing(session, reference.module, reference.range.start)
            .filter(|d| d.kind != "module")
        {
            let symbol = decl.symbol(session);
            if !used_in.contains(&symbol) {
                used_in.push(symbol);
            }
        }
    }
    let found = diag::collect(session);
    let module_diagnostics: Vec<_> = found
        .into_iter()
        .filter(|d| d.module == Some(first.module))
        .collect();
    let mut data = json!({
        "symbol": first.symbol(session),
        "kind": first.kind,
        "declaration": first.detail,
        "file": session.file_display(first.module),
        "sha256": session.file(first.module).map(|f| f.sha256()),
        "definitions": definitions,
        "reference_count": references.len(),
        "references": references.iter().take(max_refs).map(|l| site(session, l)).collect::<Vec<_>>(),
        "used_in": used_in,
        "module_diagnostics": diag::summary(&module_diagnostics, 20),
    });
    if first.is_procedure() {
        data["calls"] = json!(
            decls
                .iter()
                .flat_map(|d| calls_of(session, d))
                .collect::<BTreeSet<_>>()
        );
    }
    Ok(data)
}

pub fn completions(session: &mut Session, args: &Args) -> Result<Value, CommandError> {
    let module = session.find_module(args.str("file_path").unwrap_or_default())?;
    let (Some(line), Some(column)) = (args.int("line"), args.int("column")) else {
        return Err(CommandError::invalid(
            "give `line` and `column` of the caret",
        ));
    };
    let offset = session.module_offset(module, line, column)?;
    let prefix = args.str("prefix").map(str::to_ascii_lowercase);
    let max = args.int("max_results").unwrap_or(100).max(1) as usize;
    let items: Vec<Value> = session
        .ws
        .completions(module, offset)
        .into_iter()
        .filter(|item| {
            prefix
                .as_ref()
                .is_none_or(|p| item.label.to_ascii_lowercase().starts_with(p))
        })
        .map(|item| json!({"label": item.label, "kind": name_kind(item.kind)}))
        .collect();
    Ok(json!({
        "total": items.len(),
        "truncated": items.len() > max,
        "items": items.into_iter().take(max).collect::<Vec<_>>(),
    }))
}

/// The source declaration a navigation anchor names.
fn anchor_decls(session: &Session, anchor: &Anchor) -> Result<Vec<Decl>, CommandError> {
    if !anchor.decls.is_empty() {
        return Ok(anchor.decls.clone());
    }
    session
        .ws
        .definition(anchor.module, anchor.offsets[0])
        .and_then(|d| decl_at(session, &d))
        .map(|d| vec![d])
        .ok_or_else(|| {
            CommandError::new(
                code::SYMBOL_NOT_FOUND,
                "no source declaration for the name at this position",
            )
        })
}

/// The members whose code uses `decls`, with the call sites, to `depth`.
fn incoming(session: &Session, decls: &[Decl], depth: u32, seen: &mut Vec<String>) -> Vec<Value> {
    let anchor = Anchor {
        module: decls[0].module,
        offsets: decls.iter().map(|d| d.selection.start).collect(),
        decls: decls.to_vec(),
    };
    let mut callers: Vec<(Decl, Vec<Value>)> = Vec::new();
    for reference in references_of(session, &anchor, false) {
        let Some(caller) = symbols::enclosing(session, reference.module, reference.range.start)
            .filter(|d| d.kind != "module")
        else {
            continue;
        };
        let (line, column) = session.file_position(reference.module, reference.range.start);
        let site =
            json!({"file": session.file_display(reference.module), "line": line, "column": column});
        match callers
            .iter_mut()
            .find(|(d, _)| d.symbol(session) == caller.symbol(session))
        {
            Some((_, sites)) => sites.push(site),
            None => callers.push((caller, vec![site])),
        }
    }
    callers
        .into_iter()
        .map(|(caller, sites)| {
            let symbol = caller.symbol(session);
            let mut entry = json!({"symbol": symbol, "kind": caller.kind, "sites": sites});
            if depth > 1 && !seen.contains(&symbol) {
                seen.push(symbol.clone());
                entry["callers"] = json!(incoming(session, &[caller], depth - 1, seen));
            }
            entry
        })
        .collect()
}

/// What `decls` call, to `depth`.
fn outgoing(session: &Session, decls: &[Decl], depth: u32, seen: &mut Vec<String>) -> Vec<Value> {
    let mut names: Vec<String> = Vec::new();
    for decl in decls {
        for name in calls_of(session, decl) {
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names
        .into_iter()
        .map(|name| {
            let mut entry = json!({"symbol": name});
            let target = (!name.starts_with("VBA."))
                .then(|| symbols::resolve(session, &name).ok())
                .flatten();
            if let Some(target) = target {
                entry["kind"] = json!(target[0].kind);
                if depth > 1 && !seen.contains(&name) && target[0].is_procedure() {
                    seen.push(name.clone());
                    entry["calls"] = json!(outgoing(session, &target, depth - 1, seen));
                }
            } else {
                entry["external"] = json!(true);
            }
            entry
        })
        .collect()
}

pub fn call_hierarchy(session: &mut Session, args: &Args) -> Result<Value, CommandError> {
    let anchor = anchor(session, args)?;
    let decls = anchor_decls(session, &anchor)?;
    let depth = args.int("max_depth").unwrap_or(1).clamp(1, 4) as u32;
    let direction = args.str("direction").unwrap_or("both");
    let symbol = decls[0].symbol(session);
    let mut data = json!({"symbol": symbol, "kind": decls[0].kind});
    if direction != "outgoing" {
        data["incoming"] = json!(incoming(session, &decls, depth, &mut vec![symbol.clone()]));
    }
    if direction != "incoming" {
        data["outgoing"] = json!(outgoing(session, &decls, depth, &mut vec![symbol.clone()]));
    }
    Ok(data)
}
