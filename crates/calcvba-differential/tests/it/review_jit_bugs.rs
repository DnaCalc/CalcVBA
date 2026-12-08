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

fn check_modules_both(
    modules: &[(&str, calcvba_symbol::manifest::ModuleKind, &str)],
    expected: &str,
) {
    for executor in [Executor::Vm3, Executor::Jit] {
        let outcome = calcvba_differential::run_modules(executor, modules, "VBAProject");
        assert!(
            outcome.unsupported.is_none(),
            "{executor:?} unsupported: {:?}",
            outcome.unsupported
        );
        assert!(
            outcome
                .handle_balance
                .is_none_or(|balance| balance.is_zero()),
            "{executor:?} leaked runtime handles: {:?}",
            outcome.handle_balance
        );
        let values = outcome
            .result
            .unwrap_or_else(|e| panic!("{executor:?} run failed: {e}"));
        assert_eq!(
            values.first(),
            Some(&canon(&Variant::from_string(expected))),
            "{executor:?} {values:?}"
        );
    }
}

const LOGGER: &str = "Public Log As String\n";
const THING: &str =
    "Private Sub Class_Terminate()\n    Logger.Log = Logger.Log & \"T,\"\nEnd Sub\n";

#[test]
fn class_terminate_runs_when_the_procedure_that_owned_the_object_exits() {
    use calcvba_symbol::manifest::ModuleKind::{Class, Procedural};
    let main = "Public r As Variant\nSub Make()\n    Dim o As Thing\n    Set o = New Thing\n    Logger.Log = Logger.Log & \"made,\"\nEnd Sub\nSub Main()\n    Make\n    Logger.Log = Logger.Log & \"after\"\n    r = Logger.Log\nEnd Sub\n";
    check_modules_both(
        &[
            ("Logger", Procedural, LOGGER),
            ("Thing", Class, THING),
            ("Main", Procedural, main),
        ],
        "made,T,after",
    );
}

#[test]
fn class_terminate_runs_when_a_function_returns_into_an_expression() {
    use calcvba_symbol::manifest::ModuleKind::{Class, Procedural};
    let main = "Public r As Variant\nFunction Make() As Long\n    Dim o As Thing\n    Set o = New Thing\n    Make = 1\nEnd Function\nSub Main()\n    Dim n As Long\n    n = Make()\n    Logger.Log = Logger.Log & \"after\"\n    r = Logger.Log\nEnd Sub\n";
    check_modules_both(
        &[
            ("Logger", Procedural, LOGGER),
            ("Thing", Class, THING),
            ("Main", Procedural, main),
        ],
        "T,after",
    );
}

#[test]
fn class_terminate_runs_for_a_for_each_enumerated_collection_item() {
    use calcvba_symbol::manifest::ModuleKind::{Class, Procedural};
    let main = "Public r As Variant\nSub Walk()\n    Dim c As New Collection\n    c.Add New Thing\n    c.Add New Thing\n    Dim x As Variant\n    For Each x In c\n        If Not IsObject(x) Then Exit For\n    Next x\n    Set c = Nothing\nEnd Sub\nSub Main()\n    Walk\n    Logger.Log = Logger.Log & \"after\"\n    r = Logger.Log\nEnd Sub\n";
    check_modules_both(
        &[
            ("Logger", Procedural, LOGGER),
            ("Thing", Class, THING),
            ("Main", Procedural, main),
        ],
        "T,T,after",
    );
}
