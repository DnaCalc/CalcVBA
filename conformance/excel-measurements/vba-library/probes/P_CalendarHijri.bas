Attribute VB_Name = "P_CalendarHijri"
Option Explicit
' Calendar = vbCalHijri beyond P_LibraryNamesEdges 1-9 (dc-q6brh.3): the range ends, month and
' weekday names, named formats, date text, the interval functions and Date$ (MS-VBAL: Hijri
' mm-dd-yyyy). Every case resets Calendar to 0. Not yet measured.
Private Const N As Long = 36

Private Function T(ByVal k As Long) As String
    Dim v As Variant
    On Error GoTo fail
    Calendar = 0
    Select Case k
        Case 1: Calendar = 1: v = CDbl(DateSerial(100, 1, 1))      ' lowest four-digit Hijri year
        Case 2: Calendar = 1: v = CDbl(DateSerial(99, 1, 1))       ' two-digit year window
        Case 3: Calendar = 1: v = CDbl(DateSerial(1, 1, 1))
        Case 4: Calendar = 1: v = CDbl(DateSerial(9666, 4, 3))     ' near the end of the Date range
        Case 5: Calendar = 1: v = CDbl(DateSerial(9666, 12, 30))   ' past 9999-12-31
        Case 6: Calendar = 1: v = CDbl(DateSerial(9667, 1, 1))
        Case 7: Calendar = 1: v = Year(#12/31/9999#)
        Case 8: Calendar = 1: v = Month(#12/31/9999#) * 100 + Day(#12/31/9999#)
        Case 9: Calendar = 1: v = Year(#1/1/100#)                   ' before the Hijri epoch
        Case 10: Calendar = 1: v = Year(#7/16/622#)
        Case 11: Calendar = 1: v = Format$(#7/19/2023#, "mmmm")     ' Hijri month name ' locale
        Case 12: Calendar = 1: v = Format$(#7/19/2023#, "mmm")      ' locale
        Case 13: Calendar = 1: v = Format$(#7/19/2023#, "dddd")     ' locale
        Case 14: Calendar = 1: v = MonthName(1)                     ' locale
        Case 15: Calendar = 1: v = MonthName(12, True)              ' locale
        Case 16: Calendar = 1: v = Format$(#7/19/2023#, "Long Date")  ' locale
        Case 17: Calendar = 1: v = Format$(#7/19/2023#, "Short Date") ' locale
        Case 18: Calendar = 1: v = CStr(#7/19/2023#)                ' locale
        Case 19: Calendar = 1: v = Format$(#7/19/2023 1:02:03 PM#, "General Date") ' locale
        Case 20: Calendar = 1: v = FormatDateTime(#7/19/2023#, vbLongDate) ' locale
        Case 21: Calendar = 1: v = IsDate("1445/12/30")             ' locale
        Case 22: Calendar = 1: v = IsDate("1445/13/01")             ' locale
        Case 23: Calendar = 1: v = CDbl(CDate("1445/01/01"))        ' locale
        Case 24: Calendar = 1: v = CDbl(DateAdd("yyyy", 1, #7/19/2023#))
        Case 25: Calendar = 1: v = CDbl(DateAdd("m", 1, DateSerial(1445, 1, 30))) ' day 30 into a 29-day month
        Case 26: Calendar = 1: v = DateDiff("yyyy", #7/19/2023#, #7/8/2024#)
        Case 27: Calendar = 1: v = DatePart("q", #7/19/2023#)
        Case 28: Calendar = 1: v = DatePart("ww", #7/19/2023#)
        Case 29: Calendar = 1: v = Weekday(#7/19/2023#)
        Case 30: Calendar = 1: v = Day(DateSerial(1445, 12, 30))    ' 30th day of the last month
        Case 31: Calendar = 1: v = Format$(DateSerial(1445, 1, 1), "yyyy/mm/dd ww y")
        Case 32: Calendar = 1: v = Format$(#7/19/2023#, "c")        ' locale
        Case 33: Calendar = 1: v = Len(Date$)
        Case 34: Calendar = 1: v = (Right$(Date$, 4) = CStr(Year(Date))) ' Hijri year in Date$?
        Case 35: Calendar = 1: v = (Date$ = Format$(Date, "mm-dd-yyyy"))
        Case 36: v = (Date$ = Format$(Date, "mm-dd-yyyy"))           ' Gregorian control
    End Select
    Calendar = 0
    T = "CalendarHijri." & k & "=" & Sh(v)
    Exit Function
fail:
    Dim en As Long
    en = Err.Number
    On Error Resume Next
    Calendar = 0
    T = "CalendarHijri." & k & "=ERR" & en
End Function

Public Function Run() As String
    Dim k As Long, s As String
    For k = 1 To N
        s = s & T(k) & vbLf
    Next
    Run = s
End Function
