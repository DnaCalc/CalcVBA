Option Explicit
Private Declare PtrSafe Function GetShortPathNameW Lib "kernel32" (ByVal name As LongPtr, ByVal buffer As LongPtr, ByVal capacity As Long) As Long

Private Sub CreateFile(ByVal path As String)
    Dim f As Integer
    f = FreeFile
    Open path For Output As #f
    Print #f, "probe"
    Close #f
End Sub

Private Function ShortName(ByVal path As String) As String
    Dim buffer As String, n As Long, e As Long
    buffer = String$(512, "#")
    n = GetShortPathNameW(StrPtr(path), StrPtr(buffer), Len(buffer))
    e = Err.LastDllError
    If n > 0 And n < Len(buffer) Then
        buffer = Left$(buffer, n)
        ShortName = Mid$(buffer, InStrRev(buffer, "\") + 1)
    Else
        ShortName = "ERR " & n & ":" & e
    End If
End Function

Public Function Main() As String
    Dim root As String, answer As String
    Dim i As Long, names(1 To 4) As String
    root = Environ$("TEMP") & "\CalcVbaSmc8ShortAliases"
    MkDir root
    For i = 1 To 4
        names(i) = root & "\Long File Nam" & i & ".text"
        CreateFile names(i)
        answer = answer & i & "=" & ShortName(names(i)) & vbLf
    Next
    Kill names(2)
    CreateFile names(2)
    For i = 1 To 4
        answer = answer & "after " & i & "=" & ShortName(names(i)) & vbLf
        Kill names(i)
    Next
    RmDir root
    Main = answer
End Function
