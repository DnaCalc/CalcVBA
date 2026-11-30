//! dc-a7niy: JIT / VM3 runtime bugs claimed by the architecture review (dc-qgjfq).

use calcvba_differential::{Canon, Executor, canon, run};
use calcvba_runtime::Variant;

fn check(executor: Executor, source: &str, expected: &str) {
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

fn check_both(source: &str, expected: &str) {
    check(Executor::Vm3, source, expected);
    check(Executor::Jit, source, expected);
}

#[test]
fn runaway_recursion_raises_out_of_stack_space() {
    let source = "Public r As Variant\nFunction Down(n As Long) As Long\n    Down = Down(n + 1) + 1\nEnd Function\nSub Main()\n    On Error Resume Next\n    Dim x As Long\n    x = Down(0)\n    r = CStr(Err.Number)\nEnd Sub\n";
    check(Executor::Vm3, source, "28");
}

#[test]
fn runaway_recursion_raises_out_of_stack_space_on_the_jit() {
    let source = "Public r As Variant\nFunction Down(n As Long) As Long\n    Down = Down(n + 1) + 1\nEnd Function\nSub Main()\n    On Error Resume Next\n    Dim x As Long\n    x = Down(0)\n    r = CStr(Err.Number)\nEnd Sub\n";
    check(Executor::Jit, source, "28");
}

#[test]
fn omitted_optional_variant_passes_through_a_call() {
    let source = "Public r As Variant\nSub Inner(Optional v As Variant)\n    r = CStr(IsMissing(v))\nEnd Sub\nSub Outer(Optional v As Variant)\n    Inner v\nEnd Sub\nSub Main()\n    Outer\nEnd Sub\n";
    check_both(source, "True");
}

#[test]
fn for_loop_counter_through_byref_variant_keeps_the_link() {
    let source = "Public r As Variant\nSub Bump(ByRef v As Variant)\n    v = v + 100\nEnd Sub\nSub Main()\n    Dim i As Variant\n    For i = 1 To 3\n        Bump i\n        If i > 3 Then Exit For\n    Next i\n    r = CStr(i)\nEnd Sub\n";
    // i = 1 -> 101 -> exit; the counter holds 101.
    check_both(source, "101");
}
