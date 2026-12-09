Option Explicit
' dc-8svfs.8 (shm1): MSXML DOM writing and serialization, once per ProgID: building a document
' (createElement, createTextNode, createAttribute, createComment, createCDATASection,
' createProcessingInstruction, appendChild, insertBefore, removeChild, replaceChild, cloneNode,
' setAttribute, removeAttribute, text and nodeValue writes), moving a node, the errors for wrong
' calls, the xml text of built and parsed documents, the bytes save writes, and the bin.base64 /
' bin.hex dataType idiom. Writes and deletes %TEMP%\shm1xml3*.xml only. Each field is its own
' statement and Add's arguments cannot fail, so one error loses only its own field.
Private out As String

Private Sub Add(ByVal label As String, ByVal value As Variant)
    If Err.Number <> 0 Then
        out = out & "," & label & "=E" & Err.Number & "(" & Err.Description & ")"
        Err.Clear
    Else
        out = out & "," & label & "=" & Replace(Replace(Replace(value & "", vbCr, "\r"), vbLf, "\n"), vbTab, "\t")
    End If
End Sub

Private Function FileHex(ByVal path As String) As String
    Dim f As Integer, b() As Byte, i As Long, t As String
    f = FreeFile
    Open path For Binary Access Read As #f
    If LOF(f) = 0 Then Close #f: FileHex = "": Exit Function
    ReDim b(0 To LOF(f) - 1)
    Get #f, , b
    Close #f
    For i = 0 To UBound(b)
        t = t & Right$("0" & Hex$(b(i)), 2)
    Next
    FileHex = t
End Function

Private Function Saved(ByVal doc As Object, ByVal name As String) As String
    Dim path As String
    On Error Resume Next
    path = Environ$("TEMP") & "\shm1xml3" & name & ".xml"
    If Len(Dir$(path)) > 0 Then Kill path
    doc.Save path
    If Err.Number <> 0 Then Saved = "E" & Err.Number & "(" & Err.Description & ")": Err.Clear: Exit Function
    Saved = FileHex(path)
    Kill path
End Function

Private Function Run(ByVal progId As String) As String
    Dim doc As Object, other As Object, root As Object, a As Object, b As Object, c As Object
    Dim n As Object, v As Variant, bytes() As Byte
    out = progId
    On Error Resume Next
    Set doc = CreateObject(progId)
    doc.async = False
    ' Building.
    Set root = doc.createElement("root")
    v = (root.parentNode Is Nothing) & ":" & (root.ownerDocument Is doc) & ":" & doc.childNodes.length: Add "detached", v
    Set n = doc.appendChild(root): v = (n Is root) & ":" & (doc.documentElement Is root): Add "appendReturns", v
    Set a = doc.createElement("a"): root.appendChild a
    a.setAttribute "x", "1 & 2 < 3 > 4 "" '"
    a.appendChild doc.createTextNode("t & < > "" ' " & vbCrLf & "end")
    Set b = doc.createElement("b"): root.appendChild b
    Set c = doc.createElement("c"): root.insertBefore c, b
    v = root.childNodes.length & ":" & root.firstChild.nodeName & root.childNodes(1).nodeName & root.lastChild.nodeName: Add "order", v
    v = "[" & doc.xml & "]": Add "builtXml", v
    v = "[" & root.xml & "]": Add "rootXml", v
    v = "[" & b.xml & "]": Add "emptyXml", v
    v = "[" & a.getAttribute("x") & "]": Add "attrValue", v
    v = "[" & a.text & "]": Add "attrElementText", v
    ' Moving a node already in the tree; removing and replacing.
    root.appendChild a: v = root.firstChild.nodeName & root.lastChild.nodeName & ":" & root.childNodes.length: Add "moveToEnd", v
    Set n = root.removeChild(c): v = (n Is c) & ":" & (c.parentNode Is Nothing) & ":" & root.childNodes.length: Add "remove", v
    Set n = root.replaceChild(c, b): v = (n Is b) & ":" & root.firstChild.nodeName: Add "replace", v
    Set n = a.cloneNode(False): v = "[" & n.xml & "]": Add "cloneShallow", v
    Set n = a.cloneNode(True): v = "[" & n.xml & "]:" & (n.parentNode Is Nothing): Add "cloneDeep", v
    a.removeAttribute "x": v = "[" & a.xml & "]": Add "removeAttribute", v
    a.removeAttribute "missing": Add "removeMissingAttribute", "ok"
    a.text = "new <text>": v = "[" & a.xml & "]:" & a.childNodes.length: Add "textWrite", v
    a.firstChild.nodeValue = "nv": v = "[" & a.xml & "]": Add "nodeValueWrite", v
    Set n = doc.createAttribute("y"): n.Value = "2": a.setAttributeNode n: v = "[" & a.xml & "]": Add "attributeNode", v
    a.appendChild doc.createComment(" c "): a.appendChild doc.createCDATASection("<d>")
    v = "[" & a.xml & "]": Add "commentCdata", v
    doc.insertBefore doc.createProcessingInstruction("xml", "version=""1.0"""), doc.firstChild
    v = "[" & doc.xml & "]": Add "withDeclaration", v
    ' Wrong calls.
    Set other = CreateObject(progId)
    Set n = other.createElement("z")
    root.appendChild n: v = (n.parentNode Is root): Add "foreignAppend", v
    a.firstChild.appendChild doc.createElement("q"): Add "appendToText", "ok"
    Set n = doc.createElement("1bad"): Add "badName", TypeName(n)
    Set n = doc.createElement(""): Add "emptyName", TypeName(n)
    root.removeChild doc.createElement("loose"): Add "removeNonChild", "ok"
    root.appendChild root: Add "appendSelf", "ok"
    doc.appendChild doc.createElement("second"): Add "secondRoot", doc.childNodes.length
    ' Parsed documents.
    doc.loadXML "<?xml version=""1.0"" encoding=""UTF-8""?>" & vbCrLf & "<r>" & vbCrLf & "  <e a='1'/>" & vbCrLf & "  <f></f>" & vbCrLf & "</r>"
    v = "[" & doc.xml & "]": Add "parsedXml", v
    doc.preserveWhiteSpace = True
    doc.loadXML "<?xml version=""1.0"" encoding=""UTF-8""?>" & vbCrLf & "<r>" & vbCrLf & "  <e a='1'/>" & vbCrLf & "  <f></f>" & vbCrLf & "</r>"
    v = "[" & doc.xml & "]": Add "parsedXmlPreserved", v
    doc.preserveWhiteSpace = False
    ' Save.
    doc.loadXML "<r>caf" & ChrW(233) & "</r>"
    v = Saved(doc, "a"): Add "saveNoDecl", v
    doc.loadXML "<?xml version=""1.0"" encoding=""UTF-8""?><r>caf" & ChrW(233) & "</r>"
    v = Saved(doc, "b"): Add "saveUtf8", v
    doc.loadXML "<?xml version=""1.0"" encoding=""ISO-8859-1""?><r>caf" & ChrW(233) & "</r>"
    v = Saved(doc, "c"): Add "saveLatin1", v
    doc.loadXML "<?xml version=""1.0"" encoding=""UTF-16""?><r>a</r>"
    v = Saved(doc, "d"): Add "saveUtf16", v
    doc.loadXML "<?xml version=""1.0""?><r>a</r>"
    v = Saved(doc, "e"): Add "saveDeclNoEncoding", v
    ' The Base64 idiom.
    Set n = doc.createElement("b64")
    n.dataType = "bin.base64"
    bytes = StrConv(String$(60, "A") & "xyz", vbFromUnicode)
    n.nodeTypedValue = bytes
    v = "[" & n.text & "]": Add "base64Text", v
    v = "[" & n.xml & "]": Add "base64Xml", v
    v = n.dataType: Add "dataType", v
    n.text = "QU" & vbLf & "JD"
    bytes = n.nodeTypedValue
    v = UBound(bytes) - LBound(bytes) + 1 & ":" & bytes(0) & ":" & bytes(2): Add "base64Decode", v
    n.text = "@@@"
    v = TypeName(n.nodeTypedValue): Add "base64Bad", v
    n.dataType = "bin.hex"
    n.nodeTypedValue = StrConv("AZ", vbFromUnicode)
    v = "[" & n.text & "]": Add "hexText", v
    Run = out
End Function

Public Function Main() As String
    Main = Run("MSXML2.DOMDocument") & vbLf & Run("MSXML2.DOMDocument.6.0")
End Function
