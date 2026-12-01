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

/// dc-a7niy review row 6, Excel 16.0.20625.20142 (VBE Debug > Compile, 2026-12-01): after an
/// operand `&h` followed by a hex digit is a hex literal, so `s = "x" &hello` and `s = "x" &h10`
/// leave tokens after a complete expression, which the compiler refuses (the line is selected and
/// Compile stays enabled; Application.Run cannot run the project). `&hz` and a lone `&h` are a
/// concatenation with the variable and compile.
#[test]
fn hex_literal_after_an_operand_leaves_tokens_that_are_a_syntax_error() {
    for src in [
        "Sub M()\n s = \"x\" &hello\nEnd Sub\n",
        "Sub M()\n s = \"x\" &h10\nEnd Sub\n",
        "Sub M()\n s = \"x\" 14\nEnd Sub\n",
    ] {
        let parsed = calcvba_syntax::parse(src);
        assert!(
            parsed
                .errors()
                .iter()
                .any(|e| e.message == "expected end of statement"),
            "{src}"
        );
    }
    for src in [
        "Sub M()\n s = \"x\" &hz\nEnd Sub\n",
        "Sub M()\n s = \"x\" &h\nEnd Sub\n",
    ] {
        assert!(calcvba_syntax::parse(src).errors().is_empty(), "{src}");
    }
}
