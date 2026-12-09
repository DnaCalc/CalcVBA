Option Explicit
' vbe2 variant of shm1's ini1.bas (see shm1-answers.md): only the lines marked vbe2 differ.
' dc-8svfs.7 (shm1): GetPrivateProfileString/WritePrivateProfileString (A and W) where the Win32
' reference leaves the answer open. SetLastError 5 precedes each call. Works in a scratch folder
' under %TEMP% and removes it; one read names a relative file (the Windows directory: read only,
' the file does not exist). Nothing else is written.
Private Declare PtrSafe Function GetIni Lib "kernel32" Alias "GetPrivateProfileStringA" (ByVal lpApplicationName As Any, ByVal lpKeyName As Any, ByVal lpDefault As String, ByVal lpReturnedString As String, ByVal nSize As Long, ByVal lpFileName As String) As Long
Private Declare PtrSafe Function PutIni Lib "kernel32" Alias "WritePrivateProfileStringA" (ByVal lpApplicationName As Any, ByVal lpKeyName As Any, ByVal lpString As Any, ByVal lpFileName As Any) As Long
Private Declare PtrSafe Function GetIniW Lib "kernel32" Alias "GetPrivateProfileStringW" (ByVal lpAppName As LongPtr, ByVal lpKeyName As LongPtr, ByVal lpDefault As LongPtr, ByVal lpReturnedString As LongPtr, ByVal nSize As Long, ByVal lpFileName As LongPtr) As Long
Private Declare PtrSafe Function PutIniW Lib "kernel32" Alias "WritePrivateProfileStringW" (ByVal lpAppName As LongPtr, ByVal lpKeyName As LongPtr, ByVal lpString As LongPtr, ByVal lpFileName As LongPtr) As Long
Private Declare PtrSafe Sub SetLastError Lib "kernel32" (ByVal dwErrCode As Long)

Private root As String

Private Function Shown(ByVal text As String) As String
    Shown = Replace(Replace(Replace(Replace(text, vbCr, "\r"), vbLf, "\n"), vbNullChar, "\0"), ",", "\c")
End Function

Private Sub Save(ByVal name As String, ByVal text As String)
    Dim f As Integer, b() As Byte
    f = FreeFile
    Open root & "\" & name For Binary Access Write As #f
    b = StrConv(text, vbFromUnicode)
    If Len(text) > 0 Then Put #f, , b
    Close #f
End Sub

Private Sub SaveBytes(ByVal name As String, b() As Byte)
    Dim f As Integer
    f = FreeFile
    Open root & "\" & name For Binary Access Write As #f
    Put #f, , b
    Close #f
End Sub

' :E and the number of an error a call raised (CalcVBA's refusals), cleared.
Private Function Raised() As String
    If Err.Number <> 0 Then Raised = ":E" & Err.Number
    Err.Clear
End Function

' The file's bytes: text with markers, or hex when it holds a NUL.
Private Function Bytes(ByVal name As String) As String
    Dim f As Integer, b() As Byte, i As Long, s As String, k As Long ' vbe2: k added
    If Dir$(root & "\" & name) = "" Then Bytes = "missing": Exit Function
    f = FreeFile
    Open root & "\" & name For Binary Access Read As #f
    If LOF(f) = 0 Then Close #f: Bytes = "empty": Exit Function
    ReDim b(0 To LOF(f) - 1)
    Get #f, , b
    Close #f
    For i = 0 To UBound(b)
        If b(i) = 0 Then
            s = "hex:"
            For k = 0 To UBound(b): s = s & Right$("0" & Hex$(b(k)), 2): Next ' vbe2: inner loop variable i -> k
            Bytes = s
            Exit Function
        End If
    Next
    Bytes = Shown(StrConv(b, vbUnicode))
End Function

' r:text:LastDllError for one lookup in a buffer of `size` characters (filled with #).
Private Function Look(ByVal label As String, ByVal file As String, ByVal section As Variant, ByVal key As Variant, Optional ByVal size As Long = 64, Optional ByVal def As String = "dflt") As String
    Dim buffer As String, r As Long
    On Error Resume Next
    buffer = String$(80, "#")
    SetLastError 5
    If IsNull(section) And IsNull(key) Then
        r = GetIni(0&, 0&, def, buffer, size, file)
    ElseIf IsNull(key) Then
        r = GetIni(CStr(section), 0&, def, buffer, size, file)
    Else
        r = GetIni(CStr(section), CStr(key), def, buffer, size, file)
    End If
    Look = "," & label & "=" & r & ":" & Shown(Left$(buffer, r + 2)) & ":" & Err.LastDllError
    If Err.Number <> 0 Then Look = Look & ":E" & Err.Number
End Function

' r:LastDllError and the file's bytes after one write (Null passes NULL).
Private Function Put1(ByVal label As String, ByVal name As String, ByVal section As Variant, ByVal key As Variant, ByVal value As Variant) As String
    Dim r As Long, file As String
    On Error Resume Next
    file = root & "\" & name
    SetLastError 5
    If IsNull(key) Then
        r = PutIni(CStr(section), 0&, 0&, file)
    ElseIf IsNull(value) Then
        r = PutIni(CStr(section), CStr(key), 0&, file)
    Else
        r = PutIni(CStr(section), CStr(key), CStr(value), file)
    End If
    Put1 = "," & label & "=" & r & ":" & Err.LastDllError & ":" & Bytes(name)
    If Err.Number <> 0 Then Put1 = Put1 & ":E" & Err.Number
End Function

Public Function Main() As String
    Dim out As String, r As Long, b() As Byte, buffer As String
    root = Environ$("TEMP") & "\shm1ini1"
    On Error Resume Next
    SetAttr root & "\ro.ini", vbNormal
    Kill root & "\*.*"
    RmDir root
    On Error GoTo 0
    MkDir root
    On Error Resume Next

    ' Reads the reference settles, for LastDllError after success and a missing key.
    Save "plain.ini", "[S]" & vbCrLf & "k=v" & vbCrLf & "[Empty]" & vbCrLf
    out = "ini" & Mid$(Look("found", root & "\plain.ini", "S", "k"), 1)
    out = out & Look("missingKey", root & "\plain.ini", "S", "x")
    out = out & Look("missingSection", root & "\plain.ini", "T", "k")
    out = out & Look("emptySectionKeys", root & "\plain.ini", "Empty", Null)
    out = out & Look("missingSectionKeys", root & "\plain.ini", "T", Null)
    out = out & Look("missingFileKey", root & "\none.ini", "S", "k")
    out = out & Look("missingFileSections", root & "\none.ini", Null, Null)
    out = out & Look("missingFolder", root & "\NoFolder\none.ini", "S", "k")
    out = out & Look("relative", "shm1ini1-none.ini", "S", "k")
    out = out & Look("size0", root & "\plain.ini", "S", "k", 0)
    out = out & Look("size1", root & "\plain.ini", "S", "k", 1)
    out = out & Look("listSize1", root & "\plain.ini", Null, Null, 1)
    out = out & Look("listSize4", root & "\plain.ini", Null, Null, 4)
    out = out & Look("defaultTab", root & "\plain.ini", "S", "x", 64, "d" & vbTab)
    out = out & Look("defaultSpaces", root & "\plain.ini", "S", "x", 64, " d ")

    ' Lines the reference does not describe.
    Save "loose.ini", "top=1" & vbCrLf & "; note" & vbCrLf & "[S]" & vbCrLf & " k = v " & vbCrLf & ";c=2" & vbCrLf & "bare" & vbCrLf & _
        "q=""a'" & vbCrLf & "t=v  " & vbCrLf & "dup=1" & vbCrLf & "DUP=2" & vbCrLf & "[ T ]" & vbCrLf & "x=1" & vbCrLf & "[s]" & vbCrLf & "k=second" & vbCrLf & "z=3" & vbCrLf
    out = out & Look("spaced", root & "\loose.ini", "S", "k")
    out = out & Look("comment", root & "\loose.ini", "S", ";c")
    out = out & Look("bare", root & "\loose.ini", "S", "bare")
    out = out & Look("halfQuote", root & "\loose.ini", "S", "q")
    out = out & Look("trailing", root & "\loose.ini", "S", "t")
    out = out & Look("dup", root & "\loose.ini", "S", "dup")
    out = out & Look("spacedSection", root & "\loose.ini", "T", "x")
    out = out & Look("secondSection", root & "\loose.ini", "S", "z")
    out = out & Look("beforeSections", root & "\loose.ini", "", "top")
    out = out & Look("sections", root & "\loose.ini", Null, Null, 80)
    out = out & Look("keys", root & "\loose.ini", "S", Null, 80)
    Save "lf.ini", "[S]" & vbLf & "k=v" & vbLf
    out = out & Look("lf", root & "\lf.ini", "S", "k")
    Save "utf8.ini", Chr$(239) & Chr$(187) & Chr$(191) & "[S]" & vbCrLf & "k=v" & vbCrLf
    out = out & Look("utf8Bom", root & "\utf8.ini", "S", "k")
    b = ChrW(&HFEFF) & "[S]" & vbCrLf & "k=" & ChrW(&H4E2D) & vbCrLf
    SaveBytes "utf16.ini", b
    out = out & Look("utf16A", root & "\utf16.ini", "S", "k")
    buffer = String$(16, "#")
    SetLastError 5
    r = GetIniW(StrPtr("S"), StrPtr("k"), StrPtr(""), StrPtr(buffer), 16, StrPtr(root & "\utf16.ini"))
    out = out & ",utf16W=" & r & ":" & Hex$(AscW(Mid$(buffer, 1, 1))) & ":" & Err.LastDllError & Raised()

    ' Writes the reference leaves open.
    Save "w.ini", "[A]" & vbCrLf & "k=1" & vbCrLf & vbCrLf & "[B]" & vbCrLf & "k=2" & vbCrLf
    out = out & Put1("newKeyBeforeBlank", "w.ini", "A", "n", "x")
    out = out & Put1("newSection", "w.ini", "C", "k", "3")
    out = out & Put1("caseKey", "w.ini", "a", "K", "9")
    out = out & Put1("spacedValue", "w.ini", "B", "s", " v ")
    out = out & Put1("deleteMissingKey", "w.ini", "B", "zz", Null)
    out = out & Put1("deleteMissingSection", "w.ini", "Z", Null, Null)
    out = out & Put1("deleteSectionWithBlank", "w.ini", "A", Null, Null)
    out = out & Put1("created", "new.ini", "S", "k", "v")
    out = out & Put1("deleteKeyNoFile", "none2.ini", "S", "k", Null)
    out = out & Put1("deleteSectionNoFile", "none3.ini", "S", Null, Null)
    Save "lfw.ini", "[S]" & vbLf & "k=v" & vbLf
    out = out & Put1("lfWrite", "lfw.ini", "S", "n", "x")
    Save "ro.ini", "[S]" & vbCrLf & "k=v" & vbCrLf
    SetAttr root & "\ro.ini", vbReadOnly
    out = out & Put1("readOnly", "ro.ini", "S", "k", "w")
    SetAttr root & "\ro.ini", vbNormal
    out = out & Put1("missingFolderWrite", "NoFolder\x.ini", "S", "k", "v")
    SetLastError 5
    r = PutIni(0&, 0&, 0&, root & "\w.ini")
    out = out & ",flush=" & r & ":" & Err.LastDllError & Raised()
    SetLastError 5
    r = PutIniW(StrPtr("S"), StrPtr("k"), StrPtr("v" & ChrW(233)), StrPtr(root & "\neww.ini"))
    out = out & ",createdW=" & r & ":" & Err.LastDllError & ":" & Bytes("neww.ini") & Raised()
    SetLastError 5
    r = PutIniW(StrPtr("S"), StrPtr("u"), StrPtr(ChrW(&H4E2D)), StrPtr(root & "\plain.ini"))
    out = out & ",unmappable=" & r & ":" & Err.LastDllError & ":" & Bytes("plain.ini") & Raised()

    SetAttr root & "\ro.ini", vbNormal
    Kill root & "\*.*"
    RmDir root
    Main = out
End Function

Public Function ProbeNativeExports() As String
    ProbeNativeExports = Main()
End Function
