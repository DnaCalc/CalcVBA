Option Explicit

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

Private Sub Touch(ByVal name As String)
    Dim f As Integer
    f = FreeFile
    Open root & "\" & name For Output As #f
    Print #f, name
    Close #f
End Sub

Private Function FoundName(ByRef d As WIN32_FIND_DATA) As String
    FoundName = Left$(d.cFileName, InStr(d.cFileName & vbNullChar, vbNullChar) - 1)
End Function

Private Function AfterCalls(ByVal length As Long, ByVal width As Long, ByVal calls As Long) As Boolean
    Dim d As WIN32_FIND_DATA, h As LongPtr, n As Long, i As Long
    On Error Resume Next
    Kill root & "\*.txt"
    On Error GoTo 0
    For i = 1 To length
        Touch "f" & Format$(i, "0000") & String$(width, "x") & ".txt"
    Next
    h = FindFirstFile(root & "\*.txt", d)
    If h = -1 Then Err.Raise 5
    For i = 1 To calls
        n = FindNextFile(h, d)
        If n = 0 Then Err.Raise 5
    Next
    Touch "z-new.txt"
    Do While FindNextFile(h, d) <> 0
        If FoundName(d) = "z-new.txt" Then AfterCalls = True
    Loop
    n = FindClose(h)
End Function

Public Function Main() As String
    Dim width As Variant, n As Long, out As String
    root = Environ$("TEMP") & "\CalcVbaSmc8FindBlocks"
    MkDir root
    For Each width In Array(0, 20, 80)
        out = out & CStr(width) & "="
        For n = 1 To 45
            If AfterCalls(n, CLng(width), Abs(n > 1)) Then
                out = out & CStr(n) & ","
            End If
        Next n
        out = out & vbLf
    Next
    out = out & "oneBeforeNext=" & AfterCalls(1, 0, 0) & ",twoBeforeNext=" & AfterCalls(2, 0, 0)
    Kill root & "\*.txt"
    RmDir root
    Main = out
End Function
