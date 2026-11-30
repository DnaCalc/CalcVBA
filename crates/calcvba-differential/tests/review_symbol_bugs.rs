//! dc-a7niy: symbol / constant-folding bugs claimed by the architecture review (dc-qgjfq),
//! each reproduced on VM3 and the JIT.

use calcvba_differential::{Canon, Executor, canon, run, run_modules};
use calcvba_runtime::Variant;
use calcvba_symbol::manifest::ModuleKind::Procedural;

fn check_str(source: &str, expected: &str) {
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

fn main_mod(body: &str) -> String {
    format!("Public r As Variant\n{body}")
}

#[test]
fn property_get_local_const_folds() {
    check_str(
        &main_mod(
            "Public Property Get Answer() As Long\n    Const K As Long = 42\n    Answer = K\nEnd Property\nSub Main()\n    r = CStr(Answer)\nEnd Sub\n",
        ),
        "42",
    );
}

#[test]
fn property_get_and_let_keep_their_own_optional_defaults() {
    check_str(
        &main_mod(
            "Dim stored As Long\nPublic Property Get P(Optional d As Long = 5) As Long\n    P = d\nEnd Property\nPublic Property Let P(Optional d As Long = 9, v As Long)\n    stored = d + v\nEnd Property\nSub Main()\n    P = 1\n    r = CStr(P) & \",\" & CStr(stored)\nEnd Sub\n",
        ),
        "5,10",
    );
}

#[test]
fn public_const_from_sibling_module_folds() {
    let a = "Public Const A As Long = 10\n";
    let main = "Public r As Variant\nPublic Const B As Long = A + 1\nSub F(Optional x As Long = A)\n    r = CStr(x) & \",\" & CStr(B)\nEnd Sub\nSub Main()\n    F\nEnd Sub\n";
    for executor in [Executor::Vm3, Executor::Jit] {
        let modules = [("Module1", Procedural, a), ("Main", Procedural, main)];
        let outcome = run_modules(executor, &modules, "VBAProject");
        let values = outcome
            .result
            .unwrap_or_else(|e| panic!("{executor:?} run failed: {e}"));
        assert_eq!(
            values.first(),
            Some(&canon(&Variant::from_string("10,11"))),
            "{executor:?} {values:?}"
        );
    }
}

#[test]
fn const_string_plus_string_folds() {
    check_str(
        &main_mod("Const S As String = \"a\" + \"b\"\nSub Main()\n    r = S\nEnd Sub\n"),
        "ab",
    );
}

#[test]
fn const_negated_true_folds() {
    check_str(
        &main_mod("Const N As Integer = -True\nSub Main()\n    r = CStr(N)\nEnd Sub\n"),
        "1",
    );
}

#[test]
fn const_currency_keeps_full_precision() {
    check_str(
        &main_mod(
            "Const C As Currency = 922337203685477.5807@\nSub Main()\n    r = CStr(C)\nEnd Sub\n",
        ),
        "922337203685477.5807",
    );
}

#[test]
fn private_const_from_sibling_module_does_not_fold() {
    let a = "Const A As Long = 10\n";
    let main = "Public r As Variant\nPublic Const B As Long = A + 1\nSub Main()\n    r = CStr(B)\nEnd Sub\n";
    for executor in [Executor::Vm3, Executor::Jit] {
        let modules = [("Module1", Procedural, a), ("Main", Procedural, main)];
        let outcome = run_modules(executor, &modules, "VBAProject");
        assert!(
            outcome.unsupported.is_some() || outcome.result.is_err(),
            "{executor:?} folded a private sibling Const"
        );
    }
}

#[test]
fn const_float_overflow_is_not_folded_to_infinity() {
    let source = "Public r As Variant\nConst X As Double = 1E308 * 10\nSub Main()\n    r = CStr(X)\nEnd Sub\n";
    for executor in [Executor::Vm3, Executor::Jit] {
        let outcome = run(executor, source);
        assert!(
            outcome.unsupported.is_some() || outcome.result.is_err(),
            "{executor:?} folded an overflowing Const: {:?}",
            outcome.result
        );
    }
}

fn redim_field_case(fill: &str, want: &str) {
    use calcvba_symbol::manifest::ModuleKind::Class;
    let cls = format!(
        "Private arr() As Long\nPublic Sub Fill()\n{fill}End Sub\nPublic Function Ub() As Long\n    Ub = UBound(arr)\nEnd Function\n"
    );
    let main = "Public r As Variant\nSub Main()\n    Dim o As New Holder\n    o.Fill\n    r = CStr(o.Ub())\nEnd Sub\n";
    for executor in [Executor::Vm3, Executor::Jit] {
        let modules = [("Holder", Class, cls.as_str()), ("Main", Procedural, main)];
        let outcome = run_modules(executor, &modules, "VBAProject");
        let values = outcome
            .result
            .unwrap_or_else(|e| panic!("{executor:?} run failed: {e}"));
        assert_eq!(
            values.first(),
            Some(&canon(&Variant::from_string(want))),
            "{executor:?} {values:?}"
        );
    }
}

#[test]
fn redim_me_field_does_not_create_a_shadowing_local() {
    redim_field_case("    ReDim Me.arr(5)\n    ReDim Preserve Me.arr(7)\n", "7");
}

#[test]
fn redim_with_member_does_not_create_a_shadowing_local() {
    redim_field_case("    With Me\n        ReDim .arr(5)\n    End With\n", "5");
}
