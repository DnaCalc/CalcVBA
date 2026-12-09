//! The document tree: a module's own text as a lossless syntax tree.
//!
//! The compiler parses a module after conditional compilation, with its
//! directive lines and inactive code blanked ([`crate::ModuleParse`], the
//! compiler's view). The document tree is that parse with the blanked lines
//! put back as tokens of their own, as Roslyn keeps directives and disabled
//! text as trivia: its tokens tile the module's text exactly, so an editor
//! can render or analyse a `#If Win64` module, fallback branch included,
//! from one tree. Both come from the same snapshot and share offsets.

use calcvba_syntax::{SyntaxElement, SyntaxKind, SyntaxNode};

use crate::text::TextRange;
use crate::workspace::{ExcludedKind, ExcludedLine, ModuleId, Solution};

/// A node of the document tree: a node of the compiler's parse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentNode {
    pub kind: SyntaxKind,
    pub range: TextRange,
    pub children: Vec<DocumentElement>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocumentElement {
    Node(DocumentNode),
    Token(DocumentToken),
}

/// A token of the document tree; its text is the module text at `range`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DocumentToken {
    pub kind: DocumentTokenKind,
    pub range: TextRange,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentTokenKind {
    /// A token of the compiler's parse.
    Syntax(SyntaxKind),
    /// A conditional-compilation directive line (or a line it continues
    /// onto), without its indentation and line break.
    Directive,
    /// A line of code in a branch that is not compiled.
    InactiveText,
    /// A line of a class or form file's export header (`VERSION`, its
    /// `BEGIN ... END` block), without its indentation and line break.
    ExportHeader,
}

impl DocumentTokenKind {
    /// The kind as the service protocol spells it: the parser's kind name,
    /// or `Directive` / `InactiveText` / `ExportHeader`.
    pub fn name(self) -> String {
        match self {
            DocumentTokenKind::Syntax(kind) => format!("{kind:?}"),
            DocumentTokenKind::Directive => "Directive".to_string(),
            DocumentTokenKind::InactiveText => "InactiveText".to_string(),
            DocumentTokenKind::ExportHeader => "ExportHeader".to_string(),
        }
    }

    /// Whitespace, line breaks, line continuations and comments.
    pub fn is_trivia(self) -> bool {
        matches!(self, DocumentTokenKind::Syntax(kind) if kind.is_trivia())
    }
}

impl Solution {
    /// The module's document tree: the compiler's parse of the module, with
    /// the lines conditional compilation leaves out as [`Directive`] and
    /// [`InactiveText`] tokens, so the tokens' ranges tile the module text.
    ///
    /// [`Directive`]: DocumentTokenKind::Directive
    /// [`InactiveText`]: DocumentTokenKind::InactiveText
    pub fn document_tree(&self, module: ModuleId) -> Option<DocumentNode> {
        let parse = self.module_parse(module)?;
        let mut excluded = Excluded {
            lines: &parse.excluded,
            next: 0,
        };
        Some(document_node(parse.parse.syntax(), &mut excluded))
    }
}

/// The excluded lines not yet placed, in text order.
struct Excluded<'a> {
    lines: &'a [ExcludedLine],
    next: usize,
}

fn document_node(node: SyntaxNode<'_>, excluded: &mut Excluded<'_>) -> DocumentNode {
    let (start, end) = node.text_range();
    let mut children = Vec::new();
    for child in node.children() {
        match child {
            SyntaxElement::Node(child) => {
                children.push(DocumentElement::Node(document_node(child, excluded)))
            }
            SyntaxElement::Token(token) => {
                let range = TextRange::new(token.offset, token.offset + token.text.len() as u32);
                split_token(token.kind, range, excluded, &mut children);
            }
        }
    }
    DocumentNode {
        kind: node.kind(),
        range: TextRange::new(start, end),
        children,
    }
}

/// `range` (a token of `kind`) as document tokens that tile it: the parts of
/// excluded lines inside it as directive or inactive tokens, the rest as
/// `kind`. In the compiler's view an excluded line is blanked whole, so it
/// lies inside one whitespace token.
fn split_token(
    kind: SyntaxKind,
    range: TextRange,
    excluded: &mut Excluded<'_>,
    out: &mut Vec<DocumentElement>,
) {
    let lines = excluded.lines;
    while excluded.next < lines.len() && lines[excluded.next].range.end <= range.start {
        excluded.next += 1;
    }
    let mut at = range.start;
    let mut index = excluded.next;
    while index < lines.len() && lines[index].range.start < range.end {
        let line = lines[index];
        let start = line.range.start.max(at);
        let end = line.range.end.min(range.end);
        if start > at {
            push(out, DocumentTokenKind::Syntax(kind), at, start);
        }
        if end > start {
            let excluded_kind = match line.kind {
                ExcludedKind::Directive => DocumentTokenKind::Directive,
                ExcludedKind::Inactive => DocumentTokenKind::InactiveText,
                ExcludedKind::Header => DocumentTokenKind::ExportHeader,
            };
            push(out, excluded_kind, start, end);
        }
        at = at.max(end);
        if line.range.end > range.end {
            // The line runs on into the next token.
            break;
        }
        index += 1;
    }
    excluded.next = index;
    if at < range.end {
        push(out, DocumentTokenKind::Syntax(kind), at, range.end);
    }
}

fn push(out: &mut Vec<DocumentElement>, kind: DocumentTokenKind, start: u32, end: u32) {
    out.push(DocumentElement::Token(DocumentToken {
        kind,
        range: TextRange::new(start, end),
    }));
}
