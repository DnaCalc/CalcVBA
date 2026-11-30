//! dc-a7niy: lexer bugs claimed by the architecture review (dc-qgjfq).

use calcvba_syntax::lexer::tokenize;
use calcvba_syntax::syntax_kind::SyntaxKind;

fn has_kind(src: &str, kind: SyntaxKind) -> bool {
    tokenize(src).iter().any(|(k, _)| *k == kind)
}

#[test]
fn file_number_then_single_letter_double_is_not_a_date() {
    assert!(!has_kind("Print #1, a#", SyntaxKind::DateLiteral));
    assert!(!has_kind("Input #1, d#", SyntaxKind::DateLiteral));
}

#[test]
fn file_number_then_negative_double_is_not_a_date() {
    assert!(!has_kind("Print #1, -1#", SyntaxKind::DateLiteral));
}

#[test]
fn real_date_literals_still_lex() {
    for src in [
        "x = #1/1/2000#",
        "x = #1-1-2000#",
        "x = #Jan 1, 2000#",
        "x = #12:30:00 PM#",
        "x = #Sep 5, 1999#",
    ] {
        assert!(has_kind(src, SyntaxKind::DateLiteral), "{src}");
    }
}

#[test]
fn ampersand_without_digits_is_concatenation() {
    assert!(!has_kind("s = \"x\" &obj", SyntaxKind::OctLiteral));
    assert!(!has_kind("s = \"x\" &hzz", SyntaxKind::HexLiteral));
}

#[test]
fn ampersand_digits_after_keyword_operand_is_concatenation() {
    assert!(!has_kind("s = True &17", SyntaxKind::OctLiteral));
    assert!(!has_kind("s = Me &17", SyntaxKind::OctLiteral));
}

#[test]
fn trailing_decimal_point_is_a_float() {
    for src in ["x = 1.", "x = 2. + 3", "x = (4.)", "x = 5.#", "x = 1.E2"] {
        assert!(has_kind(src, SyntaxKind::FloatLiteral), "{src}");
    }
    assert!(!has_kind("x = 1", SyntaxKind::FloatLiteral));
}
