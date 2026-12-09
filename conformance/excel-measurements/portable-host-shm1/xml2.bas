Option Explicit
' dc-8svfs.8 (shm1): MSXML DOM tree-walking answers the portable DOM refuses or assumes: the XML
' declaration, CDATA sections and a DOCTYPE in child lists, an attribute's children, attributes of
' non-elements, TypeNames of the lists, a text node's value with preserveWhiteSpace False, the
' document before any load and after a released DOMDocument. In memory only. Each field is its own
' statement and Add's arguments cannot fail, so one error loses only its own field.
Private out As String

Private Sub Add(ByVal label As String, ByVal value As Variant)
    If Err.Number <> 0 Then
        out = out & "," & label & "=E" & Err.Number & "(" & Err.Description & ")"
        Err.Clear
    Else
        out = out & "," & label & "=" & Replace(Replace(value & "", vbCr, "\r"), vbLf, "\n")
    End If
End Sub

Private Function Run(ByVal progId As String) As String
    Dim doc As Object, root As Object, n As Object, v As Variant
    out = progId
    Set doc = CreateObject(progId)
    doc.async = False
    On Error Resume Next
    v = TypeName(doc): Add "docType", v
    v = doc.childNodes.length: Add "emptyChildren", v
    v = (doc.firstChild Is Nothing): Add "emptyFirst", v
    v = doc.nodeName & ":" & doc.nodeType & ":" & IsNull(doc.nodeValue): Add "emptyNode", v
    v = (doc.ownerDocument Is Nothing): Add "docOwner", v
    doc.loadXML "<?xml version=""1.0"" encoding=""UTF-8""?><r a=""1"">x</r>"
    v = doc.childNodes.length: Add "declChildren", v
    Set n = Nothing: Set n = doc.firstChild: Add "declType", TypeName(n)
    v = n.nodeName & ":" & n.nodeType & ":[" & n.nodeValue & "]": Add "declNode", v
    v = (n.Attributes Is Nothing): Add "declAttrsNothing", v
    v = n.Attributes.length: Add "declAttrs", v
    Set root = doc.documentElement
    Set n = Nothing: Set n = root.Attributes.Item(0)
    v = n.childNodes.length: Add "attrChildren", v
    v = TypeName(n.firstChild): Add "attrFirstType", v
    v = (n.nextSibling Is Nothing): Add "attrNext", v
    v = (n.parentNode Is Nothing): Add "attrParent", v
    v = (n.ownerDocument Is doc): Add "attrOwner", v
    v = (root.firstChild.Attributes Is Nothing): Add "textAttrs", v
    v = TypeName(root.childNodes): Add "childListType", v
    v = TypeName(root.Attributes): Add "attrListType", v
    v = TypeName(doc.getElementsByTagName("*")): Add "tagListType", v
    v = (root.Attributes.getNamedItem("zz") Is Nothing): Add "namedMissing", v
    doc.loadXML "<r><![CDATA[a<b]]>x<!-- c --><?pi data?></r>"
    Set root = doc.documentElement
    v = root.childNodes.length: Add "cdataChildren", v
    Set n = Nothing: Set n = root.firstChild: Add "cdataType", TypeName(n)
    v = n.nodeName & ":" & n.nodeType & ":[" & n.nodeValue & "]": Add "cdataNode", v
    v = "[" & root.Text & "]": Add "cdataText", v
    Set n = Nothing: Set n = root.lastChild: Add "piType", TypeName(n)
    v = n.nodeName & ":" & n.nodeType & ":[" & n.nodeValue & "]:[" & n.Text & "]": Add "piNode", v
    v = (n.Attributes Is Nothing): Add "piAttrs", v
    v = "[" & root.childNodes.Item(2).nodeValue & "]": Add "commentValue", v
    doc.loadXML "<!DOCTYPE r><r/>"
    v = doc.childNodes.length: Add "doctypeChildren", v
    v = doc.firstChild.nodeType & ":" & doc.firstChild.nodeName & ":" & TypeName(doc.firstChild): Add "doctypeNode", v
    doc.loadXML "<r>  hi  <a/>  </r>"
    Set root = doc.documentElement
    v = root.childNodes.length: Add "padChildren", v
    v = "[" & root.firstChild.nodeValue & "]:[" & root.firstChild.Text & "]:[" & root.Text & "]": Add "padValue", v
    doc.loadXML "<r><a>one</a> <b>two</b></r>"
    v = "[" & doc.Text & "]:[" & doc.documentElement.Text & "]": Add "docText", v
    Set root = doc.documentElement
    Set doc = Nothing
    v = TypeName(root.parentNode): Add "releasedParent", v
    v = TypeName(root.ownerDocument): Add "releasedOwner", v
    Run = out
End Function

Sub Main()
    Debug.Print Run("MSXML2.DOMDocument")
    Debug.Print Run("MSXML2.DOMDocument.6.0")
End Sub
