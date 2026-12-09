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
    Dim l1 As New ArrayList, v As Variant, r As String
    On Error Resume Next
    l1.Add "a": L "Add a": l1.Add "b": l1.Add 3
    zz = Empty: zz = l1(0): L "l(0)", zz
    l1(0) = "x": L "l(0) = x"
    zz = Empty: zz = l1.Item(0): L "l.Item(0)", zz
    zz = Empty: zz = l1.Count: L "l.Count", zz
    For Each v In l1: r = r & CStr(v) & ";": Next
    L "For Each v In l", r
    zz = Empty: zz = l1.Nonsense: L "l.Nonsense", zz
    zz = Empty: zz = TypeName(l1): L "TypeName", zz
    zz = Empty: zz = l1.IndexOf("b"): L "l.IndexOf(b)", zz
    Run = s
End Function
