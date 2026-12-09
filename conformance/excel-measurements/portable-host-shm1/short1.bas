Option Explicit
' dc-8svfs.7 (shm1): GetShortPathNameW where the Win32 reference leaves the answer open. CalcVBA
' keeps no short names, so it returns the long path as given, and refuses a missing entry or a
' spelling whose case differs from the entry's. Each row prints the answer below the scratch
' folder's own short path (so the user's folder names are not printed), its length or the size
' returned, and LastDllError (SetLastError 5 precedes each call). Works in a scratch folder under
' %TEMP% and removes it.
Private Declare PtrSafe Function GetShortPathNameW Lib "kernel32" (ByVal lpszLongPath As LongPtr, ByVal lpszShortPath As LongPtr, ByVal cchBuffer As Long) As Long
Private Declare PtrSafe Sub SetLastError Lib "kernel32" (ByVal dwErrCode As Long)

Private root As String
Private shortRoot As String

Private Sub Touch(ByVal name As String)
    Dim f As Integer
    f = FreeFile
    Open root & "\" & name For Output As #f
    Close #f
End Sub

Private Function Raised() As String
    If Err.Number <> 0 Then Raised = ":E" & Err.Number
    Err.Clear
End Function

Private Function Short(ByVal label As String, ByVal path As String) As String
    Dim buffer As String, r As Long, answer As String
    On Error Resume Next
    buffer = String$(600, "x")
    SetLastError 5
    r = -7
    r = GetShortPathNameW(StrPtr(path), StrPtr(buffer), Len(buffer))
    Short = "," & label & "=" & r & ":" & Err.LastDllError & Raised()
    If r > 0 And r < Len(buffer) Then
        answer = Left$(buffer, r)
        If Left$(answer, Len(shortRoot)) = shortRoot Then
            Short = Short & ":[" & Mid$(answer, Len(shortRoot) + 1) & "]"
        Else
            Short = Short & ":outside"
        End If
    End If
End Function

Private Function EndsAt(ByVal buffer As String, ByVal r As Long) As String
    If r >= 0 And r < Len(buffer) Then EndsAt = CStr(AscW(Mid$(buffer, r + 1, 1)) = 0) Else EndsAt = "none"
End Function

Public Function Main() As String
    Dim out As String, buffer As String, r As Long
    root = Environ$("TEMP")
    If Right$(root, 1) = "\" Then root = Left$(root, Len(root) - 1)
    root = root & "\shm1short1"
    On Error Resume Next
    Kill root & "\*.*"
    RmDir root & "\Long Folder Name"
    RmDir root
    On Error GoTo 0
    MkDir root
    MkDir root & "\Long Folder Name"
    Touch "b.txt"
    Touch "Long File Name.text"
    On Error Resume Next
    buffer = String$(600, "x")
    r = GetShortPathNameW(StrPtr(root), StrPtr(buffer), Len(buffer))
    shortRoot = Left$(buffer, r)
    out = "short1,root=" & (r > 0) & ":" & (UCase$(shortRoot) = UCase$(root)) & Raised()

    out = out & Short("plain", root & "\b.txt")
    out = out & Short("upper", root & "\B.TXT")
    out = out & Short("long", root & "\Long File Name.text")
    out = out & Short("longLower", root & "\long file name.text")
    out = out & Short("folder", root & "\Long Folder Name")
    out = out & Short("folderSlash", root & "\Long Folder Name\")
    out = out & Short("missing", root & "\none.txt")
    out = out & Short("missingFolder", root & "\No\none.txt")
    out = out & Short("dotDot", root & "\Long Folder Name\..\b.txt")
    out = out & Short("double", root & "\\b.txt")
    out = out & Short("trailingDot", root & "\b.txt.")
    out = out & Short("forward", root & "/b.txt")
    out = out & Short("relative", "b.txt")
    out = out & Short("empty", "")

    SetLastError 5
    r = -7
    r = GetShortPathNameW(StrPtr(root & "\b.txt"), 0, 0)
    out = out & ",nullZero=" & (r - Len(shortRoot)) & ":" & Err.LastDllError & Raised()
    SetLastError 5
    r = -7
    r = GetShortPathNameW(StrPtr(root & "\b.txt"), 0, 50)
    out = out & ",nullSized=" & (r - Len(shortRoot)) & ":" & Err.LastDllError & Raised()
    buffer = String$(Len(shortRoot) + 6, "x")
    SetLastError 5
    r = -7
    r = GetShortPathNameW(StrPtr(root & "\b.txt"), StrPtr(buffer), Len(buffer))
    out = out & ",exact=" & (r - Len(shortRoot)) & ":" & Err.LastDllError & ":" & (Left$(buffer, 1) = "x") & Raised()
    buffer = String$(Len(shortRoot) + 7, "x")
    SetLastError 5
    r = -7
    r = GetShortPathNameW(StrPtr(root & "\b.txt"), StrPtr(buffer), Len(buffer))
    out = out & ",fits=" & (r - Len(shortRoot)) & ":" & Err.LastDllError & ":" & EndsAt(buffer, r) & Raised()

    Kill root & "\*.*"
    RmDir root & "\Long Folder Name"
    RmDir root
    Main = out & Raised()
End Function
