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
Private Function Nest(ByVal n As Long) As String
    Dim i As Long, a As String, b As String
    For i = 1 To n: a = a & "<a>": b = b & "</a>": Next
    Nest = a & b
End Function
Public Function Run() As String
    Dim p As Variant, x As Variant, o As Object, ok As Variant, i As Long
    On Error Resume Next
    For Each p In Array("MSXML2.DOMDocument", "MSXML2.DOMDocument.6.0")
        s = s & "== " & p & vbLf
        i = 0
        For Each x In Array("<a x/>", "<a x='1'y='2'/>", "<a x='1' x='2'/>", "<a x='<'/>", "<a x='1", "<a", "<a></b", "</a>", "<1a/>", "<a b$='1'/>", "<a>&lt</a>", "<a>& b</a>", "<a>&#xZZ;</a>", "<a>&#0;</a>", "<a><!-- -- --></a>", "<a><!--", "<a><![CDATA[x", "<?pi", " <?xml version='1.0'?><a/>", "<!DOCTYPE a><a/>", "<p:a/>", "<a p:x='1'/>", "<a/>text", "<a>text", "<a><b><c>", "NEST", "<a>" & Chr$(1) & "</a>", "", "   ", "text", "<a/><b/>", "<a x=1/>", "<a>]]></a>", "<a>&nope;</a>", "<a" & vbCrLf & "  b/>", "<a></A>", "<xml/>", "<?xml version='2.0'?><a/>", "<?xml version='1.0' encoding='nonsense'?><a/>", "<?xml version='1.0' encoding='utf-16'?><a/>", "<?xml encoding='utf-8'?><a/>", "<a><?xml version='1.0'?></a>", "<a>" & ChrW(&HD800) & "</a>", "<a xmlns:p=''/>", "<a/>" & Chr$(0))
            i = i + 1
            If x = "NEST" Then x = Nest(300)
            Set o = CreateObject(p): o.async = False
            ok = Empty: ok = o.loadXML(x)
            If Err.Number <> 0 Then L i & " loadXML"
            s = s & i & " [" & Esc(Left$(x, 60)) & "] load=" & ok & " code=0x" & Hex$(o.parseError.errorCode) & " (" & o.parseError.errorCode & ") at " & o.parseError.Line & ":" & o.parseError.linepos & ":" & o.parseError.filepos & " reason='" & Esc(o.parseError.reason) & "' srcText='" & Esc(Left$(o.parseError.srcText, 60)) & "'" & vbLf
            If Err.Number <> 0 Then L i & " parseError"
        Next
    Next
    Run = s
End Function
