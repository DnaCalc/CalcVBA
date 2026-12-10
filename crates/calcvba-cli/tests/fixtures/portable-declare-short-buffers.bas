Option Explicit
Private Declare PtrSafe Function GetShortPathNameW Lib "kernel32" (ByVal name As LongPtr, ByVal buffer As LongPtr, ByVal capacity As Long) As Long

Private Sub CreateFile(ByVal path As String)
    Dim f As Integer
    f = FreeFile
    Open path For Output As #f
    Print #f, "probe"
    Close #f
End Sub

Private Function BufferWidths(ByVal root As String, ByVal name As String) As String
    Dim path As String, buffer As String, n As Long, r As Long, total As Long, i As Long, written As Long, result As String
    path = root & "\" & name
    CreateFile path
    total = GetShortPathNameW(StrPtr(path), 0, 0)
    For n = 0 To total + 1
        buffer = String$(total + 2, "#")
        r = GetShortPathNameW(StrPtr(path), StrPtr(buffer), n)
        written = 0
        For i = 1 To Len(buffer)
            If Mid$(buffer, i, 1) <> "#" Then written = i
        Next i
        result = result & n & ":" & r & ":" & written & ":" & Hex$(AscW(Mid$(buffer, IIf(written > 0, written, 1), 1))) & vbLf
    Next n
    Kill path
    BufferWidths = name & vbLf & result
End Function

Public Function Main() As String
    Dim root As String
    root = Environ$("TEMP") & "\CalcVbaSmc8ShortChecksum"
    MkDir root
    Main = BufferWidths(root, "b.txt") & BufferWidths(root, "Long File Name.text")
    RmDir root
End Function
