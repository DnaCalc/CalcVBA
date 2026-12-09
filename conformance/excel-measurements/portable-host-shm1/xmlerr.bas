Option Explicit
' dc-8svfs.8 (shm1): MSXML parseError after failed loads, once per ProgID: errorCode (as a Long
' and in hex), reason, line, linepos, filepos, srcText and url for each kind of bad input, and
' what a later good load leaves. In memory only, plus one load of a file that does not exist.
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

Private Sub Bad(ByVal doc As Object, ByVal label As String, ByVal xml As String)
    Dim v As Variant, e As Object
    On Error Resume Next
    v = doc.loadXML(xml): Add label, v
    Set e = Nothing: Set e = doc.parseError: Add label & "Type", TypeName(e)
    v = e.errorCode: Add label & "Code", v
    v = Hex$(e.errorCode): Add label & "Hex", v
    v = "[" & e.reason & "]": Add label & "Reason", v
    v = e.Line & ":" & e.linepos & ":" & e.filepos: Add label & "Pos", v
    v = "[" & e.srcText & "]": Add label & "Src", v
    v = "[" & e.url & "]": Add label & "Url", v
    v = (doc.documentElement Is Nothing): Add label & "Root", v
End Sub

Private Function Run(ByVal progId As String) As String
    Dim doc As Object, v As Variant, e As Object, e2 As Object
    out = progId
    Set doc = CreateObject(progId)
    doc.async = False
    On Error Resume Next
    Set e = doc.parseError: Add "freshType", TypeName(e)
    v = (e Is doc.parseError): Add "sameObject", v
    v = e.errorCode & ":[" & e.reason & "]:[" & e.url & "]": Add "fresh", v
    Bad doc, "empty", ""
    Bad doc, "unclosed", "<broken>"
    Bad doc, "mismatch", "<a><b></a>"
    Bad doc, "text", "plain text"
    Bad doc, "twoRoots", "<a/><b/>"
    Bad doc, "quote", "<a x=y/>"
    Bad doc, "secondLine", "<root>" & vbCrLf & "  <child>" & vbCrLf & "</root>"
    Bad doc, "entity", "<a>&nope;</a>"
    Bad doc, "lt", "<a>1 < 2</a>"
    Set e2 = doc.parseError
    v = doc.loadXML("<ok/>"): Add "good", v
    v = e2.errorCode & ":[" & e2.reason & "]": Add "heldAfterGood", v
    v = doc.parseError.errorCode & ":[" & doc.parseError.reason & "]:[" & doc.parseError.url & "]": Add "afterGood", v
    v = doc.Load(Environ$("TEMP") & "\shm1-missing-file.xml"): Add "missingFile", v
    v = doc.parseError.errorCode & ":" & Hex$(doc.parseError.errorCode): Add "missingCode", v
    v = "[" & doc.parseError.reason & "]": Add "missingReason", v
    v = doc.parseError.Line & ":" & doc.parseError.linepos & ":" & doc.parseError.filepos: Add "missingPos", v
    v = "[" & doc.parseError.url & "]": Add "missingUrl", v
    v = (doc.documentElement Is Nothing): Add "missingRoot", v
    Run = out
End Function

Public Function Main() As String
    Main = Run("MSXML2.DOMDocument") & vbLf & Run("MSXML2.DOMDocument.6.0")
End Function
