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
