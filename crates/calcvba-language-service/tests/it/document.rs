//! The document tree keeps the module's own text, directives and inactive
//! code included; the compiler's view is the same text with those lines
//! blanked (cvr1 review finding 15).

use crate::common;

use calcvba_language_service::{
    DocumentElement, DocumentNode, DocumentTokenKind, ExcludedKind, TextRange,
};
use common::*;

const SOURCE: &str = "Option Explicit\r
#Const FAST = 1\r
#If FAST Then\r
Public Function Speed() As Long\r
    Speed = 2\r
End Function\r
#Else\r
Public Function Speed() As Long\r
    Speed = 1 ' é\r
End Function\r
#End If\r
#If FAST And _\r
    Not FAST Then\r
Sub Never()\r
End Sub\r
#End If\r
Sub Main()\r
    Debug.Print Speed()\r
End Sub\r
";

fn tokens(node: &DocumentNode, out: &mut Vec<(DocumentTokenKind, TextRange)>) {
    for child in &node.children {
        match child {
            DocumentElement::Node(node) => tokens(node, out),
            DocumentElement::Token(token) => out.push((token.kind, token.range)),
        }
    }
}

fn texts<'a>(
    text: &'a str,
    all: &[(DocumentTokenKind, TextRange)],
    kind: DocumentTokenKind,
) -> Vec<&'a str> {
    all.iter()
        .filter(|(k, _)| *k == kind)
        .map(|(_, r)| &text[r.start as usize..r.end as usize])
        .collect()
}

#[test]
fn the_document_tree_is_the_module_text_with_its_directives_and_inactive_code() {
    let (ws, project) = workspace(&[("Module1", SOURCE)]);
    assert_eq!(ws.diagnostics(project), vec![]);
    let module = module_id(&ws, project, "Module1");
    let tree = ws.document_tree(module).unwrap();
    assert_eq!(tree.range, TextRange::new(0, SOURCE.len() as u32));
    let mut all = Vec::new();
    tokens(&tree, &mut all);
    // Lossless: the tokens tile the text.
    let mut at = 0;
    for (_, range) in &all {
        assert_eq!(range.start, at, "{all:?}");
        at = range.end;
    }
    assert_eq!(at as usize, SOURCE.len());
    assert_eq!(
        texts(SOURCE, &all, DocumentTokenKind::Directive),
        [
            "#Const FAST = 1",
            "#If FAST Then",
            "#Else",
            "#End If",
            "#If FAST And _",
            "Not FAST Then",
            "#End If",
        ]
    );
    assert_eq!(
        texts(SOURCE, &all, DocumentTokenKind::InactiveText),
        [
            "Public Function Speed() As Long",
            "Speed = 1 ' é",
            "End Function",
            "Sub Never()",
            "End Sub",
        ]
    );
    // The active code is parsed as the compiler parses it.
    let speed = SOURCE.find("Speed() As Long").unwrap() as u32;
    assert!(all.iter().any(|(k, r)| *k
        == DocumentTokenKind::Syntax(calcvba_syntax::SyntaxKind::Ident)
        && r.start == speed));
}

#[test]
fn the_compiler_view_blanks_the_excluded_lines_at_the_same_offsets() {
    let (ws, project) = workspace(&[("Module1", SOURCE)]);
    let module = module_id(&ws, project, "Module1");
    let parse = ws.module_parse(module).unwrap();
    assert!(parse.parse.errors().is_empty());
    assert_eq!(parse.source.len(), SOURCE.len());
    let excluded: Vec<_> = parse
        .excluded
        .iter()
        .map(|l| {
            (
                l.kind,
                &SOURCE[l.range.start as usize..l.range.end as usize],
            )
        })
        .collect();
    assert_eq!(excluded.len(), 12, "{excluded:?}");
    assert_eq!(excluded[0], (ExcludedKind::Directive, "#Const FAST = 1"));
    assert_eq!(excluded[4], (ExcludedKind::Inactive, "Speed = 1 ' é"));
    assert_eq!(excluded[8], (ExcludedKind::Directive, "Not FAST Then"));
    for line in &parse.excluded {
        let seen = &parse.source[line.range.start as usize..line.range.end as usize];
        assert!(seen.trim().is_empty(), "{seen:?}");
    }
}

/// The excluded lines are the same lines at CRLF, LF and CR: a CR-only
/// module was one line, so no directive or inactive line was found
/// (cvr1 12:19 finding 10's family).
#[test]
fn the_excluded_lines_are_found_at_any_line_break() {
    let excluded_of = |source: &str| {
        let (ws, project) = workspace(&[("Module1", source)]);
        let module = module_id(&ws, project, "Module1");
        let parse = ws.module_parse(module).unwrap();
        parse
            .excluded
            .iter()
            .map(|l| {
                (
                    l.kind,
                    source[l.range.start as usize..l.range.end as usize].to_string(),
                )
            })
            .collect::<Vec<_>>()
    };
    let crlf = excluded_of(SOURCE);
    assert_eq!(crlf.len(), 12);
    for eol in ["\n", "\r"] {
        assert_eq!(excluded_of(&SOURCE.replace("\r\n", eol)), crlf, "{eol:?}");
    }
}
