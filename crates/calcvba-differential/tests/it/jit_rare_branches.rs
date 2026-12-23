//! Procedures that compute with numbers except in a branch that is seldom taken: the JIT runs
//! them without a frame, and from the start again with one when they come to that branch. What
//! they wrote before must then not count twice.

use calcvba_differential::{Executor, canon, run};
use calcvba_runtime::Variant;

/// Run `source`, whose procedures `Note` what they see, on both engines.
fn same(source: &str, expected: &str) {
    let source = format!(
        "Public seen As String\nPrivate Sub Note(ByVal v As Variant)\n    \
         seen = seen & v & \" \"\nEnd Sub\n{source}"
    );
    let seen = [Executor::Vm3, Executor::Jit].map(|engine| {
        let outcome = run(engine, &source);
        assert!(outcome.unsupported.is_none(), "{:?}", outcome.unsupported);
        let values = outcome
            .result
            .unwrap_or_else(|e| panic!("{engine:?} {e} {:?}", outcome.err));
        values.into_iter().next().expect("the text of Note")
    });
    let expected = canon(&Variant::from_string(expected));
    assert_eq!(seen[0], expected);
    assert_eq!(seen[1], expected);
}

#[test]
fn a_buffer_grows_in_the_procedure_that_fills_it() {
    same(
        r#"
Private Type Buffer
    Values() As Long
    Length As Long
End Type
Private Sub Push(ByRef target As Buffer, ByVal value As Long)
    With target
        If .Length > UBound(.Values) Then ReDim Preserve .Values(0 To 2 * .Length - 1)
        .Values(.Length) = value
        .Length = .Length + 1
    End With
End Sub
Private Sub CountFirst(ByRef target As Buffer, ByVal value As Long)
    target.Length = target.Length + 1
    If target.Length > UBound(target.Values) Then
        ReDim Preserve target.Values(target.Length + 3)
    End If
    target.Values(target.Length) = value
End Sub
Private Function Total(ByRef b As Buffer) As Double
    Dim i As Long
    For i = 0 To UBound(b.Values): Total = Total + b.Values(i): Next
End Function
Sub Main()
    Dim b As Buffer, c As Buffer, i As Long
    ReDim b.Values(0 To 3): ReDim c.Values(0 To 3)
    For i = 1 To 1000: Push b, i: CountFirst c, i: Next
    Note b.Length: Note UBound(b.Values): Note Total(b)
    Note c.Length: Note UBound(c.Values): Note Total(c)
    Dim e As Buffer
    On Error Resume Next
    Push e, 1: Note Err.Number: Err.Clear
    CountFirst e, 1: Note Err.Number: Note e.Length
End Sub
"#,
        "1000 1023 500500 1000 1003 500500 9 9 1 ",
    );
}

#[test]
fn what_was_written_before_the_branch_counts_once() {
    same(
        r#"
Private Type Pair
    A As Long
    B As Double
End Type
Private g As Long
Private Function Step(ByRef p As Pair, n As Long, a() As Long, ByVal i As Long) As Long
    p.A = p.A + 1
    n = n + 2
    If i Mod 2 = 0 Then
        a(1) = a(1) + 3
        p.A = p.A + 10
    Else
        p.A = p.A + 100
        a(1) = a(1) * 2 Mod 1000
    End If
    a(1) = a(1) + 1
    If i Mod 7 = 0 Then Note p.A & "/" & n & "/" & a(1)
    p.B = p.B + 0.5
    Step = p.A + n
End Function
Private Sub Always(ByRef p As Pair)
    p.A = p.A + 1
    If p.A > 0 Then g = g + Len("ab")
End Sub
Sub Main()
    Dim p As Pair, n As Long, a(1 To 2) As Long, i As Long, all As Double
    For i = 1 To 15: all = all + Step(p, n, a, i): Next
    Note p.A: Note p.B: Note n: Note a(1): Note all
    p.A = 0
    For i = 1 To 20000: Always p: Next
    Note p.A: Note g
    p.A = -30000
    For i = 1 To 20000: Always p: Next
    Note p.A: Note g
End Sub
"#,
        "437/14/71 784/28/635 885 7.5 30 271 7320 20000 40000 -10000 40000 ",
    );
}

#[test]
fn errors_and_recursion_in_the_branch() {
    same(
        r#"
Private Function Depth(ByVal n As Long, t As Double) As Long
    t = t + n
    If n = 0 Then Note "end": Exit Function
    If n Mod 5 = 0 Then t = t + Len(CStr(n))
    Depth = Depth(n - 1, t) + 1
End Function
Private Sub Check(a() As Double, ByVal i As Long)
    a(0) = a(0) + 1
    If i > 3 Then Err.Raise 1000 + i, "Check", "too many"
    a(i) = a(i) + a(0)
End Sub
Private Function Outer(a() As Double, ByVal i As Long) As Double
    Check a, i
    Outer = a(i) * 2
End Function
Sub Main()
    Dim t As Double, i As Long, a() As Double, r As Double
    For i = 1 To 3: Note Depth(10 * i, t): Note t: Next
    ReDim a(5)
    On Error Resume Next
    For i = 1 To 5
        r = Outer(a, i): Note r
        If Err.Number <> 0 Then Note Err.Number & Err.Source: Err.Clear
    Next
    Note a(0): Note a(4)
End Sub
"#,
        "end 10 58 end 20 275 end 30 751 2 4 6 6 1004Check 6 1005Check 5 0 ",
    );
}

#[test]
fn the_result_is_stored_after_the_byref_argument() {
    same(
        r#"
Private g As Long
Private Function Bump(x As Long) As Long
    x = x + 10: Bump = 20
End Function
Private Function Relay(p As Long) As Long
    p = Bump(p): Relay = p
End Function
Sub Main()
    Dim n As Long, i As Long, wrong As Long
    For i = 1 To 100
        n = i: n = Bump(n): If n <> 20 Then wrong = wrong + 1
        g = i: g = Bump(g): If g <> 20 Then wrong = wrong + 1
        n = i: If Relay(n) <> 20 Or n <> 20 Then wrong = wrong + 1
    Next
    Note wrong: Note n: Note g
End Sub
"#,
        "0 20 20 ",
    );
}

#[test]
fn more_parameters_than_the_jit_keeps_track_of() {
    let names: Vec<String> = (0..66).map(|index| format!("p{index}")).collect();
    let params: Vec<String> = names.iter().map(|name| format!("{name} As Long")).collect();
    let source = format!(
        "Private Sub Inc(x As Long)\n    x = x + 1\nEnd Sub\n\
         Private Sub Many({})\n    Inc p64\n    Inc p0\nEnd Sub\n\
         Sub Main()\n    Dim a As Long, b As Long, z As Long, i As Long\n    \
         For i = 1 To 10: Many {}: Next\n    Note a: Note b: Note z\nEnd Sub\n",
        params.join(", "),
        names
            .iter()
            .map(|name| match name.as_str() {
                "p0" => "a",
                "p64" => "b",
                _ => "z",
            })
            .collect::<Vec<_>>()
            .join(", ")
    );
    same(&source, "10 10 0 ");
}
