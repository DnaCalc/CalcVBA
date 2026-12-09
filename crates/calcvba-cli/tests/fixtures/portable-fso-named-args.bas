Attribute VB_Name = "Probe"
Option Explicit

Public Sub Main()
    Dim fso As Object, f As Object, out As String
    Set fso = CreateObject("Scripting.FileSystemObject")
    fso.CopyFile source:="C:\Data\Note.txt", destination:="C:\Data\Copy.txt", overwrite:=False
    fso.CopyFolder destination:="C:\Data2", source:="C:\Data", overwrite:=True
    fso.CopyFile "C:\Data\Note.txt", "C:\Data\Copy.txt", True
    Debug.Print fso.FileExists("C:\Data\Copy.txt") & "|" & fso.FileExists("C:\Data2\Note.txt")
    On Error Resume Next
    fso.CopyFile "C:\Data\Note.txt", "C:\Data\Copy.txt", overwrite:=False
    out = (Err.Number <> 0) & "|"
    Err.Clear
    fso.MoveFile "C:\Data\Copy.txt", "C:\Data\Moved.txt", True
    out = out & Err.Number & "|" & fso.FileExists("C:\Data\Copy.txt") & "|"
    Err.Clear
    fso.MoveFile source:="C:\Data\Copy.txt", destination:="C:\Data\Moved.txt"
    Debug.Print out & Err.Number & "|" & fso.FileExists("C:\Data\Moved.txt")
    Err.Clear
    fso.DeleteFolder filespec:="C:\Data2"
    out = Err.Number & "|" & fso.FolderExists("C:\Data2") & "|"
    Err.Clear
    fso.DeleteFolder folderspec:="C:\Data2", force:=False
    out = out & Err.Number & "|" & fso.FolderExists("C:\Data2") & "|"
    Err.Clear
    fso.DeleteFile filespec:="C:\Data\Moved.txt", force:=True
    Debug.Print out & Err.Number & "|" & fso.FileExists("C:\Data\Moved.txt")
    Err.Clear
    Set f = fso.GetFile("C:\Data\Note.txt")
    f.Copy destination:="C:\Data\Again.txt", overwrite:=False
    Debug.Print Err.Number & "|" & fso.FileExists("C:\Data\Again.txt")
    fso.DeleteFile "C:\Data\Again.txt"
End Sub
