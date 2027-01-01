Attribute VB_Name = "Code"
Private Type R
    S As String * 4
    N As Long
End Type
Private Type Outer
    I As R
    A(2) As R
End Type
Private m As String * 3
Private Sub F(ByRef s As String)
    Debug.Print "[" & s & "]" & Len(s)
    s = s & "xyz"
    Debug.Print "[" & s & "]"
End Sub
Private Function Keep(ByRef s As String) As Long
    Keep = Len(s)
End Function
Public Sub Main()
    Dim c() As String * 2, a(2) As String * 3, p As R, q(1) As R, o As Outer, l As String * 5
    a(1) = "ab": F a(1): Debug.Print "<" & a(1) & ">"
    p.S = "q": F p.S: Debug.Print "<" & p.S & ">"
    q(1).S = "w": F q(1).S: Debug.Print "<" & q(1).S & ">"
    o.I.S = "e": F o.I.S: Debug.Print "<" & o.I.S & ">"
    o.A(1).S = "r": F o.A(1).S: Debug.Print "<" & o.A(1).S & ">"
    l = "t": F l: Debug.Print "<" & l & ">"
    m = "u": F m: Debug.Print "<" & m & ">"
    Debug.Print Keep(a(2)); Keep(p.S); Keep(o.A(2).S)
    ReDim c(1): Debug.Print Len(c(0)); Asc(c(1))
    c(0) = "k": ReDim Preserve c(2): Debug.Print "<" & c(0) & ">"; Len(c(2))
    Erase a: Debug.Print Len(a(1)); Asc(a(1))
    With o.A(0)
        .S = "zz": F .S: Debug.Print "<" & .S & ">"
    End With
End Sub
