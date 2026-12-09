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
    Dim d As New MSXML2.DOMDocument60, el As MSXML2.IXMLDOMElement, i As Long
    d.async = False: d.loadXML "<r>text<a/></r>"
    On Error GoTo failed
    For Each el In d.documentElement.childNodes
        i = i + 1: s = s & "item " & i & " " & el.nodeName & vbLf
    Next
    Run = s & "no error"
    Exit Function
failed:
    Run = s & "E" & Err.Number & ":" & Err.Source & ":" & Err.Description & " after " & i & " items"
End Function
