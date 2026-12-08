Option Explicit
' dc-8svfs.7 (shm1): the kernel32 time-zone family. Rows marked (rule) use a structure the
' probe builds, so their answers do not depend on the PC's time zone; rows marked (host) read it.
Private Type SYSTEMTIME
    wYear As Integer
    wMonth As Integer
    wDayOfWeek As Integer
    wDay As Integer
    wHour As Integer
    wMinute As Integer
    wSecond As Integer
    wMilliseconds As Integer
End Type
Private Type TIME_ZONE_INFORMATION
    Bias As Long
    StandardName(0 To 31) As Integer
    StandardDate As SYSTEMTIME
    StandardBias As Long
    DaylightName(0 To 31) As Integer
    DaylightDate As SYSTEMTIME
    DaylightBias As Long
End Type
Private Declare PtrSafe Sub GetSystemTime Lib "kernel32" (lpSystemTime As SYSTEMTIME)
Private Declare PtrSafe Sub GetLocalTime Lib "kernel32" (lpSystemTime As SYSTEMTIME)
Private Declare PtrSafe Function GetTimeZoneInformation Lib "kernel32" (lpTimeZoneInformation As TIME_ZONE_INFORMATION) As Long
Private Declare PtrSafe Function SystemTimeToTzSpecificLocalTime Lib "kernel32" (lpTimeZoneInformation As TIME_ZONE_INFORMATION, lpUniversalTime As SYSTEMTIME, lpLocalTime As SYSTEMTIME) As Long
Private Declare PtrSafe Function TzSpecificLocalTimeToSystemTime Lib "kernel32" (lpTimeZoneInformation As TIME_ZONE_INFORMATION, lpLocalTime As SYSTEMTIME, lpUniversalTime As SYSTEMTIME) As Long
Private Declare PtrSafe Function UtcToHostLocal Lib "kernel32" Alias "SystemTimeToTzSpecificLocalTime" (ByVal lpTimeZoneInformation As LongPtr, lpUniversalTime As SYSTEMTIME, lpLocalTime As SYSTEMTIME) As Long
Private Declare PtrSafe Function HostLocalToUtc Lib "kernel32" Alias "TzSpecificLocalTimeToSystemTime" (ByVal lpTimeZoneInformation As LongPtr, lpLocalTime As SYSTEMTIME, lpUniversalTime As SYSTEMTIME) As Long
Private Declare PtrSafe Sub SetLastError Lib "kernel32" (ByVal dwErrCode As Long)
Private Declare PtrSafe Function GetLastError Lib "kernel32" () As Long

Public Function Main() As String
    Dim out As String, tzi As TIME_ZONE_INFORMATION, r As Long
    Dim us As TIME_ZONE_INFORMATION, eu As TIME_ZONE_INFORMATION, au As TIME_ZONE_INFORMATION
    Dim za As TIME_ZONE_INFORMATION, bad As TIME_ZONE_INFORMATION, abs1 As TIME_ZONE_INFORMATION
    Dim half As TIME_ZONE_INFORMATION, sb As TIME_ZONE_INFORMATION
    Dim st As SYSTEMTIME, st2 As SYSTEMTIME

    ' (host) the whole structure as hex bytes, and the result.
    r = GetTimeZoneInformation(tzi)
    out = "host r=" & r & " dll=" & Err.LastDllError & " bytes=" & HexOf(tzi)
    GetSystemTime st
    GetLocalTime st2
    out = out & "|clock utcDow=" & (st.wDayOfWeek = Weekday(DateSerial(st.wYear, st.wMonth, st.wDay)) - 1) & _
        " localNow=" & (Abs(DateDiff("s", DateSerial(st2.wYear, st2.wMonth, st2.wDay) + TimeSerial(st2.wHour, st2.wMinute, st2.wSecond), Now)) <= 2)
    ' (host) a null structure: fixed dates in January and July.
    out = out & "|nullJan " & Conv(0, 2026, 1, 15, 12, 0, 0, 0, True) & " " & Conv(0, 2026, 1, 15, 12, 0, 0, 0, False)
    out = out & "|nullJul " & Conv(0, 2026, 7, 15, 12, 0, 0, 0, True) & " " & Conv(0, 2026, 7, 15, 12, 0, 0, 0, False)

    us.Bias = 300: us.DaylightBias = -60
    SetRule us.DaylightDate, 3, 0, 2, 2: SetRule us.StandardDate, 11, 0, 1, 2
    eu.Bias = -60: eu.DaylightBias = -60
    SetRule eu.DaylightDate, 3, 0, 5, 2: SetRule eu.StandardDate, 10, 0, 5, 3
    au.Bias = -600: au.DaylightBias = -60
    SetRule au.DaylightDate, 10, 0, 1, 2: SetRule au.StandardDate, 4, 0, 1, 3
    za.Bias = -120
    ' (rule) the rows CalcVBA's CLI test asserts.
    out = out & "|us " & L(us, 2026, 3, 8, 6, 59, 59, 0) & " " & L(us, 2026, 3, 8, 7, 0, 0, 0) & " " & L(us, 2026, 11, 1, 5, 59, 59, 0) & " " & L(us, 2026, 11, 1, 6, 0, 0, 0) & " " & L(us, 2026, 1, 1, 3, 30, 15, 250)
    out = out & "|usUtc " & U(us, 2026, 7, 4, 12, 0, 0, 0) & " " & U(us, 2026, 1, 4, 12, 0, 0, 0) & " " & U(us, 2026, 3, 8, 1, 59, 59, 999) & " " & U(us, 2026, 11, 1, 2, 0, 0, 0)
    out = out & "|eu " & L(eu, 2026, 3, 29, 0, 59, 59, 0) & " " & L(eu, 2026, 3, 29, 1, 0, 0, 0) & " " & L(eu, 2026, 10, 25, 0, 59, 59, 0) & " " & L(eu, 2026, 10, 25, 1, 0, 0, 0)
    out = out & "|au " & L(au, 2026, 1, 15, 0, 0, 0, 0) & " " & L(au, 2026, 6, 15, 0, 0, 0, 0) & " " & L(au, 2026, 4, 4, 15, 59, 59, 0) & " " & L(au, 2026, 4, 4, 16, 0, 0, 0) & " " & U(au, 2026, 12, 25, 9, 0, 0, 0)
    out = out & "|za " & L(za, 2026, 6, 1, 22, 30, 0, 0) & " " & U(za, 2026, 1, 1, 1, 0, 0, 0)
    out = out & "|bad " & L(us, 2026, 2, 29, 0, 0, 0, 0) & " " & L(us, 2026, 13, 1, 0, 0, 0, 0)
    ' (rule) the hours the documentation leaves open: skipped and repeated local times.
    out = out & "|usSkipped " & U(us, 2026, 3, 8, 2, 0, 0, 0) & " " & U(us, 2026, 3, 8, 2, 30, 0, 0) & " " & U(us, 2026, 3, 8, 3, 0, 0, 0)
    out = out & "|usRepeated " & U(us, 2026, 11, 1, 0, 59, 59, 0) & " " & U(us, 2026, 11, 1, 1, 0, 0, 0) & " " & U(us, 2026, 11, 1, 1, 30, 0, 0) & " " & U(us, 2026, 11, 1, 1, 59, 59, 999)
    out = out & "|auSkipped " & U(au, 2026, 10, 4, 2, 30, 0, 0) & "|auRepeated " & U(au, 2026, 4, 5, 2, 30, 0, 0)
    ' (rule) year ends: a UTC time whose local time is in the other year, both hemispheres.
    out = out & "|yearEnd " & L(au, 2025, 12, 31, 13, 30, 0, 0) & " " & U(au, 2026, 1, 1, 5, 0, 0, 0) & " " & L(us, 2026, 1, 1, 2, 0, 0, 0) & " " & U(us, 2025, 12, 31, 22, 0, 0, 0)
    ' (rule) other years with the same relative rule.
    out = out & "|years " & L(us, 2024, 3, 10, 7, 0, 0, 0) & " " & L(us, 2027, 11, 7, 5, 30, 0, 0) & " " & L(eu, 2030, 3, 31, 1, 0, 0, 0)
    ' (rule) an absolute date rule (wYear set): in its year and in another.
    abs1 = us
    abs1.DaylightDate.wYear = 2026: abs1.DaylightDate.wDay = 8: abs1.DaylightDate.wDayOfWeek = 0
    abs1.StandardDate.wYear = 2026: abs1.StandardDate.wDay = 1: abs1.StandardDate.wDayOfWeek = 0
    out = out & "|absolute " & L(abs1, 2026, 7, 1, 12, 0, 0, 0) & " " & L(abs1, 2027, 7, 1, 12, 0, 0, 0) & " " & L(abs1, 2026, 1, 1, 12, 0, 0, 0)
    ' (rule) only one transition date given; StandardBias with and without daylight time.
    half = us: half.StandardDate.wMonth = 0
    out = out & "|halfStd " & L(half, 2026, 7, 1, 12, 0, 0, 0) & " " & L(half, 2026, 1, 1, 12, 0, 0, 0)
    half = us: half.DaylightDate.wMonth = 0
    out = out & "|halfDst " & L(half, 2026, 7, 1, 12, 0, 0, 0) & " " & L(half, 2026, 1, 1, 12, 0, 0, 0)
    sb = za: sb.StandardBias = 30: sb.DaylightBias = -60
    out = out & "|stdBiasNoDst " & L(sb, 2026, 7, 1, 12, 0, 0, 0)
    sb = us: sb.StandardBias = 30
    out = out & "|stdBiasDst " & L(sb, 2026, 7, 1, 12, 0, 0, 0) & " " & L(sb, 2026, 1, 1, 12, 0, 0, 0)
    ' (rule) out-of-range rule fields and input fields.
    bad = us: bad.DaylightDate.wDay = 6
    out = out & "|badWeek " & L(bad, 2026, 7, 1, 12, 0, 0, 0)
    bad = us: bad.DaylightDate.wDayOfWeek = 7
    out = out & "|badDow " & L(bad, 2026, 7, 1, 12, 0, 0, 0)
    bad = us: bad.DaylightDate.wMonth = 13
    out = out & "|badMonth " & L(bad, 2026, 7, 1, 12, 0, 0, 0)
    bad = us: bad.DaylightDate.wHour = 24
    out = out & "|badHour " & L(bad, 2026, 7, 1, 12, 0, 0, 0)
    out = out & "|badInput " & L(us, 2026, 7, 1, 24, 0, 0, 0) & " " & L(us, 2026, 7, 1, 12, 60, 0, 0) & " " & L(us, 2026, 7, 1, 12, 0, 0, 1000) & " " & L(us, 1600, 7, 1, 12, 0, 0, 0) & " " & L(us, 2026, 7, 0, 12, 0, 0, 0)
    out = out & "|inputDow " & L(us, 2026, 7, 1, 12, 0, 0, 0, 6)
    out = out & "|edgeYears " & L(za, 1601, 1, 1, 0, 0, 0, 0) & " " & U(za, 1601, 1, 1, 1, 0, 0, 0) & " " & L(us, 30827, 12, 31, 23, 0, 0, 0)
    ' LastDllError after a successful call that follows a failing one.
    SetLastError 5
    out = out & "|setLast dll=" & Err.LastDllError & " get=" & GetLastError() & " dll=" & Err.LastDllError
    SetLastError 5
    out = out & "|dllAfterOk " & L(us, 2026, 7, 1, 12, 0, 0, 0) & " dll=" & Err.LastDllError
    SetLastError 5
    r = GetTimeZoneInformation(tzi)
    out = out & "|dllAfterTz r=" & r & " dll=" & Err.LastDllError
    SetLastError 5
    GetSystemTime st
    out = out & "|dllAfterSystemTime dll=" & Err.LastDllError
    Main = out
End Function

Private Function HexOf(tzi As TIME_ZONE_INFORMATION) As String
    Dim s As String, i As Long
    s = Hex8(tzi.Bias) & ":"
    For i = 0 To 31: s = s & Hex4(tzi.StandardName(i)): Next
    s = s & ":" & St(tzi.StandardDate) & ":" & Hex8(tzi.StandardBias) & ":"
    For i = 0 To 31: s = s & Hex4(tzi.DaylightName(i)): Next
    HexOf = s & ":" & St(tzi.DaylightDate) & ":" & Hex8(tzi.DaylightBias)
End Function

Private Function Hex4(ByVal v As Integer) As String
    Hex4 = Right$("000" & Hex$(v), 4)
End Function

Private Function Hex8(ByVal v As Long) As String
    Hex8 = Right$("0000000" & Hex$(v), 8)
End Function

Private Sub SetRule(s As SYSTEMTIME, ByVal m As Integer, ByVal dow As Integer, ByVal week As Integer, ByVal h As Integer)
    s.wMonth = m: s.wDayOfWeek = dow: s.wDay = week: s.wHour = h
End Sub

Private Function St(s As SYSTEMTIME) As String
    St = s.wYear & "-" & Format$(s.wMonth, "00") & "-" & Format$(s.wDay, "00") & "T" & Format$(s.wHour, "00") & ":" & _
        Format$(s.wMinute, "00") & ":" & Format$(s.wSecond, "00") & "." & Format$(s.wMilliseconds, "000") & "/" & s.wDayOfWeek
End Function

Private Function L(tzi As TIME_ZONE_INFORMATION, ByVal y As Integer, ByVal m As Integer, ByVal d As Integer, ByVal h As Integer, _
        ByVal n As Integer, ByVal s As Integer, ByVal ms As Integer, Optional ByVal dow As Integer = 0) As String
    Dim a As SYSTEMTIME, b As SYSTEMTIME
    a.wYear = y: a.wMonth = m: a.wDay = d: a.wHour = h: a.wMinute = n: a.wSecond = s: a.wMilliseconds = ms: a.wDayOfWeek = dow
    If SystemTimeToTzSpecificLocalTime(tzi, a, b) = 0 Then L = "0:" & Err.LastDllError Else L = St(b)
End Function

Private Function U(tzi As TIME_ZONE_INFORMATION, ByVal y As Integer, ByVal m As Integer, ByVal d As Integer, ByVal h As Integer, _
        ByVal n As Integer, ByVal s As Integer, ByVal ms As Integer) As String
    Dim a As SYSTEMTIME, b As SYSTEMTIME
    a.wYear = y: a.wMonth = m: a.wDay = d: a.wHour = h: a.wMinute = n: a.wSecond = s: a.wMilliseconds = ms
    If TzSpecificLocalTimeToSystemTime(tzi, a, b) = 0 Then U = "0:" & Err.LastDllError Else U = St(b)
End Function

Private Function Conv(ByVal p As LongPtr, ByVal y As Integer, ByVal m As Integer, ByVal d As Integer, ByVal h As Integer, _
        ByVal n As Integer, ByVal s As Integer, ByVal ms As Integer, ByVal toLocal As Boolean) As String
    Dim a As SYSTEMTIME, b As SYSTEMTIME, ok As Long
    a.wYear = y: a.wMonth = m: a.wDay = d: a.wHour = h: a.wMinute = n: a.wSecond = s: a.wMilliseconds = ms
    If toLocal Then ok = UtcToHostLocal(p, a, b) Else ok = HostLocalToUtc(p, a, b)
    If ok = 0 Then Conv = "0:" & Err.LastDllError Else Conv = St(b)
End Function
