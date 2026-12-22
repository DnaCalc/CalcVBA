Attribute VB_Name = "VPrecDeepest"
Option Explicit
' Where does VBA round a Double expression? (dc-77u9b) Written by gen.py; predictions.tsv has
' each case's question and the answers that would settle it.
Private kZero As Double
Private kOne As Double
Private kP1 As Double
Private kP2 As Double
Private kP3 As Double
Private kP4 As Double
Private kP5 As Double
Private kP6 As Double
Private kP7 As Double
Private kP8 As Double
Private kP9 As Double
Private kP10 As Double
Private kP11 As Double

Private Sub Setup()
    gOut = ""
    kZero = Made("00000000", "00000000")
    kOne = Made("3FF00000", "00000000")
    kP1 = Made("3CA00000", "00000000")
    kP2 = Made("3C900000", "00000000")
    kP3 = Made("3C800000", "00000000")
    kP4 = Made("3C700000", "00000000")
    kP5 = Made("3C600000", "00000000")
    kP6 = Made("3C500000", "00000000")
    kP7 = Made("3C400000", "00000000")
    kP8 = Made("3C300000", "00000000")
    kP9 = Made("3C200000", "00000000")
    kP10 = Made("3C100000", "00000000")
    kP11 = Made("3C000000", "00000000")
End Sub

Public Function Run() As String
    Setup
    Ask1
    Ask2
    Ask3
    Ask4
    Ask5
    Ask6
    Run = gOut
End Function

Private Sub Ask1()
    Dim z As Double
    On Error GoTo Failed
    z = ((kOne + kP1) - ((kOne + kP2) - ((kOne + kP3) - ((kOne + kP4) - ((kOne + kP5) - ((kOne + kP6) - ((kOne + kP7) - ((kOne + kP8) - (kOne + kP9))))))))) - kOne
    Reply "deep.09", Bits(z)
    Exit Sub
Failed:
    Reply "deep.09", "err " & Err.Number
End Sub

Private Sub Ask2()
    Dim z As Double
    On Error GoTo Failed
    z = ((kOne + kP1) - ((kOne + kP2) - ((kOne + kP3) - ((kOne + kP4) - ((kOne + kP5) - ((kOne + kP6) - ((kOne + kP7) - ((kOne + kP8) - ((kOne + kP9) - (kOne + kP10))))))))))
    Reply "deep.10", Bits(z)
    Exit Sub
Failed:
    Reply "deep.10", "err " & Err.Number
End Sub

Private Sub Ask3()
    Dim z As Double
    On Error GoTo Failed
    z = ((kOne + kP1) - ((kOne + kP2) - ((kOne + kP3) - ((kOne + kP4) - ((kOne + kP5) - ((kOne + kP6) - ((kOne + kP7) - ((kOne + kP8) - ((kOne + kP9) - ((kOne + kP10) - (kOne + kP11))))))))))) - kOne
    Reply "deep.11", Bits(z)
    Exit Sub
Failed:
    Reply "deep.11", "err " & Err.Number
End Sub

Private Sub Ask4()
    Dim z As Double
    On Error GoTo Failed
    z = ((kOne + kP1) - ((kOne + kP2) - ((kOne + kP3) - ((kOne + kP4) - ((kOne + kP5) - ((kOne + kP6) - ((kOne + kP7) - ((kOne + kP8) - ((kOne + kP9) - ((kOne + kP10) - ((kOne + kP11) - (kOne + kZero))))))))))))
    Reply "deep.12", Bits(z)
    Exit Sub
Failed:
    Reply "deep.12", "err " & Err.Number
End Sub

Private Sub Ask5()
    Dim z As Double
    On Error GoTo Failed
    z = ((kOne + kP1) - ((kOne + kP2) - ((kOne + kP3) - ((kOne + kP4) - ((kOne + kP5) - ((kOne + kP6) - ((kOne + kP7) - ((kOne + kP8) - ((kOne + kP9) - ((kOne + kP10) - ((kOne + kP11) - ((kOne + kZero) - ((kOne + kZero) - ((kOne + kZero) - ((kOne + kZero) - (kOne + kZero))))))))))))))))
    Reply "deep.16", Bits(z)
    Exit Sub
Failed:
    Reply "deep.16", "err " & Err.Number
End Sub

Private Sub Ask6()
    Dim z As Double
    On Error GoTo Failed
    z = ((kOne + kP1) - ((kOne + kP2) - ((kOne + kP3) - ((kOne + kP4) - ((kOne + kP5) - ((kOne + kP6) - ((kOne + kP7) - ((kOne + kP8) - ((kOne + kP9) - ((kOne + kP10) - ((kOne + kP11) - ((kOne + kZero) - ((kOne + kZero) - ((kOne + kZero) - ((kOne + kZero) - ((kOne + kZero) - ((kOne + kZero) - ((kOne + kZero) - ((kOne + kZero) - ((kOne + kZero) - ((kOne + kZero) - ((kOne + kZero) - ((kOne + kZero) - (kOne + kZero))))))))))))))))))))))))
    Reply "deep.24", Bits(z)
    Exit Sub
Failed:
    Reply "deep.24", "err " & Err.Number
End Sub
