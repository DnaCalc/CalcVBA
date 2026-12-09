Option Explicit
' dc-8svfs.8 (shm1): MSXML DOM parsing answers for the portable DOM: TypeNames, selectNodes and
' predicates under MSXML 3.0's default XSLPattern and under 6.0's XPath, getAttribute of a
' missing attribute, whitespace-only text nodes, text normalisation and parseError. In memory only.
' Each field is its own statement and Add's arguments cannot fail, so one error loses only its own
' field.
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
    Dim doc As Object, list As Object, v As Variant, n As Object
    out = progId
    Set doc = CreateObject(progId)
    doc.async = False
    On Error Resume Next
    doc.loadXML "<root><item id=""a"" kind=""x"">first</item><item id=""b"">second</item><other/><item id=""c"" kind=""x"">third</item></root>"
    v = doc.getProperty("SelectionLanguage"): Add "language", v
    Set list = doc.selectNodes("/root/item"): Add "listType", TypeName(list)
    v = list.length: Add "length", v
    v = TypeName(list.item(0)): Add "itemType", v
    v = (list.item(3) Is Nothing): Add "itemPastEnd", v
    v = (list.item(-1) Is Nothing): Add "itemNegative", v
    v = Empty: v = list.item(1).getAttribute("kind"): Add "missingAttr", TypeName(v)
    v = doc.selectNodes("//item[@kind='x']").length: Add "attrEquals", v
    v = doc.selectNodes("/root/item[@kind]").length: Add "attrExists", v
    v = doc.selectNodes("/root/item[2]").length: Add "index2", v
    Set n = Nothing: Set n = doc.selectSingleNode("/root/item[2]"): Add "index2Node", TypeName(n)
    v = n.Text: Add "index2Text", v
    Set n = Nothing: Set n = doc.selectSingleNode("/root/item[0]"): Add "index0Node", TypeName(n)
    v = n.Text: Add "index0Text", v
    Set n = Nothing: Set n = doc.selectSingleNode("/root/item/@id"): Add "attrNode", TypeName(n)
    v = n.Text: Add "attrText", v
    v = doc.selectNodes("//@kind").length: Add "allAttrs", v
    v = doc.selectNodes("/root/*").length: Add "star", v
    v = doc.selectNodes("//missing").length: Add "none", v
    v = TypeName(doc.selectNodes("//missing")): Add "noneType", v
    v = doc.selectNodes("/root[item='second']").length: Add "childEquals", v
    v = doc.selectNodes("/root/item[.='second']").length: Add "selfEquals", v
    v = TypeName(doc.selectSingleNode("/root/item/..")): Add "parent", v
    v = TypeName(doc.selectSingleNode("/root/..")): Add "rootParent", v
    doc.loadXML "<root>" & vbCrLf & "  <a>one  two" & vbCrLf & "three</a>" & vbCrLf & "  <b/>" & vbCrLf & "</root>"
    v = doc.documentElement.childNodes.length: Add "wsChildren", v
    v = "[" & doc.documentElement.Text & "]": Add "wsText", v
    v = "[" & Replace(doc.documentElement.xml, vbCrLf, "\n") & "]": Add "wsXml", v
    v = doc.loadXML("<broken>"): Add "bad", v
    v = doc.parseError.errorCode: Add "badCode", v
    v = doc.parseError.reason: Add "badReason", v
    v = doc.parseError.Line & ":" & doc.parseError.linepos & ":" & doc.parseError.filepos: Add "badPos", v
    v = "[" & doc.parseError.srcText & "]": Add "badSrc", v
    v = (doc.documentElement Is Nothing): Add "badRoot", v
    v = doc.loadXML("<ok/>"): Add "good", v
    v = doc.parseError.errorCode & ":[" & doc.parseError.reason & "]": Add "goodError", v
    Run = out
End Function

Public Function Main() As String
    Main = Run("MSXML2.DOMDocument") & vbLf & Run("MSXML2.DOMDocument.6.0")
End Function
