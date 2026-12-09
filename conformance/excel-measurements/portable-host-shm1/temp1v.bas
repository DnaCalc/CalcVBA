Option Explicit
' vbe2 variant of shm1's temp1.bas (see shm1-answers.md): only the lines marked vbe2 differ.
' dc-8svfs.7 (shm1): GetTempPathA where the Win32 reference leaves the answer open: LastDllError
' after success, what a buffer one byte short (no room for the terminator) and a NULL buffer with
' a nonzero size return, and whether a short buffer is written. Prints comparisons with
' Environ$("TMP") only, never the path. SetLastError 5 precedes each call. Touches no files.
Private Declare PtrSafe Function GetTempPath Lib "kernel32" Alias "GetTempPathA" (ByVal nBufferLength As Long, ByVal lpBuffer As String) As Long
Private Declare PtrSafe Sub SetLastError Lib "kernel32" (ByVal dwErrCode As Long)

Private Function Raised() As String
    If Err.Number <> 0 Then Raised = ":E" & Err.Number
    Err.Clear
End Function

Public Function Main() As String
    Dim out As String, buffer As String, r As Long, expected As String, n As Long
    On Error Resume Next
    expected = Environ$("TMP")
    If Right$(expected, 1) <> "\" Then expected = expected & "\"
    n = Len(expected)
    buffer = String$(300, "x")
    SetLastError 5
    r = -7
    r = GetTempPath(Len(buffer), buffer)
    out = "temp1,full=" & (r - n) & ":" & Err.LastDllError & ":" & (Left$(buffer, n) = expected) & Raised()
    buffer = String$(n, "x")
    SetLastError 5
    r = -7
    r = GetTempPath(Len(buffer), buffer)
    out = out & ",noTerminator=" & (r - n) & ":" & Err.LastDllError & ":" & (buffer = String$(n, "x")) & Raised()
    buffer = String$(3, "x")
    SetLastError 5
    r = -7
    r = GetTempPath(Len(buffer), buffer)
    out = out & ",short=" & (r - n) & ":" & Err.LastDllError & ":" & (buffer = "xxx") & Raised()
    SetLastError 5
    r = -7
    r = GetTempPath(0, vbNullString)
    out = out & ",nullZero=" & (r - n) & ":" & Err.LastDllError & Raised()
    SetLastError 5
    r = -7
    r = -99 ' vbe2: GetTempPathA(50, NULL) removed (writes through a NULL buffer: Excel exited)
    out = out & ",nullSized=" & (r - n) & ":" & Err.LastDllError & Raised()
    Main = out
End Function

Public Function ProbeNativeExports() As String
    ProbeNativeExports = Main()
End Function
