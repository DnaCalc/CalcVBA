Option Explicit
' dc-8svfs.7 (shm1): CryptBinaryToStringW/CryptStringToBinaryW with CRYPT_STRING_BASE64 where the
' Win32 reference leaves the answer open: line breaks without CRYPT_STRING_NOCRLF, empty input,
' short buffers, other characters and missing padding, out-parameters after a size query, and
' LastDllError (SetLastError 5 precedes each call). No files, no registry.
Private Declare PtrSafe Function CryptBinaryToStringW Lib "crypt32" (ByRef pbBinary As Byte, ByVal cbBinary As Long, ByVal dwFlags As Long, ByVal pszString As LongPtr, ByRef pcchString As Long) As Long
Private Declare PtrSafe Function CryptStringToBinaryW Lib "crypt32" (ByVal pszString As LongPtr, ByVal cchString As Long, ByVal dwFlags As Long, ByRef pbBinary As Byte, ByRef pcbBinary As Long, ByRef pdwSkip As Long, ByRef pdwFlags As Long) As Long
Private Declare PtrSafe Function CryptStringSize Lib "crypt32" Alias "CryptStringToBinaryW" (ByVal pszString As LongPtr, ByVal cchString As Long, ByVal dwFlags As Long, ByVal pbBinary As LongPtr, ByRef pcbBinary As Long, ByRef pdwSkip As Long, ByRef pdwFlags As Long) As Long
Private Declare PtrSafe Sub SetLastError Lib "kernel32" (ByVal dwErrCode As Long)

Private Const BASE64 As Long = 1
Private Const NOCRLF As Long = &H40000000
Private Const NOCR As Long = &H80000000

Private Function Shown(ByVal s As String) As String
    Shown = Replace(Replace(Replace(s, vbCr, "\r"), vbLf, "\n"), vbNullChar, "\0")
End Function

Private Function Bytes(ByVal count As Long) As Byte()
    Dim b() As Byte, i As Long
    ReDim b(0 To IIf(count > 0, count - 1, 0))
    For i = 0 To UBound(b): b(i) = (i * 7 + 1) And 255: Next
    Bytes = b
End Function

' Encode `count` bytes: the size query's r:n:LastDllError, then the call's r:n:LastDllError and text.
Private Function Encode(ByVal label As String, ByVal count As Long, ByVal flags As Long, ByVal shortBy As Long) As String
    Dim b() As Byte, n As Long, r As Long, s As String
    On Error Resume Next
    b = Bytes(count)
    SetLastError 5
    r = CryptBinaryToStringW(b(0), count, flags, 0, n)
    Encode = "," & label & "=" & r & ":" & n & ":" & Err.LastDllError
    If n > 0 Then
        s = String$(n + 4, "#")
        n = n - shortBy
        SetLastError 5
        r = CryptBinaryToStringW(b(0), count, flags, StrPtr(s), n)
        Encode = Encode & "/" & r & ":" & n & ":" & Err.LastDllError & ":" & Shown(s)
    End If
    If Err.Number <> 0 Then Encode = Encode & ":E" & Err.Number
End Function

' Decode `text` (cchString 0): the size query's r:n:skip:flags:LastDllError, then the call's
' r:n:skip:flags:LastDllError and the bytes written as hex (a buffer of `room` bytes filled with FF).
Private Function Decode(ByVal label As String, ByVal text As String, ByVal room As Long) As String
    Dim d(0 To 63) As Byte, n As Long, r As Long, skip As Long, used As Long, i As Long, hexed As String
    On Error Resume Next
    For i = 0 To 63: d(i) = 255: Next
    skip = 7: used = 7
    SetLastError 5
    r = CryptStringSize(StrPtr(text), 0, BASE64, 0, n, skip, used)
    Decode = "," & label & "=" & r & ":" & n & ":" & skip & ":" & used & ":" & Err.LastDllError
    skip = 7: used = 7: n = room
    SetLastError 5
    r = CryptStringToBinaryW(StrPtr(text), 0, BASE64, d(0), n, skip, used)
    For i = 0 To 7: hexed = hexed & Right$("0" & Hex$(d(i)), 2): Next
    Decode = Decode & "/" & r & ":" & n & ":" & skip & ":" & used & ":" & Err.LastDllError & ":" & hexed
    If Err.Number <> 0 Then Decode = Decode & ":E" & Err.Number
End Function

Public Function Main() As String
    Dim out As String
    out = "b64" & Encode("nocrlf13", 13, BASE64 Or NOCRLF, 0)
    out = out & Encode("crlf13", 13, BASE64, 0)
    out = out & Encode("crlf48", 48, BASE64, 0)
    out = out & Encode("crlf49", 49, BASE64, 0)
    out = out & Encode("crlf100", 100, BASE64, 0)
    out = out & Encode("nocr49", 49, BASE64 Or NOCR, 0)
    out = out & Encode("empty", 0, BASE64 Or NOCRLF, 0)
    out = out & Encode("short1", 13, BASE64 Or NOCRLF, 1)
    out = out & Encode("short2", 13, BASE64 Or NOCRLF, 2)
    out = out & Decode("good", "SGVsbG8=", 8)
    out = out & Decode("exact", "SGVsbG8=", 5)
    out = out & Decode("shortRoom", "SGVsbG8=", 3)
    out = out & Decode("crlf", "SGVs" & vbCrLf & "bG8=" & vbCrLf, 8)
    out = out & Decode("space", "SGVs bG8=", 8)
    out = out & Decode("tab", "SGVs" & vbTab & "bG8=", 8)
    out = out & Decode("noPadding", "SGVsbG8", 8)
    out = out & Decode("oneMissing", "SGVsbG", 8)
    out = out & Decode("nonCanonical", "Zh==", 8)
    out = out & Decode("badChar", "Zm-v", 8)
    out = out & Decode("urlSafe", "_-8=", 8)
    out = out & Decode("innerPad", "Zg==Zg==", 8)
    out = out & Decode("emptyText", "", 8)
    Main = out
End Function
