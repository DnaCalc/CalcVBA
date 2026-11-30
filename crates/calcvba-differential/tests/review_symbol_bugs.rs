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
#[ignore = "dc-a7niy pending"]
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
#[ignore = "dc-a7niy pending"]
fn optional_variant_default_empty() {
    check_str(
        &main_mod(
            "Sub Foo(Optional v As Variant = Empty)\n    r = TypeName(v)\nEnd Sub\nSub Main()\n    Foo\nEnd Sub\n",
        ),
        "Empty",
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
#[ignore = "dc-a7niy pending"]
fn redim_implicit_local_with_as_type() {
    check_str(
        &main_mod(
            "Sub Main()\n    ReDim a(1 To 5) As Long\n    a(2) = 7\n    r = TypeName(a) & \",\" & CStr(a(2))\nEnd Sub\n",
        ),
        "Long(),7",
    );
}

#[test]
#[ignore = "dc-a7niy pending"]
fn redim_implicit_local_fails_under_option_explicit() {
    let source = "Option Explicit\nPublic r As Variant\nSub Main()\n    ReDim a(5)\n    r = \"compiled\"\nEnd Sub\n";
    for executor in [Executor::Vm3, Executor::Jit] {
        let outcome = run(executor, source);
        assert!(
            outcome.unsupported.is_some() || outcome.result.is_err(),
            "{executor:?} compiled an undeclared ReDim target under Option Explicit"
        );
    }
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
