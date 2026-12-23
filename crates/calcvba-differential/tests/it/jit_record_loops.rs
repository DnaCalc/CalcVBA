//! Loops over arrays inside records: the JIT keeps in registers where such an array and the
//! record's own fields are, and must look again after anything that may have replaced them.

use calcvba_differential::{Executor, canon, run};
use calcvba_runtime::Variant;

const TYPES: &str = r#"
Private Type Part
    N As Long
    V() As Long
    Name As String
    W() As Double
End Type
Private Type Whole
    Inner As Part
    D As Double
    M() As Long
End Type
Private Function Made(ByVal size As Long, ByVal first As Long) As Part
    Dim i As Long, p As Part
    ReDim p.V(size): ReDim p.W(1 To 2, 0 To size)
    For i = 0 To size
        p.V(i) = first + i: p.W(2, i) = i / 4: p.W(1, i) = -i: p.N = p.N + 1
    Next
    Made = p
End Function
"#;

/// Run `source`, whose procedures `Note` what they see, on both engines.
fn same(source: &str, expected: &str) {
    let source = format!(
        "Public seen As String\n{TYPES}Private Sub Note(ByVal v As Variant)\n    \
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
fn an_array_is_replaced_during_the_loop() {
    same(
        r#"
Sub Main()
    Dim p As Part, q As Part, i As Long, t As Double
    p = Made(3, 10): q = Made(5, 100)
    For i = 0 To 3
        t = t + p.V(i) + p.W(2, i) + p.N
        p.V(i) = -1
        If i = 1 Then ReDim p.V(4): p.V(2) = 7
        If i = 2 Then p = q
    Next
    Note t: Note p.V(3): Note q.V(3): Note p.N
    t = 0
    For i = 0 To 5
        t = t + q.V(i) + q.N
        q.N = q.N + 1
        If i = 2 Then ReDim Preserve q.V(8): q.V(3) = 1000
        q.Name = q.Name & "x": q.W(1, i) = q.V(i)
        If i = 4 Then ReDim q.W(1 To 2, 0 To 5)
    Next
    Note t: Note q.Name: Note q.W(1, 5): Note q.W(1, 1): Note UBound(q.V)
    On Error Resume Next
    For i = 0 To 3
        If i = 2 Then Erase q.V
        t = q.V(i): Note t: Note Err.Number: Err.Clear
    Next
    For i = 7 To 10: q.V(i) = 1: Note Err.Number: Err.Clear: Next
End Sub
"#,
        "150.5 -1 103 6 1563 xxxxxx 105 0 8 100 0 101 0 101 9 101 9 9 9 9 9 ",
    );
}

#[test]
fn another_name_for_the_record_replaces_it() {
    same(
        r#"
Private g As Part
Private a(1) As Part
Private Sub Fresh(ByVal first As Long)
    g = Made(3, first)
End Sub
Private Sub Grow(v() As Long)
    ReDim v(6): v(2) = 50: v(3) = 60
End Sub
Private Function Two(x As Part, y As Part) As Long
    Dim i As Long
    For i = 0 To 3
        Two = Two + x.V(i) + x.N
        If i = 0 Then y = Made(3, 1000): y.N = 7
        If i = 1 Then ReDim y.V(3): y.V(2) = 5
        If i = 2 Then Grow y.V
    Next
End Function
Private Function Global(x As Part) As Long
    Dim i As Long
    For i = 0 To 3
        Global = Global + x.V(i) + g.V(i)
        If i = 1 Then Fresh 100
    Next
End Function
Private Function Element(x As Part) As Long
    Dim i As Long, other As Part
    other = Made(3, 500)
    For i = 0 To 3
        Element = Element + x.V(i): x.V(i) = 0
        If i = 1 Then a(1) = other
    Next
End Function
Sub Main()
    Dim p As Part, i As Long, t As Long
    p = Made(3, 1)
    Note Two(p, p): Note p.V(3)
    g = Made(3, 1): Note Global(g)
    a(1) = Made(3, 1): Note Element(a(1)): Note a(1).V(1): Note a(1).V(3)
    For i = 0 To 3
        t = t + g.V(i)
        If i = 1 Then Fresh 7
    Next
    Note t
    t = 0
    For i = 0 To 3
        t = t + p.V(i)
        If i = 1 Then Grow p.V
    Next
    Note t
End Sub
"#,
        "1092 60 416 1008 501 0 220 110 ",
    );
}

#[test]
fn records_in_records() {
    same(
        r#"
Private Function Sum(w As Whole) As Double
    Dim i As Long
    For i = 0 To 3
        Sum = Sum + w.Inner.V(i) * w.M(i) + w.D
        w.M(i) = w.M(i) + 1: w.D = w.D + 0.5
        If i = 1 Then w.Inner = Made(3, 20)
        If i = 2 Then ReDim Preserve w.M(9)
    Next
End Function
Sub Main()
    Dim w As Whole, u As Whole, i As Long
    w.Inner = Made(3, 1): ReDim w.M(3)
    For i = 0 To 3: w.M(i) = i + 1: Next
    u = w
    Note Sum(w): Note w.D: Note UBound(w.M): Note w.M(3)
    For i = 0 To 3
        u.D = u.D + u.M(i)
        If i = 1 Then u = w
    Next
    Note u.D
End Sub
"#,
        "166 2 9 5 11 ",
    );
}

#[test]
fn an_object_replaces_the_array_it_passed() {
    use calcvba_symbol::manifest::ModuleKind::{Class, Procedural};
    let holder = r#"
Private held() As Long
Private Sub Class_Initialize()
    ReDim held(3): held(1) = 1: held(2) = 2
End Sub
Private Function Walk(v() As Long) As Long
    Dim i As Long, other(3) As Long
    other(2) = 40: other(3) = 50
    For i = 0 To 3
        Walk = Walk * 10 + v(i)
        If i = 0 Then ReDim held(5): held(1) = 7
        If i = 1 Then held = Doubled(other)
    Next
End Function
Private Function Doubled(v() As Long) As Long()
    Dim r() As Long, i As Long
    ReDim r(UBound(v))
    For i = 0 To UBound(v): r(i) = 2 * v(i): Next
    Doubled = r
End Function
Public Function Total() As Long
    Total = Walk(held)
End Function
"#;
    let main = "Public t As Long\nSub Main()\n    Dim h As New Holder\n    t = h.Total\nEnd Sub\n";
    let [vm3, jit] = [Executor::Vm3, Executor::Jit].map(|engine| {
        let modules = [("Holder", Class, holder), ("Main", Procedural, main)];
        let outcome = calcvba_differential::run_modules(engine, &modules, "Main");
        assert!(outcome.unsupported.is_none(), "{:?}", outcome.unsupported);
        outcome.result.expect("no error")
    });
    assert_eq!(vm3[0], canon(&Variant::from_i32(1600)));
    assert_eq!(jit, vm3);
}

#[test]
fn a_function_sizes_an_array_of_its_result() {
    same(
        r#"
Private Function Filled(ByVal size As Long) As Part
    Dim i As Long
    ReDim Filled.V(size)
    For i = 0 To size: Filled.V(i) = i * i: Next
    ReDim Preserve Filled.V(size + 1)
    Filled.N = size
End Function
Sub Main()
    Dim p As Part
    p = Filled(4): Note UBound(p.V): Note p.V(4): Note p.N
End Sub
"#,
        "5 16 4 ",
    );
}
