//! Declarations by name: `--symbol Module.Member` addressing over the
//! compiler's syntax tree, and the declaration enclosing a position.

use calcvba_language_service::{ModuleId, OutlineItem, OutlineKind, TextRange};
use calcvba_syntax::{SyntaxKind, SyntaxNode, SyntaxToken};
use serde_json::json;

use crate::envelope::{CommandError, code};
use crate::session::Session;

/// A declaration in a module.
#[derive(Debug, Clone)]
pub struct Decl {
    pub module: ModuleId,
    pub name: String,
    pub kind: &'static str,
    /// The whole declaration.
    pub range: TextRange,
    /// The declared name.
    pub selection: TextRange,
    /// The declaration's first logical line.
    pub detail: String,
    /// Enclosing declarations in the module (a Type for its field, a
    /// procedure for its local).
    pub container: Vec<String>,
}

impl Decl {
    /// `Module.Container.Name` (`Project.Module…` with several projects).
    pub fn symbol(&self, session: &Session) -> String {
        let mut parts = vec![session.qualified_module(self.module)];
        parts.extend(self.container.iter().cloned());
        if self.kind != "module" {
            parts.push(self.name.clone());
        }
        parts.join(".")
    }

    pub fn is_procedure(&self) -> bool {
        matches!(
            self.kind,
            "sub" | "function" | "property_get" | "property_let" | "property_set"
        )
    }

    fn is_property(&self) -> bool {
        self.kind.starts_with("property_")
    }
}

pub fn kind_name(kind: OutlineKind) -> &'static str {
    match kind {
        OutlineKind::Sub => "sub",
        OutlineKind::Function => "function",
        OutlineKind::PropertyGet => "property_get",
        OutlineKind::PropertyLet => "property_let",
        OutlineKind::PropertySet => "property_set",
        OutlineKind::Declare => "declare",
        OutlineKind::Event => "event",
        OutlineKind::Type => "type",
        OutlineKind::Field => "field",
        OutlineKind::Enum => "enum",
        OutlineKind::EnumMember => "enum_member",
        OutlineKind::Const => "const",
        OutlineKind::Variable => "variable",
    }
}

fn from_item(module: ModuleId, item: &OutlineItem, container: Vec<String>) -> Decl {
    Decl {
        module,
        name: item.name.clone(),
        kind: kind_name(item.kind),
        range: item.range,
        selection: item.selection_range,
        detail: item.detail.clone(),
        container,
    }
}

/// The module's declarations: module-level members and, with `nested`,
/// Type fields and Enum members.
pub fn module_decls(session: &Session, module: ModuleId, nested: bool) -> Vec<Decl> {
    let mut out = Vec::new();
    for item in session.ws.outline(module) {
        out.push(from_item(module, &item, Vec::new()));
        if nested {
            for child in &item.children {
                out.push(from_item(module, child, vec![item.name.clone()]));
            }
        }
    }
    out
}

/// The parameters and local variables and constants of a procedure.
pub fn locals(session: &Session, proc_decl: &Decl) -> Vec<Decl> {
    let Some(parse) = session.ws.module_parse(proc_decl.module) else {
        return Vec::new();
    };
    let root = parse.parse.syntax();
    let Some(node) = root.child_nodes().into_iter().find(|n| {
        n.text_range().0 == proc_decl.range.start
            && matches!(
                n.kind(),
                SyntaxKind::SubDecl | SyntaxKind::FunctionDecl | SyntaxKind::PropertyDecl
            )
    }) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let container = vec![proc_decl.name.clone()];
    if let Some(list) = node.param_list() {
        for param in list.params() {
            if let Some(name) = param_name(param) {
                out.push(local(
                    proc_decl.module,
                    param,
                    name,
                    "parameter",
                    &container,
                ));
            }
        }
    }
    collect_locals(node, proc_decl.module, &container, &mut out);
    out
}

fn collect_locals(
    node: SyntaxNode<'_>,
    module: ModuleId,
    container: &[String],
    out: &mut Vec<Decl>,
) {
    for child in node.child_nodes() {
        match child.kind() {
            SyntaxKind::DimStmt | SyntaxKind::ConstStmt => {
                let kind = if child.kind() == SyntaxKind::ConstStmt {
                    "local_const"
                } else {
                    "local"
                };
                for declarator in child.declarators() {
                    if let Some(name) = declarator.declarator_name() {
                        let mut decl = local(module, declarator, name, kind, container);
                        decl.detail =
                            format!("{} {}", leading_keywords(child), declarator.text().trim())
                                .trim()
                                .to_string();
                        out.push(decl);
                    }
                }
            }
            SyntaxKind::ParamList => {}
            _ => collect_locals(child, module, container, out),
        }
    }
}

fn leading_keywords(node: SyntaxNode<'_>) -> String {
    node.child_tokens()
        .into_iter()
        .filter(|t| !t.kind.is_trivia())
        .take_while(|t| t.kind.is_keyword())
        .map(|t| t.text)
        .collect::<Vec<_>>()
        .join(" ")
}

fn local(
    module: ModuleId,
    node: SyntaxNode<'_>,
    name: SyntaxToken<'_>,
    kind: &'static str,
    container: &[String],
) -> Decl {
    let (start, end) = node.text_range();
    Decl {
        module,
        name: name
            .text
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_string(),
        kind,
        range: TextRange::new(start, end),
        selection: TextRange::new(name.offset, name.offset + name.text.len() as u32),
        detail: node.text().trim().to_string(),
        container: container.to_vec(),
    }
}

/// A parameter's name: the first name after `Optional`/`ByVal`/`ByRef`/
/// `ParamArray`.
pub fn param_name(param: SyntaxNode<'_>) -> Option<SyntaxToken<'_>> {
    param.child_tokens().into_iter().find(|t| {
        !t.kind.is_trivia()
            && !matches!(
                t.kind,
                SyntaxKind::KwOptional
                    | SyntaxKind::KwByVal
                    | SyntaxKind::KwByRef
                    | SyntaxKind::KwParamArray
            )
            && (matches!(t.kind, SyntaxKind::Ident | SyntaxKind::BracketedIdent)
                || t.kind.is_keyword())
    })
}

fn eq(a: &str, b: &str) -> bool {
    a.trim_start_matches('[')
        .trim_end_matches(']')
        .eq_ignore_ascii_case(b.trim_start_matches('[').trim_end_matches(']'))
}

/// A module as a declaration: its whole text, named at its start.
pub fn module_decl(session: &Session, module: ModuleId) -> Decl {
    let text_len = session.ws.module_text(module).map(str::len).unwrap_or(0) as u32;
    Decl {
        module,
        name: session.module_name(module).to_string(),
        kind: "module",
        range: TextRange::new(0, text_len),
        selection: TextRange::new(0, 0),
        detail: format!(
            "{} {}",
            session.module_kind_name(module),
            session.module_name(module)
        ),
        container: Vec::new(),
    }
}

/// The declarations `symbol` names. Several only for the accessors of one
/// property; any other ambiguity is an error listing the candidates.
pub fn resolve(session: &Session, symbol: &str) -> Result<Vec<Decl>, CommandError> {
    // calcvba-service's symbol ids are `<kind>:<qualified name>`.
    let symbol = match symbol.split_once(':') {
        Some((kind, rest)) if kind.chars().all(|c| c.is_ascii_lowercase() || c == '_') => rest,
        _ => symbol,
    };
    let parts: Vec<&str> = symbol
        .split('.')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() {
        return Err(CommandError::invalid("empty symbol"));
    }
    let mut scopes: Vec<(Vec<ModuleId>, &[&str])> = Vec::new();
    if parts.len() >= 2
        && let Some(project) = session.ws.project_by_name(parts[0])
        && let Some(module) = session.ws.module_by_name(project, parts[1])
    {
        scopes.push((vec![module], &parts[2..]));
    }
    for project in session.projects.iter().rev() {
        if let Some(module) = session.ws.module_by_name(*project, parts[0]) {
            scopes.push((vec![module], &parts[1..]));
        }
    }
    scopes.push((session.modules(), &parts[..]));

    for (modules, rest) in scopes {
        if rest.is_empty() {
            return Ok(vec![module_decl(session, modules[0])]);
        }
        let mut found = Vec::new();
        for module in modules {
            for decl in module_decls(session, module, false) {
                if !eq(&decl.name, rest[0]) {
                    continue;
                }
                found.extend(descend(session, decl, &rest[1..]));
            }
        }
        if found.is_empty() {
            continue;
        }
        let first = &found[0];
        let accessors = found.iter().all(|d| {
            d.is_property()
                && d.module == first.module
                && d.container == first.container
                && eq(&d.name, &first.name)
        });
        if found.len() == 1 || accessors {
            return Ok(found);
        }
        return Err(CommandError::new(
            code::SYMBOL_AMBIGUOUS,
            format!("`{symbol}` names {} declarations; qualify it", found.len()),
        )
        .with_details(json!({
            "candidates": found.iter().map(|d| candidate(session, d)).collect::<Vec<_>>()
        })));
    }
    Err(CommandError::new(
        code::SYMBOL_NOT_FOUND,
        format!(
            "no declaration `{symbol}`; try ctx.outline or ctx.search_text --syntax-filter declarations"
        ),
    ))
}

/// Follow `rest` from `decl` into Type fields, Enum members or a
/// procedure's parameters and locals.
fn descend(session: &Session, decl: Decl, rest: &[&str]) -> Vec<Decl> {
    if rest.is_empty() {
        return vec![decl];
    }
    let mut out = Vec::new();
    if decl.is_procedure() {
        out.extend(
            locals(session, &decl)
                .into_iter()
                .filter(|l| rest.len() == 1 && eq(&l.name, rest[0])),
        );
    } else if matches!(decl.kind, "type" | "enum") {
        out.extend(
            module_decls(session, decl.module, true)
                .into_iter()
                .filter(|d| {
                    d.container == [decl.name.clone()] && rest.len() == 1 && eq(&d.name, rest[0])
                }),
        );
    }
    out
}

pub fn candidate(session: &Session, decl: &Decl) -> serde_json::Value {
    let (line, _) = session.file_position(decl.module, decl.selection.start);
    json!({
        "symbol": decl.symbol(session),
        "kind": decl.kind,
        "file": session.file_display(decl.module),
        "line": line,
    })
}

/// The innermost declaration containing `offset`: a local or parameter
/// whose name is at the offset, else the member around it.
pub fn enclosing(session: &Session, module: ModuleId, offset: u32) -> Option<Decl> {
    let decls = module_decls(session, module, true);
    let mut best: Option<Decl> = None;
    for decl in decls {
        if decl.range.start <= offset && offset <= decl.range.end {
            let narrower = best
                .as_ref()
                .is_none_or(|b| decl.range.len() <= b.range.len());
            if narrower {
                best = Some(decl);
            }
        }
    }
    if let Some(proc_decl) = best.as_ref().filter(|d| d.is_procedure())
        && let Some(local) = locals(session, proc_decl)
            .into_iter()
            .find(|l| l.selection.start <= offset && offset <= l.selection.end)
    {
        return Some(local);
    }
    best
}
