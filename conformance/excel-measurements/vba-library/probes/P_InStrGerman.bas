Attribute VB_Name = "P_InStrGerman"
Option Explicit
Option Compare Binary
' Excel 16.0.20625.20108 (Windows, ww28): InStr with the German LCID 1031 matches sharp s with ss
' (bank-rows/ww28-ForwardInStr.json). vbTextCompare does not (P_InStr 26-29).
Private Const N As Long = 3

Private Function T(ByVal k As Long) As String
    Dim v As Variant
    On Error GoTo fail
    Select Case k
        Case 1: v = InStr(1, "Stra" & ChrW(&HDF) & "e", "STRASSE", 1031)
        Case 2: v = InStr(1, "ss", ChrW(&HDF), 1031)
        Case 3: v = InStr(1, ChrW(&HDF), "SS", 1031)
    End Select
    T = "InStrGerman." & k & "=" & Sh(v)
    Exit Function
fail:
    T = "InStrGerman." & k & "=ERR" & Err.Number
End Function

Public Function Run() As String
    Dim k As Long, s As String
    For k = 1 To N
        s = s & T(k) & vbLf
    Next
    Run = s
End Function
