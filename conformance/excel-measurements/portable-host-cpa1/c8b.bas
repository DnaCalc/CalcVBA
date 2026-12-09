Option Explicit
Private s As String
Private zz As Variant
Private Const D As String = "C:\Scratch\"
Private Function Esc(ByVal t As String) As String
    Dim i As Long, c As Long, r As String
    For i = 1 To Len(t)
        c = AscW(Mid$(t, i, 1)) And &HFFFF&
        If c < 32 Or c > 126 Then r = r & "{" & c & "}" Else r = r & Mid$(t, i, 1)
    Next
    Esc = r
End Function
Private Function Sh(ByVal v As Variant) As String
    Dim i As Long, r As String
    If IsObject(v) Then
        Sh = "object " & TypeName(v)
    ElseIf IsNull(v) Then
        Sh = "Null"
    ElseIf IsEmpty(v) Then
        Sh = "Empty"
    ElseIf IsArray(v) Then
        r = TypeName(v) & "(" & LBound(v) & " To " & UBound(v) & ")"
        For i = LBound(v) To UBound(v)
            If i - LBound(v) < 40 Then r = r & " " & CStr(v(i))
        Next
        Sh = r
    Else
        Sh = TypeName(v) & ":" & Esc(CStr(v))
    End If
End Function
Private Sub L(ByVal label As String, Optional ByVal v As Variant)
    Dim n As Long, src As String, t As String
    n = Err.Number: src = Err.Source: t = Err.Description
    If n <> 0 Then
        s = s & label & " -> E" & n & ":" & src & ":" & Esc(t) & vbLf
    ElseIf IsMissing(v) Then
        s = s & label & " -> ok" & vbLf
    Else
        s = s & label & " -> " & Sh(v) & vbLf
    End If
    Err.Clear
End Sub
Public Function Run() As String
    Dim o As Object, v As Variant
    On Error Resume Next
    Set o = CreateObject("System.Text.StringBuilder"): o.Append_3 "abc"
    zz = Empty: zz = VarType(o.Chars(0)): L "VarType(Chars(0))", zz
    zz = Empty: zz = TypeName(o.Chars(0)): L "TypeName(Chars(0))", zz
    v = Empty: v = o.Chars(0): L "v = Chars(0)"
    zz = Empty: zz = VarType(v): L "  VarType(v)", zz
    zz = Empty: zz = CLng(v): L "  CLng(v)", zz
    zz = Empty: zz = v & "": L "  v & empty", zz
    zz = Empty: zz = o.ToString_2(0, 1): L "ToString_2(0, 1)", zz
    zz = Empty: zz = o.ToString(0, 1): L "ToString(0, 1)", zz
    zz = Empty: zz = o.Equals(o): L "Equals", zz
    zz = Empty: zz = TypeName(o): L "TypeName(StringBuilder)", zz
    Set o = CreateObject("System.Collections.ArrayList"): o.Add "a"
    zz = Empty: zz = o.IndexOf("a", 0): L "IndexOf(a, 0)", zz
    zz = Empty: zz = o.IndexOf("nope", 0): L "IndexOf(nope, 0)", zz
    zz = Empty: zz = o.IndexOf("a", 9): L "IndexOf(a, 9)", zz
    zz = Empty: zz = o.Contains("a"): L "Contains(a)", zz
    zz = Empty: zz = o.Add("b"): L "Add returns", zz
    zz = Empty: zz = o.IsFixedSize & "," & o.IsReadOnly: L "IsFixedSize,IsReadOnly", zz
    Run = s
End Function
