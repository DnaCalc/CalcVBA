Option Explicit
' bd-vms39 (shm1): Open with an Access clause and files with the read-only attribute, where the
' VBA reference leaves the answer open. Works in a scratch folder under %TEMP% and removes it.
Private root As String

Private Function Code() As String
    Code = "E" & Err.Number
    Err.Clear
End Function

Private Sub Make(ByVal name As String, ByVal readOnly As Boolean)
    Dim f As Integer
    f = FreeFile
    Open root & "\" & name For Output As #f
    Print #f, "abc"
    Close #f
    If readOnly Then SetAttr root & "\" & name, vbReadOnly
End Sub

Private Function Text(ByVal name As String) As String
    Dim f As Integer, s As String
    If Dir$(root & "\" & name) = "" Then Text = "missing": Exit Function
    f = FreeFile
    Open root & "\" & name For Binary Access Read As #f
    s = Space$(LOF(f))
    Get #f, , s
    Close #f
    Text = Replace(Replace(s, vbCr, "\r"), vbLf, "\n")
End Function

Public Function Main() As String
    Dim out As String, f As Integer, s As String, b As Byte
    root = Environ$("TEMP") & "\shm1open1"
    On Error Resume Next
    SetAttr root & "\ro.txt", vbNormal
    SetAttr root & "\ro2.txt", vbNormal
    Kill root & "\*.*"
    RmDir root
    MkDir root
    Make "ro.txt", True
    Make "ro2.txt", True
    Make "rw.txt", False
    Err.Clear

    f = FreeFile
    Open root & "\ro.txt" For Binary Access Read As #f: out = "open1,binaryRead=" & Code() & ":" & FileAttr(f, 1)
    s = Space$(3): Get #f, , s: out = out & ":" & s & ":" & Code()
    Put #f, 1, "x": out = out & ",putOnRead=" & Code()
    Close #f: out = out & ",closeAfterPut=" & Code() & ":" & Text("ro.txt")
    Open root & "\ro.txt" For Binary As #f: out = out & ",binaryPlain=" & Code()
    s = Space$(3): Get #f, , s: out = out & ":" & s & ":" & Code()
    Put #f, 1, "y": out = out & ",putOnPlain=" & Code()
    Close #f: out = out & ":" & Code() & ":" & Text("ro.txt")
    Open root & "\ro.txt" For Random As #f Len = 1: out = out & ",randomPlain=" & Code()
    Close #f
    Open root & "\ro.txt" For Random Access Read As #f Len = 1: out = out & ",randomRead=" & Code()
    Get #f, 2, b: out = out & ":" & b & ":" & Code()
    Close #f
    Open root & "\ro.txt" For Binary Access Write As #f: out = out & ",binaryWriteRO=" & Code()
    Close #f
    Open root & "\ro.txt" For Binary Access Read Write As #f: out = out & ",binaryReadWriteRO=" & Code()
    Close #f
    Open root & "\ro.txt" For Append As #f: out = out & ",appendRO=" & Code()
    Close #f
    Open root & "\ro.txt" For Input Access Read As #f: out = out & ",inputReadRO=" & Code()
    Close #f
    Open root & "\none.bin" For Binary Access Read As #f: out = out & ",readMissing=" & Code() & ":" & (Dir$(root & "\none.bin") <> "")
    out = out & ":" & LOF(f) & ":" & Code()
    Close #f
    Open root & "\none.rnd" For Random Access Read As #f Len = 4: out = out & ",randomReadMissing=" & Code() & ":" & (Dir$(root & "\none.rnd") <> "")
    Close #f

    Open root & "\rw.txt" For Binary Access Write As #f: out = out & ",binaryWrite=" & Code() & ":" & LOF(f) & ":" & FileAttr(f, 1)
    s = Space$(3): Get #f, , s: out = out & ",getOnWrite=" & Code() & ":[" & s & "]"
    Put #f, 1, "Z": out = out & ",putOnWrite=" & Code()
    Close #f: out = out & ":" & Text("rw.txt")
    Open root & "\rw.txt" For Output Access Read As #f: out = out & ",outputRead=" & Code()
    Close #f
    Open root & "\rw.txt" For Append Access Read As #f: out = out & ",appendRead=" & Code()
    Close #f
    Open root & "\rw.txt" For Input Access Write As #f: out = out & ",inputWrite=" & Code()
    Close #f
    out = out & ",after=" & Text("rw.txt")

    Open root & "\ro2.txt" For Binary Access Read Shared As #f: out = out & ",readShared=" & Code()
    Open root & "\ro2.txt" For Binary Access Read As #(f + 1): out = out & ",secondRead=" & Code()
    Close #f + 1
    Close #f

    SetAttr root & "\ro.txt", vbNormal
    SetAttr root & "\ro2.txt", vbNormal
    Kill root & "\*.*"
    RmDir root
    Main = out
End Function
