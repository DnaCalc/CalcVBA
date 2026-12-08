Option Explicit
' dc-8svfs.8 (shm1): Folder.Files and SubFolders. Works in a scratch folder under %TEMP% and
' removes it at the end.
Public Function Main() As String
    Dim fso As Object, root As String, folder As Object, e As Object, out As String, s As String
    Dim names, i As Long, n As Integer, d As String
    Set fso = CreateObject("Scripting.FileSystemObject")
    root = Environ$("TEMP") & "\shm1fso2"
    If fso.FolderExists(root) Then fso.DeleteFolder root, True
    fso.CreateFolder root
    names = Array("ab.txt", "a_b.txt", "B.txt", "a.txt", "_x.txt", "Zeta.txt", "a-b.txt", "a~b.txt", "ä.txt")
    For i = LBound(names) To UBound(names)
        n = FreeFile
        Open root & "\" & names(i) For Output As #n
        Print #n, "x"
        Close #n
    Next
    fso.CreateFolder root & "\beta"
    fso.CreateFolder root & "\Alpha"
    fso.CreateFolder root & "\_sub"
    n = FreeFile
    Open root & "\hidden.txt" For Output As #n
    Close #n
    SetAttr root & "\hidden.txt", vbHidden
    Set folder = fso.GetFolder(root)
    For Each e In folder.Files
        s = s & e.Name & ","
    Next
    out = "files=" & folder.Files.Count & ":" & s
    s = ""
    d = Dir$(root & "\*", vbNormal Or vbHidden)
    Do While Len(d) > 0
        s = s & d & ","
        d = Dir$()
    Loop
    out = out & "|dir=" & s
    s = ""
    For Each e In folder.SubFolders
        s = s & e.Name & ":" & TypeName(e) & ","
    Next
    out = out & "|subfolders=" & folder.SubFolders.Count & ":" & s & "|types=" & TypeName(folder.Files) & "," & TypeName(folder.SubFolders)
    Set e = fso.GetFile(root & "\ab.txt")
    out = out & "|attrs=" & e.Attributes & ":" & VarType(e.Attributes) & ":" & folder.Attributes & ":" & GetAttr(root & "\ab.txt")
    out = out & "|modified=" & (e.DateLastModified = FileDateTime(root & "\ab.txt")) & ":" & VarType(e.DateLastModified) & ":" & _
        Format$(e.DateLastModified - Int(e.DateLastModified), "0.000000000000")
    out = out & "|parent=" & e.ParentFolder.Path & ":" & TypeName(e.ParentFolder) & ":" & (fso.GetFolder("C:\").ParentFolder Is Nothing)
    On Error Resume Next
    out = out & "|item=" & folder.Files.Item("AB.TXT").Name & ":" & Err.Number
    Err.Clear
    out = out & "|itemMissing=" & folder.Files.Item("nope.txt").Name & ":" & Err.Number & ":" & Err.Description
    Err.Clear
    out = out & "|itemIndex=" & folder.Files.Item(1).Name & ":" & Err.Number
    Err.Clear
    out = out & "|default=" & folder.Files("ab.txt").Name & ":" & Err.Number
    Err.Clear
    On Error GoTo 0
    SetAttr root & "\hidden.txt", vbNormal
    fso.DeleteFolder root, True
    out = out & "|cleanup=" & fso.FolderExists(root)
    Main = out
End Function
