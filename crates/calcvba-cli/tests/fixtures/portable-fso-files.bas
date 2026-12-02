Option Explicit

Public Sub Main()
    Dim fso As Object
    Dim out As String
    Set fso = CreateObject("Scripting.FileSystemObject")
    out = fso.BuildPath("C:\Data", "a.txt") & "|" & fso.BuildPath("C:\Data\", "a.txt")
    out = out & "|" & fso.GetBaseName("C:\Data\Missing.tar.GZ") & "|" & fso.GetBaseName("C:\Data\NoExt")
    out = out & "|" & fso.GetParentFolderName("C:\Data\Note.txt") & "|" & fso.GetParentFolderName("C:\Data") & "|" & fso.GetParentFolderName("C:\")
    out = out & "|" & fso.GetDriveName("c:\Data\Note.txt")
    Debug.Print out
    fso.CopyFile "C:\Data\Note.txt", "C:\Data\Copy.txt"
    out = CStr(fso.FileExists("C:\Data\Copy.txt"))
    fso.MoveFile "C:\Data\Copy.txt", "C:\Data\Moved.txt"
    out = out & "|" & CStr(fso.FileExists("C:\Data\Copy.txt")) & "|" & CStr(fso.FileExists("C:\Data\Moved.txt"))
    fso.DeleteFile "C:\Data\Moved.txt"
    out = out & "|" & CStr(fso.FileExists("C:\Data\Moved.txt"))
    On Error Resume Next
    fso.DeleteFile "C:\Data\Moved.txt"
    out = out & "|" & CStr(Err.Number)
    Err.Clear
    fso.CopyFile "C:\Data\Note.txt", "C:\Data\Note2.txt", False
    fso.CopyFile "C:\Data\Note.txt", "C:\Data\Note2.txt", False
    out = out & "|" & CStr(Err.Number)
    Debug.Print out
End Sub
