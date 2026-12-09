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
    Dim i As Long, g As String, o As Object, k As Long
    On Error Resume Next
    For i = 1 To 10
        g = "": Set o = Nothing
        Set o = CreateObject("Scriptlet.TypeLib"): If Err.Number <> 0 Then L "CreateObject"
        g = o.Guid: If Err.Number <> 0 Then L "Guid"
        s = s & i & ": Len " & Len(g) & " Left 1 '" & Left$(g, 1) & "' Mid 38 '" & Mid$(g, 38, 1) & "' codes from 39:"
        For k = 39 To Len(g): s = s & " " & (AscW(Mid$(g, k, 1)) And &HFFFF&): Next
        s = s & vbLf
    Next
    For i = 1 To 3
        g = o.Guid: s = s & "same object again: Len " & Len(g) & " codes from 39:"
        For k = 39 To Len(g): s = s & " " & (AscW(Mid$(g, k, 1)) And &HFFFF&): Next
        s = s & vbLf
    Next
    Run = s
End Function
