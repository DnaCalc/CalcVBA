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

/// WebAssembly does not say how much of the engine's stack is left, and its end stops the program.
#[test]
fn deep_recursion_with_many_variables_raises_out_of_stack_space() {
    let lines = |line: &dyn Fn(usize) -> String| (0..100).map(line).collect::<String>();
    let source = format!(
        "Public r As Variant\nFunction Down(ByVal n As Long) As Double\n{}Dim t As Double\n{}If n >= 0 Then t = Down(n + 1)\n{}Down = t\nEnd Function\nSub Main()\nOn Error Resume Next\nDim x As Double\nx = Down(1)\nr = CStr(Err.Number)\nEnd Sub\n",
        lines(&|i| format!("Dim v{i} As Long\n")),
        lines(&|i| format!("v{i} = n + {i}\n")),
        lines(&|i| format!("t = t + v{i}\n")),
    );
    check(Executor::Jit, &source, "28");
}

#[test]
fn deep_recursion_through_a_late_bound_object_raises_out_of_stack_space() {
    let main = "Public r As Variant\nSub Main()\nOn Error Resume Next\nDim c As New Node\nDim o As Object\nDim x As Variant\nSet o = c\nx = o.Down(1, o)\nr = CStr(Err.Number)\nEnd Sub\n";
    let node = "Public Function Down(ByVal n As Variant, ByVal o As Object) As Variant\nDown = o.Down(n + 1, o)\nEnd Function\n";
    use calcvba_symbol::manifest::ModuleKind::{Class, Procedural};
    check_modules_both(&[("Main", Procedural, main), ("Node", Class, node)], "28");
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

/// Faults at every statement of nested loops, each time continued in another way.
#[test]
fn handlers_continue_in_the_middle_of_nested_loops() {
    check_both(
        r#"Public r As Variant
Function Work(ByVal n As Long) As String
Dim i As Long, j As Long, k As Long, s As Long, zero As Long, faults As Long
Dim a(3) As Long, text As String
On Error GoTo bad
For i = 1 To n
    s = s * 3 + 12 \ (i - 2)
    s = s And 65535
    For j = i To 1 Step -1
        s = s + a(j)
        s = s + 100 \ (j - 3)
        If s Mod 5 = 0 Then GoTo skip
        k = 0
        Do While k < 3
            k = k + 1
            s = s + 7 \ (k - 2)
            a(k) = a(k) + s Mod 7
        Loop
skip:
        s = s + 1
    Next
    s = s + a(i + zero)
again:
    s = s + 2: zero = 0
Next
Work = s & "/" & faults & "/" & text
Exit Function
bad:
faults = faults + 1
If faults > 200 Then Work = "many": Exit Function
text = text & Err.Number & "." & i & j & k & " "
Select Case faults Mod 5
Case 0: Resume again
Case 1: Resume Next
Case 2: s = s + 11: Resume skip
Case 3
    If Err.Number = 9 Then zero = -i: Resume
    k = k + 3: Resume
Case Else: Resume Next
End Select
End Function
Sub Main()
Dim n As Long, all As String
For n = 1 To 7
    all = all & Work(n) & ";"
Next
r = all
End Sub
"#,
        concat!(
            "65480/1/11.112 ;",
            "65497/2/11.112 11.203 ;",
            "65429/5/11.112 11.203 11.333 11.336 11.332 ;",
            "65324/10/11.112 11.203 11.333 11.336 11.332 9.442 11.442 11.432 11.435 11.432 ;",
            "65054/15/11.112 11.203 11.333 11.336 11.332 9.442 11.442 11.432 11.435 11.432 9.552 11.552 9.542 9.542 11.542 ;",
            "64176/20/11.112 11.203 11.333 11.336 11.332 9.442 11.442 11.432 11.435 11.432 9.552 11.552 9.542 9.542 11.542 9.662 11.662 9.652 9.652 11.652 ;",
            "61516/25/11.112 11.203 11.333 11.336 11.332 9.442 11.442 11.432 11.435 11.432 9.552 11.552 9.542 9.542 11.542 9.662 11.662 9.652 9.652 11.652 9.772 11.772 9.762 9.762 11.762 ;",
        ),
    );
}
