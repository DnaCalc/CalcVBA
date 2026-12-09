Sub Main()
    Dim fso As Object
    Dim out As String
    Set fso = CreateObject("Scripting.FileSystemObject")
    fso.CopyFile "C:\Data\Note.txt", "C:\Data\Locked.txt"
    SetAttr "C:\Data\Locked.txt", vbReadOnly
    ' Force False (the default) leaves a read-only file; True deletes it.
    On Error Resume Next
    fso.DeleteFile "C:\Data\Locked.txt"
    out = (Err.Number <> 0) & ":" & fso.FileExists("C:\Data\Locked.txt")
    Err.Clear
    fso.GetFile("C:\Data\Locked.txt").Delete
    out = out & "|" & (Err.Number <> 0) & ":" & fso.FileExists("C:\Data\Locked.txt")
    Err.Clear
    On Error GoTo 0
    fso.DeleteFile "C:\Data\Locked.txt", True
    out = out & "|" & fso.FileExists("C:\Data\Locked.txt")
    fso.CopyFile "C:\Data\Note.txt", "C:\Data\Locked.txt"
    SetAttr "C:\Data\Locked.txt", vbReadOnly
    fso.GetFile("C:\Data\Locked.txt").Delete True
    out = out & "|" & fso.FileExists("C:\Data\Locked.txt")
    Debug.Print out
End Sub
