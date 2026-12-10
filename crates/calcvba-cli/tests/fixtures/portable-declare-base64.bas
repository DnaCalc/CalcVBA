Option Explicit

Private Declare PtrSafe Function CryptBinaryToStringW Lib "crypt32" (ByRef pbBinary As Byte, ByVal cbBinary As Long, ByVal dwFlags As Long, ByVal pszString As LongPtr, ByRef pcchString As Long) As Long
Private Declare PtrSafe Function CryptStringToBinaryW Lib "Crypt32.dll" (ByVal pszString As LongPtr, ByVal cchString As Long, ByVal dwFlags As Long, ByVal pbBinary As LongPtr, ByRef pcbBinary As Long, ByRef pdwSkip As Long, ByRef pdwFlags As Long) As Long
Private Declare PtrSafe Function Base64Decode Lib "CRYPT32.DLL" Alias "CryptStringToBinaryW" (ByVal pszString As LongPtr, ByVal cchString As Long, ByVal dwFlags As Long, ByRef pbBinary As Byte, ByRef pcbBinary As Long, ByVal pdwSkip As LongPtr, ByVal pdwFlags As LongPtr) As Long

Private Const CRYPT_STRING_BASE64 As Long = 1
Private Const CRYPT_STRING_NOCRLF As Long = &H40000000

Public Sub Main()
    Dim b() As Byte, d() As Byte, n As Long, r As Long, s As String, out As String
    Dim skip As Long, flags As Long, i As Long, same As Boolean
    b = StrConv("Hello, World!", vbFromUnicode)
    r = CryptBinaryToStringW(b(0), UBound(b) + 1, CRYPT_STRING_BASE64 Or CRYPT_STRING_NOCRLF, 0, n)
    out = r & "|" & n
    s = String$(n - 1, 0)
    r = CryptBinaryToStringW(b(0), UBound(b) + 1, CRYPT_STRING_BASE64 Or CRYPT_STRING_NOCRLF, StrPtr(s), n)
    out = out & "|" & r & "|" & n & "|" & s
    skip = 7: flags = 7: n = 0
    r = CryptStringToBinaryW(StrPtr(s), 0, CRYPT_STRING_BASE64, 0, n, skip, flags)
    out = out & "|" & r & "|" & n & "|" & skip & "|" & flags
    ReDim d(0 To n - 1)
    r = CryptStringToBinaryW(StrPtr(s), Len(s), CRYPT_STRING_BASE64, VarPtr(d(0)), n, skip, flags)
    out = out & "|" & r & "|" & n & "|" & StrConv(d, vbUnicode)
    Debug.Print out

    ReDim b(0 To 255)
    For i = 0 To 255: b(i) = i: Next
    n = 0
    r = CryptBinaryToStringW(b(0), 256, CRYPT_STRING_BASE64 Or CRYPT_STRING_NOCRLF, 0, n)
    s = String$(n - 1, 0)
    r = CryptBinaryToStringW(b(0), 256, CRYPT_STRING_BASE64 Or CRYPT_STRING_NOCRLF, StrPtr(s), n)
    out = n & "|" & Left$(s, 8) & "|" & Right$(s, 8)
    ReDim d(0 To 299)
    n = 300
    r = Base64Decode(StrPtr(s), 0, CRYPT_STRING_BASE64, d(0), n, 0, 0)
    same = True
    For i = 0 To 255
        If d(i) <> i Then same = False
    Next
    out = out & "|" & r & "|" & n & "|" & same
    n = 3
    r = Base64Decode(StrPtr("SGVsbG8="), 4, CRYPT_STRING_BASE64, d(0), n, 0, 0)
    out = out & "|" & r & "|" & n & "|" & Chr$(d(0)) & Chr$(d(1)) & Chr$(d(2))
    Debug.Print out

    On Error Resume Next
    n = 0
    r = CryptBinaryToStringW(b(0), 3, CRYPT_STRING_BASE64, 0, n)
    out = r & " " & n & " " & (Err.Number <> 0)
    s = "SGVsbG8="
    n = 1
    r = Base64Decode(StrPtr(s), 0, CRYPT_STRING_BASE64, d(0), n, 0, 0)
    out = out & "|" & r & " " & n & " " & Err.LastDllError & " " & (Err.Number <> 0)
    s = "SGV sbG8="
    n = 10
    r = Base64Decode(StrPtr(s), 0, CRYPT_STRING_BASE64, d(0), n, 0, 0)
    out = out & "|" & r & " " & n & " " & (Err.Number <> 0)
    s = "SGVsb"
    r = Base64Decode(StrPtr(s), 0, CRYPT_STRING_BASE64, d(0), n, 0, 0)
    out = out & "|" & r & " " & n & " " & Chr$(d(0)) & Chr$(d(1)) & Chr$(d(2)) & Chr$(d(3)) & " " & (Err.Number <> 0)
    Debug.Print out
End Sub
