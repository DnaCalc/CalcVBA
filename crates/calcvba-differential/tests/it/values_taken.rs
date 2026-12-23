//! Values that move out of a temporary instead of being copied, and the temporaries a fault
//! leaves behind.

use crate::array_elements::answers;
use calcvba_symbol::manifest::ModuleKind;

fn agree(source: &str, expected: &str) {
    for answer in answers(source, &[]) {
        assert_eq!(answer, expected);
    }
}

#[test]
fn a_whole_array_moves_and_its_source_keeps_its_own() {
    agree(
        "Public r As String\n\
         Private Function Three(ByVal first As Long) As Double()\n\
         Dim a() As Double: ReDim a(2): a(0) = first: a(2) = 9: Three = a: a(0) = -1\nEnd Function\n\
         Private Sub Change(v As Variant)\n    v = Split(\"p q\")\nEnd Sub\n\
         Public Sub Main()\n\
         Dim v As Variant, w As Variant, fixed(2) As Long, d() As Double, s() As String, i As Long\n\
         For i = 1 To 3\n\
         v = Array(i, \"t\", Array(7, 8))\n    w = v: w(0) = 100: w(2)(0) = 50\n\
         r = r & v(0) & v(1) & v(2)(0) & w(0) & w(2)(0) & \";\"\n\
         d = Three(i): r = r & d(0) & UBound(d) & \";\"\n    d(0) = 5: v = d: d(0) = 6: r = r & v(0) & \";\"\n\
         Next\n\
         fixed(1) = 4: v = fixed: v(1) = 5: r = r & fixed(1) & v(1) & \";\"\n    ReDim v(5): r = r & UBound(v) & \";\"\n\
         s = Split(\"a,b,c\", \",\"): v = s: s(1) = \"x\": r = r & Join(v, \"-\") & Join(s, \"\") & \";\"\n\
         w = Join(Array(1, \"b\", 2.5, True), \"/\"): r = r & w & \";\"\n\
         Change v: r = r & UBound(v) & v(1) & \";\"\n\
         r = r & IsArray(v) & IsObject(v) & IsArray(w) & IsEmpty(v) & IsNull(v) & IsError(v) & \";\"\n\
         For Each w In v\n    r = r & w\nNext\n    v = Array(3)\n\
         r = r & UBound(v)\n\
         End Sub\n",
        "1t710050;12;5;2t710050;22;5;3t710050;32;5;45;5;a-b-caxc;1/b/2.5/True;1q;\
         TrueFalseFalseFalseFalseFalse;pq0",
    );
}

/// An array an element of which is out as a ByRef argument, or that `For Each` walks, keeps its
/// place when the variable gets another.
#[test]
fn an_array_in_use_is_not_exchanged() {
    agree(
        "Public r As String\nPrivate v As Variant\n\
         Private Sub Replace(x As Variant)\n\
         On Error Resume Next\n    v = Array(1): r = r & Err.Number & \";\"\n    x = 5\nEnd Sub\n\
         Public Sub Main()\n\
         v = Array(1, 2, 3)\n    Replace v(1)\n    r = r & UBound(v) & v(1)\n\
         End Sub\n",
        "10;25",
    );
}

/// Each statement that fails leaves other temporaries; the next ones start clean, a loop keeps
/// what it needs, and an object goes at the end of the statement that failed.
#[test]
fn what_a_fault_leaves_is_released_on_the_way() {
    let class = "Public n As Long\nPrivate Sub Class_Terminate()\n    Note \"-\" & n\nEnd Sub\n";
    let source = "Public r As String\nPublic Sub Note(ByVal s As String)\n    r = r & s & \";\"\nEnd Sub\n\
         Private Function Made(ByVal n As Long) As Thing\n    Set Made = New Thing: Made.n = n\nEnd Function\n\
         Private Function Fails(ByVal o As Thing, ByVal s As String) As Long\n    Err.Raise 5 + o.n\nEnd Function\n\
         Private Sub Handled()\n\
         Dim i As Long, e As Variant, c As New Collection\n    c.Add 1: c.Add 2\n\
         On Error GoTo Bad\n\
         For Each e In c\n    For i = 1 To 2\n        Note Fails(Made(i), String(3, \"a\") & e)\n    Next\nNext\n\
         Note \"end\" & i\n    Exit Sub\n\
         Bad:\n    Note \"E\" & Err.Number & e & i\n    Resume Next\n\
         End Sub\n\
         Public Sub Main()\n\
         Dim i As Long, x As Variant, a(2) As Long, t As String\n\
         On Error Resume Next\n\
         For i = 1 To 3\n    x = Fails(Made(i), Left(\"abc\", i)) + a(i)\n    Note Err.Number\n    Err.Clear\nNext\n\
         For Each x In Array(4, 0, 2)\n    t = \"q\" & (8 \\ x) & Mid(\"abc\", x, 1)\n    Note t\nNext\n\
         GoSub Part\n    With Made(9)\n        .n = 1 \\ 0\n        Note .n\n    End With\n\
         i = 0\n    Do\n        i = i + 1\n        a(i) = i\n    Loop Until Fails(Made(i), \"z\") = 1 Or i > 2\n\
         Note i & a(1) & a(2)\n    Handled\n    Exit Sub\n\
         Part:\n    Note \"part\" & Fails(Made(7), \"\")\n    Return\n\
         End Sub\n";
    let [vm3, jit] = answers(source, &[("Thing", ModuleKind::Class, class)]);
    assert_eq!(jit, vm3);
    assert!(vm3.starts_with("-1;6;-2;7;-3;"), "{vm3}");
}

/// A loop whose own step fails goes on from where it was after `Resume Next`.
#[test]
fn a_loop_keeps_its_place_when_its_step_fails() {
    let source = "Public r As String\nPrivate Sub Note(ByVal s As String)\n    r = r & s & \";\"\nEnd Sub\n\
         Private Function Bad(ByVal n As Long) As Long\n    If n > 1 Then Err.Raise 5\n    Bad = n\nEnd Function\n\
         Private Function Items(ParamArray p() As Variant) As Collection\n\
         Dim v As Variant\n    Set Items = New Collection\n    For Each v In p: Items.Add v: Next\nEnd Function\n\
         Private Sub Walk()\n\
         Dim t As Thing, e As Variant, i As Integer, n As Long, x As New Thing, d As Double\n\
         On Error Resume Next\n\
         For Each t In Items(x, 1, x, \"a\", x)\n    n = n + 1\n    Note n & Err.Number & TypeName(t)\n    Err.Clear\nNext\n\
         For Each t In Items(x, 1, x)\nNext\n    Note Err.Number: Err.Clear\n\
         For Each e In Items(1, 2)\n    For Each t In Items(3, x)\n        Note e & Err.Number: Err.Clear\n    Next\nNext\n\
         For i = 32765 To 32767\n    n = n + 1: If n > 20 Then Exit For\nNext\n    Note i & Err.Number & n: Err.Clear\n\
         For i = Bad(0) To Bad(3) Step Bad(1)\n    n = n + 1: If n > 30 Then Exit For\nNext\n    Note i & Err.Number: Err.Clear\n\
         n = 0\n    Do While Bad(n) < 5\n        n = n + 1: If n > 4 Then Exit Do\n    Loop\n    Note n & Err.Number: Err.Clear\n\
         Select Case Bad(2)\n    Case 0: Note \"none\"\n    Case Bad(3): Note \"bad\"\n    Case Else: Note \"else\"\n    End Select\n\
         Note Err.Number: Err.Clear\n\
         With Items(1, 2)\n        For Each e In Items(4, 5)\n            Note .Item(e) & Err.Number & .Count & e: Err.Clear\n        Next\n    End With\n\
         End Sub\n\
         Private Sub Handled()\n\
         Dim t As Thing, x As New Thing, n As Long\n    On Error GoTo Bad\n\
         For Each t In Items(x, 1, x, 2, x)\n    n = n + 1\nNext\n    Note \"n\" & n\n    Exit Sub\n\
         Bad:\n    Note \"E\" & Err.Number & n\n    Resume Next\nEnd Sub\n\
         Public Sub Main()\n    Walk: Handled\nEnd Sub\n";
    let [vm3, jit] = answers(
        source,
        &[("Thing", ModuleKind::Class, "Public n As Long\n")],
    );
    assert_eq!(jit, vm3);
    assert!(vm3.contains("E13"), "{vm3}");
}

/// The fields of a record a variable, a ByRef parameter or a module variable holds.
#[test]
fn numbers_in_fields_of_records() {
    let source = "Public r As String\n\
         Private Type Inner\n    x As Double\n    n As Integer\nEnd Type\n\
         Private Type Rec\n    a As Long\n    b As Boolean\n    c As Currency\n    d As Date\n    e As Double\n    f As Single\n    g As Byte\n    h As Integer\n    i As LongLong\n    s As String\n    v As Variant\n    z As Inner\nEnd Type\n\
         Private m As Rec\n\
         Private Sub Bump(p As Rec, q As Rec)\n\
         p.a = p.a + 1: p.b = Not p.b: p.c = p.c + 0.5: p.d = p.d + 1: p.e = p.e / 3 + p.a\n\
         p.f = p.f + 0.1: p.g = p.g + 3: p.h = p.h - 2: p.i = p.i + 5: p.s = p.s & p.a: p.v = p.a: p.z.x = p.z.x + 1.5: p.z.n = p.a\n\
         q = p: q.a = 100\nEnd Sub\n\
         Private Function Show(p As Rec) As String\n\
         Show = p.a & p.b & p.c & CDbl(p.d) & Round(p.e, 6) & \"/\" & p.f & p.g & p.h & p.i & p.s & p.v & p.z.x & p.z.n & \";\"\nEnd Function\n\
         Private Function Made(ByVal n As Long) As Rec\n    Made.a = n: Made.e = Made.a * 2\nEnd Function\n\
         Public Sub Main()\n\
         Dim x As Rec, y As Rec, w(2) As Rec, i As Long, t As Rec\n\
         For i = 1 To 3\n    Bump x, y: Bump m, x: Bump w(i - 1), y: Bump x, x\nNext\n\
         r = Show(x) & Show(y) & Show(m) & Show(w(1))\n\
         t = Made(4): r = r & t.a & t.e & Made(5).e & Show(t)\n\
         On Error Resume Next\n    x.h = 32767: x.h = x.h + 1: r = r & Err.Number & x.h: Err.Clear\n\
         x.g = -1: r = r & Err.Number & x.g\n\
         End Sub\n";
    let [vm3, jit] = answers(source, &[]);
    assert_eq!(jit, vm3);
}

/// A record that is an element or a field is passed ByRef as it is, not as a copy.
#[test]
fn records_in_arrays_and_records_as_arguments() {
    agree(
        "Private Type Inner\n    s As String\n    v As Variant\n    d(1) As Double\nEnd Type\n\
         Private Type Rec\n    n As Long\n    i As Inner\n    a() As Inner\nEnd Type\n\
         Public r As String\nPrivate g() As Rec\n\
         Private Sub Change(p As Rec, ByVal by As Long)\n\
         p.n = p.n + by: r = r & g(1).n & \";\": g(1).n = g(1).n + 1: r = r & p.n & \";\"\n\
         p.i.s = p.i.s & \"x\": p.i.d(1) = by: Inside p.i, 2\nEnd Sub\n\
         Private Sub Inside(p As Inner, ByVal n As Long)\n\
         p.s = p.s & \"y\": p.v = Array(p.s, n): p.d(0) = p.d(0) + n\nEnd Sub\n\
         Private Sub Exchange(a As Rec, b As Rec)\n    Dim t As Rec\n    t = a: a = b: b = t\nEnd Sub\n\
         Private Sub Clear(p As Rec)\n    Dim fresh As Rec\n    p = p: p = fresh\nEnd Sub\n\
         Private Sub Redo(p As Rec)\n    On Error Resume Next\n    ReDim g(0): r = r & Err.Number & \";\"\n    Err.Clear\n    p.n = 77\nEnd Sub\n\
         Private Sub Fails(p As Rec)\n    p.n = 5: p.n = p.n \\ (p.n - 5)\nEnd Sub\n\
         Private Function Copied(p As Rec) As Rec\n    Copied = p: Copied.n = Copied.n + 1\nEnd Function\n\
         Public Sub Main()\n\
         Dim i As Long, one As Rec, f(2) As Inner\n    ReDim g(3)\n    For i = 0 To 3: g(i).n = i * 10: g(i).i.s = \"s\" & i: Next\n\
         For i = 1 To 2: Change g(1), i: Next\n\
         r = r & g(1).n & g(1).i.s & g(1).i.v(0) & g(1).i.d(0) & g(1).i.d(1) & \"|\"\n\
         Exchange g(1), g(2): r = r & g(1).n & g(1).i.s & \",\" & g(2).n & g(2).i.s & \",\" & g(2).i.v(1) & \"|\"\n\
         Exchange g(3), g(3): r = r & g(3).n & g(3).i.s & \"|\"\n\
         one = g(2): Exchange one, g(0): r = r & one.n & g(0).n & \"|\"\n\
         Clear g(2): r = r & g(2).n & \"[\" & g(2).i.s & \"]\" & g(0).i.s & \"|\"\n\
         Redo g(3): r = r & g(3).n & UBound(g) & \"|\"\n\
         ReDim g(0).a(2): Inside g(0).a(1), 6: Inside f(2), 7\n\
         r = r & g(0).a(1).s & g(0).a(1).d(0) & f(2).v(1) & \"|\"\n\
         one = Copied(g(0)): r = r & one.n & g(0).n & one.a(1).s & \"|\"\n\
         On Error Resume Next\n    Fails g(3): r = r & Err.Number & g(3).n & \";\"\n    Err.Clear\n\
         Change g(4), 1: r = r & Err.Number & \"|\"\n    Err.Clear\n\
         ReDim g(1): r = r & Err.Number & g(1).n\n\
         End Sub\n",
        "11;12;14;15;15s1xyxys1xyxy42|20s2,15s1xyxy,2|30s3|015|0[]s1xyxy|10;773|y67|1615y|\
         115;9|00",
    );
}

/// Elements of arrays of every kind that a Variant holds, and arrays that move into and out of
/// calls.
#[test]
fn elements_of_arrays_in_variants_and_arrays_in_calls() {
    let source = "Public r As String\nPrivate m As Variant\n\
         Private Function Item(v As Variant, ByVal i As Long) As Variant\n    Item = v(i)\nEnd Function\n\
         Private Function Own(ByVal v As Variant, ByVal i As Long) As Variant\n    Own = v(i): v(i) = v(1): Own = Own & v(i)\nEnd Function\n\
         Private Function Cell(v As Variant, ByVal i As Long, ByVal j As Integer) As Variant\n    Cell = v(i, j)\nEnd Function\n\
         Private Function Count(ParamArray p() As Variant) As String\n    Dim x As Variant\n\
         For Each x In p: Count = Count & x & \",\": Next\n    If UBound(p) > 0 Then p(0) = p(0) + 1\n    Count = Count & UBound(p)\nEnd Function\n\
         Private Function Whole(ParamArray p() As Variant) As Variant\n    Whole = p\nEnd Function\n\
         Private Function Texts(ByVal n As Long) As String()\n    Dim t() As String\n    ReDim t(n): t(n) = \"t\" & n: Texts = t: t(n) = \"\"\nEnd Function\n\
         Private Sub Look(v As Variant)\n    On Error Resume Next\n    Dim i As Long, x As Variant\n\
         For i = 0 To 3\n    x = \"-\": x = v(i): r = r & TypeName(x) & x & Err.Number & \",\": Err.Clear\nNext\n    r = r & \";\"\nEnd Sub\n\
         Public Sub Main()\n\
         Dim a(1 To 2) As Integer, b(1 To 2) As Long, c(1 To 2) As Single, d(1 To 2) As Double, e(1 To 2) As Byte, f(1 To 2) As Boolean\n\
         Dim g(1 To 2) As Currency, h(1 To 2) As Date, s(1 To 2) As String, v(1 To 2) As Variant, q(1 To 2, 3 To 5) As Double, z() As Long, o(1 To 2) As Object\n\
         Dim i As Long, j As Long, k As Long, w As Variant\n\
         a(1) = -3: b(1) = 70000: c(1) = 0.5: d(1) = 1 / 3: e(1) = 200: f(1) = True: g(1) = 1.25: h(1) = 1: s(1) = \"s\": v(1) = \"v\"\n\
         a(2) = 1: b(2) = -1: c(2) = 2: d(2) = 1E+300: e(2) = 1: g(2) = -2: h(2) = 2.5: s(2) = \"\": v(2) = Array(1, 2)\n\
         Look a: Look b: Look c: Look d: Look e: Look f: Look g: Look h: Look s: Look z: Look 5: Look Empty\n\
         m = a: Look m: m = v: r = r & m(1) & m(2)(1) & Item(m(2), 0) & Item(v, 1) & \";\"\n\
         For i = 1 To 2\n    For j = 3 To 5: q(i, j) = i * 10 + j: Next\nNext\n\
         For i = 1 To 2\n    For j = 3 To 5: r = r & Cell(q, i, j) & \",\": Next\nNext\n\
         For i = 1 To 2: r = r & Own(b, i) & b(i) & Own(s, i) & s(i) & \";\": Next\n\
         w = Array(4, \"x\"): w = w(1): r = r & w & \";\"\n\
         For i = 1 To 3\n    k = 5: r = r & Count(k, i, \"z\") & k & Count() & Count(i): w = Whole(i, k): w(0) = 9: r = r & w(0) & i & w(1) & \";\"\nNext\n\
         s(1) = Texts(2)(2): w = Texts(3): r = r & s(1) & w(3) & UBound(Texts(4)) & \";\"\n\
         r = r & IIf(k > 1, \"yes\", 2) & IIf(k = 1, \"yes\", Null) & (\"a[b\" Like \"a[[]b\") & (\"abc\" Like \"a?*\") & CStr(k) & CStr(-32768) & CStr(d(1)) & \";\"\n\
         On Error Resume Next\n    r = r & Cell(q, 1, 6): r = r & Err.Number: Err.Clear\n    r = r & Cell(b, 1, 3): r = r & Err.Number: Err.Clear\n\
         r = r & Item(q, 1): r = r & Err.Number: Err.Clear\n    r = r & CStr(Null): r = r & Err.Number\n\
         End Sub\n";
    let [vm3, jit] = answers(source, &[]);
    assert_eq!(jit, vm3);
    assert!(vm3.contains("5,1,z,26-11,0916;"), "{vm3}");
    assert!(vm3.ends_with(";99994"), "{vm3}");
}
