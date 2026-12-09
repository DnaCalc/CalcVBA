Sub Main()
    Const ForReading = 1, ForWriting = 2, ForAppending = 8
    Const TristateUseDefault = -2
    Dim fso As Object
    Dim f As Object
    Dim ts As Object
    Dim out As String
    Set fso = CreateObject("Scripting.FileSystemObject")
    Set ts = fso.CreateTextFile("C:\Data\test1.txt")
    ts.Close
    ' The VBA reference's OpenAsTextStream example, then appending and the defaults.
    Set f = fso.GetFile("C:\Data\test1.txt")
    Set ts = f.OpenAsTextStream(ForWriting, TristateUseDefault)
    ts.Write "Hello World"
    ts.Close
    Set ts = f.OpenAsTextStream(ForReading, TristateUseDefault)
    out = ts.ReadLine
    ts.Close
    Set ts = f.OpenAsTextStream(ForAppending)
    ts.Write "!"
    ts.Close
    Set ts = f.OpenAsTextStream()
    out = out & "|" & ts.ReadAll & "|" & TypeName(ts)
    ts.Close
    f.Delete
    Debug.Print out
End Sub
