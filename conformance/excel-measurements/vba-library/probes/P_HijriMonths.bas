Attribute VB_Name = "P_HijriMonths"
Option Explicit
' Calendar = vbCalHijri beyond P_CalendarHijri (dc-q6brh.3): the month names, which Windows gives
' in Arabic, and dates before the calendar's first. Every case resets Calendar to 0. Not yet
' measured.
Private Const N As Long = 52

Private Function T(ByVal k As Long) As String
    Dim v As Variant
    On Error GoTo fail
    Calendar = 1
    Select Case k
        Case 1 To 12: v = MonthName(k)                             ' locale
        Case 13 To 24: v = MonthName(k - 12, True)                 ' locale
        Case 25: v = MonthName(0)
        Case 26: v = MonthName(13)
        Case 27: v = Format$(DateSerial(1445, 9, 1), "d mmm yyyy")   ' locale
        Case 28: v = Format$(DateSerial(1445, 9, 1), "ddd mmmm") ' locale
        Case 29: v = Format$(DateSerial(1445, 9, 1), "mm/dd/yy")   ' locale
        Case 30: v = Format$(DateSerial(1445, 9, 1), "Medium Date") ' locale
        Case 31: v = WeekdayName(1)                                ' locale
        Case 32: v = Month(#1/1/100#)                              ' before the calendar's first date
        Case 33: v = Day(#1/1/100#)
        Case 34: v = Format$(#1/1/100#, "yyyy-mm-dd")
        Case 35: v = CStr(#1/1/100#)                               ' locale
        Case 36: v = Year(#7/18/622#) * 10000& + Month(#7/18/622#) * 100 + Day(#7/18/622#)
        Case 37: v = Year(#7/17/622#) * 10000& + Month(#7/17/622#) * 100 + Day(#7/17/622#)
        Case 38: v = Year(#7/19/622#) * 10000& + Month(#7/19/622#) * 100 + Day(#7/19/622#)
        Case 39: v = Month(#7/16/622#) * 100 + Day(#7/16/622#)
        Case 40: v = CDbl(DateAdd("d", 1, #1/1/100#))
        Case 41: v = CDbl(DateAdd("m", 1, #1/1/100#))
        Case 42: v = CDbl(DateAdd("yyyy", 1, #1/1/100#))
        Case 43: v = DateDiff("yyyy", #1/1/100#, #7/19/2023#)
        Case 44: v = DatePart("y", #1/1/100#)
        Case 45: v = CDbl(DateAdd("yyyy", 1, DateSerial(1445, 12, 30)))
        Case 46: v = CDbl(DateAdd("q", 1, DateSerial(1445, 1, 30)))
        Case 47: v = CDbl(DateAdd("m", -1, DateSerial(1445, 3, 30)))
        Case 48: v = CDbl(CDate("30 " & MonthName(9) & " 1445"))   ' locale
        Case 49: v = IsDate("1 Ramadan 1445")                      ' locale
        Case 50: v = IsDate("1 January 1445")                      ' locale
        Case 51: v = CDbl(DateValue("1445/02/30"))                 ' locale
        Case 52: v = CDbl(CDate("1/1/1445"))                       ' locale
    End Select
    Calendar = 0
    T = "HijriMonths." & k & "=" & Sh(v)
    Exit Function
fail:
    Dim en As Long
    en = Err.Number
    On Error Resume Next
    Calendar = 0
    T = "HijriMonths." & k & "=ERR" & en
End Function

Public Function Run() As String
    Dim k As Long, s As String
    For k = 1 To N
        s = s & T(k) & vbLf
    Next
    Run = s
End Function
