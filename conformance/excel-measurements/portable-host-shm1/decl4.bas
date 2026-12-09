Option Explicit
' dc-8svfs.7 (shm1): MoveFileExW, CreateDirectoryW and GetFileAttributesW where the Win32
' reference leaves the answer open. SetLastError 5 precedes each call. Works in a scratch folder
' under %TEMP% and removes it. Only flags 0, 1 (REPLACE_EXISTING) and 2 (COPY_ALLOWED) are used:
' never MOVEFILE_DELAY_UNTIL_REBOOT, which writes the registry.
Private Declare PtrSafe Function MoveFileExW Lib "kernel32" (ByVal lpExistingFileName As LongPtr, ByVal lpNewFileName As LongPtr, ByVal dwFlags As Long) As Long
Private Declare PtrSafe Function CreateDirectoryW Lib "kernel32" (ByVal lpPathName As LongPtr, ByVal lpSecurityAttributes As LongPtr) As Long
Private Declare PtrSafe Function GetFileAttributesW Lib "kernel32" (ByVal lpFileName As LongPtr) As Long
Private Declare PtrSafe Sub SetLastError Lib "kernel32" (ByVal dwErrCode As Long)

Private root As String

Private Sub Touch(ByVal name As String)
    Dim f As Integer
    f = FreeFile
    Open root & "\" & name For Output As #f
    Print #f, name
    Close #f
End Sub

Private Function There(ByVal name As String) As String
    There = IIf(Dir$(root & "\" & name, vbDirectory Or vbReadOnly Or vbHidden) <> "", "y", "n")
End Function

Private Function Move(ByVal label As String, ByVal a As String, ByVal b As String, ByVal flags As Long) As String
    Dim r As Long
    On Error Resume Next
    SetLastError 5
    r = MoveFileExW(StrPtr(root & "\" & a), StrPtr(root & "\" & b), flags)
    Move = "," & label & "=" & r & ":" & Err.LastDllError & ":" & There(a) & There(b)
    If Err.Number <> 0 Then Move = Move & ":E" & Err.Number
End Function

Private Function Make(ByVal label As String, ByVal path As String) As String
    Dim r As Long
    On Error Resume Next
    SetLastError 5
    r = CreateDirectoryW(StrPtr(path), 0)
    Make = "," & label & "=" & r & ":" & Err.LastDllError
    If Err.Number <> 0 Then Make = Make & ":E" & Err.Number
End Function

Private Function Attrs(ByVal label As String, ByVal path As String) As String
    Dim r As Long
    On Error Resume Next
    SetLastError 5
    r = GetFileAttributesW(StrPtr(path))
    Attrs = "," & label & "=" & Hex$(r) & ":" & Err.LastDllError
    If Err.Number <> 0 Then Attrs = Attrs & ":E" & Err.Number
End Function

Public Function Main() As String
    Dim out As String
    root = Environ$("TEMP") & "\shm1decl4"
    On Error Resume Next
    SetAttr root & "\ro.txt", vbNormal
    Kill root & "\*.*"
    Kill root & "\D1\*.*"
    Kill root & "\D3\*.*"
    RmDir root & "\D1"
    RmDir root & "\D2"
    RmDir root & "\D3"
    RmDir root
    On Error GoTo 0
    MkDir root
    MkDir root & "\D1"
    MkDir root & "\D2"
    Touch "a.txt"
    Touch "b.txt"
    Touch "ro.txt"
    Touch "D1\in.txt"
    SetAttr root & "\ro.txt", vbReadOnly

    out = "decl4" & Move("rename", "a.txt", "c.txt", 0)
    out = out & Move("ontoExisting", "c.txt", "b.txt", 0)
    out = out & Move("ontoExistingCopy", "c.txt", "b.txt", 2)
    out = out & Move("replaceReadOnly", "c.txt", "ro.txt", 1)
    out = out & Move("missingSource", "none.txt", "x.txt", 0)
    out = out & Move("missingFolder", "c.txt", "NoFolder\x.txt", 0)
    out = out & Move("fileOntoFolder", "c.txt", "D2", 1)
    out = out & Move("folderOntoFolder", "D1", "D2", 1)
    out = out & Move("folderIntoItself", "D1", "D1\Sub", 0)
    out = out & Move("caseOnly", "c.txt", "C.TXT", 0)
    out = out & Move("same", "c.txt", "c.txt", 0)
    out = out & Move("trailingSlash", "D1\", "D3", 0)

    out = out & Make("created", root & "\New")
    out = out & Make("exists", root & "\New")
    out = out & Make("fileThere", root & "\b.txt")
    out = out & Make("noParent", root & "\No\Deeper")
    out = out & Make("trailing", root & "\New2\")
    out = out & Make("relative", "shm1decl4-rel")
    out = out & Make("empty", "")
    On Error Resume Next
    RmDir root & "\New"
    RmDir root & "\New2"
    RmDir CurDir$ & "\shm1decl4-rel"
    On Error GoTo 0

    out = out & Attrs("file", root & "\b.txt")
    out = out & Attrs("readOnly", root & "\ro.txt")
    out = out & Attrs("folder", root & "\D2")
    out = out & Attrs("folderSlash", root & "\D2\")
    out = out & Attrs("missingFile", root & "\none.txt")
    out = out & Attrs("missingFolder", root & "\No\none.txt")
    out = out & Attrs("wildcard", root & "\*.txt")
    out = out & Attrs("empty", "")
    out = out & Attrs("root", Left$(root, 3))

    On Error Resume Next
    SetAttr root & "\ro.txt", vbNormal
    Kill root & "\*.*"
    Kill root & "\D1\*.*"
    Kill root & "\D2\*.*"
    Kill root & "\D2\D1\*.*"
    Kill root & "\D3\*.*"
    RmDir root & "\D2\D1"
    RmDir root & "\D1"
    RmDir root & "\D2"
    RmDir root & "\D3"
    RmDir root
    Main = out
End Function
