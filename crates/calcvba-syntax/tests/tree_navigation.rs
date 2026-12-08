//! Editor navigation over the red tree: the token at an offset, the node
//! covering a range, and a node's parent and ancestors within its root.

use calcvba_syntax::red::TokenAtOffset;
use calcvba_syntax::{SyntaxKind, parse};

const SOURCE: &str = "Sub Main()\r\n    total = count + 1\r\nEnd Sub\r\n";

fn offset_of(needle: &str) -> u32 {
    SOURCE.find(needle).expect("needle in source") as u32
}

#[test]
fn an_offset_inside_a_token_is_that_token() {
    let parse = parse(SOURCE);
    let root = parse.syntax();
    let inside = offset_of("count") + 2;
    match root.token_at_offset(inside) {
        TokenAtOffset::Single(token) => {
            assert_eq!(token.text, "count");
            assert_eq!(token.kind, SyntaxKind::Ident);
            assert_eq!(token.range(), (offset_of("count"), offset_of("count") + 5));
        }
        other => panic!("expected one token, got {other:?}"),
    }
}

#[test]
fn an_offset_between_two_tokens_touches_both() {
    let parse = parse(SOURCE);
    let root = parse.syntax();
    let end_of_count = offset_of("count") + 5;
    match root.token_at_offset(end_of_count) {
        TokenAtOffset::Between(left, right) => {
            assert_eq!(left.text, "count");
            assert_eq!(right.kind, SyntaxKind::Whitespace);
        }
        other => panic!("expected two tokens, got {other:?}"),
    }
    // An editor caret just after a name still means that name.
    let name = root
        .token_at_offset(end_of_count)
        .prefer(|t| !t.kind.is_trivia())
        .expect("a token at the caret");
    assert_eq!(name.text, "count");
}

#[test]
fn offsets_at_the_ends_and_beyond_the_text() {
    let parse = parse(SOURCE);
    let root = parse.syntax();
    assert!(matches!(
        root.token_at_offset(0),
        TokenAtOffset::Single(t) if t.text == "Sub"
    ));
    assert!(matches!(
        root.token_at_offset(SOURCE.len() as u32),
        TokenAtOffset::Single(t) if t.kind == SyntaxKind::Newline
    ));
    assert!(matches!(
        root.token_at_offset(SOURCE.len() as u32 + 1),
        TokenAtOffset::None
    ));
}

#[test]
fn ancestors_of_a_name_run_from_its_expression_to_the_root() {
    let parse = parse(SOURCE);
    let root = parse.syntax();
    let token = root
        .token_at_offset(offset_of("count") + 1)
        .prefer(|t| !t.kind.is_trivia())
        .expect("token");
    let kinds: Vec<SyntaxKind> = token
        .ancestors_in(root)
        .into_iter()
        .map(|n| n.kind())
        .collect();
    assert_eq!(kinds.first(), Some(&SyntaxKind::IdentExpr), "{kinds:?}");
    assert!(kinds.contains(&SyntaxKind::BinaryExpr), "{kinds:?}");
    assert!(kinds.contains(&SyntaxKind::AssignStmt), "{kinds:?}");
    assert!(kinds.contains(&SyntaxKind::SubDecl), "{kinds:?}");
    assert_eq!(kinds.last(), Some(&SyntaxKind::SourceFile), "{kinds:?}");

    let ident = token.parent_in(root).expect("the token's parent");
    assert_eq!(ident.kind(), SyntaxKind::IdentExpr);
    let binary = ident.parent_in(root).expect("the name's parent");
    assert_eq!(binary.kind(), SyntaxKind::BinaryExpr);
    assert!(binary.is_same(&ident.ancestors_in(root)[0]));
    assert!(root.parent_in(root).is_none());
}

#[test]
fn the_covering_node_of_a_range_is_the_innermost_node_containing_it() {
    let parse = parse(SOURCE);
    let root = parse.syntax();
    let start = offset_of("count");
    let end = offset_of("1\r\n") + 1;
    let node = root.covering_node(start, end).expect("covering node");
    assert_eq!(node.kind(), SyntaxKind::BinaryExpr);
    assert_eq!(node.text_range(), (start, end));
    let name = root.covering_node(start, start + 5).expect("name");
    assert_eq!(name.kind(), SyntaxKind::IdentExpr);
    assert!(root.covering_node(0, SOURCE.len() as u32 + 1).is_none());
}

#[test]
fn the_significant_range_of_a_node_leaves_out_its_trivia() {
    let parse = parse(SOURCE);
    let root = parse.syntax();
    let statement = root
        .covering_node(offset_of("total"), offset_of("total") + 5)
        .and_then(|name| {
            name.ancestors_in(root)
                .into_iter()
                .find(|n| n.kind() == SyntaxKind::AssignStmt)
        })
        .expect("assignment");
    let end = offset_of("1\r\n") + 1;
    assert_eq!(
        statement.significant_range(),
        Some((offset_of("total"), end))
    );
    assert_eq!(root.significant_range(), Some((0, SOURCE.len() as u32 - 2)));
}
