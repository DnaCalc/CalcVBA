Sub Main()
    Dim doc As Object
    Dim root As Object
    Dim node As Object
    Dim out As String
    Set doc = CreateObject("MSXML2.DOMDocument.6.0")
    doc.async = False
    doc.loadXML "<root>" & vbCrLf & "  <a x=""1"" y=""2"">one</a>" & vbCrLf & "  <!--note-->" & vbCrLf & "  <b>two<c/>three</b>" & vbCrLf & "</root>"
    Set root = doc.documentElement
    ' White space alone between elements is stripped while preserveWhiteSpace is False.
    out = root.childNodes.length & ":" & root.hasChildNodes & ":" & root.firstChild.nodeName & ":" & root.lastChild.nodeName
    Set node = root.firstChild.nextSibling
    out = out & "|" & node.nodeType & ":" & node.nodeName & ":" & node.nodeValue & ":" & TypeName(node)
    Set node = root.lastChild.firstChild
    out = out & "|" & node.nodeType & ":" & node.nodeName & ":" & node.nodeValue & ":" & node.Text & ":" & TypeName(node)
    out = out & "|" & IsNull(root.nodeValue) & ":" & root.nodeType & ":" & (node.previousSibling Is Nothing) & ":" & node.nextSibling.nodeName & ":" & node.nextSibling.nextSibling.nodeValue
    ' parentNode climbs to the document, which has none.
    out = out & "|" & (node.parentNode.parentNode Is root) & ":" & (root.parentNode Is doc) & ":" & (doc.parentNode Is Nothing) & ":" & (root.ownerDocument Is doc)
    out = out & "|" & doc.nodeType & ":" & doc.nodeName & ":" & doc.childNodes.length & ":" & (doc.firstChild Is root) & ":" & IsNull(doc.nodeValue)
    Set node = root.firstChild.Attributes
    out = out & "|" & node.length & ":" & node.Item(1).nodeName & ":" & node.Item(1).nodeValue & ":" & node.getNamedItem("x").Text & ":" & (node.getNamedItem("z") Is Nothing) & ":" & node.Item(0).nodeType & ":" & TypeName(node)
    out = out & "|" & doc.getElementsByTagName("*").length & ":" & root.getElementsByTagName("c").length & ":" & doc.getElementsByTagName("a").Item(0).Text
    Set node = root.lastChild.lastChild.previousSibling
    out = out & "|" & node.childNodes.length & ":" & (node.firstChild Is Nothing) & ":" & node.hasChildNodes
    doc.preserveWhiteSpace = True
    doc.loadXML "<r> <a/> </r>"
    out = out & "|" & doc.preserveWhiteSpace & ":" & doc.documentElement.childNodes.length & ":" & Len(doc.documentElement.firstChild.nodeValue)
    Debug.Print out
End Sub
