//! Compiled code reads and writes the elements of arrays with several dimensions, and of arrays
//! a Variant holds, in place. The results, their types and the errors are VM3's.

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
    assert!(!vm3.raised, "{:?}\n{source}", vm3.err);
}

const NOTE: &str = "Public r As String\n\
    Sub Note(ByVal v As Variant)\n\
        If IsObject(v) Then\n\
            r = r & \"obj\" & (v Is Nothing) & \" \"\n\
        ElseIf IsArray(v) Then\n\
            r = r & \"arr\" & UBound(v) & \" \"\n\
        ElseIf IsError(v) Then\n\
            r = r & \"err \"\n\
        Else\n\
            r = r & TypeName(v) & \":\" & v & \" \"\n\
        End If\n\
    End Sub\n\
    Sub Fault()\n\
        r = r & \"E\" & Err.Number & \" \"\n\
        Err.Clear\n\
    End Sub\n";

/// Two and three dimensions of every scalar type, with subscripts inside, outside and of the
/// wrong number.
#[test]
fn elements_of_arrays_with_dimensions_match_vm3() {
    for (ty, value) in [
        ("Double", "i / 4 + j"),
        ("Single", "i / 4 + j"),
        ("Long", "i * 70000 - j"),
        ("Integer", "i * 9 + j"),
        ("Byte", "i + j + 3"),
        ("LongLong", "i * 5000000000^ + j"),
        ("Currency", "i / 8 + j"),
        ("Date", "i + j + 0.5"),
        ("Boolean", "((i + j) Mod 2 = 0)"),
        ("String", "\"s\" & i & j"),
        ("Variant", "i / 4 + j"),
    ] {
        for grid in ["Dim g(-1 To 2, 3 To 5)", "Dim g()", "Dim g"] {
            let (declare, make) = match grid {
                "Dim g()" => (format!("Dim g() As {ty}"), "ReDim g(-1 To 2, 3 To 5)"),
                "Dim g" => (
                    format!("Dim g As Variant, t() As {ty}"),
                    "ReDim t(-1 To 2, 3 To 5): g = t",
                ),
                fixed => (format!("{fixed} As {ty}"), ""),
            };
            let source = format!(
                "{NOTE}Sub Main()\n    {declare}\n    Dim i As Long, j As Long, x As {ty}, c(1, 2, 1) As {ty}\n\
                 \x20   On Error Resume Next\n\
                 \x20   x = g(0, 3): Fault\n    g(0, 3) = x: Fault\n    {make}\n\
                 \x20   For i = -1 To 2\n        For j = 3 To 5\n\
                 \x20           x = {value}\n            g(i, j) = x\n\
                 \x20       Next j\n    Next i\n    Fault\n\
                 \x20   For i = -2 To 3\n        For j = 2 To 6\n\
                 \x20           x = g(i, j): Fault\n            Note x\n\
                 \x20           Note g(i, j): Fault\n\
                 \x20           g(i, j) = g(j - 4, i + 4): Fault\n\
                 \x20       Next j\n    Next i\n\
                 \x20   For i = -1 To 2\n        For j = 3 To 5\n            Note g(i, j)\n        Next j\n    Next i\n\
                 \x20   For i = 0 To 1\n        For j = 0 To 2\n\
                 \x20           c(i, j, 0) = {value}: c(i, j, 1) = c(i, j, 0)\n\
                 \x20           c(1 - i, 2 - j, 1) = c(i, j, 0)\n\
                 \x20           Note c(i, j, 1): Note c(0, j, 0): Note c(j, i, 0): Fault\n\
                 \x20       Next j\n    Next i\n\
                 End Sub\n"
            );
            assert_jit_matches_vm3(&source);
        }
    }
}

/// Every kind of value put in and taken out of Variant elements, over each kind already there.
#[test]
fn variant_elements_take_and_give_every_kind_of_value() {
    let values = [
        "Empty",
        "Null",
        "1.5",
        "7",
        "70000",
        "CByte(3)",
        "CCur(2.25)",
        "CDec(\"1.25\")",
        "CDate(3.5)",
        "True",
        "\"text\"",
        "\"\"",
        "vbNullString",
        "\"a\" & i",
        "CVErr(2042)",
        "Array(1, 2, 3)",
        "i",
        "d",
        "s",
        "w",
        "b",
    ];
    for grid in ["g()", "g"] {
        let mut body = String::new();
        for value in values {
            body += &format!(
                "\x20       g(k, 1) = {value}: Fault\n        Note g(k, 1)\n\
                 \x20       w = g(k, 1): Fault\n        Note w\n        g(k, 2) = g(k, 1): Fault\n\
                 \x20       Note g(k, 2)\n        k = (k + 5) Mod 7\n"
            );
        }
        let source = format!(
            "{NOTE}Sub Main()\n    Dim {grid} As Variant, h As Variant, i As Long, k As Long\n\
             \x20   Dim d As Double, s As String, w As Variant, b As Boolean\n\
             \x20   On Error Resume Next\n\
             \x20   ReDim g(0 To 6, 1 To 2)\n\
             \x20   For i = 1 To 5\n        d = i / 2: s = \"s\" & i: b = Not b\n{body}\
             \x20       Set g(k, 1) = New Collection: Fault\n        Note g(k, 1)\n\
             \x20       Set g(k, 2) = g(k, 1): Fault\n        g(k, 2).Add i\n        Note g(k, 1).Count\n\
             \x20       h = g\n        g(1, 1) = \"mine\": h(1, 1) = \"copy\"\n        Note g(1, 1): Note h(1, 1)\n\
             \x20       Note UBound(g, 1) + LBound(g, 2) + UBound(g, 2): Note UBound(g, 3): Fault\n\
             \x20   Next i\nEnd Sub\n"
        );
        assert_jit_matches_vm3(&source);
    }
}

/// A Variant that stops holding the array, holds one of another type, or is another variable's.
#[test]
fn a_variant_changes_what_it_holds() {
    let source = format!(
        "{NOTE}Dim shared As Variant\n\
         Function Total(ByRef a As Variant, ByVal b As Variant) As Double\n\
         \x20   Dim i As Long\n    For i = LBound(a) To UBound(a)\n\
         \x20       Total = Total + a(i) + b(i)\n        a(i) = a(i) + 1\n        b(i) = 0\n    Next i\nEnd Function\n\
         Function Typed(a() As Variant) As Double\n\
         \x20   Dim i As Long\n    For i = LBound(a) To UBound(a)\n\
         \x20       Typed = Typed + a(i)\n        a(i) = a(i) * 2\n    Next i\nEnd Function\n\
         Sub Many(ParamArray rest() As Variant)\n\
         \x20   Dim i As Long\n    For i = 0 To UBound(rest)\n        rest(i) = rest(i) + 10\n    Next i\nEnd Sub\n\
         Sub Main()\n    Dim v As Variant, i As Long, w() As Variant, x As Long, y As Double, u As Variant\n\
         \x20   On Error Resume Next\n\
         \x20   For i = 1 To 6\n\
         \x20       Select Case i\n        Case 1: v = Array(1, 2.5, 3)\n        Case 2: v = 5\n\
         \x20       Case 3: ReDim v(0 To 2)\n        Case 4: v = Split(\"4,5,6\", \",\")\n\
         \x20       Case 5: ReDim v(0 To 1, 0 To 1)\n        Case 6: v = Empty\n        End Select\n\
         \x20       Note v(1): Fault\n        v(1) = 8: Fault\n        Note v(1): Fault\n\
         \x20       Note v(i - 3): Fault\n        v(i) = \"end\": Fault\n        Note Total(v, v): Fault\n\
         \x20       shared = v\n        Note shared(1): Fault\n        shared(1) = shared(1) + 1: Fault\n\
         \x20       Note shared(1): Note v(1): Fault\n    Next i\n\
         \x20   w = Array(1, 2, 3)\n    Note Typed(w): Note w(2): Note Total(w, w): Note w(0): Fault\n\
         \x20   x = 1: y = 2.5: u = \"3\"\n    Many x, y, u, 4\n    Note x: Note y: Note u: Fault\n\
         \x20   Set v = New Collection\n    v.Add \"first\"\n    Note v(1): Fault\n    v(1) = 2: Fault\n\
         End Sub\n"
    );
    assert_jit_matches_vm3(&source);
}

/// Reading a bound where the array stands gives the bound or the error a copy gave.
#[test]
fn bounds_of_every_kind_of_value_match_vm3() {
    for value in [
        "Array(1, 2)",
        "Array()",
        "5",
        "Empty",
        "Null",
        "\"text\"",
        "Split(\"\")",
        "Nothing2()",
    ] {
        let source = format!(
            "{NOTE}Function Nothing2() As Double()\nEnd Function\n\
             Sub Bounds(ByRef a As Variant, ByVal k As Variant)\n    On Error Resume Next\n\
             \x20   Note LBound(a): Fault\n    Note UBound(a, k): Fault\nEnd Sub\n\
             Sub Main()\n    Dim v As Variant, t() As Long, k As Long\n    On Error Resume Next\n\
             \x20   v = {value}: Fault\n\
             \x20   For k = -1 To 3\n        Note UBound(v, k): Fault\n        Bounds v, k\n\
             \x20       Note UBound(t, k): Fault\n        If k = 1 Then ReDim t(2 To 4, 5 To 9)\n    Next k\n\
             \x20   Dim nest As Variant\n    nest = Array(v, Array(v, t), 1)\n\
             \x20   Bounds nest(0), 1: Bounds nest(1), 1: Bounds nest(1)(1), 2: Bounds nest(2), 1: Fault\nEnd Sub\n"
        );
        assert_jit_matches_vm3(&source);
    }
}

/// A loop keeps where an array's elements are in registers: whatever replaces the array has to
/// end that.
#[test]
fn a_loop_sees_an_array_that_is_replaced_under_it() {
    let source = r#"
Public r As String
Private g() As Long, busy As Object

Private Sub Bigger(a() As Long, ByVal n As Long)
    ReDim Preserve a(n To 2 * n + 5)
End Sub

Private Function Sum(a() As Long) As Long
    Dim i As Long
    For i = LBound(a) To UBound(a)
        Sum = Sum + a(i)
    Next i
End Function

Private Sub Shared1(a() As Long, b() As Long)
    Dim i As Long, k As Long
    For i = 1 To 6
        a(i) = i
        b(i) = b(i) * 10 + a(i)
        If i = 3 Then ReDim a(1 To 9)
        r = r & a(i) & "," & b(i) & " "
        If i = 5 Then Erase g
        On Error Resume Next
        a(i + 1) = 7: r = r & Err.Number & ";": Err.Clear
    Next i
End Sub

Private Sub Local1()
    Dim a() As Long, b() As Long, d(1 To 4) As Long, i As Long, k As Long
    On Error Resume Next
    For k = 1 To 4
        a(k) = 5: r = r & Err.Number & " ": Err.Clear
        ReDim a(k To k + 3)
        For i = k To k + 4
            a(i) = i * k: r = r & Err.Number & " ": Err.Clear
        Next i
        b = a
        For i = k To k + 3
            b(i) = b(i) + 1: d(i) = b(i): r = r & Err.Number & " ": Err.Clear
        Next i
        r = r & Sum(a) & "/" & Sum(b) & "/" & Sum(d) & " "
        a = d
        a(1) = a(1) + 100: a(2) = a(1) - d(1): r = r & a(1) & "," & a(2) & "," & d(1) & " "
        Erase d
        r = r & d(2) & " "
        If k = 3 Then Erase a
        Bigger b, k + 1
        b(k + 1) = 3: r = r & b(k + 1) & " " & UBound(b) & " " & b(k) & Err.Number & " ": Err.Clear
    Next k
End Sub

Private Sub Global1()
    Dim i As Long
    On Error Resume Next
    For i = 1 To 6
        g(i) = i * 2
        r = r & g(i) & Err.Number & " ": Err.Clear
        Change i
        g(i) = g(i) + 1
        r = r & g(i) & Err.Number & " ": Err.Clear
    Next i
End Sub

Private Sub Change(ByVal i As Long)
    If i Mod 2 = 0 Then ReDim g(0 To i) Else If i = 5 Then Erase g
End Sub

Private Sub Table1(t() As Double, ByVal n As Long)
    Dim i As Long, k As Long, x As Double
    For i = 1 To n
        For k = 0 To n - 1
            t(i, k) = i * 10 + k
            x = x + t(i, k) - t(1, k)
        Next k
        If i = 2 Then ReDim Preserve t(1 To n, 0 To n + 1)
        t(i, n) = x
    Next i
    r = r & x & " " & t(n, n) & " " & t(1, 0) & " " & UBound(t, 2) & " "
    On Error Resume Next
    For i = n To n + 1
        For k = n To n + 2
            t(i, k) = 4: r = r & Err.Number & " ": Err.Clear
            x = t(k, i): r = r & Err.Number & " ": Err.Clear
        Next k
    Next i
End Sub

Sub Main()
    Dim t() As Double
    ReDim g(1 To 8)
    g(2) = 4
    Shared1 g, g
    r = r & "|"
    Local1
    r = r & "|"
    ReDim g(1 To 3)
    Global1
    r = r & "|"
    ReDim t(1 To 3, 0 To 3)
    Table1 t, 3
End Sub
"#;
    assert_jit_matches_vm3(source);
}
