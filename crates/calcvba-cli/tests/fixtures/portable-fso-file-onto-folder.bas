Sub Main()
    Dim fso As Object
    Dim out As String
    Set fso = CreateObject("Scripting.FileSystemObject")
    fso.CreateFolder "C:\Data\Box"
    ' A destination without a trailing separator names the file to create: an existing folder
    ' of that name is an error for CopyFile, MoveFile and File.Move.
    On Error Resume Next
    fso.CopyFile "C:\Data\Note.txt", "C:\Data\Box"
    out = (Err.Number <> 0) & ":" & fso.FileExists("C:\Data\Box\Note.txt")
    Err.Clear
    fso.MoveFile "C:\Data\Note.txt", "C:\Data\Box"
    out = out & "|" & (Err.Number <> 0) & ":" & fso.FileExists("C:\Data\Note.txt")
    Err.Clear
    fso.GetFile("C:\Data\Note.txt").Move "C:\Data\Box"
    out = out & "|" & (Err.Number <> 0) & ":" & fso.FileExists("C:\Data\Note.txt")
    Err.Clear
    fso.GetFile("C:\Data\Note.txt").Copy "C:\Data\Box"
    out = out & "|" & (Err.Number <> 0) & ":" & fso.FileExists("C:\Data\Box\Note.txt")
    On Error GoTo 0
    ' With a trailing separator the folder receives the file.
    fso.CopyFile "C:\Data\Note.txt", "C:\Data\Box\"
    out = out & "|" & fso.FileExists("C:\Data\Box\Note.txt")
    fso.DeleteFolder "C:\Data\Box"
    Debug.Print out
End Sub
