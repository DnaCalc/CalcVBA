Attribute VB_Name = "P_TwoDigitYear"
Option Explicit
' Where the host's two-digit year window ends (dc-q6brh.6): DateSerial(30, 1, 1) is 2030 and
' DateSerial(99, 1, 1) is 1999 on the en-ZA capture machine (P_DateSerial.10, .12). Not yet measured.
Private Const N As Long = 16

Private Function T(ByVal k As Long) As String
    Dim v As Variant
    On Error GoTo fail
    Select Case k
        Case 1: v = Year(DateSerial(31, 1, 1))
        Case 2: v = Year(DateSerial(40, 1, 1))
        Case 3: v = Year(DateSerial(48, 1, 1))
        Case 4: v = Year(DateSerial(49, 1, 1))
        Case 5: v = Year(DateSerial(50, 1, 1))
        Case 6: v = Year(DateSerial(51, 1, 1))
        Case 7: v = Year(DateSerial(60, 1, 1))
        Case 8: v = Year(DateSerial(80, 1, 1))
        Case 9: v = Year(DateSerial(98, 1, 1))
        Case 10: v = Year(DateValue("1/1/49"))       ' locale: two-digit year in date text
        Case 11: v = Year(DateValue("1/1/50"))       ' locale
        Case 12: v = Year(CDate("1/1/49"))           ' locale
        Case 13: v = Year(CDate("1/1/50"))           ' locale
        Case 14: v = Year(DateAdd("yyyy", 0, "1/1/49")) ' locale
        Case 15: v = Year(DateSerial(49, 13, 1))     ' month carry past the window end
        Case 16: v = Year(DateSerial(-1, 1, 1))      ' negative year is not windowed
    End Select
    T = "TwoDigitYear." & k & "=" & Sh(v)
    Exit Function
fail:
    T = "TwoDigitYear." & k & "=ERR" & Err.Number
End Function

Public Function Run() As String
    Dim k As Long, s As String
    For k = 1 To N
        s = s & T(k) & vbLf
    Next
    Run = s
End Function
