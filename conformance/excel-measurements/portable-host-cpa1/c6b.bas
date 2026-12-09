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
Private Function Doc(ByVal p As String, Optional ByVal t As String = "") As Object
    Set Doc = CreateObject(p)
    Doc.async = False
    If t <> "" Then Doc.loadXML t
End Function
Public Function Run() As String
    Dim p As Variant, o As Object, e As Object, r As Object, n As Object, k As Object, i As Variant, f As String
    On Error Resume Next
    For Each p In Array("MSXML2.DOMDocument", "MSXML2.DOMDocument.6.0")
        s = s & "== " & p & vbLf
        ' b. white space
        Set o = Doc(p, "<r>" & vbCrLf & "  <a/>" & vbCrLf & "</r>")
        zz = Empty: zz = o.xml: L "b1 loaded xml", zz
        zz = Empty: zz = o.documentElement.childNodes.length: L "b1 childNodes", zz
        Set e = o.createElement("b"): o.documentElement.appendChild e
        zz = Empty: zz = o.xml: L "b2 after appendChild b", zz
        Set o = Doc(p, "<r>" & vbCrLf & "  <a/>" & vbCrLf & "</r>")
        o.documentElement.removeChild o.selectSingleNode("//a")
        zz = Empty: zz = o.xml: L "b3 after removeChild a", zz
        Set o = Doc(p, "<r>" & vbCrLf & "  <a/>" & vbCrLf & "</r>")
        o.documentElement.insertBefore o.createElement("b"), o.selectSingleNode("//a")
        zz = Empty: zz = o.xml: L "b4 after insertBefore b, a", zz
        Set o = Doc(p, "<r><a/> <b/></r>")
        zz = Empty: zz = o.xml: L "b5 <r><a/> <b/></r>", zz
        zz = Empty: zz = o.documentElement.xml: L "b5 documentElement.xml", zz
        Set o = Doc(p): o.preserveWhiteSpace = True: o.loadXML "<r>" & vbCrLf & "  <a/> <b/>" & vbCrLf & "</r>"
        zz = Empty: zz = o.xml: L "b6 preserveWhiteSpace", zz
        zz = Empty: zz = o.documentElement.childNodes.length: L "b6 childNodes", zz
        Set o = Doc(p, "<r><a>x</a> y <b/></r>")
        zz = Empty: zz = o.xml: L "b7 mixed content", zz
        Set o = Doc(p, "<r><a>  </a><b> x </b></r>")
        zz = Empty: zz = o.xml & " | " & o.selectSingleNode("//b").Text & " | " & o.selectSingleNode("//a").childNodes.length: L "b8 text white space", zz
        ' c. empty text
        Set o = Doc(p, "<r/>")
        Set e = o.createElement("x"): e.Text = "": o.documentElement.appendChild e
        zz = Empty: zz = o.xml & " | " & e.childNodes.length: L "c1 createElement, text = empty", zz
        Set o = Doc(p, "<r/>"): Set e = o.createElement("x"): e.appendChild o.createTextNode(""): o.documentElement.appendChild e
        zz = Empty: zz = o.xml & " | " & e.childNodes.length: L "c2 createTextNode(empty) appended", zz
        Set o = Doc(p, "<r><x></x></r>"): Set e = o.selectSingleNode("//x")
        zz = Empty: zz = o.xml & " | " & e.childNodes.length: L "c3 parsed <x></x>", zz
        Set n = e.appendChild(o.createElement("y")): e.removeChild n
        zz = Empty: zz = o.xml & " | " & e.childNodes.length: L "c4 child added and removed", zz
        Set o = Doc(p, "<r><x>t</x></r>"): Set e = o.selectSingleNode("//x"): e.Text = ""
        zz = Empty: zz = o.xml & " | " & e.childNodes.length: L "c5 <x>t</x>, text = empty", zz
        ' d. attributes
        Set o = Doc(p, "<r/>"): o.documentElement.setAttribute "a", "1" & vbCrLf & "2"
        zz = Empty: zz = o.xml: L "d1 attribute 1 CRLF 2", zz
        o.documentElement.setAttribute "t", "1" & vbTab & "2<&>""'"
        zz = Empty: zz = o.xml: L "d2 attribute with tab and markup", zz
        For Each i In Array(True, 1.5, Null, Empty, #1/2/2003#, 7)
            o.documentElement.setAttribute "v", i: L "d3 setAttribute " & TypeName(i)
            zz = Empty: zz = o.documentElement.getAttribute("v"): L "  getAttribute", zz
        Next
        zz = Empty: zz = o.documentElement.getAttribute("nope"): L "d4 getAttribute of none", zz
        o.documentElement.setAttribute "bad name", "x": L "d5 setAttribute bad name"
        ' e. prefixes
        Set o = Doc(p, "<r/>"): Set e = Nothing: Set e = o.createElement("p:x"): L "e1 createElement p:x"
        zz = Empty: zz = e.namespaceURI & "|" & e.prefix & "|" & e.baseName: L "  namespaceURI|prefix|baseName", zz
        o.documentElement.appendChild e: zz = Empty: zz = o.xml: L "  xml", zz
        Set o = Doc(p, "<r/>"): o.documentElement.setAttribute "xsi:type", "t": L "e2 setAttribute xsi:type"
        zz = Empty: zz = o.xml: L "  xml", zz
        Set o = Doc(p, "<r/>"): o.documentElement.setAttribute "xmlns", "u": L "e3 setAttribute xmlns on the root"
        o.documentElement.appendChild o.createElement("c"): L "  appendChild c"
        zz = Empty: zz = o.xml & " | " & o.documentElement.namespaceURI: L "  xml | root namespaceURI", zz
        Set o = Doc(p, "<r xmlns='u'/>"): o.documentElement.appendChild o.createElement("c"): L "e4 parsed default namespace, appendChild c"
        zz = Empty: zz = o.xml: L "  xml", zz
        Set e = o.createNode(1, "d", "u"): o.documentElement.appendChild e: L "e5 createNode(1, d, u)"
        zz = Empty: zz = o.xml: L "  xml", zz
        ' f. queries
        Set o = Doc(p, "<r xmlns:p='v'><p:a/></r>")
        For Each i In Array("//p:a", "//a", "//q:a", "//a[", "count(//a)", "//*[local-name()='a']")
            zz = Empty: zz = o.selectNodes(i).length: L "f1 p-prefixed document " & i, zz
        Next
        Set o = Doc(p, "<r xmlns='u'><a/></r>")
        zz = Empty: zz = o.selectNodes("//a").length: L "f2 default namespace //a", zz
        Set o = Doc(p, "<r><i/><j><i>x</i></j><i/></r>")
        For Each i In Array("//i[0]", "//i[1]", "//i[contains(.,'x')]", "//i[position()=1]", "child::i", "r/child::i", "//i[index()=0]", "//i[end()]", "//i[last()]", "//i[.='x']", "//i/text()", "r/*", "", "//i | //j", "//i[@a]", "@a")
            zz = Empty: zz = o.selectNodes(i).length: L "f3 " & i, zz
        Next
        zz = Empty: zz = o.getProperty("SelectionLanguage"): L "f4 SelectionLanguage", zz
        zz = Empty: zz = o.getProperty("SelectionNamespaces"): L "f5 SelectionNamespaces", zz
        ' g. document properties and errors
        Set o = CreateObject(p)
        zz = Empty: zz = o.readyState & "|" & o.async & "|" & o.validateOnParse & "|" & o.resolveExternals & "|" & o.preserveWhiteSpace: L "g1 new document readyState|async|validateOnParse|resolveExternals|preserveWhiteSpace", zz
        zz = Empty: zz = o.url: L "g1 url", zz
        zz = Empty: zz = o.documentElement Is Nothing: L "g1 documentElement Is Nothing", zz
        f = D & "t6.xml"
        o.async = False: o.loadXML "<r><a/></r>": o.Save f: L "g2 Save"
        Set o = Doc(p): zz = Empty: zz = o.Load(f): L "g3 Load", zz
        zz = Empty: zz = o.url & " | " & o.parseError.url & " | " & o.parseError.errorCode: L "  url | parseError.url | errorCode", zz
        zz = Empty: zz = o.Load(D & "nosuch.xml"): L "g4 Load missing file", zz
        zz = Empty: zz = Hex$(o.parseError.errorCode) & " " & o.parseError.reason & " | " & o.parseError.url: L "  parseError", zz
        Set o = Doc(p, "<r/>"): o.Save D & "nofolder\x.xml": L "g5 Save to a missing folder"
        o.documentElement.removeChild o.createElement("z"): L "g6 removeChild of a node that is no child"
        o.createElement "": L "g7 createElement(empty)"
        o.createElement "1a": L "g8 createElement(1a)"
        o.appendChild o.createElement("second"): L "g9 a second document element"
        o.documentElement.appendChild Nothing: L "g10 appendChild Nothing"
        zz = Empty: zz = o.selectSingleNode("//nope").Text: L "g11 Text of Nothing", zz
        ' h. xml of nodes
        Set o = Doc(p, "<?xml version='1.0' encoding='utf-8'?><r><a><b><c/></b></a></r>")
        zz = Empty: zz = o.xml: L "h1 document xml", zz
        zz = Empty: zz = o.childNodes(0).xml & " | " & o.childNodes(0).nodeValue & " | " & o.childNodes(0).nodeTypeString: L "h2 declaration xml | nodeValue | nodeTypeString", zz
        zz = Empty: zz = o.selectSingleNode("//b").xml: L "h3 element two levels down xml", zz
        ' i. effects
        o.selectSingleNode("//c").nodeValue = "x": L "i1 element nodeValue = x"
        o.Text = "x": L "i2 document Text = x"
        zz = Empty: zz = o.xml: L "  xml", zz
        Set o = Doc(p, "<r><a/></r>"): Set k = Nothing: Set k = o.cloneNode(True): L "i3 document cloneNode(True)"
        zz = Empty: zz = TypeName(k) & " " & k.xml: L "  clone", zz
        o.documentElement.normalize: L "i4 normalize"
        zz = Empty: zz = TypeName(o) & "," & TypeName(o.documentElement) & "," & TypeName(o.documentElement.childNodes) & "," & TypeName(o.parseError) & "," & TypeName(o.createTextNode("x")) & "," & TypeName(o.createAttribute("x")): L "i5 TypeNames", zz
        Kill f: Err.Clear
    Next
    Run = s
End Function
