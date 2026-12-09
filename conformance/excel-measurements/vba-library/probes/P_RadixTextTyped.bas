Attribute VB_Name = "P_RadixTextTyped"
Option Explicit
' Hex text converted as a literal, a String and a Variant: Excel's CLngLng("&HFFFFFFFF") is
' 4294967295 (P_CLngLng.17), and of a Variant holding the text -1 (atlas conv-text-edges.405).
' Not yet measured.
Private Const N As Long = 41
Private Const H As String = "&HFFFFFFFF"

#If Win64 Then
Private Function Taken(ByVal x As LongLong) As LongLong
    Taken = x
End Function
#End If

Private Function T(ByVal k As Long) As String
    Dim v As Variant, s As String, t1 As Variant
    On Error GoTo fail
    s = H
    t1 = s
#If Win64 Then
    Dim x As LongLong, p As LongPtr
    Select Case k
        Case 1: v = CLngLng("&HFFFFFFFF")          ' control: 4294967295
        Case 2: v = CLngLng(s)
        Case 3: v = CLngLng(t1)                    ' control: -1
        Case 4: v = CLngLng(s & "")
        Case 5: v = CLngLng(H)                     ' a constant
        Case 6: v = CLngLng("&HFFFF" & "FFFF")
        Case 7: v = CLngLng(CStr(t1))
        Case 8: v = CLngLng(CVar("&HFFFFFFFF"))
        Case 9: x = "&HFFFFFFFF": v = x
        Case 10: x = s: v = x
        Case 11: x = t1: v = x                     ' control: -1
        Case 12: v = CLngPtr(s)
        Case 13: v = CLngPtr(t1)
        Case 14: p = "&HFFFFFFFF": v = p
        Case 15: v = CLngLng("&O37777777777")
        Case 16: t1 = "&O37777777777": v = CLngLng(t1)
        Case 17: v = CLngLng("-&HFFFFFFFF")
        Case 18: t1 = "-&HFFFFFFFF": v = CLngLng(t1)
        Case 19: v = CLngLng("&HFFFFFFFFFFFFFFFFF")
        Case 20: v = CLngLng("&H00000000FFFFFFFF")
        Case 21: v = CLng("&H80000000")
        Case 22: s = "&H80000000": v = CLng(s)
        Case 23: t1 = "&H80000000": v = CLng(t1)
        Case 24: v = CInt("&HFFFF")
        Case 25: s = "&HFFFF": v = CInt(s)
        Case 26: t1 = "&HFFFF": v = CInt(t1)
        Case 27: v = CDbl("&HFFFFFFFF")
        Case 28: v = CDbl(s)
        Case 29: v = CDbl(t1)
        Case 30: v = CCur("&HFFFFFFFF")
        Case 31: v = CCur(s)
        Case 32: v = CCur(t1)
        Case 33: v = CSng("&HFFFFFFFF")
        Case 34: v = CSng(s)
        Case 35: v = CDec("&HFFFFFFFF")
        Case 36: v = Taken("&HFFFFFFFF")
        Case 37: v = Taken(s)
        Case 38: v = Taken(t1)
        Case 39: v = "&HFFFFFFFF" + 0^
        Case 40: v = s + 0^
        Case 41: v = t1 + 0^
    End Select
#Else
    v = "n/a-32bit"
#End If
    T = "RadixTextTyped." & k & "=" & Sh(v)
    Exit Function
fail:
    T = "RadixTextTyped." & k & "=ERR" & Err.Number
End Function

Public Function Run() As String
    Dim k As Long, s As String
    For k = 1 To N
        s = s & T(k) & vbLf
    Next
    Run = s
End Function
