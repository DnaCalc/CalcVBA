//! Module outline: the module-level declarations, as the VBE's procedure
//! list and an editor's document symbols show them.

use calcvba_syntax::{SyntaxKind, SyntaxNode, SyntaxToken};

use crate::syntax::{header_text, name_text, node_range, token_range};
use crate::text::TextRange;
use crate::workspace::{ModuleId, Workspace};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutlineKind {
    Sub,
    Function,
    PropertyGet,
    PropertyLet,
    PropertySet,
    Declare,
    Event,
    Type,
    Field,
    Enum,
    EnumMember,
    Const,
    Variable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineItem {
    pub name: String,
    pub kind: OutlineKind,
    /// The whole declaration.
    pub range: TextRange,
    /// The declared name.
    pub selection_range: TextRange,
    /// The declaration's first logical line, continuations joined.
    pub detail: String,
    pub children: Vec<OutlineItem>,
}

impl Workspace {
    /// The module-level declarations of `module` in text order. Declarations
    /// in inactive `#If` branches are absent, as the compiler does not see them.
    pub fn outline(&self, module: ModuleId) -> Vec<OutlineItem> {
        let Some(parse) = self.module_parse(module) else {
            return Vec::new();
        };
        let root = parse.parse.syntax();
        let mut items = Vec::new();
        for node in root.child_nodes() {
            outline_node(node, &mut items);
        }
        items
    }
}

fn outline_node(node: SyntaxNode<'_>, items: &mut Vec<OutlineItem>) {
    match node.kind() {
        SyntaxKind::SubDecl | SyntaxKind::FunctionDecl | SyntaxKind::PropertyDecl => {
            let Some(name) = node.proc_name_token() else {
                return;
            };
            let kind = match node.kind() {
                SyntaxKind::SubDecl => OutlineKind::Sub,
                SyntaxKind::FunctionDecl => OutlineKind::Function,
                _ => property_kind(node),
            };
            items.push(item(node, name, kind, Vec::new()));
        }
        SyntaxKind::DeclareStmt => {
            if let Some(name) = declare_name(node) {
                items.push(item(node, name, OutlineKind::Declare, Vec::new()));
            }
        }
        SyntaxKind::EventDecl => {
            if let Some(name) = first_name_token(node) {
                items.push(item(node, name, OutlineKind::Event, Vec::new()));
            }
        }
        SyntaxKind::TypeBlock => {
            if let Some(name) = first_name_token(node) {
                let fields = node
                    .type_fields()
                    .into_iter()
                    .filter_map(|f| Some(item(f, f.declarator_name()?, OutlineKind::Field, vec![])))
                    .collect();
                items.push(item(node, name, OutlineKind::Type, fields));
            }
        }
        SyntaxKind::EnumBlock => {
            if let Some(name) = first_name_token(node) {
                let members = node
                    .enum_members()
                    .into_iter()
                    .filter_map(|m| {
                        Some(item(
                            m,
                            m.declarator_name()?,
                            OutlineKind::EnumMember,
                            vec![],
                        ))
                    })
                    .collect();
                items.push(item(node, name, OutlineKind::Enum, members));
            }
        }
        SyntaxKind::ConstStmt | SyntaxKind::DimStmt => {
            let kind = if node.kind() == SyntaxKind::ConstStmt {
                OutlineKind::Const
            } else {
                OutlineKind::Variable
            };
            for declarator in node.declarators() {
                if let Some(name) = declarator.declarator_name() {
                    let mut entry = item(declarator, name, kind, Vec::new());
                    entry.detail = header_text(declarator);
                    items.push(entry);
                }
            }
        }
        _ => {}
    }
}

fn item(
    node: SyntaxNode<'_>,
    name: SyntaxToken<'_>,
    kind: OutlineKind,
    children: Vec<OutlineItem>,
) -> OutlineItem {
    OutlineItem {
        name: name_text(&name).to_string(),
        kind,
        range: trimmed_range(node),
        selection_range: token_range(name),
        detail: header_text(node),
        children,
    }
}

/// The node's range without the line break and trivia that end it.
fn trimmed_range(node: SyntaxNode<'_>) -> TextRange {
    let mut range = node_range(node);
    let mut last_end = None;
    crate::syntax::visit_tokens(node, &mut |token| {
        if !token.kind.is_trivia() {
            last_end = Some(token.offset + token.text.len() as u32);
        }
    });
    if let Some(end) = last_end {
        range.end = end;
    }
    range
}

fn property_kind(node: SyntaxNode<'_>) -> OutlineKind {
    for token in node.child_tokens() {
        match token.kind {
            SyntaxKind::KwLet => return OutlineKind::PropertyLet,
            SyntaxKind::KwSet => return OutlineKind::PropertySet,
            SyntaxKind::KwGet => return OutlineKind::PropertyGet,
            _ => {}
        }
    }
    OutlineKind::PropertyGet
}

/// The first identifier among a declaration's own tokens.
fn first_name_token(node: SyntaxNode<'_>) -> Option<SyntaxToken<'_>> {
    node.child_tokens()
        .into_iter()
        .find(|t| matches!(t.kind, SyntaxKind::Ident | SyntaxKind::BracketedIdent))
}

/// A `Declare`'s procedure name: the name after `Sub`/`Function`.
fn declare_name(node: SyntaxNode<'_>) -> Option<SyntaxToken<'_>> {
    let mut tokens = node
        .child_tokens()
        .into_iter()
        .filter(|t| !t.kind.is_trivia());
    tokens.find(|t| matches!(t.kind, SyntaxKind::KwSub | SyntaxKind::KwFunction))?;
    tokens.next()
}
