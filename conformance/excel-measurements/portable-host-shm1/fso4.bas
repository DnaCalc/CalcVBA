Option Explicit
' dc-8svfs.8 (shm1): CopyFolder/MoveFolder, wildcards, Force, GetAbsolutePathName, OpenAsTextStream
' and Folder.CreateTextFile at their edges. Works in a scratch folder under %TEMP% and removes it.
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
    Dim root As String, out As String, s As Variant, t As Object, keep As String
    Set fso = CreateObject("Scripting.FileSystemObject")
    root = Environ$("TEMP") & "\shm1fso4"
    If fso.FolderExists(root) Then fso.DeleteFolder root, True
    fso.CreateFolder root
    fso.CreateFolder root & "\Src"
    fso.CreateFolder root & "\Src\Inner"
    Touch root & "\Src\a.txt"
    Touch root & "\Src\Inner\b.txt"
    Touch root & "\file.txt"
    fso.CreateFolder root & "\Box"
    On Error Resume Next

    fso.CopyFile root & "\file.txt", root & "\Box": out = "copyFileOntoFolder=" & Code()
    fso.MoveFile root & "\file.txt", root & "\Box": out = out & ",moveFileOntoFolder=" & Code()
    fso.CopyFolder root & "\Src", root & "\file.txt": out = out & ",copyFolderOntoFile=" & Code()
    fso.CopyFolder root & "\Src", root & "\Src\Inner\Self": out = out & ",copyFolderIntoItself=" & Code() & ":" & fso.FolderExists(root & "\Src\Inner\Self")
    fso.CopyFolder root & "\Src", root & "\Src": out = out & ",copyFolderOntoItself=" & Code()
    fso.CopyFolder root & "\Missing", root & "\X": out = out & ",copyFolderMissing=" & Code()
    fso.CopyFolder root & "\Src", root & "\Copy": out = out & ",copyFolder=" & Code()
    fso.CopyFolder root & "\Src", root & "\Copy", False: out = out & ",copyFolderNoOverwrite=" & Code()
    fso.CopyFolder root & "\Src", root & "\Copy": out = out & ",copyFolderMerge=" & Code()
    fso.MoveFolder root & "\Copy", root & "\Box": out = out & ",moveFolderOntoFolder=" & Code() & ":" & fso.FolderExists(root & "\Box\Copy")
    fso.MoveFolder root & "\Copy", root & "\file.txt": out = out & ",moveFolderOntoFile=" & Code()
    fso.MoveFolder root & "\Missing", root & "\Y": out = out & ",moveFolderMissing=" & Code()
    fso.MoveFolder root & "\Copy", root & "\NoSuch\": out = out & ",moveFolderIntoMissing=" & Code()

    fso.CopyFile root & "\Src\*.none", root & "\Box": out = out & "|copyWildNone=" & Code()
    fso.CopyFolder root & "\Src\No*", root & "\Box": out = out & ",copyFolderWildNone=" & Code()
    fso.DeleteFile root & "\Src\*.none": out = out & ",deleteWildNone=" & Code()
    fso.DeleteFolder root & "\Src\No*": out = out & ",deleteFolderWildNone=" & Code()
    fso.CopyFile root & "\S*\a.txt", root & "\Box\": out = out & ",wildInParent=" & Code()
    fso.CopyFile root & "\Src\a.txt", root & "\Box\*.txt": out = out & ",wildInDestination=" & Code()
    Touch root & "\Src\h.txt"
    SetAttr root & "\Src\h.txt", vbHidden
    fso.CopyFile root & "\Src\*.txt", root & "\Box": out = out & ",copyWild=" & Code() & ":" & fso.FileExists(root & "\Box\a.txt") & ":" & fso.FileExists(root & "\Box\h.txt")
    fso.DeleteFile root & "\Box\*.*": out = out & ",deleteWildHidden=" & Code() & ":" & fso.FileExists(root & "\Box\h.txt")

    Touch root & "\ro.txt"
    SetAttr root & "\ro.txt", vbReadOnly
    fso.DeleteFile root & "\ro.txt": out = out & "|deleteReadOnly=" & Code() & ":" & fso.FileExists(root & "\ro.txt")
    fso.DeleteFile root & "\ro.txt", True: out = out & ",deleteReadOnlyForce=" & Code() & ":" & fso.FileExists(root & "\ro.txt")
    Touch root & "\Src\Inner\ro.txt"
    SetAttr root & "\Src\Inner\ro.txt", vbReadOnly
    fso.CopyFolder root & "\Src", root & "\Copy2": out = out & ",copyReadOnlyContent=" & Code()
    fso.DeleteFolder root & "\Copy2": out = out & ",deleteFolderWithReadOnly=" & Code() & ":" & fso.FolderExists(root & "\Copy2")
    fso.DeleteFolder root & "\Copy2", True: out = out & ",deleteFolderWithReadOnlyForce=" & Code() & ":" & fso.FolderExists(root & "\Copy2")
    SetAttr root & "\Src\Inner\ro.txt", vbNormal

    keep = CurDir$
    ChDir root & "\Src"
    out = out & "|abs:" & fso.GetAbsolutePathName("") & "," & fso.GetAbsolutePathName(".") & "," & fso.GetAbsolutePathName("x. ") & "," & fso.GetAbsolutePathName("x\y\..\..\..") & "," & fso.GetAbsolutePathName("\\server\share\a\..\b") & "," & fso.GetAbsolutePathName("\\server\share") & "," & fso.GetAbsolutePathName("a/b") & "," & fso.GetAbsolutePathName(LCase$(Left$(root, 2)))
    out = out & "," & Code()
    ChDir keep

    Set t = fso.GetFile(root & "\Src\a.txt").OpenAsTextStream(2): t.Write "w": t.Close
    s = fso.GetFile(root & "\Src\a.txt").Size: out = out & "|openWrite=" & s & ":" & Code()
    fso.CopyFile root & "\Src\a.txt", root & "\gone.txt"
    Set t = fso.GetFile(root & "\gone.txt"): fso.DeleteFile root & "\gone.txt"
    Set s = t.OpenAsTextStream(1): out = out & ",openMissing=" & Code()
    Set t = Nothing
    Set t = fso.GetFolder(root & "\Box").CreateTextFile("made.txt"): out = out & ",folderCreateTextFile=" & Code() & ":" & fso.FileExists(root & "\Box\made.txt") & ":" & fso.FileExists(CurDir$ & "\made.txt")
    If Not t Is Nothing Then t.Close
    s = fso.GetFile(root & "\Src\a.txt").DateCreated: out = out & ",dateCreated=" & TypeName(s) & ":" & (s = Int(s * 86400#) / 86400#) & ":" & Code()
    s = fso.GetSpecialFolder(2).Path: out = out & "|temp=" & (s = Environ$("TMP")) & ":" & (s = Environ$("TEMP")) & ":" & Code()

    On Error GoTo 0
    On Error Resume Next
    fso.DeleteFolder root, True
    Main = out
End Function
