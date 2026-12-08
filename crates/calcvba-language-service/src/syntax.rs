//! Small helpers over the compiler's lossless syntax tree.

use calcvba_syntax::{SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken};

use crate::text::TextRange;

/// Call `f` for every token under `node`, in text order.
pub(crate) fn visit_tokens<'a>(node: SyntaxNode<'a>, f: &mut impl FnMut(SyntaxToken<'a>)) {
    for child in node.children() {
        match child {
            SyntaxElement::Token(token) => f(token),
            SyntaxElement::Node(node) => visit_tokens(node, f),
        }
    }
}

pub(crate) fn node_range(node: SyntaxNode<'_>) -> TextRange {
    let (start, end) = node.text_range();
    TextRange::new(start, end)
}

pub(crate) fn token_range(token: SyntaxToken<'_>) -> TextRange {
    TextRange::new(token.offset, token.offset + token.text.len() as u32)
}

/// The name a token spells, without brackets.
pub(crate) fn name_text<'a>(token: &SyntaxToken<'a>) -> &'a str {
    let text = token.text;
    if token.kind == SyntaxKind::BracketedIdent {
        text.trim_start_matches('[').trim_end_matches(']')
    } else {
        text
    }
}

/// A one-line rendering of `node`'s text up to its first line break outside
/// a line continuation: runs of whitespace and continuations become a space.
pub(crate) fn header_text(node: SyntaxNode<'_>) -> String {
    let mut out = String::new();
    let mut pending_space = false;
    let mut done = false;
    visit_tokens(node, &mut |token| {
        if done {
            return;
        }
        match token.kind {
            SyntaxKind::Newline => done = true,
            SyntaxKind::Whitespace | SyntaxKind::LineContinuation => pending_space = true,
            SyntaxKind::Comment => {}
            _ => {
                if pending_space && !out.is_empty() {
                    out.push(' ');
                }
                pending_space = false;
                out.push_str(token.text);
            }
        }
    });
    out
}
