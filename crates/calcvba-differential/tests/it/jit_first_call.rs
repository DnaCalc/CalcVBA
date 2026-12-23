//! A procedure's JIT code is made by its first call, which can come from code that is running:
//! the caller's literals, variables, line and error handler are as they were, as on VM3.

use calcvba_differential::{Canon, Executor, RunOutcome, canon, run};
use calcvba_runtime::Variant;

/// The first Public variable `r` holds the answer.
fn check(source: &str, expected: &str) -> [RunOutcome; 2] {
    let vm3 = run(Executor::Vm3, source);
    let jit = run(Executor::Jit, source);
    for (engine, outcome) in [("vm3", &vm3), ("jit", &jit)] {
        assert!(
            outcome.unsupported.is_none(),
            "{engine}: {:?}",
            outcome.unsupported
        );
        let values = outcome
            .result
            .as_ref()
            .unwrap_or_else(|error| panic!("{engine}: {error}"));
        let want: Canon = canon(&Variant::from_string(expected));
        assert_eq!(values.first(), Some(&want), "{engine}");
    }
    assert_eq!(vm3.err, jit.err);
    [vm3, jit]
}

#[test]
fn first_calls_from_running_code_keep_its_literals_lines_and_handler() {
    let [vm3, jit] = check(
        "\
Public r As String
Type Pair
    Name As String
    Size As Long
End Type
Sub Main()
    Dim i As Long, held As String, v As Variant
    held = \"shared\"
    On Error GoTo Failed
    For i = 1 To 3
10      v = \"shared\"
20      r = r & Choose3(i, \"shared\") & held & v & \";\"
30      Deeper i
    Next i
    Exit Sub
Failed:
    r = r & Err.Number & \" at \" & Erl & \" \" & held & v & \";\"
    Resume Next
End Sub
Function Choose3(ByVal which As Long, ByRef text As String) As String
    Dim pairs(1 To 2) As Pair
    pairs(1).Name = \"shared\": pairs(1).Size = which
    text = text & which
    If which > 1 Then Choose3 = Later(pairs(1).Name, pairs(1).Size) Else Choose3 = text
End Function
Function Later(text As String, ByVal count As Long) As Variant
    If count = 0 Then Later = \"shared\" Else Later = Later(text, count - 1) & count
End Function
Sub Deeper(ByVal i As Long)
100 If i = 2 Then Err.Raise 5
110 If i = 3 Then Fails i, \"shared\"
End Sub
Sub Fails(ByVal i As Long, text As String)
    Dim n As Integer
    On Error GoTo Mine
200 n = 30000 + i * 1000
    Exit Sub
Mine:
    r = r & Err.Number & \" at \" & Erl & \" \" & text & \";\"
    Err.Raise 9
End Sub
",
        "shared1sharedshared;shared12sharedshared;5 at 30 sharedshared;\
shared123sharedshared;6 at 200 shared;9 at 30 sharedshared;",
    );
    assert_eq!(vm3.result, jit.result);
}

/// The deepest frame that may still call makes the code of a procedure nobody has called. Either
/// there is room for that or the call raises error 28; the thread's stack never overflows.
#[test]
fn a_first_call_at_the_end_of_a_small_stack_works_or_raises_error_28() {
    let dive = || {
        check(
            "\
Public r As String
Public deepest As Long
Public done As Boolean
Public other As Long
Type Pair
    Name As String
    Size As Long
End Type
Type Pairs
    Items(1 To 3) As Pair
End Type
Sub Main()
    Dive 1
    r = (deepest > 100) & \" \" & done & \" \" & other
End Sub
Sub Dive(ByVal n As Long)
    deepest = n
    On Error Resume Next
    Dive n + 1
    If Not done Then
        Err.Clear
        Cold n
        If Err.Number <> 0 And Err.Number <> 28 Then other = Err.Number
    End If
End Sub
Sub Cold(ByVal n As Long)
    Dim all(1 To 4) As Pairs, i As Long, j As Long, text As String, total As Double
    For i = 1 To 4
        For j = 1 To 3
            all(i).Items(j).Name = \"p\" & i & \":\" & j
            all(i).Items(j).Size = i * j + n Mod 7
            total = total + Sqr(all(i).Items(j).Size) / (1 + j)
            text = Left$(text & all(i).Items(j).Name, 40)
        Next j
    Next i
    If Len(text) > 0 And total > 0 Then done = True
End Sub
",
            "True True 0",
        );
    };
    if cfg!(target_family = "wasm") {
        // There the engine's stack is small, and there are no threads.
        return dive();
    }
    std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(dive)
        .unwrap()
        .join()
        .unwrap();
}
