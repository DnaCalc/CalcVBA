Option Explicit
' dc-8svfs.7 (shm1): DeleteFileW/DeleteFileA and IIDFromString/CLSIDFromString as CalcVBA
' emulates them, with the cases the Win32 and COM references leave open. SetLastError 5 precedes
' each call. Works in a scratch folder under %TEMP% and removes it.
Private Type GUID
    Data1 As Long
    Data2 As Integer
    Data3 As Integer
    Data4(0 To 7) As Byte
End Type
Private Declare PtrSafe Function DeleteFileW Lib "kernel32" (ByVal lpFileName As LongPtr) As Long
Private Declare PtrSafe Function DeleteFileA Lib "kernel32" (ByVal lpFileName As String) As Long
Private Declare PtrSafe Function IIDFromString Lib "ole32" (ByVal lpsz As LongPtr, ByRef lpiid As GUID) As Long
Private Declare PtrSafe Function CLSIDFromString Lib "ole32" (ByVal lpsz As LongPtr, ByRef pclsid As GUID) As Long
Private Declare PtrSafe Sub SetLastError Lib "kernel32" (ByVal dwErrCode As Long)

Private Sub Touch(ByVal path As String)
    Dim n As Integer
    n = FreeFile
    Open path For Output As #n
    Print #n, "x"
    Close #n
End Sub

Private Function Gone(ByVal path As String) As Boolean
    Gone = (Dir$(path, vbNormal Or vbReadOnly Or vbHidden Or vbSystem Or vbDirectory) = "")
End Function

' A field is r:LastDllError, then whether the checked path is gone, then an error raised by the call.
Private Function Field(ByVal label As String, ByVal r As Long, ByVal dll As Long, ByVal check As String) As String
    Dim raised As Long
    raised = Err.Number
    Err.Clear
    Field = "," & label & "=" & r & ":" & dll
    If check <> "" Then Field = Field & ":" & Gone(check)
    If raised <> 0 Then Field = Field & ":E" & raised
End Function

Private Function Wide(ByVal label As String, ByVal path As String, ByVal check As String) As String
    Dim r As Long
    On Error Resume Next
    SetLastError 5
    r = DeleteFileW(StrPtr(path))
    Wide = Field(label, r, Err.LastDllError, check)
End Function

Private Function Ansi(ByVal label As String, ByVal path As String, ByVal check As String) As String
    Dim r As Long
    On Error Resume Next
    SetLastError 5
    r = DeleteFileA(path)
    Ansi = Field(label, r, Err.LastDllError, check)
End Function

Private Function Guid(ByVal label As String, ByVal text As String, ByVal clsid As Boolean) As String
    Dim g As GUID, r As Long
    On Error Resume Next
    g.Data1 = &H11111111
    SetLastError 5
    If clsid Then r = CLSIDFromString(StrPtr(text), g) Else r = IIDFromString(StrPtr(text), g)
    Guid = "," & label & "=" & Hex$(r) & ":" & Hex$(g.Data1) & ":" & Hex$(g.Data2) & ":" & Hex$(g.Data3) & ":" & _
        Hex$(g.Data4(0)) & ":" & Hex$(g.Data4(7)) & ":" & Err.LastDllError
    If Err.Number <> 0 Then Guid = Guid & ":E" & Err.Number
End Function

Public Function Main() As String
    Dim root As String, out As String, n As Integer
    root = Environ$("TEMP") & "\shm1decl3"
    On Error Resume Next
    SetAttr root & "\ro.txt", vbNormal
    Kill root & "\*.*"
    RmDir root & "\Sub"
    RmDir root
    On Error GoTo 0
    MkDir root
    MkDir root & "\Sub"
    Touch root & "\a.txt"
    Touch root & "\b.txt"
    Touch root & "\ro.txt"
    Touch root & "\open.txt"
    Touch root & "\w1.txt"
    SetAttr root & "\ro.txt", vbReadOnly

    out = "delete" & Mid$(Wide("wideCase", root & "\A.TXT", root & "\a.txt"), 2)
    out = out & Ansi("ansi", root & "\b.txt", root & "\b.txt")
    out = out & Wide("missingFile", root & "\none.txt", "")
    out = out & Ansi("missingFileAnsi", root & "\none.txt", "")
    out = out & Wide("readOnly", root & "\ro.txt", root & "\ro.txt")
    out = out & Wide("missingFolder", root & "\NoFolder\x.txt", "")
    out = out & Wide("folder", root & "\Sub", root & "\Sub")
    out = out & Wide("wildcard", root & "\w*.txt", root & "\w1.txt")
    out = out & Wide("empty", "", "")
    out = out & Ansi("emptyAnsi", "", "")
    out = out & Wide("trailingSlash", root & "\w1.txt\", root & "\w1.txt")
    out = out & Wide("relative", "shm1decl3-none.txt", "")
    n = FreeFile
    Open root & "\open.txt" For Input As #n
    out = out & Wide("openInput", root & "\open.txt", root & "\open.txt")
    Close #n
    out = out & Wide("afterClose", root & "\open.txt", root & "\open.txt")

    out = out & "|guid" & Mid$(Guid("iidUpper", "{00020400-0000-0000-C000-000000000046}", False), 2)
    out = out & Guid("iidLower", "{0d452ee1-e08f-101a-852e-02608c4d0bb4}", False)
    out = out & Guid("clsidLower", "{0d452ee1-e08f-101a-852e-02608c4d0bb4}", True)
    out = out & Guid("iidUnbraced", "00020400-0000-0000-C000-000000000046", False)
    out = out & Guid("clsidUnbraced", "00020400-0000-0000-C000-000000000046", True)
    out = out & Guid("iidShort", "{00020400-0000-0000-C000-0000000000}", False)
    out = out & Guid("iidBadHex", "{0002040G-0000-0000-C000-000000000046}", False)
    out = out & Guid("iidSpaces", " {00020400-0000-0000-C000-000000000046}", False)
    out = out & Guid("iidEmpty", "", False)
    out = out & Guid("clsidEmpty", "", True)
    out = out & Guid("iidProgId", "Scripting.Dictionary", False)
    out = out & Guid("clsidProgId", "Scripting.Dictionary", True)
    out = out & Guid("clsidProgIdVersioned", "Scripting.Dictionary.1", True)
    out = out & Guid("clsidProgIdMissing", "Shm1.NoSuchProgId", True)

    On Error Resume Next
    SetAttr root & "\ro.txt", vbNormal
    Kill root & "\*.*"
    RmDir root & "\Sub"
    RmDir root
    Main = out
End Function
