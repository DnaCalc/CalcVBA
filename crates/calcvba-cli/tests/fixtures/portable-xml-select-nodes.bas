Sub Main()
    Dim doc As Object
    Dim list As Object
    Dim node As Object
    Dim out As String
    Set doc = CreateObject("MSXML2.DOMDocument.6.0")
    doc.async = False
    doc.loadXML "<root><item id=""a"" kind=""x"">first</item><item id=""b"">second</item><other/><item id=""c"" kind=""x"">third</item></root>"
    ' selectNodes returns every match in document order; item is zero-based.
    Set list = doc.selectNodes("/root/item")
    out = list.length & ":" & list.item(0).Text & ":" & list.item(2).getAttribute("id") & ":" & (list.item(3) Is Nothing)
    For Each node In list
        out = out & ":" & node.getAttribute("id")
    Next
    ' A missing attribute reads as Null.
    out = out & "|" & IsNull(list.item(1).getAttribute("kind")) & ":" & TypeName(list.item(0).getAttribute("kind"))
    ' Attribute predicates and attribute steps.
    out = out & "|" & doc.selectNodes("//item[@kind='x']").length & ":" & doc.selectSingleNode("//item[@id='b']").Text
    out = out & "|" & doc.selectSingleNode("/root/item/@id").Text & ":" & doc.selectNodes("//@kind").length
    out = out & "|" & doc.selectNodes("//missing").length & ":" & doc.documentElement.selectNodes("item").length
    out = out & "|" & doc.selectNodes("/root/*").length & ":" & doc.selectNodes("/root/item[@kind]").length
    Debug.Print out
End Sub
