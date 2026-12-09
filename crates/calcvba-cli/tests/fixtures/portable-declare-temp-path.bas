Option Explicit

Private Declare PtrSafe Function GetTempPath Lib "kernel32" Alias "GetTempPathA" (ByVal nBufferLength As Long, ByVal lpBuffer As String) As Long

Public Sub Main()
    Dim buffer As String, r As Long, expected As String
    expected = Environ$("TMP")
    If Right$(expected, 1) <> "\" Then expected = expected & "\"
    buffer = String$(260, "x")
    r = GetTempPath(Len(buffer), buffer)
    Debug.Print r = Len(expected), Left$(buffer, r) = expected, Asc(Mid$(buffer, r + 1, 1)), expected Like "[A-Z]:\*"
    buffer = String$(r, "x")
    Debug.Print GetTempPath(Len(buffer), buffer) = r + 1, GetTempPath(0, vbNullString) = r + 1
End Sub
