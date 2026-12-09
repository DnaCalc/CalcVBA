Option Explicit
' dc-8svfs.8 (shm1): File and Folder object methods at their edges, GetSpecialFolder's shape and
' Size's type. Works in a scratch folder under %TEMP% and removes it at the end.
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
    Dim root As String, out As String, f As Object, d As Object, s As Variant
    Set fso = CreateObject("Scripting.FileSystemObject")
    root = Environ$("TEMP") & "\shm1fso3"
    If fso.FolderExists(root) Then fso.DeleteFolder root, True
    fso.CreateFolder root
    Touch root & "\a.txt"
    Touch root & "\b.txt"
    fso.CreateFolder root & "\Sub"
    On Error Resume Next

    Set f = fso.GetFile(root & "\a.txt")
    f.Name = "b.txt": out = "renameOnto=" & Code() & ":" & f.Name
    f.Name = "A.TXT": out = out & ",renameCase=" & Code() & ":" & f.Name & ":" & Dir$(root & "\a.txt")
    f.Name = "x\y.txt": out = out & ",renameSep=" & Code()
    f.Move root & "\b.txt": out = out & ",moveOnto=" & Code() & ":" & f.Path
    f.Copy root & "\A.TXT": out = out & ",copySelf=" & Code()
    f.Copy root & "\b.txt", False: out = out & ",copyNoOverwrite=" & Code()
    Set d = fso.GetFolder(root & "\Sub")
    d.Move root & "\Sub2": out = out & ",folderMove=" & Code() & ":" & d.Path
    fso.CreateFolder root & "\Sub3"
    d.Move root & "\Sub3": out = out & ",folderMoveOnto=" & Code() & ":" & d.Path & ":" & fso.FolderExists(root & "\Sub3\Sub2")
    fso.GetFolder(root).SubFolders.Add "Sub3": out = out & ",addExisting=" & Code()
    Set d = fso.GetFolder(root).SubFolders.Add("New"): out = out & ",add=" & Code() & ":" & TypeName(d) & ":" & d.Path
    SetAttr root & "\b.txt", vbReadOnly
    fso.GetFile(root & "\b.txt").Delete: out = out & ",deleteReadOnly=" & Code()
    fso.GetFile(root & "\b.txt").Delete True: out = out & ",deleteForce=" & Code() & ":" & fso.FileExists(root & "\b.txt")

    s = fso.GetFile(root & "\A.TXT").Size: out = out & "|fileSize=" & TypeName(s) & ":" & s & ":" & Code()
    s = fso.GetFolder(root).Size: out = out & ",folderSize=" & TypeName(s) & ":" & s & ":" & Code()

    Set d = fso.GetSpecialFolder(2): out = out & "|special2=" & TypeName(d) & ":" & (d.Path = Environ$("TEMP")) & ":" & Code()
    s = fso.GetSpecialFolder(2) & "": out = out & ",special2Text=" & (s = Environ$("TEMP")) & ":" & Code()
    s = fso.GetSpecialFolder(0).Path: out = out & ",special0=" & s & ":" & Code()
    s = fso.GetSpecialFolder(1).Path: out = out & ",special1=" & s & ":" & Code()
    s = fso.GetSpecialFolder(3): out = out & ",special3=" & Code()
    s = fso.GetFolder(root) & "": out = out & ",folderText=" & (s = root) & ":" & Code()
    s = fso.GetFile(root & "\A.TXT") & "": out = out & ",fileText=" & (s = root & "\A.TXT") & ":" & Code()

    On Error GoTo 0
    fso.DeleteFolder root, True
    Main = out
End Function
