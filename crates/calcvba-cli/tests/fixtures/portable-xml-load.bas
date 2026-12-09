Sub Main()
    Dim doc As Object
    Dim n As Integer
    Dim out As String
    Dim bytes As String
    ' UTF-8 with a byte order mark: <cfg><name>Caf&#233;</name></cfg> as UTF-8 bytes, written as
    ' a String whose ANSI (1252) bytes are those bytes.
    bytes = Chr(&HEF) & Chr(&HBB) & Chr(&HBF) & "<?xml version=""1.0"" encoding=""UTF-8""?><cfg><name>Caf" & Chr(&HC3) & Chr(&HA9) & "</name></cfg>"
    n = FreeFile
    Open "C:\Data\cfg.xml" For Binary As #n
    Put #n, , bytes
    Close #n
    Set doc = CreateObject("MSXML2.DOMDocument.6.0")
    doc.async = False
    ' load reads a file and answers True; a missing file answers False and leaves no document.
    out = doc.Load("C:\Data\cfg.xml") & ":" & doc.documentElement.nodeName & ":" & (doc.selectSingleNode("/cfg/name").Text = "Caf" & ChrW(233))
    out = out & "|" & doc.Load("C:\Data\missing.xml") & ":" & (doc.documentElement Is Nothing)
    Kill "C:\Data\cfg.xml"
    Debug.Print out
End Sub
