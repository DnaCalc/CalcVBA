//! Strings a loop appends to: the JIT keeps them in a buffer and VM3 does not.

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

/// Every procedure is one whose locals the host does not read, so it has buffers.
const PROCEDURES: &str = r##"
Private Function Pieces(ByVal n As Long) As String
    Dim i As Long, s As String
    For i = 1 To n
        s = s & Chr$(65 + i Mod 26)
        s = s & "," & i & " " & i / 4 & "x"
    Next i
    Pieces = s
End Function

Private Function OwnResult(ByVal n As Long, ByVal head As String) As String
    Dim i As Long
    OwnResult = head
    For i = 1 To n
        OwnResult = OwnResult & i
    Next i
End Function

Private Function ReadsAndWrites(ByVal n As Long) As String
    Dim i As Long, s As String, t As String, all As String, total As Long
    For i = 1 To n
        s = s & "ab" & i
        total = total + Len(s)
        If Len(s) > 20 Then
            all = all & Left$(s, 3) & "|"
            If i Mod 2 = 0 Then s = "" Else s = Mid$(s, 5)
        End If
        t = s
        s = s & s
        t = t & s & t
        If InStr(s, "7") > 0 Then Mid$(s, 1, 1) = "#"
        s = s & Len(s)
        If AscW(Mid$(s, 1, 1)) = 35 Then s = "!" & s
    Next i
    ReadsAndWrites = all & "/" & s & "/" & t & "/" & total
End Function

Private Function Nothings(ByVal n As Long) As String
    Dim i As Long, s As String, t As String, v As Variant
    For i = 1 To n
        s = s & t
        s = s & "" & Null & Empty
        If i = n Then v = s: Nothings = TypeName(v) & Len(v) & "[" & s & "]"
    Next i
End Function

Private Function Kinds() As String
    Dim i As Long, s As String, v As Variant, d As Date, c As Currency, b As Boolean, f As Double
    d = #1/2/2020#: c = 1.5: f = 0.1
    For i = 0 To 8
        Select Case i
        Case 0: v = Empty
        Case 1: v = Null
        Case 2: v = 3
        Case 3: v = -2147483647 - 1
        Case 4: v = "text"
        Case 5: v = 1E+20
        Case 6: v = CDec("1.25")
        Case 7: v = True
        Case 8: v = d
        End Select
        b = Not b
        s = s & v & ";" & c & b & f & Null & CByte(i) & vbNullString
    Next i
    Kinds = s
End Function

Private Function Bad(ByVal i As Long) As String
    If i Mod 3 = 0 Then Err.Raise 1000 + i
    Bad = "ok" & i
End Function

Private Function Errors(ByVal n As Long) As String
    Dim i As Long, s As String, v As Variant, seen As String
    On Error Resume Next
    For i = 1 To n
        If i = 4 Then v = Array(1, 2) Else If i = 5 Then v = CVErr(5) Else v = i
        s = s & "<" & Bad(i) & v & ">"
        seen = seen & Err.Number & ","
        Err.Clear
        s = s & v
        seen = seen & Err.Number & "." & Len(s) & " "
        Err.Clear
    Next i
    Errors = s & "/" & seen
End Function

Private Function Handler(ByVal n As Long) As String
    Dim i As Long, s As String
    On Error GoTo Failed
    For i = 1 To n
        s = s & i & "[" & Bad(i) & "]"
again:
    Next i
    Handler = s
    Exit Function
Failed:
    s = s & "(" & Err.Number & ")"
    Resume again
End Function

Private Function Objects() As String
    Dim c As Collection, i As Long, s As String
    On Error Resume Next
    For i = 1 To 3
        s = s & "a" & c & "b"
        s = s & Err.Number & "."
        Err.Clear
        If i = 2 Then Set c = New Collection
    Next i
    Objects = s
End Function

Private Function Bytes() As String
    Dim i As Long, s As String
    For i = 1 To 5
        s = s & ChrB$(64 + i)
        s = s & "z" & ChrB$(70 + i) & LenB(s)
    Next i
    Bytes = LenB(s) & ":" & AscB(MidB$(s, 1, 1)) & ":" & AscB(MidB$(s, LenB(s), 1))
End Function

Private Function Nested(ByVal depth As Long) As String
    Dim i As Long, s As String
    For i = 1 To 3
        s = s & depth
        If depth > 0 Then s = s & "(" & Nested(depth - 1) & ")"
    Next i
    Nested = s
End Function

Private Sub Change(ByRef text As String)
    text = text & "+"
End Sub

Private Function Shared1(ByVal n As Long) As String
    Dim i As Long, s As String
    For i = 1 To n
        s = s & i
        Change s
    Next i
    Shared1 = s
End Function

Private Function Sub1(ByVal n As Long) As String
    Dim i As Long, s As String
    For i = 1 To n
        s = s & i
        GoSub Add
    Next i
    Sub1 = s
    Exit Function
Add:
    s = s & "g"
    Return
End Function

Private Function Leaves(ByVal n As Long) As String
    Dim i As Long, s As String
    Do
        i = i + 1
        s = s & i & "-"
        If i = n Then Leaves = s: Exit Function
        If Len(s) = 11 Then s = s & UCase$(s)
        If s Like "*5-" Then Exit Do
    Loop
    Leaves = "done " & s
End Function

Private Function Raises(ByVal n As Long) As String
    Dim i As Long, s As String
    On Error GoTo Failed
    For i = 1 To n
        s = s & i & ";"
        If i = n Then Err.Raise 5000 + i, "from " & i, s
    Next i
    Exit Function
Failed:
    Raises = Err.Number & Err.Source & Err.Description
End Function

Private Function Raises1() As String
    Dim s As String
    On Error Resume Next
    s = s & "told"
    Err.Raise 5000, s, s
    Raises1 = Err.Source & Err.Description
End Function
"##;

#[test]
fn appended_texts_match_vm3() {
    for call in [
        "Pieces(300)",
        "Pieces(0)",
        "OwnResult(40, \"head \")",
        "OwnResult(0, \"head\")",
        "ReadsAndWrites(9)",
        "Kinds()",
        "Nothings(1)",
        "Nothings(3)",
        "Errors(10)",
        "Handler(10)",
        "Objects()",
        "Bytes()",
        "Nested(3)",
        "Shared1(5)",
        "Sub1(5)",
        "Leaves(3)",
        "Leaves(9)",
        "Raises(1)",
        "Raises(3)",
        "Raises1()",
    ] {
        assert_jit_matches_vm3(&format!(
            "Public r As String\nPublic e As Long\n{PROCEDURES}\nSub Main()\n    On Error Resume Next\n    r = {call}\n    e = Err.Number\nEnd Sub\n"
        ));
    }
}

/// The text the loop has made so far is in the variable when an error leaves the statement.
#[test]
fn a_field_and_an_element_take_an_appended_text() {
    assert_jit_matches_vm3(
        "Private Type Row\n    name As String\n    n As Long\nEnd Type\nPublic r As String\n\
         Private Function Rows(ByVal n As Long) As String\n    Dim a() As Row, s As String, t() As String, i As Long\n\
         \x20   ReDim a(1 To n): ReDim t(1 To n)\n    For i = 1 To n\n        s = s & i & \"/\"\n\
         \x20       a(i).name = s: s = s & a(i).name: t(i) = s\n        s = s & t(i) & a(i).name\n        a(i).n = Len(s)\n    Next i\n\
         \x20   Rows = s & a(n).n & Join(t, \"|\")\nEnd Function\n\
         Sub Main()\n    r = Rows(5)\nEnd Sub\n",
    );
}
