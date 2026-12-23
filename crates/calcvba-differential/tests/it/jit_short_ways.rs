//! The short ways the JIT takes into a procedure with a ByRef Variant or a ParamArray, out of a
//! function with an array, and through `Join`, `Format` and a `Collection`: each has cases next
//! to it that need the long way.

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
fn a_typed_variable_is_the_callees_variant() {
    same(
        r#"
Private Function Total(v As Variant) As Double
    Dim i As Long
    For i = LBound(v) To UBound(v): Total = Total + v(i): Next
End Function
Private Sub Change(v As Variant)
    v(1) = v(1) * 2
End Sub
Private Sub Resize(v As Variant, ByVal n As Long)
    ReDim Preserve v(n)
    v(n) = n
End Sub
Private Sub Twice(v As Variant)
    v = v & v
End Sub
Private Sub Deeper(v As Variant)
    Change v
    Twice v(2)
End Sub
Private Sub Refuse(v As Variant)
    v = "no number"
End Sub
Sub Main()
    Dim a() As Double, f(2) As Long, s As String, n As Long, t(3) As String, u() As Double, i As Long
    ReDim a(3): a(1) = 1.5: a(3) = 4
    For i = 1 To 3
        Note Total(a): Note Total(f)
        Change a: Change f
        f(1) = f(1) + 1
    Next
    Note a(1): Note f(1)
    Resize a, 5
    Note UBound(a): Note a(5): Note a(1): Note TypeName(a)
    s = "x": n = 3
    For i = 1 To 2: Twice s: Twice n: Next
    Note s: Note n
    t(1) = "4": t(2) = "b"
    Deeper t
    Note t(1): Note t(2)
    On Error Resume Next
    Refuse n: Note n: Note Err.Number: Err.Clear
    Resize f, 4: Note UBound(f): Note Err.Number: Err.Clear
    Note Total(u): Note Err.Number
End Sub
"#,
        "5.5 0 7 1 10 3 12 7 5 5 12 Double() xxxx 3333 8 bb 3333 13 2 10 9 ",
    );
}

#[test]
fn a_param_array_refers_to_what_the_caller_named() {
    same(
        r#"
Private Function Sum(ParamArray p() As Variant) As Double
    Dim e As Variant
    For Each e In p: Sum = Sum + e: Next
End Function
Private Sub Fill(ByVal x As Long, ParamArray p() As Variant)
    Dim i As Long
    For i = 0 To UBound(p): p(i) = x + i: Next
End Sub
Private Function Shape(ParamArray p() As Variant) As String
    Shape = LBound(p) & ".." & UBound(p)
    If UBound(p) >= 0 Then Shape = Shape & TypeName(p(0)) & IsMissing(p(0))
End Function
Private Function Depth(ByVal n As Long, ParamArray p() As Variant) As Long
    If n > 0 Then Depth = Depth(n - 1, n, p(0)) + p(0) Else Depth = p(1)
End Function
Sub Main()
    Dim a As Long, v As Variant, s As String, i As Long
    For i = 1 To 3
        Fill i, a, v, s, 7
        Note a: Note v: Note s: Note Sum(a, v, s): Note Sum()
    Next
    Note "/"
    Note Shape(): Note Shape(1): Note Shape(, 2): Note Shape(Array(1)): Note Depth(4, 10, 20)
    On Error Resume Next
    Note Sum(1, "x"): Note Err.Number
End Sub
"#,
        "1 2 3 6 0 2 3 4 9 0 3 4 5 12 0 / 0..-1 0..0IntegerFalse 0..1ErrorTrue 0..0Variant()False 21 13 ",
    );
}

#[test]
fn a_function_gives_its_array_away_only_at_the_end() {
    same(
        r#"
Private kept() As Long
Private Function Plain(ByVal n As Long) As Double()
    Dim r() As Double: ReDim r(1 To 3): r(2) = n: Plain = r
End Function
Private Function Early(ByVal n As Long) As Long()
    Dim r() As Long: ReDim r(2): r(0) = n
    Early = r
    r(0) = r(0) + 1
    If n > 1 Then Early = r
End Function
Private Function InLoop() As Long()
    Dim r() As Long, e As Variant: ReDim r(1): r(1) = 8
    For Each e In r
        InLoop = r
        If e = 0 Then Exit Function
    Next
End Function
Private Function Argument(r() As Long) As Long()
    Argument = r
End Function
Private Function Module() As Long()
    Module = kept
End Function
Private Function Texts() As String()
    Dim r() As String: ReDim r(1): r(1) = "t": Texts = r
End Function
Private Function Anything() As Variant()
    Dim r() As Variant: ReDim r(1): r(1) = Array(1, "u"): Anything = r
End Function
Private Function Never() As Long()
    Dim r() As Long: Never = r
End Function
Private Function Fixed() As Long()
    Dim r(1) As Long: r(1) = 6: Fixed = r
End Function
Private Function Again(ByVal n As Long) As Long()
    Dim r() As Long, before() As Long
    ReDim r(n): r(n) = n
    If n > 0 Then before = Again(n - 1): r(0) = before(n - 1) + 100
    Again = r
End Function
Sub Main()
    Dim d() As Double, l() As Long, m() As Long, v As Variant, i As Long, e As Variant
    For i = 1 To 3
        d = Plain(i): v = Plain(i + 10): l = Early(i)
        Note d(2): Note v(2): Note LBound(d): Note l(0)
    Next
    Note "/"
    l = InLoop(): Note l(1)
    ReDim kept(1): kept(1) = 5
    l = Argument(kept): l(1) = l(1) + 1: m = Module(): m(1) = m(1) + 2
    Note kept(1): Note l(1): Note m(1)
    Note Texts()(1): Note Anything()(1)(1)
    l = Fixed(): ReDim Preserve l(4): Note l(1): Note UBound(l)
    l = Again(3): Note l(0): Note l(3)
    On Error Resume Next
    l = Never(): Note UBound(l): Note Err.Number: Err.Clear
    l = Early(1)
    For Each e In l
        l = Early(5): Note Err.Number: Note l(0)
        Err.Clear
    Next
End Sub
"#,
        "1 11 1 1 2 12 1 3 3 13 1 4 / 8 5 6 7 t u 6 4 102 3 9 10 1 10 1 10 1 ",
    );
}

#[test]
fn redim_of_a_number_array_starts_over() {
    same(
        r#"
Sub Main()
    Dim a() As Integer, v As Variant, i As Long, e As Variant, c() As Currency
    For i = 1 To 3
        ReDim a(-1 To i): Note a(0): Note LBound(a): Note UBound(a)
        a(0) = i
        ReDim c(i): Note c(i): Note TypeName(c)
    Next
    ReDim a(1, 2): a(1, 2) = 4: ReDim a(3): Note a(3): Note UBound(a)
    ReDim v(2) As Long: v(1) = 3: ReDim v(4) As Long: Note v(1): Note UBound(v): Note TypeName(v)
    On Error Resume Next
    ReDim a(2 To 1): Note Err.Number: Note UBound(a): Err.Clear
    For Each e In a
        ReDim a(9): Note Err.Number: Note UBound(a): Err.Clear
    Next
End Sub
"#,
        "0 -1 1 0 Currency() 0 -1 2 0 Currency() 0 -1 3 0 Currency() 0 3 0 4 Long() 9 3 10 3 10 3 10 3 10 3 ",
    );
}

#[test]
fn join_and_format_take_both_ways() {
    same(
        r#"
Private Sub Try(v As Variant, Optional d As Variant)
    On Error Resume Next
    Dim s As String
    s = "-"
    If IsMissing(d) Then s = Join(v) Else s = Join(v, d)
    Note s: Note Err.Number
End Sub
Sub Main()
    Dim t() As String, d As Date, i As Long
    t = Split("a,,c", ",")
    For i = 1 To 2
        Try t: Try t, "": Try t, "--": Try t, 5: Try Array("x", 1.5, Empty), ";"
        Try Array("x", "y"), ";": Try Array(), ";": Try Split("", ","): Try Array("x", Null): Try 3
        Try Array("x"), Null
    Next
    Note "/"
    d = #3/4/2026 5:06:07 PM#
    For i = 1 To 2
        Note Format(d, "yyyy-mm-dd"): Note Format(d, " hh:mm:ss"): Note Format(d, "d/m/yy h:n")
        Note Format(d, "mm hh mm"): Note Format(CDbl(d), "yyyy"): Note Format(d, "hh AM/PM"): Note Format("x", "yyyy")
        d = -1.25
    Next
End Sub
"#,
        "a  c 0 ac 0 a----c 0 a55c 0 x;1.5; 0 x;y 0  0  0 - 94 - 13 - 94 a  c 0 ac 0 a----c 0 a55c 0 x;1.5; 0 x;y 0  0  0 - 94 - 13 - 94 / 2026-03-04  17:06:07 4/3/26 17:6 03 17 06 2026 05 PM x 1899-12-29  06:00:00 29/12/99 6:0 12 06 00 1899 06 AM x ",
    );
}

#[test]
fn a_collection_may_change_under_its_loop() {
    same(
        r#"
Sub Main()
    Dim c As New Collection, e As Variant, i As Long, inner As Variant, o As Collection, n As Long
    For i = 1 To 5: c.Add i * 10: Next
    For Each e In c
        Note e
        If e = 20 Then c.Remove 1
        If e = 40 And c.Count < 6 Then c.Add "new"
        For Each inner In c
            n = n + 1
            If inner = 30 Then Exit For
        Next
    Next
    Note c.Count: Note n
    c.Add New Collection: c.Add Array(1, 2): c.Add Nothing
    For Each e In c: Note TypeName(e): Next
    Note "/"
    Set c = New Collection
    For i = 1 To 3: Set o = New Collection: o.Add i: c.Add o: Next
    For Each o In c: Note o(1): Next
    For Each e In c
        Set c = Nothing
        Note e(1)
    Next
End Sub
"#,
        "10 20 30 40 50 new 5 13 Long Long Long Long String Collection Variant() Nothing / 1 2 3 1 2 3 ",
    );
}
