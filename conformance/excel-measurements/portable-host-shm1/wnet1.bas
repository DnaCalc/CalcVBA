Option Explicit
' dc-8svfs.7 (shm1): WNetGetConnectionW where the Win32 reference leaves the answer open. CalcVBA
' answers ERROR_NOT_CONNECTED (2250) for "X:" on a mapped drive (all its drives are local) and
' refuses other names. Each row: the return, the length variable after the call, whether the
' buffer was left alone, and LastDllError (SetLastError 5 precedes each call). The unused row
' picks the last letter from Z down that Dir cannot read. Touches no files.
Private Declare PtrSafe Function WNetGetConnectionW Lib "mpr.dll" (ByVal lpszLocalName As LongPtr, ByVal lpszRemoteName As LongPtr, cbRemoteName As Long) As Long
Private Declare PtrSafe Sub SetLastError Lib "kernel32" (ByVal dwErrCode As Long)

Private Function Raised() As String
    If Err.Number <> 0 Then Raised = ":E" & Err.Number
    Err.Clear
End Function

Private Function Connection(ByVal label As String, ByVal name As String) As String
    Dim buffer As String, size As Long, r As Long
    On Error Resume Next
    buffer = String$(260, "x")
    size = 260
    SetLastError 5
    r = -7
    r = WNetGetConnectionW(StrPtr(name), StrPtr(buffer), size)
    Connection = "," & label & "=" & r & ":" & size & ":" & (buffer = String$(260, "x")) & ":" & Err.LastDllError & Raised()
End Function

Private Function UnusedLetter() As String
    Dim code As Long, probe As String
    On Error Resume Next
    For code = Asc("Z") To Asc("D") Step -1
        Err.Clear
        probe = Dir$(Chr$(code) & ":\", vbDirectory)
        If Err.Number <> 0 Then
            UnusedLetter = Chr$(code)
            Err.Clear
            Exit Function
        End If
    Next
    Err.Clear
End Function

Public Function Main() As String
    Dim out As String, drive As String, unused As String
    drive = Left$(Environ$("TEMP"), 2)
    out = "wnet1,tempDrive=" & (drive Like "[A-Z]:")
    out = out & Connection("drive", drive)
    out = out & Connection("lower", LCase$(drive))
    out = out & Connection("slash", drive & "\")
    out = out & Connection("letter", Left$(drive, 1))
    unused = UnusedLetter()
    out = out & ",unusedFound=" & (unused <> "")
    If unused <> "" Then out = out & Connection("unused", unused & ":")
    out = out & Connection("unc", "\\localhost\C$")
    out = out & Connection("empty", "")
    Main = out
End Function
