Option Explicit
' dc-bkkka (shm1): FileSystemObject argument names (late-bound named arguments, a third argument to
' MoveFile) and DeleteFolder/Folder.Delete of folders with the read-only attribute. Works in a
' scratch folder under %TEMP% and removes it.
Private fso As Object

Private Function Code() As String
    Code = "E" & Err.Number & "(" & Err.Description & ")"
    Err.Clear
End Function

Private Sub Touch(ByVal path As String)
    Dim n As Integer
    n = FreeFile
    Open path For Output As #n
    Print #n, "x"
    Close #n
End Sub

Public Function Main() As String
    Dim root As String, out As String
    Set fso = CreateObject("Scripting.FileSystemObject")
    root = Environ$("TEMP") & "\shm1fsoargs"
    If fso.FolderExists(root) Then fso.DeleteFolder root, True
    fso.CreateFolder root
    fso.CreateFolder root & "\Src"
    Touch root & "\a.txt"
    Touch root & "\Src\b.txt"
    On Error Resume Next

    fso.CopyFile source:=root & "\a.txt", destination:=root & "\c.txt", overwrite:=False: out = "copyNamed=" & Code() & ":" & fso.FileExists(root & "\c.txt")
    fso.CopyFile root & "\a.txt", root & "\c.txt", overwrite:=False: out = out & ",copyNamedNoOverwrite=" & Code()
    fso.CopyFile root & "\a.txt", root & "\c.txt", OverWriteFiles:=True: out = out & ",copyOverWriteFiles=" & Code()
    fso.CopyFile Source:=root & "\a.txt", Destination:=root & "\d.txt": out = out & ",copyCapitalised=" & Code() & ":" & fso.FileExists(root & "\d.txt")
    fso.CopyFolder destination:=root & "\Dst", source:=root & "\Src", overwrite:=True: out = out & ",copyFolderNamed=" & Code() & ":" & fso.FileExists(root & "\Dst\b.txt")
    fso.CopyFolder root & "\Src", root & "\Dst", OverWriteFiles:=True: out = out & ",copyFolderOverWriteFiles=" & Code()
    fso.MoveFile root & "\c.txt", root & "\e.txt", True: out = out & ",moveThreeArgs=" & Code() & ":" & fso.FileExists(root & "\e.txt")
    fso.MoveFile source:=root & "\c.txt", destination:=root & "\e.txt": out = out & ",moveNamed=" & Code() & ":" & fso.FileExists(root & "\e.txt")
    fso.MoveFolder source:=root & "\Dst", destination:=root & "\Dst2": out = out & ",moveFolderNamed=" & Code() & ":" & fso.FolderExists(root & "\Dst2")
    fso.DeleteFile filespec:=root & "\e.txt", force:=False: out = out & ",deleteFileNamed=" & Code() & ":" & fso.FileExists(root & "\e.txt")
    fso.DeleteFolder filespec:=root & "\Dst2": out = out & ",deleteFolderFilespec=" & Code() & ":" & fso.FolderExists(root & "\Dst2")
    fso.DeleteFolder folderspec:=root & "\Dst2", force:=False: out = out & ",deleteFolderFolderspec=" & Code() & ":" & fso.FolderExists(root & "\Dst2")
    fso.GetFile(root & "\a.txt").Copy destination:=root & "\f.txt", overwrite:=False: out = out & ",fileCopyNamed=" & Code() & ":" & fso.FileExists(root & "\f.txt")
    fso.GetFile(root & "\a.txt").Copy root & "\f.txt", OverWriteFiles:=True: out = out & ",fileCopyOverWriteFiles=" & Code()
    fso.GetFile(root & "\f.txt").Delete force:=False: out = out & ",fileDeleteNamed=" & Code() & ":" & fso.FileExists(root & "\f.txt")

    fso.CreateFolder root & "\Locked"
    SetAttr root & "\Locked", vbReadOnly: out = out & "|setAttr=" & Code() & ":" & GetAttr(root & "\Locked")
    fso.DeleteFolder root & "\Locked": out = out & ",deleteReadOnlyFolder=" & Code() & ":" & fso.FolderExists(root & "\Locked")
    fso.GetFolder(root & "\Locked").Delete: out = out & ",folderDeleteReadOnly=" & Code() & ":" & fso.FolderExists(root & "\Locked")
    fso.DeleteFolder root & "\Lock*": out = out & ",deleteReadOnlyWild=" & Code() & ":" & fso.FolderExists(root & "\Locked")
    fso.GetFolder(root & "\Locked").Delete True: out = out & ",folderDeleteReadOnlyForce=" & Code() & ":" & fso.FolderExists(root & "\Locked")
    fso.CreateFolder root & "\Outer"
    fso.CreateFolder root & "\Outer\Inner"
    Touch root & "\Outer\Inner\g.txt"
    SetAttr root & "\Outer\Inner", vbReadOnly
    fso.DeleteFolder root & "\Outer": out = out & ",deleteWithReadOnlySubfolder=" & Code() & ":" & fso.FolderExists(root & "\Outer") & ":" & fso.FolderExists(root & "\Outer\Inner") & ":" & fso.FileExists(root & "\Outer\Inner\g.txt")
    fso.DeleteFolder root & "\Outer", True: out = out & ",deleteWithReadOnlySubfolderForce=" & Code() & ":" & fso.FolderExists(root & "\Outer")

    On Error GoTo 0
    On Error Resume Next
    SetAttr root & "\Locked", vbNormal
    SetAttr root & "\Outer\Inner", vbNormal
    fso.DeleteFolder root, True
    Main = out
End Function
