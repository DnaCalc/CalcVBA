Sub Main()
    Dim fso As Object
    Dim out As String
    Set fso = CreateObject("Scripting.FileSystemObject")
    fso.CreateFolder "C:\Data\In"
    fso.CreateFolder "C:\Data\Out"
    fso.CopyFile "C:\Data\Note.txt", "C:\Data\In\a.txt"
    fso.CopyFile "C:\Data\Note.txt", "C:\Data\In\b.txt"
    fso.CopyFile "C:\Data\Note.txt", "C:\Data\In\c.log"
    fso.CreateFolder "C:\Data\In\Sub1"
    fso.CreateFolder "C:\Data\In\Sub2"
    ' A wildcard source copies or moves each match into the destination folder.
    fso.CopyFile "C:\Data\In\*.txt", "C:\Data\Out"
    out = fso.GetFolder("C:\Data\Out").Files.Count & ":" & fso.FileExists("C:\Data\Out\a.txt") & ":" & fso.FileExists("C:\Data\Out\c.log")
    fso.CopyFolder "C:\Data\In\Sub*", "C:\Data\Out"
    out = out & "|" & fso.GetFolder("C:\Data\Out").SubFolders.Count
    fso.MoveFile "C:\Data\Out\?.txt", "C:\Data\In\Sub1\"
    out = out & "|" & fso.GetFolder("C:\Data\Out").Files.Count & ":" & fso.GetFolder("C:\Data\In\Sub1").Files.Count
    fso.MoveFolder "C:\Data\Out\Sub*", "C:\Data\In\Sub2\"
    out = out & "|" & fso.GetFolder("C:\Data\In\Sub2").SubFolders.Count
    ' Deletes take every match.
    fso.DeleteFile "C:\Data\In\*.TXT"
    out = out & "|" & fso.GetFolder("C:\Data\In").Files.Count
    fso.DeleteFolder "C:\Data\In\Sub*"
    out = out & "|" & fso.GetFolder("C:\Data\In").SubFolders.Count
    ' A wildcard that matches nothing is an error.
    On Error Resume Next
    fso.DeleteFile "C:\Data\In\*.txt"
    out = out & "|" & Err.Number
    Err.Clear
    fso.DeleteFolder "C:\Data\In\Sub*"
    out = out & "|" & Err.Number
    Err.Clear
    fso.CopyFile "C:\Data\In\*.none", "C:\Data\Out"
    out = out & "|" & Err.Number
    Err.Clear
    On Error GoTo 0
    fso.DeleteFolder "C:\Data\In"
    fso.DeleteFolder "C:\Data\Out"
    Debug.Print out
End Sub
