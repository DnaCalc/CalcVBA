Attribute VB_Name = "P_HijriEdges"
Option Explicit
' Calendar = vbCalHijri beyond P_HijriMonths (dc-q6brh.3): DateAdd in years under 100, where
' P_HijriMonths.41 raises 5, and more date text. Every case resets Calendar to 0. Not yet measured.
Private Const N As Long = 30

Private Function T(ByVal k As Long) As String
    Dim v As Variant
    On Error GoTo fail
    Calendar = 1
    Select Case k
        Case 1: v = Year(#1/1/700#)                                  ' Hijri year 80
        Case 2: v = CDbl(DateAdd("m", 1, #1/1/700#))
        Case 3: v = CDbl(DateAdd("yyyy", 1, #1/1/700#))
        Case 4: v = CDbl(DateAdd("q", 1, #1/1/700#))
        Case 5: v = CDbl(DateAdd("yyyy", 0, #1/1/700#))
        Case 6: v = CDbl(DateAdd("yyyy", 50, #1/1/700#))             ' into year 130
        Case 7: v = CDbl(DateAdd("yyyy", -1400, #7/19/2023#))        ' into year 45
        Case 8: v = CDbl(DateAdd("m", -12, DateSerial(100, 6, 1)))   ' into year 99
        Case 9: v = CDbl(DateAdd("d", -365, DateSerial(100, 6, 1)))
        Case 10: v = CDbl(DateSerial(1445, 2, 30))
        Case 11: v = CDbl(CDate("30 " & MonthName(3) & " 1445"))     ' locale
        Case 12: v = CDbl(CDate(MonthName(9) & " 1445"))             ' locale
        Case 13: v = CDbl(CDate(MonthName(9) & " 5, 1445"))          ' locale
        Case 14: v = CDbl(CDate("5-" & MonthName(9) & "-45"))        ' locale
        Case 15: v = IsDate("1445/01/31")                            ' locale
        Case 16: v = IsDate("1445/02/30")                            ' locale
        Case 17: v = CDbl(DateValue("45/01/01"))                     ' locale
        Case 18: v = CDbl(CDate("1446/1/1 13:00"))                   ' locale
        Case 19: v = CDbl(TimeValue("1445/02/30 13:00"))             ' locale
        Case 20: v = Str$(#7/19/2023#)                               ' locale
        Case 21: v = #7/19/2023# & ""                                ' locale
        Case 22: v = CDbl(CDate(CStr(#7/19/2023 1:02:03 PM#)))       ' locale
        Case 23: v = Format$(#1/1/700#, "Long Date")                 ' locale
        Case 24: v = DateDiff("m", #7/19/2023#, #7/8/2024#)
        Case 25: v = DateDiff("ww", #7/19/2023#, #7/8/2024#)
        Case 26: v = DatePart("ww", #7/8/2024#)
        Case 27: v = DatePart("y", #7/8/2024#)
        Case 28: v = CDbl(DateValue("12/30"))                        ' locale: a day of this year
        Case 29: v = Format$("1445/01/02", "yyyy-mm-dd")             ' locale: text read as Hijri
        Case 30: v = Year("1445/01/02")                              ' locale
    End Select
    Calendar = 0
    If k = 28 Then v = (v > 45000)
    T = "HijriEdges." & k & "=" & Sh(v)
    Exit Function
fail:
    Dim en As Long
    en = Err.Number
    On Error Resume Next
    Calendar = 0
    T = "HijriEdges." & k & "=ERR" & en
End Function

Public Function Run() As String
    Dim k As Long, s As String
    For k = 1 To N
        s = s & T(k) & vbLf
    Next
    Run = s
End Function
