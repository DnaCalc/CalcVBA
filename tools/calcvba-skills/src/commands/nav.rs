//! Navigation: what a name is, where it is declared, where it is used and
//! what a procedure calls, all from the binder's semantic model (what each
//! name binds to when the project compiles, by stable symbol key).

use std::collections::{BTreeSet, HashSet};

use calcvba_bind::{SemanticSymbol, SemanticSymbolKind};
use calcvba_language_service::{Location, ModuleId, NameKind};
use serde_json::{Value, json};

use super::Args;
use super::ctx::{collect_invocations, file_lines};
use super::diag;
use crate::envelope::{CommandError, code};
use crate::semantic::{self, declaration, kind_name, kind_of, symbol_at, type_name, uses};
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
        NameKind::Library => "library",
    }
}

/// The symbol an anchor names, as the binder bound it.
pub(crate) fn target_symbol(
    session: &Session,
    anchor: &Anchor,
) -> Result<SemanticSymbol, CommandError> {
    let found = match anchor.decls.first() {
        Some(decl) => symbol_of_decl(session, decl),
        None => symbol_at(session, anchor.module, anchor.offsets[0]),
    };
    found.ok_or_else(|| {
        CommandError::new(
            code::SYMBOL_NOT_FOUND,
            "no name the compiler binds at this position",
        )
    })
}

/// The symbol an outline declaration declares.
fn symbol_of_decl(session: &Session, decl: &Decl) -> Option<SemanticSymbol> {
    if decl.kind == "module" {
        semantic::module_symbol(session, decl.module)
    } else {
        symbol_at(session, decl.module, decl.selection.start)
    }
}

/// The outline declaration of a symbol declared in the workspace's source.
fn decl_of(session: &Session, symbol: &SemanticSymbol) -> Option<Decl> {
    if let Some(module) = semantic::module_of(session, symbol) {
        return Some(symbols::module_decl(session, module));
    }
    let location = declaration(session, symbol)?;
    symbols::enclosing(session, location.module, location.range.start)
        .filter(|d| d.selection == location.range)
}

/// Whether a location is the name of an outline declaration (a property's
/// other accessors link to the property as uses).
fn is_declaration_site(session: &Session, location: &Location) -> bool {
    symbols::enclosing(session, location.module, location.range.start)
        .is_some_and(|d| d.kind != "module" && d.selection == location.range)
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
    let symbol = target_symbol(session, &anchor)?;
    let decl = anchor
        .decls
        .first()
        .cloned()
        .or_else(|| decl_of(session, &symbol));
    let mut data = json!({
        "key": symbol.key.as_str(),
        "kind": kind_of(session, &symbol),
        "name": symbol.name,
    });
    if let Some(ty) = &symbol.ty {
        data["type"] = json!(type_name(session, ty));
    }
    if let Some(decl) = &decl {
        data["symbol"] = json!(decl.symbol(session));
        data["name"] = json!(decl.name);
        data["declaration_kind"] = json!(decl.kind);
        data["declaration"] = json!(decl.detail);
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
    } else if let Some(location) = declaration(session, &symbol) {
        data["definition"] = session.location(location.module, location.range);
        data["declaration"] = json!(
            session
                .line_text_at(location.module, location.range.start)
                .trim()
        );
    } else {
        data["external"] = json!(true);
        if anchor.decls.is_empty()
            && let Some(hover) = session.ws.hover(anchor.module, anchor.offsets[0])
        {
            data["declaration"] = json!(hover.text);
        }
    }
    Ok(data)
}

/// Every use of a symbol, its declaration sites optional.
fn references_of(
    session: &Session,
    symbol: &SemanticSymbol,
    include_declaration: bool,
) -> Vec<Location> {
    let mut all: BTreeSet<Location> = uses(session, symbol).into_iter().collect();
    if symbol.kind != SemanticSymbolKind::ImplicitVariable
        && let Some(declared) = declaration(session, symbol)
    {
        if include_declaration {
            all.insert(declared);
        } else {
            all.remove(&declared);
            all.retain(|l| !is_declaration_site(session, l));
        }
    }
    all.into_iter().collect()
}

pub fn find_references(session: &mut Session, args: &Args) -> Result<Value, CommandError> {
    let anchor = anchor(session, args)?;
    let symbol = target_symbol(session, &anchor)?;
    let max = args.int("max_results").unwrap_or(200).max(1) as usize;
    let references = references_of(session, &symbol, args.flag("include_declaration", false));
    let name = anchor
        .decls
        .first()
        .cloned()
        .or_else(|| decl_of(session, &symbol))
        .map(|d| d.symbol(session));
    Ok(json!({
        "symbol": name,
        "key": symbol.key.as_str(),
        "kind": kind_of(session, &symbol),
        "total": references.len(),
        "truncated": references.len() > max,
        "references": references.iter().take(max).map(|l| site(session, l)).collect::<Vec<_>>(),
    }))
}

/// A procedure, property or library member a body calls.
struct Call {
    /// `Module.Member` for the workspace's own, the symbol key otherwise.
    name: String,
    symbol: SemanticSymbol,
    decl: Option<Decl>,
}

/// What a declaration's body calls, by what the binder bound each call site
/// to, in text order.
fn calls_of(session: &Session, decl: &Decl) -> Vec<Call> {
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
    let mut out: Vec<Call> = Vec::new();
    for offset in offsets {
        let Some(symbol) = symbol_at(session, decl.module, offset) else {
            continue;
        };
        if semantic::is_value(&symbol)
            || semantic::is_type(&symbol)
            || out.iter().any(|c| c.symbol.key == symbol.key)
        {
            continue;
        }
        let target = decl_of(session, &symbol);
        let name = match &target {
            Some(d) => d.symbol(session),
            None => symbol.key.as_str().to_string(),
        };
        out.push(Call {
            name,
            symbol,
            decl: target,
        });
    }
    out
}

/// The symbol an anchor names and its source declarations (every accessor
/// of a property).
fn source_decls(
    session: &Session,
    anchor: &Anchor,
) -> Result<(SemanticSymbol, Vec<Decl>), CommandError> {
    let symbol = target_symbol(session, anchor)?;
    if !anchor.decls.is_empty() {
        return Ok((symbol, anchor.decls.clone()));
    }
    let Some(decl) = decl_of(session, &symbol) else {
        return Err(CommandError::new(
            code::SYMBOL_NOT_FOUND,
            format!(
                "`{}` ({}) has no declaration in this workspace's source",
                symbol.name,
                kind_name(&symbol)
            ),
        )
        .with_details(json!({"key": symbol.key.as_str()})));
    };
    let decls = symbols::resolve(session, &decl.symbol(session))
        .ok()
        .filter(|found| found.iter().any(|d| d.selection == decl.selection))
        .unwrap_or_else(|| vec![decl]);
    Ok((symbol, decls))
}

pub fn symbol_context(session: &mut Session, args: &Args) -> Result<Value, CommandError> {
    let anchor = anchor(session, args)?;
    let (symbol, decls) = source_decls(session, &anchor)?;
    let first = &decls[0];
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
    let references = references_of(session, &symbol, false);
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
        "key": symbol.key.as_str(),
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
    if let Some(ty) = &symbol.ty {
        data["type"] = json!(type_name(session, ty));
    }
    if first.is_procedure() {
        data["calls"] = json!(
            decls
                .iter()
                .flat_map(|d| calls_of(session, d))
                .map(|c| c.name)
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

/// The members whose code uses `symbol`, with the call sites, to `depth`.
fn incoming(
    session: &Session,
    symbol: &SemanticSymbol,
    depth: u32,
    seen: &mut Vec<String>,
) -> Vec<Value> {
    let mut callers: Vec<(Decl, Vec<Value>)> = Vec::new();
    for reference in references_of(session, symbol, false) {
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
            let name = caller.symbol(session);
            let mut entry = json!({"symbol": name, "kind": caller.kind, "sites": sites});
            if depth > 1
                && !seen.contains(&name)
                && let Some(caller_symbol) = symbol_of_decl(session, &caller)
            {
                seen.push(name.clone());
                entry["callers"] = json!(incoming(session, &caller_symbol, depth - 1, seen));
            }
            entry
        })
        .collect()
}

/// What `decls` call, to `depth`.
fn outgoing(session: &Session, decls: &[Decl], depth: u32, seen: &mut Vec<String>) -> Vec<Value> {
    let mut calls: Vec<Call> = Vec::new();
    for decl in decls {
        for call in calls_of(session, decl) {
            if !calls.iter().any(|c| c.symbol.key == call.symbol.key) {
                calls.push(call);
            }
        }
    }
    calls
        .into_iter()
        .map(|call| {
            let mut entry = json!({"symbol": call.name, "kind": kind_name(&call.symbol)});
            match &call.decl {
                Some(decl) => {
                    if depth > 1 && !seen.contains(&call.name) && decl.is_procedure() {
                        seen.push(call.name.clone());
                        let target = symbols::resolve(session, &call.name)
                            .unwrap_or_else(|_| vec![decl.clone()]);
                        entry["calls"] = json!(outgoing(session, &target, depth - 1, seen));
                    }
                }
                None => entry["external"] = json!(true),
            }
            entry
        })
        .collect()
}

pub fn call_hierarchy(session: &mut Session, args: &Args) -> Result<Value, CommandError> {
    let anchor = anchor(session, args)?;
    let (symbol, decls) = source_decls(session, &anchor)?;
    let depth = args.int("max_depth").unwrap_or(1).clamp(1, 4) as u32;
    let direction = args.str("direction").unwrap_or("both");
    let name = decls[0].symbol(session);
    let mut data = json!({"symbol": name, "key": symbol.key.as_str(), "kind": decls[0].kind});
    if direction != "outgoing" {
        data["incoming"] = json!(incoming(session, &symbol, depth, &mut vec![name.clone()]));
    }
    if direction != "incoming" {
        data["outgoing"] = json!(outgoing(session, &decls, depth, &mut vec![name.clone()]));
    }
    Ok(data)
}
