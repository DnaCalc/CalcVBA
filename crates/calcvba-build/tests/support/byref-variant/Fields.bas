Attribute VB_Name = "Code"
Private Type R
    X As Long
    S As String
    D As Double
    V As Variant
    A(1 To 3) As Integer
End Type
Private g As R
Private Sub F(ByRef p, ByVal n)
    Debug.Print TypeName(p); " "; p
    On Error GoTo bad
    p = n
    Debug.Print " in "; TypeName(p); " "; p
    Exit Sub
bad:
    Debug.Print " error in callee"; Err.Number; TypeName(p); " "; p
End Sub
Private Sub Deeper(p)
    F p, "9"
End Sub
Private Sub Count(v)
    For v = 1 To 3: Next
End Sub
Public Sub Main()
    Dim p As R, q(2) As R, i As Integer, n(3) As Long, z() As Double, s As String
    p.S = "a"
    F p.X, "12": Debug.Print p.X
    F p.X, "zz": Debug.Print p.X
    F p.S, 5: Debug.Print p.S; TypeName(p.S)
    F p.D, "1.5": Debug.Print p.D
    F p.V, "v": Debug.Print p.V
    F p.A(2), 7.6: Debug.Print p.A(2)
    F q(1).X, 4.5: Debug.Print q(1).X
    F g.X, True: Debug.Print g.X
    Deeper g.X: Debug.Print g.X
    F n(2), "17": Debug.Print n(2)
    F n(2), "no": Debug.Print n(2)
    ReDim z(3)
    F z(1), "2.25": Debug.Print z(1)
    With q(2)
        F .D, 8: Debug.Print .D
    End With
    s = "a": Count s: Debug.Print s
    On Error Resume Next
    F p.A(9), 1
    Debug.Print Err.Number
End Sub
