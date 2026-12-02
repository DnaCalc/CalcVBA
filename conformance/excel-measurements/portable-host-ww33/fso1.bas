Option Explicit
Public Function Main() As String
    Dim fso As Object, out As String, d As String
    Set fso = CreateObject("Scripting.FileSystemObject")
    d = "C:\Work\DnaCalc\codex-runs\ww33\scratch\fso"
    out = "BP1=" & fso.BuildPath("C:\Data", "a.txt") & "|BP2=" & fso.BuildPath("C:\Data\", "a.txt")
    out = out & "|BP3=" & fso.BuildPath("", "a.txt") & "|BP4=" & fso.BuildPath("C:\Data", "") & "|BP5=" & fso.BuildPath("C:\Data\", "\a.txt") & "|BP6=" & fso.BuildPath("C:\Data", "\a.txt")
    out = out & "|GB1=" & fso.GetBaseName("C:\Data\Missing.tar.GZ") & "|GB2=" & fso.GetBaseName("C:\Data\") & "|GB3=" & fso.GetBaseName("C:\Data\NoExt") & "|GB4=" & fso.GetBaseName("C:\")
    out = out & "|GP1=" & fso.GetParentFolderName("C:\Data\Note.txt") & "|GP2=" & fso.GetParentFolderName("C:\Data\") & "|GP3=" & fso.GetParentFolderName("C:\Data") & "|GP4=" & fso.GetParentFolderName("C:\") & "|GP5=" & fso.GetParentFolderName("Note.txt")
    out = out & "|GD=" & fso.GetDriveName("c:\Data\Note.txt")
    On Error Resume Next
    Dim ts As Object
    Set ts = fso.CreateTextFile(d & "\Note.txt", True): ts.Write "hello": ts.Close
    fso.CopyFile d & "\Note.txt", d & "\Note.txt"
    out = out & "|CopySelf=" & Err.Number & ":" & Err.Description: Err.Clear
    fso.CreateFolder d & "\Sub"
    out = out & "|MkSub=" & Err.Number: Err.Clear
    fso.DeleteFile d & "\Sub"
    out = out & "|DelFileOnFolder=" & Err.Number & ":" & Err.Description: Err.Clear
    fso.DeleteFile d & "\Nope.txt"
    out = out & "|DelMissing=" & Err.Number & ":" & Err.Description: Err.Clear
    Dim f As Object
    Set f = fso.GetFile(LCase(d) & "\note.txt")
    out = out & "|FilePath=" & f.Path & "|FileName=" & f.Name & "|Size=" & f.Size
    Set f = Nothing
    Dim g As Object
    Set g = fso.GetFolder(UCase(d) & "\SUB")
    out = out & "|FolderPath=" & g.Path & "|FolderName=" & g.Name
    fso.CopyFile d & "\Note.txt", d & "\Note2.txt", False: fso.CopyFile d & "\Note.txt", d & "\Note2.txt", False
    out = out & "|CopyNoOverwrite=" & Err.Number & ":" & Err.Description: Err.Clear
    fso.CreateFolder d & "\Sub"
    out = out & "|MkSubTwice=" & Err.Number & ":" & Err.Description: Err.Clear
    fso.DeleteFolder d & "\Sub": fso.DeleteFile d & "\Note.txt": fso.DeleteFile d & "\Note2.txt"
    out = out & "|Cleanup=" & Err.Number: Err.Clear
    Main = out
End Function
