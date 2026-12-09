Option Explicit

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

Private Function Text(st As SYSTEMTIME) As String
    Text = st.wYear & "-" & st.wMonth & "-" & st.wDay & "/" & st.wDayOfWeek & " " & st.wHour & ":" & st.wMinute & ":" & st.wSecond & "." & st.wMilliseconds
End Function

Public Sub Main()
    Dim ft As FILETIME, st As SYSTEMTIME, r As Long
    r = FileTimeToSystemTime(ft, st)
    Debug.Print "epoch", r, Text(st)
    st.wYear = 2000: st.wMonth = 2: st.wDay = 29: st.wDayOfWeek = 6
    st.wHour = 12: st.wMinute = 34: st.wSecond = 56: st.wMilliseconds = 789
    r = SystemTimeToFileTime(st, ft)
    Debug.Print "toFile", r, ft.dwLowDateTime, ft.dwHighDateTime
    st.wDayOfWeek = 0
    r = FileTimeToSystemTime(ft, st)
    Debug.Print "back", r, Text(st)
    ft.dwLowDateTime = 0: ft.dwHighDateTime = &H80000000
    On Error Resume Next
    r = FileTimeToSystemTime(ft, st)
    Debug.Print "top", r, Err.LastDllError, Err.Number
    Err.Clear
    st.wYear = 2001: st.wMonth = 2: st.wDay = 29
    r = SystemTimeToFileTime(st, ft)
    Debug.Print "invalid", r, Err.LastDllError, Err.Number
End Sub
