Option Explicit
' vbe2 variant of shm1's find1.bas (see shm1-answers.md): only the lines marked vbe2 differ.
' dc-8svfs.7 (shm1): FindFirstFileA/W, FindFirstFileExW, FindNextFileA/W and FindClose where the
' Win32 reference leaves the answer open. CalcVBA lists what Dir lists (with . and .., in Dir's
' order); each row puts Dir's listing of the same pattern beside it. SetLastError 5 precedes each
' call. Works in a scratch folder under %TEMP% and removes it. The driveRoot row searches the root
' of %TEMP%'s drive and records only whether its first two names are . and ..
Private Type FILETIME
    dwLowDateTime As Long
    dwHighDateTime As Long
End Type
Private Type WIN32_FIND_DATA
    dwFileAttributes As Long
    ftCreationTime As FILETIME
    ftLastAccessTime As FILETIME
    ftLastWriteTime As FILETIME
    nFileSizeHigh As Long
    nFileSizeLow As Long
    dwReserved0 As Long
    dwReserved1 As Long
    cFileName As String * 260
    cAlternate As String * 14
End Type
Private Type WIN32_FIND_DATAW
    dwFileAttributes As Long
    ftCreationTime As FILETIME
    ftLastAccessTime As FILETIME
    ftLastWriteTime As FILETIME
    nFileSizeHigh As Long
    nFileSizeLow As Long
    dwReserved0 As Long
    dwReserved1 As Long
    cFileName(0 To 259) As Integer
    cAlternate(0 To 13) As Integer
End Type
Private Declare PtrSafe Function FindFirstFile Lib "kernel32" Alias "FindFirstFileA" (ByVal lpFileName As String, lpFindFileData As WIN32_FIND_DATA) As LongPtr
Private Declare PtrSafe Function FindNextFile Lib "kernel32" Alias "FindNextFileA" (ByVal hFindFile As LongPtr, lpFindFileData As WIN32_FIND_DATA) As Long
Private Declare PtrSafe Function FindFirstFileW Lib "kernel32" (ByVal lpFileName As LongPtr, lpFindFileData As WIN32_FIND_DATAW) As LongPtr
Private Declare PtrSafe Function FindFirstFileExW Lib "kernel32" (ByVal lpFileName As LongPtr, ByVal fInfoLevelId As Long, lpFindFileData As WIN32_FIND_DATAW, ByVal fSearchOp As Long, ByVal lpSearchFilter As LongPtr, ByVal dwAdditionalFlags As Long) As LongPtr
Private Declare PtrSafe Function FindNextFileW Lib "kernel32" (ByVal hFindFile As LongPtr, lpFindFileData As WIN32_FIND_DATAW) As Long
Private Declare PtrSafe Function FindClose Lib "kernel32" (ByVal hFindFile As LongPtr) As Long
Private Declare PtrSafe Sub SetLastError Lib "kernel32" (ByVal dwErrCode As Long)

Private root As String

Private Sub Touch(ByVal name As String)
    Dim f As Integer
    f = FreeFile
    Open root & "\" & name For Output As #f
    Print #f, "x"
    Close #f
End Sub

Private Function NameA(d As WIN32_FIND_DATA) As String
    NameA = Left$(d.cFileName, InStr(d.cFileName & vbNullChar, vbNullChar) - 1)
End Function

Private Function AltA(d As WIN32_FIND_DATA) As String
    AltA = Left$(d.cAlternate, InStr(d.cAlternate & vbNullChar, vbNullChar) - 1)
End Function

Private Function NameW(d As WIN32_FIND_DATAW) As String
    Dim i As Long
    For i = 0 To 259
        If d.cFileName(i) = 0 Then Exit For
        NameW = NameW & ChrW(d.cFileName(i))
    Next
End Function

Private Function AltW(d As WIN32_FIND_DATAW) As String
    Dim i As Long
    For i = 0 To 13
        If d.cAlternate(i) = 0 Then Exit For
        AltW = AltW & ChrW(d.cAlternate(i))
    Next
End Function

Private Function Raised() As String
    If Err.Number <> 0 Then Raised = ":E" & Err.Number
    Err.Clear
End Function

' What Dir lists for the same pattern with vbDirectory Or vbReadOnly, in its order.
Private Function DirList(ByVal pattern As String) As String
    Dim name As String, n As Long
    On Error Resume Next
    name = Dir$(pattern, vbDirectory Or vbReadOnly)
    Do While name <> "" And Err.Number = 0 And n < 50
        DirList = DirList & "/" & name
        n = n + 1
        name = Dir$()
    Loop
    DirList = "[dir" & DirList & Raised() & "]"
End Function

' Every name a search returns: h or -1, LastDllError after FindFirstFile, LastDllError after the
' last FindNextFile, the names, FindClose's result, then Dir's listing of the same pattern (not for
' the empty pattern, whose Dir lists the current folder).
Private Function List(ByVal label As String, ByVal pattern As String) As String
    Dim h As LongPtr, d As WIN32_FIND_DATA, names As String, n As Long, r As Long
    On Error Resume Next
    SetLastError 5
    Err.Clear
    h = FindFirstFile(pattern, d)
    If Err.Number <> 0 Then
        List = "," & label & "=" & Raised()
        If pattern <> "" Then List = List & DirList(pattern)
        Exit Function
    End If
    List = "," & label & "=" & IIf(h = -1, "-1", "h") & ":" & Err.LastDllError
    If h <> -1 Then
        names = NameA(d)
        Do
            r = FindNextFile(h, d)
            If r = 0 Or Err.Number <> 0 Or n > 50 Then Exit Do
            names = names & "/" & NameA(d)
            n = n + 1
        Loop
        List = List & ":" & Err.LastDllError & Raised() & ":" & names & ":" & FindClose(h) & Raised()
    End If
    If pattern <> "" Then List = List & DirList(pattern)
End Function

Public Function Main() As String
    Dim out As String, h As LongPtr, d As WIN32_FIND_DATA, w As WIN32_FIND_DATAW, r As Long, names As String
    root = Environ$("TEMP") & "\shm1find1"
    On Error Resume Next
    SetAttr root & "\ro.txt", vbNormal
    Kill root & "\*.*"
    Kill root & "\noext"
    RmDir root & "\Sub"
    RmDir root
    On Error GoTo 0
    MkDir root
    MkDir root & "\Sub"
    Touch "b.txt"
    Touch "A.txt"
    Touch "_u.txt"
    Touch "!x.txt"
    Touch "9.txt"
    Touch "page.html"
    Touch "noext"
    Touch "long file name.text"
    Touch "ro.txt"
    SetAttr root & "\ro.txt", vbReadOnly
    On Error Resume Next

    out = "find1" & List("star", root & "\*")
    out = out & List("starDotStar", root & "\*.*")
    out = out & List("dotStar", root & "\.*")
    out = out & List("htm", root & "\*.htm")
    out = out & List("starDot", root & "\*.")
    out = out & List("question", root & "\?.txt")
    out = out & List("exact", root & "\b.txt")
    out = out & List("exactUpper", root & "\B.TXT")
    out = out & List("folder", root & "\Sub")
    out = out & List("emptyFolder", root & "\Sub\*")
    out = out & List("none", root & "\*.none")
    out = out & List("trailing", root & "\Sub\")
    out = out & List("missingFolder", root & "\No\*")
    out = out & List("empty", "")

    SetLastError 5
    h = 0
    h = FindFirstFile(root & "\ro.txt", d)
    out = out & ",record=" & Hex$(d.dwFileAttributes) & ":" & d.nFileSizeLow & ":" & d.dwReserved0 & ":" & d.dwReserved1 & ":" & _
        (d.ftCreationTime.dwHighDateTime <> 0) & ":" & (d.ftLastWriteTime.dwHighDateTime <> 0) & ":[" & AltA(d) & "]:" & Err.LastDllError & Raised()
    r = FindClose(h)
    h = 0
    h = FindFirstFile(root & "\long file name.text", d)
    out = out & ",alternate=[" & AltA(d) & "]" & Raised()
    r = FindClose(h)
    h = 0
    h = FindFirstFile(root & "\Sub", d)
    out = out & ",folderRecord=" & Hex$(d.dwFileAttributes) & ":" & d.nFileSizeLow & Raised()
    r = FindClose(h)
    SetLastError 5
    h = 0
    h = FindFirstFileW(StrPtr(root & "\long*"), w)
    out = out & ",wide=" & NameW(w) & ":[" & AltW(w) & "]:" & Err.LastDllError & Raised()
    r = FindClose(h)
    h = 0
    w.cFileName(0) = 0
    h = FindFirstFileExW(StrPtr(root & "\long*"), 1, w, 0, 0, 0)
    out = out & ",exBasic=" & NameW(w) & ":[" & AltW(w) & "]" & Raised()
    r = FindClose(h)
    SetLastError 5
    h = 0
    w.cFileName(0) = 0
    h = FindFirstFileExW(StrPtr(root & "\*"), 0, w, 1, 0, 0)
    out = out & ",exDirectories=" & IIf(h = -1, "-1", "h") & ":" & NameW(w) & ":" & Err.LastDllError & Raised()
    If h <> -1 And h <> 0 Then
        names = ""
        Do
            r = FindNextFileW(h, w)
            If r = 0 Or Err.Number <> 0 Then Exit Do
            names = names & "/" & NameW(w)
        Loop
        out = out & names & Raised()
        r = FindClose(h)
    End If
    SetLastError 5
    h = 0
    h = FindFirstFile(root & "\b.txt", d)
    r = FindNextFile(h, d)
    out = out & ",nextAtEnd=" & r & ":" & Err.LastDllError & Raised()
    SetLastError 5
    r = -7
    r = FindNextFile(h, d)
    out = out & ":" & r & ":" & Err.LastDllError & Raised()
    SetLastError 5
    r = -7
    r = FindClose(h)
    out = out & ",close=" & r & ":" & Err.LastDllError & Raised()
    SetLastError 5
    r = -7
    r = -99 ' vbe2: second FindClose on the closed find handle removed
    out = out & ",closeAgain=" & r & ":" & Err.LastDllError & Raised()
    SetLastError 5
    r = -7
    r = -99 ' vbe2: FindNextFile on the closed find handle removed
    out = out & ",nextAfterClose=" & r & ":" & Err.LastDllError & Raised()

    SetLastError 5
    h = 0
    d.cFileName = ""
    h = FindFirstFile(Left$(root, 3) & "*", d)
    out = out & ",driveRoot=" & IIf(h = -1, "-1", "h") & ":" & Err.LastDllError & ":" & (NameA(d) = ".") & Raised()
    If h <> -1 And h <> 0 Then
        r = FindNextFile(h, d)
        out = out & ":" & (NameA(d) = "..") & Raised()
        r = FindClose(h)
    End If

    ' A file created after FindFirstFile: is it listed by the open search?
    h = 0
    h = FindFirstFile(root & "\*.txt", d)
    names = NameA(d)
    Touch "0new.txt"
    Touch "zz.txt"
    Do
        r = FindNextFile(h, d)
        If r = 0 Or Err.Number <> 0 Then Exit Do
        names = names & "/" & NameA(d)
    Loop
    out = out & ",createdDuring=" & names & Raised()
    r = FindClose(h)

    SetAttr root & "\ro.txt", vbNormal
    Kill root & "\*.*"
    Kill root & "\noext"
    RmDir root & "\Sub"
    RmDir root
    Main = out & Raised()
End Function

Public Function ProbeNativeExports() As String
    ProbeNativeExports = Main()
End Function
