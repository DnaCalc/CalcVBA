Private Declare PtrSafe Function GetEnvironmentVariableW Lib "kernel32" (ByVal lpName As LongPtr, ByVal lpBuffer As LongPtr, ByVal nSize As Long) As Long

Sub Main()
    Dim buffer As String, n As Long, required As Long, short As Long, missing As Long, expected As String
    expected = Environ$("USERNAME")
    required = GetEnvironmentVariableW(StrPtr("username"), 0, 0)
    buffer = String$(2, "x")
    short = GetEnvironmentVariableW(StrPtr("USERNAME"), StrPtr(buffer), 2)
    buffer = String$(Len(expected) + 1, "x")
    n = GetEnvironmentVariableW(StrPtr("UserName"), StrPtr(buffer), Len(buffer))
    Debug.Print (required = Len(expected) + 1) & "|" & (short = required Or Len(expected) < 2) & "|" & (n = Len(expected)) & "|" & (Left$(buffer, n) = expected) & "|" & AscW(Mid$(buffer, n + 1, 1))
    missing = GetEnvironmentVariableW(StrPtr("CALCVBA_NO_SUCH_VARIABLE"), StrPtr(buffer), Len(buffer))
    Debug.Print missing & "|" & Err.LastDllError
End Sub
