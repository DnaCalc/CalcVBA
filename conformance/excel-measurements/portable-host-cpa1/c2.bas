Option Explicit
Private s As String
Private zz As Variant
Private Const D As String = "C:\Scratch\"
Private Function Esc(ByVal t As String) As String
    Dim i As Long, c As Long, r As String
    For i = 1 To Len(t)
        c = AscW(Mid$(t, i, 1)) And &HFFFF&
        If c < 32 Or c > 126 Then r = r & "{" & c & "}" Else r = r & Mid$(t, i, 1)
    Next
    Esc = r
End Function
Private Function Sh(ByVal v As Variant) As String
    Dim i As Long, r As String
    If IsObject(v) Then
        Sh = "object " & TypeName(v)
    ElseIf IsNull(v) Then
        Sh = "Null"
    ElseIf IsEmpty(v) Then
        Sh = "Empty"
    ElseIf IsArray(v) Then
        r = TypeName(v) & "(" & LBound(v) & " To " & UBound(v) & ")"
        For i = LBound(v) To UBound(v)
            If i - LBound(v) < 40 Then r = r & " " & CStr(v(i))
        Next
        Sh = r
    Else
        Sh = TypeName(v) & ":" & Esc(CStr(v))
    End If
End Function
Private Sub L(ByVal label As String, Optional ByVal v As Variant)
    Dim n As Long, src As String, t As String
    n = Err.Number: src = Err.Source: t = Err.Description
    If n <> 0 Then
        s = s & label & " -> E" & n & ":" & src & ":" & Esc(t) & vbLf
    ElseIf IsMissing(v) Then
        s = s & label & " -> ok" & vbLf
    Else
        s = s & label & " -> " & Sh(v) & vbLf
    End If
    Err.Clear
End Sub
Public Function Run() As String
    Dim fso As Object, f As Object, g As Object, ts As Object, b As String, i As Variant, c As Range
    On Error Resume Next
    Set fso = CreateObject("Scripting.FileSystemObject")
    b = D & "fso"
    fso.DeleteFolder b, True: Err.Clear
    fso.CreateFolder b: fso.CreateFolder b & "\sub": L "set up"
    Set ts = fso.CreateTextFile(b & "\a.txt", True): ts.Write "hello": ts.Close
    Set g = fso.GetFolder(b)
    zz = Empty: zz = g.Files.Item("missing").Name: L "Folder.Files.Item(missing)", zz
    zz = Empty: zz = g.SubFolders.Item("missing").Name: L "SubFolders.Item(missing)", zz
    zz = Empty: zz = g.Files.Item(1).Name: L "Files.Item(1)", zz
    zz = Empty: zz = g.Files.Item("a.txt").Name: L "Files.Item(a.txt)", zz
    zz = Empty: zz = g.Files.Item("A.TXT").Name: L "Files.Item(A.TXT)", zz
    zz = Empty: zz = g.Files.Item(b & "\a.txt").Name: L "Files.Item(full path)", zz
    zz = Empty: zz = g.Files.Item("").Name: L "Files.Item(empty)", zz
    zz = Empty: zz = g.SubFolders.Item("sub").Name: L "SubFolders.Item(sub)", zz
    zz = Empty: zz = g.SubFolders.Item(1).Name: L "SubFolders.Item(1)", zz
    zz = Empty: zz = fso.DriveExists("Q"): L "DriveExists(Q)", zz
    zz = Empty: zz = fso.Drives.Item("Q").DriveLetter: L "Drives.Item(Q)", zz
    zz = Empty: zz = fso.Drives.Item(1).DriveLetter: L "Drives.Item(1)", zz
    zz = Empty: zz = fso.Drives.Item("C").DriveLetter: L "Drives.Item(C)", zz
    zz = Empty: zz = fso.Drives.Item("c:").DriveLetter: L "Drives.Item(c:)", zz
    zz = Empty: zz = fso.Drives.Item("C:\").DriveLetter: L "Drives.Item(C:\)", zz
    zz = Empty: zz = fso.Drives.Item("CC").DriveLetter: L "Drives.Item(CC)", zz
    zz = Empty: zz = fso.GetDrive("Q").DriveLetter: L "GetDrive(Q)", zz
    fso.CopyFolder b, b, False: L "CopyFolder d, d, False"
    fso.CopyFolder b, b, True: L "CopyFolder d, d, True"
    fso.CopyFile b & "\a.txt", b & "\a.txt", False: L "CopyFile f, f, False"
    fso.CopyFile b & "\a.txt", b & "\a.txt", True: L "CopyFile f, f, True"
    ' A read-only folder that holds a file, Force False.
    fso.CreateFolder b & "\ro"
    Set ts = fso.CreateTextFile(b & "\ro\f.txt", True): ts.Write "x": ts.Close
    fso.GetFolder(b & "\ro").Attributes = 1: L "GetFolder(ro).Attributes = 1"
    zz = Empty: zz = fso.GetFolder(b & "\ro").Attributes: L "  Attributes", zz
    fso.DeleteFolder b & "\ro", False: L "DeleteFolder of a read-only folder with a file, Force False"
    zz = Empty: zz = fso.FolderExists(b & "\ro") & "," & fso.FileExists(b & "\ro\f.txt"): L "  folder, file still there", zz
    fso.DeleteFolder b & "\ro", True: L "DeleteFolder Force True"
    zz = Empty: zz = fso.FolderExists(b & "\ro"): L "  folder still there", zz
    fso.CreateFolder b & "\ro2"
    Set ts = fso.CreateTextFile(b & "\ro2\f.txt", True): ts.Close
    Set ts = fso.CreateTextFile(b & "\ro2\g.txt", True): ts.Close
    fso.GetFile(b & "\ro2\g.txt").Attributes = 1
    fso.DeleteFolder b & "\ro2", False: L "DeleteFolder of a folder with a read-only file, Force False"
    zz = Empty: zz = fso.FolderExists(b & "\ro2") & "," & fso.FileExists(b & "\ro2\f.txt") & "," & fso.FileExists(b & "\ro2\g.txt"): L "  folder, plain file, read-only file still there", zz
    fso.DeleteFolder b & "\ro2", True: L "DeleteFolder Force True"
    ' An absolute name given to Folder.CreateTextFile.
    Set ts = Nothing
    Set ts = fso.GetFolder(b & "\sub").CreateTextFile(b & "\abs.txt", True): L "Folder(sub).CreateTextFile(absolute name)"
    ts.Close: Err.Clear
    zz = Empty: zz = fso.FileExists(b & "\abs.txt") & "," & fso.GetFolder(b & "\sub").Files.Count: L "  at the absolute place, files in sub", zz
    Set ts = Nothing
    Set ts = fso.GetFolder(b & "\sub").CreateTextFile("..\rel.txt", True): L "Folder(sub).CreateTextFile(..\rel.txt)"
    ts.Close: Err.Clear
    zz = Empty: zz = fso.FileExists(b & "\rel.txt"): L "  in the parent", zz
    ' File.Attributes.
    Set f = fso.GetFile(b & "\a.txt")
    zz = Empty: zz = f.Attributes: L "File.Attributes at first", zz
    For Each i In Array(16, 64, 128, 2048, 4096, 8, 1, 2, 4, 32, 33, 17, 0, 256, 512, 1024, -1)
        f.Attributes = 0: Err.Clear
        f.Attributes = i: L "File.Attributes = " & i
        zz = Empty: zz = f.Attributes: L "  reads back", zz
    Next
    f.Attributes = 0
    Set g = fso.GetFolder(b & "\sub")
    For Each i In Array(0, 1, 2, 16, 17, 32, 64)
        g.Attributes = i: L "Folder.Attributes = " & i
        zz = Empty: zz = g.Attributes: L "  reads back", zz
    Next
    g.Attributes = 16: Err.Clear
    ' Objects where a path is wanted.
    fso.CopyFile f, b & "\copy.txt": L "fso.CopyFile f, dest"
    zz = Empty: zz = fso.FileExists(b & "\copy.txt"): L "  copied", zz
    zz = Empty: zz = fso.FileExists(f): L "fso.FileExists(f)", zz
    zz = Empty: zz = fso.GetFileName(g): L "fso.GetFileName(folder)", zz
    zz = Empty: zz = fso.GetExtensionName(f): L "fso.GetExtensionName(f)", zz
    zz = Empty: zz = fso.GetParentFolderName(f): L "fso.GetParentFolderName(f)", zz
    zz = Empty: zz = fso.BuildPath(g, "x"): L "fso.BuildPath(folder, x)", zz
    zz = Empty: zz = fso.FolderExists(g): L "fso.FolderExists(folder)", zz
    zz = Empty: zz = fso.GetFile(f).Name: L "fso.GetFile(f).Name", zz
    Set c = ThisWorkbook.Worksheets(1).Range("A1"): c.Value = b & "\a.txt"
    zz = Empty: zz = fso.FileExists(c): L "fso.FileExists(Range)", zz
    zz = Empty: zz = fso.FileExists(ThisWorkbook.Worksheets(1).Range("A1:A2")): L "fso.FileExists(two-cell Range)", zz
    zz = Empty: zz = fso.FileExists(123): L "fso.FileExists(123)", zz
    zz = Empty: zz = fso.FileExists(Null): L "fso.FileExists(Null)", zz
    zz = Empty: zz = fso.FileExists(fso): L "fso.FileExists(fso)", zz
    zz = Empty: zz = CStr(f) = f.Path: L "CStr(f) = f.Path", zz
    fso.DeleteFile f: L "fso.DeleteFile f"
    fso.DeleteFolder b, True: L "clean up"
    Run = s
End Function
