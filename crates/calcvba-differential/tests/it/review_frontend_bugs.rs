//! dc-a7niy: front-end bugs claimed by the architecture review (dc-qgjfq), each reproduced on
//! VM3 and the JIT. Expected values are VBA's documented behaviour.

use calcvba_differential::{Canon, Executor, canon, run};
use calcvba_runtime::Variant;

fn check(source: &str, expected: &str) {
    for executor in [Executor::Vm3, Executor::Jit] {
        let outcome = run(executor, source);
        assert!(
            outcome.unsupported.is_none(),
            "{executor:?} unsupported: {:?}",
            outcome.unsupported
        );
        let snap = outcome
            .result
            .unwrap_or_else(|e| panic!("{executor:?} run failed: {e}"));
        let want: Canon = canon(&Variant::from_string(expected));
        assert_eq!(snap.first(), Some(&want), "{executor:?} {snap:?}");
    }
}

#[test]
fn select_case_is_after_comma_is_not_widened() {
    check(
        "Public r As Variant\nSub Main()\n    Dim x As Long\n    x = 5\n    Select Case x\n    Case 1, Is > 10\n        r = \"hit\"\n    Case Else\n        r = \"else\"\n    End Select\nEnd Sub\n",
        "else",
    );
}

#[test]
fn select_case_second_is_clause_is_kept() {
    check(
        "Public r As Variant\nSub Main()\n    Dim x As Long\n    x = 200\n    Select Case x\n    Case Is < 0, Is > 100\n        r = \"hit\"\n    Case Else\n        r = \"else\"\n    End Select\nEnd Sub\n",
        "hit",
    );
}

#[test]
fn else_colon_keeps_multiline_body() {
    check(
        "Public r As Variant\nSub Main()\n    Dim x As Long\n    If False Then\n        x = 1\n    Else:\n        x = 2\n    End If\n    r = CStr(x)\nEnd Sub\n",
        "2",
    );
}

#[test]
fn elseif_then_colon_keeps_multiline_body() {
    check(
        "Public r As Variant\nSub Main()\n    Dim x As Long\n    If False Then\n        x = 1\n    ElseIf True Then:\n        x = 3\n    End If\n    r = CStr(x)\nEnd Sub\n",
        "3",
    );
}

#[test]
fn for_counter_with_type_suffix() {
    check(
        "Public r As Variant\nSub Main()\n    Dim t As Long\n    For i% = 1 To 3\n        t = t + i%\n    Next i%\n    r = CStr(t)\nEnd Sub\n",
        "6",
    );
}

#[test]
fn bare_call_with_not_argument() {
    check(
        "Public r As Variant\nSub Check(b As Boolean)\n    r = CStr(b)\nEnd Sub\nSub Main()\n    Dim x As Long\n    x = 2\n    Check Not x = 1\nEnd Sub\n",
        "True",
    );
}

#[test]
fn bare_call_with_negative_argument() {
    check(
        "Public r As Variant\nSub Check(b As Boolean)\n    r = CStr(b)\nEnd Sub\nSub Main()\n    Dim x As Long\n    x = -1\n    Check -1 = x\nEnd Sub\n",
        "True",
    );
}

#[test]
fn bare_call_with_empty_argument() {
    check(
        "Public r As Variant\nSub Check(b As Boolean)\n    r = CStr(b)\nEnd Sub\nSub Main()\n    Dim x As Variant\n    Check Empty = x\nEnd Sub\n",
        "True",
    );
}

#[test]
fn ampersand_o_after_string_is_concatenation() {
    check(
        "Public r As Variant\nSub Main()\n    Dim obj As String\n    obj = \"y\"\n    r = \"x\" &obj\nEnd Sub\n",
        "xy",
    );
}

#[test]
fn ampersand_digits_after_true_is_concatenation() {
    check(
        "Public r As Variant\nSub Main()\n    Dim s As String\n    s = True &17\n    r = s\nEnd Sub\n",
        "True17",
    );
}

#[test]
fn else_colon_statement_then_more_lines() {
    check(
        "Public r As Variant\nSub Main()\n    Dim x As Long\n    If False Then\n        x = 1\n    Else: x = 2\n        x = x + 5\n    End If\n    r = CStr(x)\nEnd Sub\n",
        "7",
    );
}
