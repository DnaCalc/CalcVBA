Option Explicit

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

Private Type TooSmall
    Bias As Long
End Type

Private Declare PtrSafe Sub GetSystemTime Lib "kernel32" (lpSystemTime As SYSTEMTIME)
Private Declare PtrSafe Sub GetLocalTime Lib "kernel32" (lpSystemTime As SYSTEMTIME)
Private Declare PtrSafe Function GetTimeZoneInformation Lib "kernel32" (lpTimeZoneInformation As TIME_ZONE_INFORMATION) As Long
Private Declare PtrSafe Function SystemTimeToTzSpecificLocalTime Lib "kernel32" (lpTimeZoneInformation As TIME_ZONE_INFORMATION, lpUniversalTime As SYSTEMTIME, lpLocalTime As SYSTEMTIME) As Long
Private Declare PtrSafe Function TzSpecificLocalTimeToSystemTime Lib "kernel32" (lpTimeZoneInformation As TIME_ZONE_INFORMATION, lpLocalTime As SYSTEMTIME, lpUniversalTime As SYSTEMTIME) As Long
Private Declare PtrSafe Function UtcToHostLocal Lib "kernel32" Alias "SystemTimeToTzSpecificLocalTime" (ByVal lpTimeZoneInformation As LongPtr, lpUniversalTime As SYSTEMTIME, lpLocalTime As SYSTEMTIME) As Long
Private Declare PtrSafe Function GetTimeZoneInformationSmall Lib "kernel32" Alias "GetTimeZoneInformation" (lpTimeZoneInformation As TooSmall) As Long

Public Sub Main()
    HostZone
    Conversions
End Sub

' The host zone (the test sets TZ), its rule and the clocks against it.
Public Sub HostZone()
    Dim tzi As TIME_ZONE_INFORMATION, r As Long
    Dim utc As SYSTEMTIME, wall As SYSTEMTIME, converted As SYSTEMTIME, ok As Long
    Dim small As TooSmall
    r = GetTimeZoneInformation(tzi)
    Debug.Print "zone" & vbTab & r & vbTab & tzi.Bias & vbTab & tzi.StandardBias & vbTab & tzi.DaylightBias & vbTab & _
        Rule(tzi.StandardDate) & vbTab & Rule(tzi.DaylightDate)
    GetSystemTime utc
    GetLocalTime wall
    ok = UtcToHostLocal(0, utc, converted)
    Debug.Print "clocks" & vbTab & ok & vbTab & _
        CStr(Abs(DateDiff("s", AsDate(wall), AsDate(converted))) <= 2) & vbTab & _
        CStr(Abs(DateDiff("s", AsDate(wall), Now)) <= 2) & vbTab & _
        CStr(utc.wDayOfWeek = Weekday(AsDate(utc)) - 1) & vbTab & _
        CStr(DateDiff("n", AsDate(utc), AsDate(converted)) = -(tzi.Bias + IIf(r = 2, tzi.DaylightBias, tzi.StandardBias)))
    On Error Resume Next
    r = GetTimeZoneInformationSmall(small)
    Debug.Print "small" & vbTab & Err.Number
    On Error GoTo 0
End Sub

' Conversions with rules the caller supplies (they do not depend on the host zone).
Public Sub Conversions()
    Dim us As TIME_ZONE_INFORMATION, eu As TIME_ZONE_INFORMATION
    Dim au As TIME_ZONE_INFORMATION, za As TIME_ZONE_INFORMATION
    ' US Eastern: second Sunday of March 02:00, first Sunday of November 02:00.
    us.Bias = 300
    us.DaylightBias = -60
    SetRule us.DaylightDate, 3, 0, 2, 2
    SetRule us.StandardDate, 11, 0, 1, 2
    ' Central Europe: last Sunday of March 02:00, last Sunday of October 03:00.
    eu.Bias = -60
    eu.DaylightBias = -60
    SetRule eu.DaylightDate, 3, 0, 5, 2
    SetRule eu.StandardDate, 10, 0, 5, 3
    ' Eastern Australia: first Sunday of October 02:00, first Sunday of April 03:00.
    au.Bias = -600
    au.DaylightBias = -60
    SetRule au.DaylightDate, 10, 0, 1, 2
    SetRule au.StandardDate, 4, 0, 1, 3
    ' South Africa: no daylight saving time.
    za.Bias = -120

    Debug.Print "us" & vbTab & ToLocal(us, 2026, 3, 8, 6, 59, 59, 0) & vbTab & ToLocal(us, 2026, 3, 8, 7, 0, 0, 0) & vbTab & _
        ToLocal(us, 2026, 11, 1, 5, 59, 59, 0) & vbTab & ToLocal(us, 2026, 11, 1, 6, 0, 0, 0) & vbTab & _
        ToLocal(us, 2026, 1, 1, 3, 30, 15, 250)
    Debug.Print "us-utc" & vbTab & ToUtc(us, 2026, 7, 4, 12, 0, 0, 0) & vbTab & ToUtc(us, 2026, 1, 4, 12, 0, 0, 0) & vbTab & _
        ToUtc(us, 2026, 3, 8, 1, 59, 59, 999) & vbTab & ToUtc(us, 2026, 11, 1, 2, 0, 0, 0)
    Debug.Print "eu" & vbTab & ToLocal(eu, 2026, 3, 29, 0, 59, 59, 0) & vbTab & ToLocal(eu, 2026, 3, 29, 1, 0, 0, 0) & vbTab & _
        ToLocal(eu, 2026, 10, 25, 0, 59, 59, 0) & vbTab & ToLocal(eu, 2026, 10, 25, 1, 0, 0, 0)
    Debug.Print "au" & vbTab & ToLocal(au, 2026, 1, 15, 0, 0, 0, 0) & vbTab & ToLocal(au, 2026, 6, 15, 0, 0, 0, 0) & vbTab & _
        ToLocal(au, 2026, 4, 4, 15, 59, 59, 0) & vbTab & ToLocal(au, 2026, 4, 4, 16, 0, 0, 0) & vbTab & _
        ToUtc(au, 2026, 12, 25, 9, 0, 0, 0)
    Debug.Print "za" & vbTab & ToLocal(za, 2026, 6, 1, 22, 30, 0, 0) & vbTab & ToUtc(za, 2026, 1, 1, 1, 0, 0, 0)
    Debug.Print "bad" & vbTab & ToLocal(us, 2026, 2, 29, 0, 0, 0, 0) & vbTab & ToLocal(us, 2026, 13, 1, 0, 0, 0, 0)
End Sub

Private Sub SetRule(st As SYSTEMTIME, ByVal m As Integer, ByVal dow As Integer, ByVal week As Integer, ByVal h As Integer)
    st.wMonth = m
    st.wDayOfWeek = dow
    st.wDay = week
    st.wHour = h
End Sub

Private Function ToLocal(tzi As TIME_ZONE_INFORMATION, ByVal y As Integer, ByVal m As Integer, ByVal d As Integer, _
        ByVal h As Integer, ByVal n As Integer, ByVal s As Integer, ByVal ms As Integer) As String
    Dim utc As SYSTEMTIME, wall As SYSTEMTIME, ok As Long
    Fill utc, y, m, d, h, n, s, ms
    ok = SystemTimeToTzSpecificLocalTime(tzi, utc, wall)
    If ok = 0 Then
        ToLocal = "0:" & Err.LastDllError
    Else
        ToLocal = Stamp(wall)
    End If
End Function

Private Function ToUtc(tzi As TIME_ZONE_INFORMATION, ByVal y As Integer, ByVal m As Integer, ByVal d As Integer, _
        ByVal h As Integer, ByVal n As Integer, ByVal s As Integer, ByVal ms As Integer) As String
    Dim wall As SYSTEMTIME, utc As SYSTEMTIME, ok As Long
    Fill wall, y, m, d, h, n, s, ms
    ok = TzSpecificLocalTimeToSystemTime(tzi, wall, utc)
    If ok = 0 Then
        ToUtc = "0:" & Err.LastDllError
    Else
        ToUtc = Stamp(utc)
    End If
End Function

Private Sub Fill(st As SYSTEMTIME, ByVal y As Integer, ByVal m As Integer, ByVal d As Integer, _
        ByVal h As Integer, ByVal n As Integer, ByVal s As Integer, ByVal ms As Integer)
    st.wYear = y
    st.wMonth = m
    st.wDay = d
    st.wHour = h
    st.wMinute = n
    st.wSecond = s
    st.wMilliseconds = ms
End Sub

Private Function Stamp(st As SYSTEMTIME) As String
    Stamp = st.wYear & "-" & Format$(st.wMonth, "00") & "-" & Format$(st.wDay, "00") & " " & _
        Format$(st.wHour, "00") & ":" & Format$(st.wMinute, "00") & ":" & Format$(st.wSecond, "00") & "." & _
        Format$(st.wMilliseconds, "000") & " " & st.wDayOfWeek
End Function

Private Function Rule(st As SYSTEMTIME) As String
    Rule = st.wYear & "/" & st.wMonth & "/" & st.wDayOfWeek & "/" & st.wDay & "/" & st.wHour & "/" & st.wMinute & _
        "/" & st.wSecond & "/" & st.wMilliseconds
End Function

Private Function AsDate(st As SYSTEMTIME) As Date
    AsDate = DateSerial(st.wYear, st.wMonth, st.wDay) + TimeSerial(st.wHour, st.wMinute, st.wSecond)
End Function
