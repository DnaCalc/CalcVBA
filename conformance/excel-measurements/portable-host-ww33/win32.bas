Option Explicit
Private Declare PtrSafe Function GetUserNameW Lib "advapi32.dll" (ByVal lpBuffer As LongPtr, ByRef nSize As Long) As Long
Private Declare PtrSafe Function GetComputerNameW Lib "kernel32.dll" (ByVal lpBuffer As LongPtr, ByRef nSize As Long) As Long
Private Declare PtrSafe Function GetTempPathW Lib "kernel32.dll" (ByVal nBufferLength As Long, ByVal lpBuffer As LongPtr) As Long
Private Declare PtrSafe Function MultiByteToWideChar Lib "kernel32.dll" (ByVal cp As Long, ByVal fl As Long, ByVal s As LongPtr, ByVal n As Long, ByVal w As LongPtr, ByVal wn As Long) As Long
Private Declare PtrSafe Function WideCharToMultiByte Lib "kernel32.dll" (ByVal cp As Long, ByVal fl As Long, ByVal w As LongPtr, ByVal wn As Long, ByVal s As LongPtr, ByVal n As Long, ByVal d As LongPtr, ByVal u As LongPtr) As Long
Private Declare PtrSafe Function GetTimeZoneInformation Lib "kernel32.dll" (ByRef tz As Any) As Long
Public Function Main() As String
    Dim out As String, n As Long, r As Long, b() As Byte, buf As String
    buf = String$(256, vbNullChar): n = 256
    r = GetUserNameW(StrPtr(buf), n)
    out = "UserNameW r=" & r & " n=" & n & " len(name)=" & Len(Left$(buf, InStr(buf, vbNullChar) - 1)) & " nameMatches=" & (Left$(buf, InStr(buf, vbNullChar) - 1) = Environ$("USERNAME"))
    buf = String$(64, vbNullChar): n = 64
    r = GetComputerNameW(StrPtr(buf), n)
    out = out & "|ComputerNameW r=" & r & " n=" & n & " matches=" & (Left$(buf, n) = Environ$("COMPUTERNAME"))
    buf = String$(5, vbNullChar): n = 5
    r = GetUserNameW(StrPtr(buf), n)
    out = out & "|UserNameShort r=" & r & " n=" & n & " dll=" & Err.LastDllError
    buf = String$(260, vbNullChar)
    r = GetTempPathW(260, StrPtr(buf))
    out = out & "|TempPathW r=" & r & " dll=" & Err.LastDllError & " path=" & Left$(buf, r)
    r = GetTempPathW(2, StrPtr(buf))
    out = out & "|TempPathShort r=" & r & " dll=" & Err.LastDllError
    ReDim b(0 To 3): b(0) = 72: b(1) = 195: b(2) = 164: b(3) = 0
    Dim w As String: w = String$(10, vbNullChar)
    r = MultiByteToWideChar(65001, 0, VarPtr(b(0)), 3, StrPtr(w), 10)
    out = out & "|MB2WC utf8 r=" & r & " dll=" & Err.LastDllError & " w=" & AscW(Mid$(w, 1, 1)) & "," & AscW(Mid$(w, 2, 1)) & "," & AscW(Mid$(w, 3, 1))
    ReDim b(0 To 3): b(0) = 72: b(1) = 228: b(2) = 0: b(3) = 0
    w = String$(10, vbNullChar)
    r = MultiByteToWideChar(1252, 0, VarPtr(b(0)), 2, StrPtr(w), 10)
    out = out & "|MB2WC 1252 r=" & r & " w=" & AscW(Mid$(w, 2, 1))
    r = MultiByteToWideChar(65001, 0, VarPtr(b(0)), 2, StrPtr(w), 10)
    out = out & "|MB2WC invalid-utf8 r=" & r & " dll=" & Err.LastDllError
    r = MultiByteToWideChar(65001, 8, VarPtr(b(0)), 2, StrPtr(w), 10)
    out = out & "|MB2WC invalid-utf8 ERR_INVALID_CHARS r=" & r & " dll=" & Err.LastDllError
    r = MultiByteToWideChar(9999999, 0, VarPtr(b(0)), 2, StrPtr(w), 10)
    out = out & "|MB2WC badcp r=" & r & " dll=" & Err.LastDllError
    Dim o(0 To 9) As Byte
    w = "H" & ChrW(228) & ChrW(8364)
    r = WideCharToMultiByte(65001, 0, StrPtr(w), 3, VarPtr(o(0)), 10, 0, 0)
    out = out & "|WC2MB utf8 r=" & r & " bytes=" & o(0) & "," & o(1) & "," & o(2) & "," & o(3) & "," & o(4) & "," & o(5)
    r = WideCharToMultiByte(1252, 0, StrPtr(w), 3, VarPtr(o(0)), 10, 0, 0)
    out = out & "|WC2MB 1252 r=" & r & " bytes=" & o(0) & "," & o(1) & "," & o(2)
    out = out & "|ACP chr(228)=" & Asc(Chr(228)) & " AscEuro=" & Asc(Chr(128)) & " StrConvFromUni=" & AscB(MidB(StrConv(ChrW(228), vbFromUnicode), 1, 1))
    Dim tz(0 To 171) As Byte
    r = GetTimeZoneInformation(tz(0))
    out = out & "|TZ r=" & r & " bias=" & (CLng(tz(0)) + 256& * tz(1) + 65536 * tz(2) + 16777216 * (tz(3) And 127)) & " std=" & Left$(StrConv(MidB(tz, 5, 64), vbUnicode), 12)
    Main = out
End Function
