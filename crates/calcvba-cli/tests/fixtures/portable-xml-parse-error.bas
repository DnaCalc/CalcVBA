Sub Main()
    Dim doc As Object
    Dim out As String
    Set doc = CreateObject("MSXML2.DOMDocument.6.0")
    doc.async = False
    out = doc.parseError.errorCode & ":[" & doc.parseError.reason & "]"
    out = out & "|" & doc.loadXML("<ok/>") & ":" & doc.parseError.errorCode & ":[" & doc.parseError.reason & "]"
    out = out & ":" & doc.parseError.Line & ":" & doc.parseError.linepos & ":" & doc.parseError.filepos & ":[" & doc.parseError.srcText & "]:[" & doc.parseError.url & "]"
    out = out & "|" & (doc.parseError Is Nothing)
    Debug.Print out
End Sub
