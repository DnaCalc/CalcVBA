Option Explicit
' dc-8svfs.8 (shm1): TextStream Read, Skip, SkipLine, WriteBlankLines, AtEndOfLine, Line and
' Column at their edges. Works in a scratch folder under %TEMP% and removes it at the end.
Private fso As Object

Private Function Try(ByVal ts As Object, ByVal member As String, Optional ByVal arg As Variant) As String
    On Error Resume Next
    Dim v As Variant, kind As VbCallType
    kind = VbMethod
    Select Case member
        Case "Line", "Column", "AtEndOfLine", "AtEndOfStream": kind = VbGet
    End Select
    If IsMissing(arg) Then
        v = CallByName(ts, member, kind)
    Else
        v = CallByName(ts, member, kind, arg)
    End If
    If Err.Number <> 0 Then
        Try = "E" & Err.Number & "(" & Err.Description & ")"
    Else
        Try = Replace(Replace(CStr(v), vbCr, "<CR>"), vbLf, "<LF>")
    End If
End Function

Private Function Pos(ByVal ts As Object) As String
    Pos = Try(ts, "Line") & ":" & Try(ts, "Column")
End Function

Private Function Opened(ByVal path As String, ByVal text As String) As Object
    Dim n As Integer
    If fso.FileExists(path) Then fso.DeleteFile path
    n = FreeFile
    Open path For Binary Access Write As #n
    Put #n, , text
    Close #n
    Set Opened = fso.OpenTextFile(path)
End Function

Public Function Main() As String
    Dim root As String, path As String, ts As Object, out As String
    Set fso = CreateObject("Scripting.FileSystemObject")
    root = Environ$("TEMP") & "\shm1ts"
    If fso.FolderExists(root) Then fso.DeleteFolder root, True
    fso.CreateFolder root
    path = root & "\t.txt"
    If fso.FileExists(path) Then fso.DeleteFile path

    ' Line ends: CR alone, LF alone, CR LF; position after each.
    Set ts = Opened(path, "a" & vbCr & "b" & vbLf & "c" & vbCrLf & "d")
    out = "start=" & Pos(ts) & ",eol=" & Try(ts, "AtEndOfLine")
    out = out & ",r1=" & Try(ts, "Read", 1) & "@" & Pos(ts) & ",eolCR=" & Try(ts, "AtEndOfLine")
    out = out & ",r2=" & Try(ts, "Read", 2) & "@" & Pos(ts) & ",eolLF=" & Try(ts, "AtEndOfLine")
    out = out & ",r3=" & Try(ts, "Read", 1) & "@" & Pos(ts)
    out = out & ",line=" & Try(ts, "ReadLine") & "@" & Pos(ts)
    out = out & ",r4=" & Try(ts, "Read", 1) & "@" & Pos(ts) & ",eolEnd=" & Try(ts, "AtEndOfLine") & ",eos=" & Try(ts, "AtEndOfStream")
    out = out & ",readEnd=" & Try(ts, "Read", 1) & ",skipEnd=" & Try(ts, "Skip", 1) & ",skipLineEnd=" & Try(ts, "SkipLine") & ",readLineEnd=" & Try(ts, "ReadLine")
    ts.Close

    ' Counts: zero, negative, more than is left; Skip within a CR LF.
    Set ts = Opened(path, "xy" & vbCrLf & "z")
    out = out & "|r0=" & Try(ts, "Read", 0) & ",rNeg=" & Try(ts, "Read", -1) & ",sNeg=" & Try(ts, "Skip", -1)
    out = out & ",s3=" & Try(ts, "Skip", 3) & "@" & Pos(ts) & ",after=" & Try(ts, "Read", 1) & "@" & Pos(ts)
    out = out & ",rMany=" & Try(ts, "Read", 100) & "@" & Pos(ts)
    ts.Close

    ' Output stream: Line and Column, writes with CR or LF alone, tabs, blank lines.
    Set ts = fso.CreateTextFile(path, True)
    out = out & "|w0=" & Pos(ts)
    ts.Write "a" & vbTab & "b"
    out = out & ",tab=" & Pos(ts)
    ts.Write "c" & vbCr
    out = out & ",cr=" & Pos(ts)
    ts.Write vbLf & "d"
    out = out & ",lf=" & Pos(ts)
    out = out & ",bl0=" & Try(ts, "WriteBlankLines", 0) & "@" & Pos(ts)
    out = out & ",bl2=" & Try(ts, "WriteBlankLines", 2) & "@" & Pos(ts)
    out = out & ",blNeg=" & Try(ts, "WriteBlankLines", -1) & "@" & Pos(ts)
    ' Reading members on a stream open for writing.
    out = out & ",wRead=" & Try(ts, "Read", 1) & ",wEol=" & Try(ts, "AtEndOfLine") & ",wEos=" & Try(ts, "AtEndOfStream") & ",wSkipLine=" & Try(ts, "SkipLine")
    ts.Close
    ' Writing members on a stream open for reading.
    Set ts = fso.OpenTextFile(path)
    out = out & ",rWrite=" & Try(ts, "Write", "x") & ",rBlank=" & Try(ts, "WriteBlankLines", 1)
    out = out & ",content=" & Try(ts, "ReadAll")
    ts.Close
    ' After Close.
    out = out & ",closedLine=" & Try(ts, "Line") & ",closedRead=" & Try(ts, "Read", 1)

    fso.DeleteFolder root, True
    Main = out
End Function
