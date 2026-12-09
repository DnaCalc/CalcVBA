Attribute VB_Name = "ConvProbeX"
Option Explicit

' What a worksheet function gets: TypeName, and the bounds of an array.
Public Function X_Kind(Optional v As Variant) As String
    Dim s As String, upper2 As Long
    If IsMissing(v) Then
        X_Kind = "Missing"
        Exit Function
    End If
    s = TypeName(v)
    If IsArray(v) Then
        upper2 = -1
        On Error Resume Next
        upper2 = UBound(v, 2)
        On Error GoTo 0
        If upper2 = -1 Then
            s = s & "(" & LBound(v) & " To " & UBound(v) & ")"
        Else
            s = s & "(" & LBound(v, 1) & " To " & UBound(v, 1) & ", " & LBound(v, 2) & " To " & upper2 & ")"
        End If
    End If
    X_Kind = s
End Function

Public Function X_Double(ByVal x As Double) As Double
    X_Double = x
End Function

Public Function X_String(ByVal s As String) As String
    X_String = s
End Function

Public Function X_Bool(ByVal b As Boolean) As Boolean
    X_Bool = b
End Function

Public Function X_Long(ByVal n As Long) As Long
    X_Long = n
End Function

Public Function X_Count(ParamArray xs() As Variant) As Long
    X_Count = UBound(xs) - LBound(xs) + 1
End Function

Public Function X_Return(ByVal which As Long) As Variant
    Dim a(1 To 2, 1 To 3) As Variant
    Dim unallocated() As Variant
    Select Case which
        Case 1: X_Return = Null
        Case 2: X_Return = Empty
        Case 3: X_Return = DateSerial(2026, 12, 9)
        Case 4: X_Return = CCur(1.2345)
        Case 5: X_Return = String(40000, "x")
        Case 6: X_Return = Array(1, Array(2, 3))
        Case 7: X_Return = Array(1, "b", True)
        Case 8
            a(1, 1) = 1
            a(2, 3) = "z"
            X_Return = a
        Case 9: X_Return = CVErr(2042)
        Case 10: X_Return = CVErr(5)
        Case 11: Set X_Return = Nothing
        Case 12: X_Return = CDec("1.5")
        Case 13: X_Return = ""
        Case 14: X_Return = unallocated
        Case 15: X_Return = CLng(7)
    End Select
End Function

Public Function X_Int(ByVal n As Integer) As Integer
    X_Int = n
End Function

Public Function X_Byte(ByVal n As Byte) As Byte
    X_Byte = n
End Function

Public Function X_Single(ByVal x As Single) As Single
    X_Single = x
End Function

Public Function X_Cur(ByVal c As Currency) As Currency
    X_Cur = c
End Function

Public Function X_Date(ByVal d As Date) As Date
    X_Date = d
End Function

' An array result whose second element is k's kind.
Public Function X_Return2(ByVal which As Long) As Variant
    Select Case which
        Case 1: X_Return2 = Array(1, Null)
        Case 2: X_Return2 = Array(1, Nothing)
        Case 3: X_Return2 = Array(1, CVErr(5))
        Case 4: X_Return2 = Array(1, String(40000, "x"))
        Case 5: X_Return2 = Array(1, Empty)
    End Select
End Function
