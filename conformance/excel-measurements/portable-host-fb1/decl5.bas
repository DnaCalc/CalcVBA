Option Explicit
' dc-8svfs.7 (fb1): what vbe2's answers to shm1's Declare probes left open. Each field is a
' question CalcVBA answered by choice, or refuses (error 5, shown as :E5). Works in a scratch
' folder under %TEMP% and removes it; writes no setting; SetEnvironmentVariableW touches only the
' variable FB1DECL5 of this process.
Private Declare PtrSafe Sub SetLastError Lib "kernel32" (ByVal dwErrCode As Long)
Private Declare PtrSafe Function GetLastError Lib "kernel32" () As Long
Private Declare PtrSafe Function lstrlenW Lib "kernel32" (ByVal lpString As LongPtr) As Long
Private Declare PtrSafe Function lstrlenA Lib "kernel32" (ByVal lpString As String) As Long
Private Declare PtrSafe Function SetEnvironmentVariableW Lib "kernel32" (ByVal lpName As LongPtr, ByVal lpValue As LongPtr) As Long
Private Declare PtrSafe Function StrCmpLogicalW Lib "shlwapi" (ByVal psz1 As LongPtr, ByVal psz2 As LongPtr) As Long
Private Declare PtrSafe Function IIDFromString Lib "ole32" (ByVal lpsz As LongPtr, ByRef lpiid As Any) As Long
Private Declare PtrSafe Function CLSIDFromString Lib "ole32" (ByVal lpsz As LongPtr, ByRef pclsid As Any) As Long
Private Declare PtrSafe Function MoveFileExW Lib "kernel32" (ByVal lpExistingFileName As LongPtr, ByVal lpNewFileName As LongPtr, ByVal dwFlags As Long) As Long
Private Declare PtrSafe Function DeleteFileW Lib "kernel32" (ByVal lpFileName As LongPtr) As Long
Private Declare PtrSafe Function GetFileAttributesW Lib "kernel32" (ByVal lpFileName As LongPtr) As Long
Private Declare PtrSafe Function GetShortPathNameW Lib "kernel32" (ByVal lpszLongPath As LongPtr, ByVal lpszShortPath As LongPtr, ByVal cchBuffer As Long) As Long
Private Declare PtrSafe Function CryptBinaryToStringW Lib "crypt32" (ByRef pbBinary As Byte, ByVal cbBinary As Long, ByVal dwFlags As Long, ByVal pszString As LongPtr, ByRef pcchString As Long) As Long
Private Declare PtrSafe Function CryptStringToBinaryW Lib "crypt32" (ByVal pszString As LongPtr, ByVal cchString As Long, ByVal dwFlags As Long, ByRef pbBinary As Byte, ByRef pcbBinary As Long, ByRef pdwSkip As Long, ByRef pdwFlags As Long) As Long
Private Declare PtrSafe Function GetIni Lib "kernel32" Alias "GetPrivateProfileStringA" (ByVal lpApplicationName As Any, ByVal lpKeyName As Any, ByVal lpDefault As String, ByVal lpReturnedString As String, ByVal nSize As Long, ByVal lpFileName As String) As Long
Private Declare PtrSafe Function PutIni Lib "kernel32" Alias "WritePrivateProfileStringA" (ByVal lpApplicationName As Any, ByVal lpKeyName As Any, ByVal lpString As Any, ByVal lpFileName As Any) As Long
Private Declare PtrSafe Function GetIniW Lib "kernel32" Alias "GetPrivateProfileStringW" (ByVal lpAppName As LongPtr, ByVal lpKeyName As LongPtr, ByVal lpDefault As LongPtr, ByVal lpReturnedString As LongPtr, ByVal nSize As Long, ByVal lpFileName As LongPtr) As Long
Private Declare PtrSafe Function GetTempPathA Lib "kernel32" (ByVal nBufferLength As Long, ByVal lpBuffer As LongPtr) As Long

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
Private Declare PtrSafe Function FindFirstFile Lib "kernel32" Alias "FindFirstFileA" (ByVal lpFileName As String, lpFindFileData As WIN32_FIND_DATA) As LongPtr
Private Declare PtrSafe Function FindNextFile Lib "kernel32" Alias "FindNextFileA" (ByVal hFindFile As LongPtr, lpFindFileData As WIN32_FIND_DATA) As Long
Private Declare PtrSafe Function FindClose Lib "kernel32" (ByVal hFindFile As LongPtr) As Long

Private root As String
Private g(0 To 15) As Byte

Private Function Raised() As String
    If Err.Number <> 0 Then Raised = ":E" & Err.Number
    Err.Clear
End Function

Private Function Shown(ByVal text As String) As String
    Shown = Replace(Replace(Replace(Replace(Replace(text, vbCr, "\r"), vbLf, "\n"), vbNullChar, "\0"), ",", "\c"), vbTab, "\t")
End Function

Private Sub Touch(ByVal name As String)
    Dim f As Integer
    f = FreeFile
    Open root & "\" & name For Output As #f
    Print #f, "x"
    Close #f
End Sub

Private Sub Save(ByVal name As String, ByVal text As String)
    Dim f As Integer, b() As Byte
    f = FreeFile
    Open root & "\" & name For Binary Access Write As #f
    b = StrConv(text, vbFromUnicode)
    If Len(text) > 0 Then Put #f, , b
    Close #f
End Sub

Private Function Bytes(ByVal name As String) As String
    Dim f As Integer, b() As Byte
    If Dir$(root & "\" & name) = "" Then Bytes = "missing": Exit Function
    f = FreeFile
    Open root & "\" & name For Binary Access Read As #f
    If LOF(f) = 0 Then Close #f: Bytes = "empty": Exit Function
    ReDim b(0 To LOF(f) - 1)
    Get #f, , b
    Close #f
    Bytes = Shown(StrConv(b, vbUnicode))
End Function

Private Sub Nothing1()
End Sub

Private Function Exists(ByVal name As String) As String
    Exists = IIf(Dir$(root & "\" & name) <> "", "y", "n")
End Function

' The GUID as hex after a call, or - when the call raised.
Private Function Guid() As String
    Dim i As Long
    For i = 0 To 15: Guid = Guid & Right$("0" & Hex$(g(i)), 2): g(i) = &HEE: Next
End Function

' GetShortPathNameW of root\name below the scratch folder's own short path.
Private Function ShortOf(ByVal label As String, ByVal name As String) As String
    Dim buffer As String, r As Long, path As String, base As String, n As Long
    On Error Resume Next
    buffer = String$(600, "x")
    n = GetShortPathNameW(StrPtr(root), StrPtr(buffer), 600)
    base = Left$(buffer, n)
    path = root & "\" & name
    buffer = String$(600, "x")
    SetLastError 5
    r = -7
    r = GetShortPathNameW(StrPtr(path), StrPtr(buffer), 600)
    ShortOf = "," & label & "=" & (r - Len(base)) & ":" & Err.LastDllError & Raised()
    If r > 0 And r < 600 Then ShortOf = ShortOf & ":[" & Mid$(buffer, Len(base) + 1, r - Len(base)) & "]"
End Function

Private Function Decode(ByVal label As String, ByVal text As String) As String
    Dim d(0 To 15) As Byte, n As Long, r As Long, skip As Long, used As Long, i As Long, hexed As String
    On Error Resume Next
    For i = 0 To 15: d(i) = 255: Next
    skip = 7: used = 7: n = 16
    SetLastError 5
    r = -7
    r = CryptStringToBinaryW(StrPtr(text), 0, 1, d(0), n, skip, used)
    For i = 0 To 3: hexed = hexed & Right$("0" & Hex$(d(i)), 2): Next
    Decode = "," & label & "=" & r & ":" & n & ":" & skip & ":" & used & ":" & Err.LastDllError & ":" & hexed & Raised()
End Function

Private Function Look(ByVal label As String, ByVal file As String, ByVal section As String, ByVal key As String, ByVal size As Long) As String
    Dim buffer As String, r As Long
    On Error Resume Next
    buffer = String$(80, "#")
    SetLastError 5
    r = -7
    r = GetIni(section, key, "dflt", buffer, size, root & "\" & file)
    Look = "," & label & "=" & r & ":" & Shown(Left$(buffer, IIf(r < 0, 0, r) + 2)) & ":" & Err.LastDllError & Raised()
End Function

Private Function Put1(ByVal label As String, ByVal file As String, ByVal section As String, ByVal key As String, ByVal value As String) As String
    Dim r As Long
    On Error Resume Next
    SetLastError 5
    r = -7
    r = PutIni(section, key, value, root & "\" & file)
    Put1 = "," & label & "=" & r & ":" & Err.LastDllError & ":" & Bytes(file) & Raised()
End Function

Private Function Logical(ByVal a As String, ByVal b As String) As String
    Dim r As Long
    On Error Resume Next
    r = -7
    r = StrCmpLogicalW(StrPtr(a), StrPtr(b))
    Logical = IIf(r < 0, "-", IIf(r > 0, "+", "0")) & Raised()
End Function

' The first part: which VBA operations reset the thread's last error (it reads 5 when untouched).
Private Function LastError() As String
    Dim out As String, r As Long, s As String, t As String, n As Long, v As Variant, p As LongPtr
    On Error Resume Next
    t = "abc"
    SetLastError 5: r = GetLastError(): out = out & ",none=" & r
    SetLastError 5: s = "literal": r = GetLastError(): out = out & ",assignLiteral=" & r
    SetLastError 5: s = t: r = GetLastError(): out = out & ",assignVariable=" & r
    SetLastError 5: s = Left$(t, 1): r = GetLastError(): out = out & ",left=" & r
    SetLastError 5: n = Len(t): r = GetLastError(): out = out & ",len=" & r
    SetLastError 5: s = CStr(5): r = GetLastError(): out = out & ",cstrNumber=" & r
    SetLastError 5: n = Err.Number: r = GetLastError(): out = out & ",readErr=" & r
    SetLastError 5: Nothing1: r = GetLastError(): out = out & ",callSub=" & r
    SetLastError 5: p = StrPtr("lit"): r = GetLastError(): out = out & ",strPtrLiteral=" & r
    SetLastError 5: p = StrPtr(t): r = GetLastError(): out = out & ",strPtrVariable=" & r
    SetLastError 5: n = lstrlenW(StrPtr(t)): r = GetLastError(): out = out & ",declareLongPtr=" & r
    SetLastError 5: n = lstrlenA(t): r = GetLastError(): out = out & ",declareString=" & r
    SetLastError 5: n = lstrlenA(vbNullString): r = GetLastError(): out = out & ",declareNullString=" & r
    SetLastError 5: v = 1.5: r = GetLastError(): out = out & ",variant=" & r
    SetLastError 5: DoEvents: r = GetLastError(): out = out & ",doEvents=" & r
    ' Err.LastDllError after a call (7), then after statements that clear Err.
    SetLastError 7: out = out & ",lastDll=" & Err.LastDllError
    SetLastError 7: On Error Resume Next: out = out & ",onErrorResumeNext=" & Err.LastDllError
    SetLastError 7: On Error GoTo 0: On Error Resume Next: out = out & ",onErrorGoTo0=" & Err.LastDllError
    SetLastError 7: Nothing1: out = out & ",afterCall=" & Err.LastDllError
    SetLastError 7: Err.Raise 5: out = out & ",afterRaise=" & Err.LastDllError & ":" & Err.Number
    Err.Clear
    LastError = out & ",afterClear=" & Err.LastDllError
End Function

Public Function Main() As String
    Dim out As String, r As Long, n As Long, s As String, t As String, buffer As String, b(0 To 2) As Byte
    Dim h As LongPtr, d As WIN32_FIND_DATA, names As String, e1 As Long, e2 As Long, f As Integer, i As Long
    root = Environ$("TEMP")
    If Right$(root, 1) = "\" Then root = Left$(root, Len(root) - 1)
    root = root & "\fb1decl5"
    On Error Resume Next
    Kill root & "\Sub\*.*"
    RmDir root & "\Sub"
    Kill root & "\*.*"
    RmDir root
    On Error GoTo 0
    MkDir root
    MkDir root & "\Sub"
    On Error Resume Next

    out = "decl5" & LastError()

    ' SetEnvironmentVariableW: success with no string built since SetLastError; a name starting =.
    s = "FB1DECL5": t = "v"
    SetLastError 5: r = SetEnvironmentVariableW(StrPtr(s), StrPtr(t)): out = out & ",envSet=" & r & ":" & Err.LastDllError & Raised()
    SetLastError 5: r = SetEnvironmentVariableW(StrPtr(s), 0): out = out & ",envRemove=" & r & ":" & Err.LastDllError & Raised()
    s = "=FB1DECL5"
    SetLastError 5: r = -7: r = SetEnvironmentVariableW(StrPtr(s), StrPtr(t)): out = out & ",envEquals=" & r & ":" & Err.LastDllError & Raised()
    r = SetEnvironmentVariableW(StrPtr(s), 0): Err.Clear

    ' StrCmpLogicalW where digits tie or meet punctuation.
    out = out & ",logical=" & Logical("a01", "a1") & Logical("a1", "a01") & Logical("a001b", "a01b") & Logical("a01b", "a1a") & Logical("a-1", "a1") & Logical("a'1", "a1") & Logical("a 1", "a1") & Logical("a1", "A1") & Logical("a1b", "a1B") & Logical("a00", "a0") & Logical("a0", "a") & Logical("a.1", "a1") & Logical("1", "a") & Logical("", "0")

    ' IIDFromString and CLSIDFromString: 38 characters without the braces, a malformed braced
    ' string, and the ProgIDs CalcVBA serves (the whole CLSID).
    For i = 0 To 15: g(i) = &HEE: Next
    s = "X00020400-0000-0000-C000-000000000046X"
    r = -7: r = IIDFromString(StrPtr(s), g(0)): out = out & ",iidNoBraces=" & Hex$(r) & ":" & Guid() & Raised()
    s = "{00020400-0000-0000-C000-00000000004G}"
    r = -7: r = CLSIDFromString(StrPtr(s), g(0)): out = out & ",clsidBadDigit=" & Hex$(r) & ":" & Guid() & Raised()
    s = "{00020400-0000-0000-C000-000000000046"
    r = -7: r = CLSIDFromString(StrPtr(s), g(0)): out = out & ",clsidNoClose=" & Hex$(r) & ":" & Guid() & Raised()
    r = -7: r = CLSIDFromString(0, g(0)): out = out & ",clsidNull=" & Hex$(r) & ":" & Guid() & Raised()
    For i = 0 To 6
        s = Choose(i + 1, "Scripting.Dictionary", "Scripting.FileSystemObject", "VBScript.RegExp", "MSXML2.DOMDocument.6.0", "ADODB.Stream", "WScript.Shell", "WScript.Network")
        r = -7: r = CLSIDFromString(StrPtr(s), g(0)): out = out & ",clsid" & i & "=" & Hex$(r) & ":" & Guid() & Raised()
    Next

    ' MoveFileExW and DeleteFileW edges.
    Touch "m1.txt": Touch "m2.txt"
    s = root & "\m1.txt": t = root & "\Sub"
    SetLastError 5: r = -7: r = MoveFileExW(StrPtr(s), StrPtr(t), 0): out = out & ",moveOntoFolder=" & r & ":" & Err.LastDllError & Raised()
    t = root & "\Sub\"
    SetLastError 5: r = -7: r = MoveFileExW(StrPtr(s), StrPtr(t), 0): out = out & ",moveTrailing=" & r & ":" & Err.LastDllError & Raised()
    f = FreeFile
    Open root & "\m2.txt" For Input As #f
    s = root & "\m2.txt": t = root & "\m3.txt"
    SetLastError 5: r = -7: r = MoveFileExW(StrPtr(s), StrPtr(t), 0): out = out & ",moveOpenSource=" & r & ":" & Err.LastDllError & Raised()
    Close #f
    s = Replace(root, "\", "/") & "/m1.txt"
    SetLastError 5: r = -7: r = DeleteFileW(StrPtr(s)): out = out & ",deleteForward=" & r & ":" & Err.LastDllError & ":" & Exists("m1.txt") & Raised()
    SetLastError 5: r = -7: r = DeleteFileW(0): out = out & ",deleteNull=" & r & ":" & Err.LastDllError & Raised()
    s = Left$(root, 2)
    SetLastError 5: r = -7: r = GetFileAttributesW(StrPtr(s)): out = out & ",attrDriveOnly=" & Hex$(r) & ":" & Err.LastDllError & Raised()

    ' GetShortPathNameW: the 8.3 names the published rules do not give, and a buffer too small.
    Touch "q1.xlsx": Touch "a.html": Touch ".gitignore": Touch "a+b c.txt": Touch "Long File Name.text": Touch "Long File Nam2.text"
    Touch "Long File Nam3.text": Touch "Long File Nam4.text": Touch "Long File Nam5.text": Touch "name.with.dots.txt": Touch "e" & ChrW(233) & "t" & ChrW(233) & " long.txt"
    out = out & ShortOf("shortBase", "q1.xlsx") & ShortOf("oneLetter", "a.html") & ShortOf("leadingDot", ".gitignore") & ShortOf("plusSpace", "a+b c.txt")
    out = out & ShortOf("first", "Long File Name.text") & ShortOf("second", "Long File Nam2.text") & ShortOf("fourth", "Long File Nam4.text") & ShortOf("fifth", "Long File Nam5.text")
    out = out & ShortOf("dots", "name.with.dots.txt") & ShortOf("accents", "e" & ChrW(233) & "t" & ChrW(233) & " long.txt") & ShortOf("lowerShort", "longfi~1.tex")
    s = root & "\Long File Name.text"
    buffer = String$(12, "x")
    SetLastError 5: r = -7: r = GetShortPathNameW(StrPtr(s), StrPtr(buffer), 12)
    out = out & ",shortSmall=" & (r > 12) & ":" & AscW(Mid$(buffer, 1, 1)) & ":" & AscW(Mid$(buffer, 2, 1)) & ":" & AscW(Mid$(buffer, 11, 1)) & ":" & AscW(Mid$(buffer, 12, 1)) & Raised()
    ' An entry is opened and listed by its 8.3 name.
    s = "": f = FreeFile
    Open root & "\LONGFI~1.TEX" For Input As #f
    Line Input #f, s
    Close #f
    out = out & ",openByShort=" & s & Raised() & ",dirByShort=" & Dir$(root & "\LONGFI~1.TEX") & Raised() & ",dirTilde=" & Dir$(root & "\*~1.TEX") & Raised()

    ' Base64 texts no row covered, and both line-break flags together.
    out = out & Decode("bang", "Zm!v") & Decode("five", "Zm9vY") & Decode("onePad", "Zg=") & Decode("extraPad", "Zm9v=") & Decode("afterPad", "Zg==!") & Decode("mixed", "Z+-v") & Decode("urlSpace", "Zm -v") & Decode("onlyPad", "=") & Decode("accent", "Zm" & ChrW(233) & "v")
    b(0) = 1: b(1) = 2: b(2) = 3
    n = 0
    SetLastError 5: r = -7: r = CryptBinaryToStringW(b(0), 3, &HC0000001, 0, n): out = out & ",bothFlags=" & r & ":" & n & ":" & Err.LastDllError & Raised()
    n = 77
    SetLastError 5: r = -7: r = CryptBinaryToStringW(b(0), 0, 1, 0, n): out = out & ",noBytesCount=" & r & ":" & n & ":" & Err.LastDllError & Raised()

    ' Profile strings: a default cut short, a file with no section, loose shapes, writes.
    Save "p.ini", "[S]" & vbCrLf & "k=v" & vbCrLf
    out = out & Look("defaultCut", "p.ini", "S", "x", 3) & Look("defaultSize0", "p.ini", "S", "x", 0) & Look("spacedKeyAsked", "p.ini", "S", " k", 64) & Look("emptyKey", "p.ini", "S", "", 64)
    Save "n.ini", "k=v" & vbCrLf
    buffer = String$(80, "#")
    SetLastError 5: r = -7: r = GetIni(0&, 0&, "dflt", buffer, 64, root & "\n.ini"): out = out & ",noSections=" & r & ":" & Shown(Left$(buffer, IIf(r < 0, 0, r) + 2)) & ":" & Err.LastDllError & Raised()
    Save "l.ini", "[S] ; note" & vbCrLf & vbTab & "k" & vbTab & "=" & vbTab & "v" & vbTab & vbCrLf & "[T" & vbCrLf & "a=1" & vbCrLf & "=2" & vbCrLf & "[U]x" & vbCrLf & "b=3" & vbCrLf
    out = out & Look("headerNote", "l.ini", "S", "k", 64) & Look("tabs", "l.ini", "S", "a", 64) & Look("noClose", "l.ini", "T", "a", 64) & Look("afterClose", "l.ini", "U", "b", 64)
    buffer = String$(80, "#")
    SetLastError 5: r = -7: r = GetIni(0&, 0&, "dflt", buffer, 64, root & "\l.ini"): out = out & ",looseSections=" & r & ":" & Shown(Left$(buffer, IIf(r < 0, 0, r) + 2)) & Raised()
    Save "w.ini", "[A]" & vbCrLf & " k = 1 " & vbCrLf & "; c" & vbCrLf & vbCrLf & "[B]" & vbCrLf & "z=1"
    out = out & Put1("replaceSpaced", "w.ini", "A", "k", "2") & Put1("afterComment", "w.ini", "A", "n", "3") & Put1("noFinalBreak", "w.ini", "B", "y", "4") & Put1("replaceLast", "w.ini", "B", "y", "5") & Put1("emptySection", "w.ini", "", "y", "6")
    s = "S": t = "k"
    buffer = String$(16, "#")
    names = root & "\p.ini"
    SetLastError 5: r = -7: r = GetIniW(StrPtr(s), StrPtr(t), 0, StrPtr(buffer), 16, StrPtr(names)): out = out & ",wideFoundNoString=" & r & ":" & Err.LastDllError & Raised()

    ' FindFirstFile: two files made after the search began (find1v's createdDuring had :E53).
    Kill root & "\*.*"
    Touch "!x.txt": Touch "9.txt": Touch "_u.txt"
    Err.Clear
    h = 0
    h = FindFirstFile(root & "\*.txt", d)
    names = Left$(d.cFileName, InStr(d.cFileName & vbNullChar, vbNullChar) - 1)
    Touch "0new.txt": e1 = Err.Number: Err.Clear
    Touch "zz.txt": e2 = Err.Number: Err.Clear
    Do
        r = FindNextFile(h, d)
        If r = 0 Or Err.Number <> 0 Then Exit Do
        names = names & "/" & Left$(d.cFileName, InStr(d.cFileName & vbNullChar, vbNullChar) - 1)
    Loop
    out = out & ",createdDuring=" & names & ":" & e1 & ":" & e2 & ":" & Err.Number & ":" & Exists("0new.txt") & Exists("zz.txt")
    Err.Clear
    r = FindClose(h)
    SetLastError 5: h = 0: h = FindFirstFile(root & "\No\", d): out = out & ",findTrailingMissing=" & IIf(h = -1, "-1", "h") & ":" & Err.LastDllError & Raised()
    SetLastError 5: h = 0: h = FindFirstFile(root & "\9.txt\*", d): out = out & ",findInFile=" & IIf(h = -1, "-1", "h") & ":" & Err.LastDllError & Raised()

    ' GetTempPathA with a size and no buffer (temp1v's nullSized had no answer).
    SetLastError 5: r = -7: r = GetTempPathA(50, 0): out = out & ",tempNullSized=" & (r > 0) & ":" & Err.LastDllError & Raised()

    ' The clean-up's own errors are not answers (Kill of a name *.* has already taken raises 53).
    Kill root & "\Sub\*.*"
    RmDir root & "\Sub"
    Kill root & "\*.*"
    Kill root & "\.gitignore"
    RmDir root
    Err.Clear
    Main = out
End Function
