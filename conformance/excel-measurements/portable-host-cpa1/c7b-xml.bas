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
    Dim d As New MSXML2.DOMDocument60, el As MSXML2.IXMLDOMElement, nd As MSXML2.IXMLDOMNode, i As Long
    On Error Resume Next
    d.async = False: d.loadXML "<r>text<a/>more<b/></r>": L "load"
    Set el = d.documentElement.childNodes(0): L "Set el = a text node"
    zz = Empty: zz = el Is Nothing: L "  el Is Nothing", zz
    Set nd = d.documentElement.childNodes(0): L "Set IXMLDOMNode = a text node"
    For Each el In d.documentElement.childNodes
        If Err.Number <> 0 Then L "For Each el over childNodes, inside"
        i = i + 1: s = s & "  item " & i & " " & el.nodeName & vbLf
        If i > 6 Then Exit For
    Next
    L "For Each el In childNodes (text, a, text, b): after the loop"
    zz = Empty: zz = TypeOf d.documentElement Is MSXML2.IXMLDOMNode: L "TypeOf element Is IXMLDOMNode", zz
    zz = Empty: zz = TypeOf d.documentElement Is MSXML2.IXMLDOMElement: L "TypeOf element Is IXMLDOMElement", zz
    zz = Empty: zz = TypeOf d Is MSXML2.IXMLDOMNode: L "TypeOf document Is IXMLDOMNode", zz
    zz = Empty: zz = TypeOf d Is MSXML2.DOMDocument60: L "TypeOf document Is DOMDocument60", zz
    zz = Empty: zz = NODE_ELEMENT & "," & NODE_ATTRIBUTE & "," & NODE_TEXT & "," & NODE_CDATA_SECTION & "," & NODE_PROCESSING_INSTRUCTION & "," & NODE_COMMENT & "," & NODE_DOCUMENT: L "NODE_ELEMENT, ATTRIBUTE, TEXT, CDATA, PI, COMMENT, DOCUMENT", zz
    Run = s
End Function
