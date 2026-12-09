Sub Main()
    Dim fso As Object
    Dim ts As Object
    Dim out As String
    Set fso = CreateObject("Scripting.FileSystemObject")
    Set ts = fso.CreateTextFile("C:\Data\Lines.txt", True)
    out = ts.Line & ":" & ts.Column
    ts.Write "abc"
    out = out & "|" & ts.Line & ":" & ts.Column
    ts.WriteLine "de"
    out = out & "|" & ts.Line & ":" & ts.Column
    ts.WriteBlankLines 2
    out = out & "|" & ts.Line & ":" & ts.Column
    ts.Write "xyz"
    ts.Close
    Set ts = fso.OpenTextFile("C:\Data\Lines.txt")
    out = out & "|" & ts.Read(2) & ":" & ts.Line & ":" & ts.Column
    ts.Skip 1
    out = out & "|" & ts.AtEndOfLine & ":" & ts.Read(2)
    ts.SkipLine
    out = out & "|" & ts.Line & ":" & ts.AtEndOfLine
    ts.SkipLine
    ts.SkipLine
    out = out & "|" & ts.Line & ":" & ts.ReadAll & ":" & ts.AtEndOfStream
    ts.Close
    Debug.Print out
End Sub
