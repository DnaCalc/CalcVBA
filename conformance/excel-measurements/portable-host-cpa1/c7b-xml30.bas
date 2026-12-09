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
    Dim d As Object, e As New MSXML2.DOMDocument30, g As New MSXML2.DOMDocument
    On Error Resume Next
    Set d = CreateObject("MSXML2.DOMDocument.3.0")
    zz = Empty: zz = TypeOf d Is MSXML2.DOMDocument30: L "TypeOf a 3.0 document Is DOMDocument30", zz
    zz = Empty: zz = TypeOf d Is MSXML2.DOMDocument: L "TypeOf a 3.0 document Is DOMDocument", zz
    zz = Empty: zz = TypeOf e Is MSXML2.DOMDocument: L "TypeOf New DOMDocument30 Is DOMDocument", zz
    zz = Empty: zz = TypeOf g Is MSXML2.DOMDocument30: L "TypeOf New DOMDocument Is DOMDocument30", zz
    zz = Empty: zz = TypeName(d) & "," & TypeName(e) & "," & TypeName(g): L "TypeNames", zz
    Run = s
End Function
