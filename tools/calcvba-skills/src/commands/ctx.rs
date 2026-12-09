//! Context commands: outline, member source, line windows and search.

use std::collections::HashSet;

use calcvba_language_service::{ModuleId, TextRange};
use calcvba_syntax::{SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken};
use regex::RegexBuilder;
use serde_json::{Value, json};

use super::Args;
use crate::envelope::{CommandError, code};
use crate::session::{Session, text_lines};
use crate::symbols::{self, Decl};

pub fn outline(session: &mut Session, args: &Args) -> Result<Value, CommandError> {
    let modules = match args.str("module") {
        Some(name) => vec![session.find_module(name)?],
        None => session.modules(),
    };
    let kinds: Vec<String> = args
        .strs("kinds")
        .iter()
        .map(|k| k.to_ascii_lowercase())
        .collect();
    let name_filter = args.str("name_contains").map(str::to_ascii_lowercase);
    let children = args.flag("include_children", true);
    let max_items = args.int("max_items").map(|n| n.max(0) as usize);
    let mut out = Vec::new();
    for module in modules {
        let mut members = Vec::new();
        let mut truncated = false;
        for item in session.ws.outline(module) {
            let kind = symbols::kind_name(item.kind);
            let name_ok = |name: &str| {
                name_filter
                    .as_ref()
                    .is_none_or(|f| name.to_ascii_lowercase().contains(f))
            };
            let child_items: Vec<_> = if children {
                item.children.iter().filter(|c| name_ok(&c.name)).collect()
            } else {
                Vec::new()
            };
            if !kinds.is_empty() && !kinds.iter().any(|k| k == kind) {
                continue;
            }
            if !name_ok(&item.name) && child_items.is_empty() {
                continue;
            }
            if max_items.is_some_and(|max| members.len() >= max) {
                truncated = true;
                break;
            }
            let symbol = format!("{}.{}", session.qualified_module(module), item.name);
            let (line, _) = session.file_position(module, item.range.start);
            let (end_line, _) = session.file_position(module, item.range.end);
            let mut entry = json!({
                "name": item.name,
                "kind": kind,
                "symbol": symbol,
                "line": line,
                "end_line": end_line,
                "signature": item.detail,
            });
            if !child_items.is_empty() {
                entry["children"] = json!(
                    child_items
                        .iter()
                        .map(|c| {
                            let (line, _) = session.file_position(module, c.range.start);
                            json!({
                                "name": c.name,
                                "kind": symbols::kind_name(c.kind),
                                "line": line,
                                "signature": c.detail,
                            })
                        })
                        .collect::<Vec<_>>()
                );
            }
            members.push(entry);
        }
        let mut entry = json!({
            "module": session.qualified_module(module),
            "kind": session.module_kind_name(module),
            "file": session.file_display(module),
            "members": members,
        });
        if truncated {
            entry["truncated"] = json!(true);
        }
        out.push(entry);
    }
    Ok(json!({ "modules": out }))
}

/// The declarations a symbol or a file anchor names.
pub(crate) fn decls_from_anchor(session: &Session, args: &Args) -> Result<Vec<Decl>, CommandError> {
    if let Some(symbol) = args.str("symbol") {
        return symbols::resolve(session, symbol);
    }
    let Some(file) = args.str("file_path") else {
        return Err(CommandError::invalid(
            "give `symbol` (Module.Member) or `file_path` with `line`",
        ));
    };
    let module = session.find_module(file)?;
    let Some(line) = args.int("line") else {
        return Err(CommandError::invalid(
            "`file_path` needs `line` (and `column`)",
        ));
    };
    let column = args.int("column").unwrap_or_else(|| {
        // The first non-blank character of the line.
        let header = session
            .file(module)
            .map(|f| f.header_lines as i64)
            .unwrap_or(0);
        let text = session.module_line_text(module, (line - 1 - header).max(0) as u32);
        (text.len() - text.trim_start().len()) as i64 + 1
    });
    let offset = session.module_offset(module, line, column)?;
    match symbols::enclosing(session, module, offset) {
        Some(decl) => Ok(vec![decl]),
        None => Err(CommandError::new(
            code::SYMBOL_NOT_FOUND,
            format!(
                "no declaration encloses line {line} of {}",
                session.module_name(module)
            ),
        )),
    }
}

/// Whole file lines `first..=last` (1-based), joined with LF.
pub(crate) fn file_lines(
    session: &Session,
    module: ModuleId,
    first: u32,
    last: u32,
    numbers: bool,
) -> String {
    let lines: Vec<String> = match session.file(module) {
        Some(file) => text_lines(&file.text).map(str::to_string).collect(),
        None => text_lines(session.ws.module_text(module).unwrap_or(""))
            .map(str::to_string)
            .collect(),
    };
    let mut out = Vec::new();
    for n in first..=last {
        let Some(text) = lines.get(n as usize - 1) else {
            break;
        };
        if numbers {
            out.push(format!("{n}: {text}"));
        } else {
            out.push(text.clone());
        }
    }
    out.join("\n")
}

fn truncate(text: String, max_chars: Option<i64>) -> (String, bool) {
    match max_chars {
        Some(max) if max >= 0 && text.chars().count() > max as usize => {
            (text.chars().take(max as usize).collect(), true)
        }
        _ => (text, false),
    }
}

pub fn member_source(session: &mut Session, args: &Args) -> Result<Value, CommandError> {
    let decls = decls_from_anchor(session, args)?;
    let body_only = args.str("mode") == Some("body");
    let numbers = args.flag("include_line_numbers", false);
    let first = &decls[0];
    let mut members = Vec::new();
    for decl in &decls {
        let range = if body_only && decl.is_procedure() {
            body_range(session, decl).unwrap_or(decl.range)
        } else {
            decl.range
        };
        let (line, _) = session.file_position(decl.module, range.start);
        let (end_line, end_column) = session.file_position(decl.module, range.end);
        // A body ending at a line start ends on the line before.
        let end_line = if body_only && end_column == 1 && end_line > line {
            end_line - 1
        } else {
            end_line
        };
        let (text, truncated) = truncate(
            file_lines(session, decl.module, line, end_line, numbers),
            args.int("max_chars"),
        );
        let mut entry = json!({
            "kind": decl.kind,
            "line": line,
            "end_line": end_line,
            "signature": decl.detail,
            "text": text,
        });
        if truncated {
            entry["truncated"] = json!(true);
        }
        members.push(entry);
    }
    Ok(json!({
        "symbol": first.symbol(session),
        "module": session.qualified_module(first.module),
        "file": session.file_display(first.module),
        "sha256": session.file(first.module).map(|f| f.sha256()),
        "members": members,
    }))
}

/// The lines between a procedure's header and its `End` line.
fn body_range(session: &Session, decl: &Decl) -> Option<TextRange> {
    let parse = session.ws.module_parse(decl.module)?;
    let root = parse.parse.syntax();
    let node = root
        .child_nodes()
        .into_iter()
        .find(|n| n.text_range().0 == decl.range.start)?;
    let block = node.body_block()?;
    let (mut start, end) = block.text_range();
    // The block starts after the header, on the header's line: begin at
    // the next line when nothing but a line break follows it there.
    let text = session.ws.module_text(decl.module)?;
    if let Some(rest) = text.get(start as usize..end as usize)
        && let Some(newline) = rest.find(['\r', '\n'])
        && rest[..newline].trim().is_empty()
    {
        start += calcvba_syntax::lines::next_line_start(rest.as_bytes(), newline) as u32;
    }
    Some(TextRange::new(start, end))
}

pub fn read_window(session: &mut Session, args: &Args) -> Result<Value, CommandError> {
    let module = session.find_module(args.str("file_path").unwrap_or_default())?;
    let total = match session.file(module) {
        Some(file) => text_lines(&file.text).count(),
        None => text_lines(session.ws.module_text(module).unwrap_or("")).count(),
    } as i64;
    let start = args.int("start_line").unwrap_or(1).max(1);
    let end = args
        .int("end_line")
        .unwrap_or_else(|| start + args.int("line_count").unwrap_or(100).max(1) - 1)
        .min(total);
    if start > total.max(1) {
        return Err(CommandError::new(
            code::POSITION_OUT_OF_RANGE,
            format!("the file has {total} lines"),
        ));
    }
    let text = if end >= start {
        file_lines(
            session,
            module,
            start as u32,
            end as u32,
            args.flag("include_line_numbers", true),
        )
    } else {
        String::new()
    };
    let members: Vec<Value> = symbols::module_decls(session, module, false)
        .iter()
        .filter_map(|d| {
            let (line, _) = session.file_position(module, d.range.start);
            let (end_line, _) = session.file_position(module, d.range.end);
            (line as i64 <= end && end_line as i64 >= start && end_line > line)
                .then(|| json!({ "symbol": d.symbol(session), "line": line, "end_line": end_line }))
        })
        .collect();
    Ok(json!({
        "module": session.qualified_module(module),
        "file": session.file_display(module),
        "sha256": session.file(module).map(|f| f.sha256()),
        "start_line": start,
        "end_line": end.max(start - 1),
        "total_lines": total,
        "text": text,
        "members": members,
    }))
}

/// Token classes a search filter accepts.
struct TokenClasses {
    tokens: Vec<(u32, u32, SyntaxKind)>,
    declarations: HashSet<u32>,
    invocations: HashSet<u32>,
}

fn classify(session: &Session, module: ModuleId) -> TokenClasses {
    let mut classes = TokenClasses {
        tokens: Vec::new(),
        declarations: HashSet::new(),
        invocations: HashSet::new(),
    };
    let Some(parse) = session.ws.module_parse(module) else {
        return classes;
    };
    let root = parse.parse.syntax();
    collect_tokens(root, &mut classes.tokens);
    for decl in symbols::module_decls(session, module, true) {
        classes.declarations.insert(decl.selection.start);
        if decl.is_procedure() {
            for local in symbols::locals(session, &decl) {
                classes.declarations.insert(local.selection.start);
            }
        }
    }
    collect_invocations(root, &mut classes.invocations);
    classes
}

fn collect_tokens(node: SyntaxNode<'_>, out: &mut Vec<(u32, u32, SyntaxKind)>) {
    for child in node.children() {
        match child {
            SyntaxElement::Token(t) => out.push((t.offset, t.offset + t.text.len() as u32, t.kind)),
            SyntaxElement::Node(n) => collect_tokens(n, out),
        }
    }
}

/// The name tokens of called procedures: a call statement's target and the
/// base of every `name(...)`. Syntax alone cannot tell an array index from a
/// call, so `a(1)` on an array counts too.
pub(crate) fn collect_invocations(node: SyntaxNode<'_>, out: &mut HashSet<u32>) {
    match node.kind() {
        SyntaxKind::CallStmt => {
            if let Some(target) = node
                .child_nodes()
                .into_iter()
                .find(|n| n.kind() != SyntaxKind::ArgList)
                && let Some(name) = callee_name(target)
            {
                out.insert(name.offset);
            }
        }
        SyntaxKind::IndexExpr => {
            if let Some(name) = node.index_base().and_then(callee_name) {
                out.insert(name.offset);
            }
        }
        _ => {}
    }
    for child in node.child_nodes() {
        collect_invocations(child, out);
    }
}

fn callee_name(node: SyntaxNode<'_>) -> Option<SyntaxToken<'_>> {
    match node.kind() {
        SyntaxKind::IdentExpr => node.ident_name_token(),
        SyntaxKind::MemberExpr => node.member_name_token(),
        SyntaxKind::IndexExpr => node.index_base().and_then(callee_name),
        _ => None,
    }
}

pub fn search_text(session: &mut Session, args: &Args) -> Result<Value, CommandError> {
    let mut patterns = args.strs("patterns");
    if let Some(p) = args.str("pattern") {
        patterns.insert(0, p.to_string());
    }
    if patterns.is_empty() {
        return Err(CommandError::invalid("give `pattern` or `patterns`"));
    }
    let regex_mode = args.str("mode") == Some("regex");
    let whole_word = args.flag("whole_word", false);
    let filter = args.str("syntax_filter").unwrap_or("any");
    let max_results = args.int("max_results").unwrap_or(100).max(1) as usize;
    let mut regexes = Vec::new();
    for pattern in &patterns {
        let mut source = if regex_mode {
            pattern.clone()
        } else {
            regex::escape(pattern)
        };
        if whole_word {
            source = format!(r"\b(?:{source})\b");
        }
        let regex = RegexBuilder::new(&source)
            .case_insensitive(!args.flag("case_sensitive", false))
            .build()
            .map_err(|e| CommandError::invalid(format!("bad pattern `{pattern}`: {e}")))?;
        regexes.push((pattern.clone(), regex));
    }
    let modules = match args.str("module") {
        Some(name) => vec![session.find_module(name)?],
        None => session.modules(),
    };
    let mut matches = Vec::new();
    let mut total = 0usize;
    for module in modules {
        let Some(text) = session.ws.module_text(module).map(str::to_string) else {
            continue;
        };
        let classes = (filter != "any").then(|| classify(session, module));
        for (pattern, regex) in &regexes {
            for m in regex.find_iter(&text) {
                let start = m.start() as u32;
                if let Some(classes) = &classes
                    && !accepts(classes, filter, start, m.end() as u32)
                {
                    continue;
                }
                total += 1;
                if matches.len() >= max_results {
                    continue;
                }
                let (line, column) = session.file_position(module, start);
                let line_text = session.line_text_at(module, start);
                let mut entry = json!({
                    "module": session.qualified_module(module),
                    "file": session.file_display(module),
                    "line": line,
                    "column": column,
                    "text": line_text.trim(),
                });
                if let Some(decl) =
                    symbols::enclosing(session, module, start).filter(|d| d.kind != "module")
                {
                    entry["in"] = json!(decl.symbol(session));
                }
                if regexes.len() > 1 {
                    entry["pattern"] = json!(pattern);
                }
                matches.push(entry);
            }
        }
    }
    Ok(json!({
        "total_matches": total,
        "truncated": total > matches.len(),
        "matches": matches,
    }))
}

fn accepts(classes: &TokenClasses, filter: &str, start: u32, end: u32) -> bool {
    let at = classes
        .tokens
        .partition_point(|(_, token_end, _)| *token_end <= start);
    let Some(&(token_start, token_end, kind)) = classes.tokens.get(at) else {
        return false;
    };
    if token_start > start {
        return false;
    }
    match filter {
        "code" => !matches!(kind, SyntaxKind::Comment | SyntaxKind::StringLiteral),
        "comments" => kind == SyntaxKind::Comment,
        "strings" => kind == SyntaxKind::StringLiteral,
        "identifiers" => is_name(kind) && end <= token_end,
        "declarations" => is_name(kind) && classes.declarations.contains(&token_start),
        "invocations" => is_name(kind) && classes.invocations.contains(&token_start),
        _ => true,
    }
}

fn is_name(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::Ident | SyntaxKind::BracketedIdent) || kind.is_keyword()
}
