//! Procedures that only compute with numbers and use module-level variables have a form without
//! a frame. What they leave in the variables, and when they stop, is what VM3 does.

use calcvba_differential::{Executor, run};

fn assert_jit_matches_vm3(source: &str) {
    let [vm3, jit] = [Executor::Vm3, Executor::Jit].map(|engine| {
        let outcome = run(engine, source);
        assert!(
            outcome.unsupported.is_none(),
            "{:?}\n{source}",
            outcome.unsupported
        );
        outcome
    });
    assert_eq!(jit.raised, vm3.raised, "raised mismatch\n{source}");
    assert_eq!(jit.err, vm3.err, "Err mismatch\n{source}");
    assert_eq!(jit.result, vm3.result, "snapshot mismatch\n{source}");
}

/// Every scalar type, with an error before, between and after the writes.
#[test]
fn numbers_in_module_variables_match_vm3() {
    for (ty, limit) in [
        ("Double", "1E+308"),
        ("Single", "3E+38!"),
        ("Long", "2147483000"),
        ("Integer", "32000"),
        ("Byte", "250"),
        ("LongLong", "9223372036854775000^"),
        ("Currency", "922337203685000@"),
        ("Date", "2958000"),
        ("Boolean", "1"),
    ] {
        let source = format!(
            "Public r As String\nPrivate total As {ty}, count As Long, last As {ty}\n\
             Private Sub Add(ByVal x As {ty})\n    count = count + 1\n    last = x\n\
             \x20   total = total + x\n    count = count + 10\nEnd Sub\n\
             Private Function Share(ByVal parts As Long) As Double\n    Share = total / parts\nEnd Function\n\
             Private Function Both(ByVal x As Long) As Double\n    Both = Share(x) + Share(count)\nEnd Function\n\
             Private Sub Swap()\n    Dim keep As {ty}\n    keep = total\n    total = last\n    last = keep\nEnd Sub\n\
             Private Sub Twice(ByVal x As {ty})\n    Add x\n    Add x\nEnd Sub\n\
             Private Sub Alias(ByRef x As {ty})\n    total = 1\n    last = x\n    x = 0\n    count = count + total\nEnd Sub\n\
             Private Sub ReadAlias(ByRef x As {ty}, ByVal y As Long)\n    count = x + y\nEnd Sub\n\
             Private Sub Note()\n    r = r & total & \",\" & count & \",\" & last & \"!\" & Err.Number & \" \"\n\
             \x20   Err.Clear\nEnd Sub\n\
             Sub Main()\n    Dim i As Long, d As Double\n    On Error Resume Next\n\
             \x20   d = Share(1): Note\n    d = Both(2): Note\n\
             \x20   For i = 1 To 4\n        Add i: Note\n        Twice i: Note\n        Swap: Note\n\
             \x20       d = Share(i - 2): r = r & d: Note\n        d = Both(i): r = r & d: Note\n\
             \x20       Alias total: Note\n        ReadAlias total, 2: Note\n        ReadAlias last, 2147483647: Note\n\
             \x20       total = {limit}: last = 0: Add {limit}: Note\n        Twice {limit}: Note\n    Next i\nEnd Sub\n"
        );
        assert_jit_matches_vm3(&source);
    }
}

/// Recursion, a class member and a loop that share a variable.
#[test]
fn module_variables_are_shared_by_every_form() {
    assert_jit_matches_vm3(
        "Public r As String\nPrivate calls As Long, depth As Long, sum As Double, text As String\n\
         Private Function Down(ByVal n As Long) As Long\n    calls = calls + 1\n\
         \x20   If n > 0 Then Down = Down(n - 1) + calls Else Down = calls\nEnd Function\n\
         Private Function Deep(ByVal n As Long) As Long\n\
         \x20   If n > depth Then Deep = n Else Deep = Deep(n + 1) + depth\nEnd Function\n\
         Private Sub Step1(ByVal x As Double)\n    sum = sum + x\n    If sum > 50 Then sum = 1 / (sum - sum)\nEnd Sub\n\
         Private Sub Mixed(ByVal x As Long)\n    calls = x\n    text = text & x\nEnd Sub\n\
         Sub Main()\n    Dim i As Long\n    On Error Resume Next\n\
         \x20   depth = 5\n    For i = 1 To 20\n        r = r & Down(i) & \",\" & calls & \",\" & Deep(1) & \" \"\n\
         \x20       depth = depth + 1\n        Step1 i\n        r = r & sum & \"!\" & Err.Number & \" \"\n        Err.Clear\n\
         \x20       sum = sum + 0.5\n        Mixed i\n    Next i\n    r = r & text\n\
         \x20   depth = 2000000\n    r = r & Deep(1) & \"!\" & Err.Number\nEnd Sub\n",
    );
}
