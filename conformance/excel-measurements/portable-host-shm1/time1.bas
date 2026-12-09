Option Explicit
' dc-8svfs.7 (shm1): FileTimeToSystemTime and SystemTimeToFileTime where the Win32 reference
' leaves the answer open: sub-millisecond ticks, the last FILETIME below 0x8000000000000000 (year
' 30828), the failures' return and LastDllError, SYSTEMTIME fields out of range, and LastDllError
' after success. SetLastError 5 precedes each call. Touches no files.
Private Type FILETIME
    dwLowDateTime As Long
    dwHighDateTime As Long
End Type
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
Private Declare PtrSafe Function FileTimeToSystemTime Lib "kernel32" (lpFileTime As FILETIME, lpSystemTime As SYSTEMTIME) As Long
Private Declare PtrSafe Function SystemTimeToFileTime Lib "kernel32" (lpSystemTime As SYSTEMTIME, lpFileTime As FILETIME) As Long
Private Declare PtrSafe Sub SetLastError Lib "kernel32" (ByVal dwErrCode As Long)

Private Function Raised() As String
    If Err.Number <> 0 Then Raised = ":E" & Err.Number
    Err.Clear
End Function

Private Function Text(st As SYSTEMTIME) As String
    Text = st.wYear & "-" & st.wMonth & "-" & st.wDay & "/" & st.wDayOfWeek & "T" & st.wHour & "." & st.wMinute & "." & st.wSecond & "." & st.wMilliseconds
End Function

Private Function ToSystem(ByVal label As String, ByVal low As Long, ByVal high As Long) As String
    Dim ft As FILETIME, st As SYSTEMTIME, r As Long
    On Error Resume Next
    ft.dwLowDateTime = low: ft.dwHighDateTime = high
    st.wYear = -7
    SetLastError 5
    r = -7
    r = FileTimeToSystemTime(ft, st)
    ToSystem = "," & label & "=" & r & ":" & Err.LastDllError & ":" & Text(st) & Raised()
End Function

Private Function ToFile(ByVal label As String, ByVal y As Integer, ByVal mo As Integer, ByVal d As Integer, _
        ByVal h As Integer, ByVal mi As Integer, ByVal s As Integer, ByVal ms As Integer) As String
    Dim ft As FILETIME, st As SYSTEMTIME, r As Long
    On Error Resume Next
    st.wYear = y: st.wMonth = mo: st.wDay = d: st.wDayOfWeek = 9
    st.wHour = h: st.wMinute = mi: st.wSecond = s: st.wMilliseconds = ms
    ft.dwLowDateTime = 7: ft.dwHighDateTime = 7
    SetLastError 5
    r = -7
    r = SystemTimeToFileTime(st, ft)
    ToFile = "," & label & "=" & r & ":" & Err.LastDllError & ":" & Hex$(ft.dwHighDateTime) & "." & Hex$(ft.dwLowDateTime) & Raised()
End Function

Public Function Main() As String
    Dim out As String
    out = "time1" & ToSystem("zero", 0, 0)
    out = out & ToSystem("subMs", 9999, 0)
    out = out & ToSystem("oneMs", 10000, 0)
    out = out & ToSystem("last", -1, &H7FFFFFFF)
    out = out & ToSystem("top", 0, &H80000000)
    out = out & ToSystem("all", -1, -1)
    out = out & ToFile("valid", 2000, 2, 29, 12, 34, 56, 789)
    out = out & ToFile("first", 1601, 1, 1, 0, 0, 0, 0)
    out = out & ToFile("lastYear", 30827, 12, 31, 23, 59, 59, 999)
    out = out & ToFile("year1600", 1600, 12, 31, 0, 0, 0, 0)
    out = out & ToFile("year30828", 30828, 1, 1, 0, 0, 0, 0)
    out = out & ToFile("feb29", 2001, 2, 29, 0, 0, 0, 0)
    out = out & ToFile("month0", 2001, 0, 1, 0, 0, 0, 0)
    out = out & ToFile("month13", 2001, 13, 1, 0, 0, 0, 0)
    out = out & ToFile("day0", 2001, 1, 0, 0, 0, 0, 0)
    out = out & ToFile("hour24", 2001, 1, 1, 24, 0, 0, 0)
    out = out & ToFile("minute60", 2001, 1, 1, 0, 60, 0, 0)
    out = out & ToFile("second60", 2001, 1, 1, 0, 0, 60, 0)
    out = out & ToFile("ms1000", 2001, 1, 1, 0, 0, 0, 1000)
    Main = out
End Function
