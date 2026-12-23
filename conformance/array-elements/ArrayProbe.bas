Attribute VB_Name = "ArrayProbe"
Option Explicit
Private Type Rec
    n As Long
    s As String * 4
End Type
Private log_ As String
Private own() As Long

Private Sub Note(ByVal text As String)
    log_ = log_ & text & vbLf
End Sub

Private Sub PutIt(v As Variant, x As Variant)
    On Error Resume Next
    v(1) = x
    Dim e As Long: e = Err.Number
    Note TypeName(v) & " <- " & TypeName(x) & " " & x & ": " & e & " " & v(1)
End Sub

Public Function ProbeElements() As String
    Dim d(3) As Double, c(3) As Currency, l(3) As Long, n(3) As Integer, s(3) As String
    Dim b(3) As Boolean, y(3) As Byte, t(3) As Date, g(3) As Single, q(3) As LongLong
    Dim vals As Variant, a As Variant, x As Variant
    log_ = ""
    vals = Array(5, 70000, 2.5, 3.5, "3.25", "x", CCur(1.5), True, CDate(36527), CSng(1.5), CByte(3), CDec(2), Null, Empty, CVErr(2042))
    For Each a In Array(d, c, l, n, s, b, y, t, g, q)
        For Each x In vals
            If IsError(x) Then PutError a, x Else PutIt a, x
        Next
    Next
    ProbeElements = log_
End Function

Private Sub PutError(v As Variant, x As Variant)
    On Error Resume Next
    v(1) = x
    Note TypeName(v) & " <- Error: " & Err.Number
End Sub

Private Sub Fixed(ByVal label As String, ByVal text As String)
    Dim i As Long, codes As String
    For i = 1 To Len(text): codes = codes & " " & AscW(Mid$(text, i, 1)): Next
    Note label & ": " & Len(text) & " [" & codes & " ]"
End Sub

Public Function ProbeFixedStrings() As String
    Dim one As String * 3, fixedArray(2) As String * 3, later() As String * 3, r(2) As Rec
    log_ = ""
    On Error Resume Next
    Fixed "variable", one
    Fixed "fixed array", fixedArray(1)
    ReDim later(2): Fixed "ReDim", later(1)
    later(1) = "ab": Fixed "assigned", later(1)
    ReDim Preserve later(4): Fixed "Preserve old", later(1): Fixed "Preserve new", later(4)
    Erase fixedArray: Fixed "Erase", fixedArray(1)
    Fixed "record field", r(1).s
    ReDim here(2) As String * 3: Fixed "ReDim As", here(1)
    ProbeFixedStrings = log_
End Function

Private Sub Resize(x As Long)
    On Error Resume Next
    x = 5
    ReDim Preserve own(9)
    Note "Preserve: " & Err.Number: Err.Clear
    ReDim own(9)
    Note "ReDim: " & Err.Number: Err.Clear
    Erase own
    Note "Erase: " & Err.Number
End Sub

Public Function ProbeLock() As String
    Dim o As New ArrayProbeClass
    log_ = ""
    ReDim own(3)
    Resize own(1)
    Note "module: " & UBound(own) & " " & own(1)
    ProbeLock = log_ & o.LockTest
End Function
