Attribute VB_Name = "VPrecDeep"
Option Explicit
' Where does VBA round a Double expression? (dc-77u9b) Written by gen.py; predictions.tsv has
' each case's question and the answers that would settle it.
Private kA As Double
Private kB As Double
Private kZero As Double
Private kOne As Double
Private kTwo As Double
Private kT As Double
Private kP1 As Double
Private kP2 As Double
Private kP3 As Double
Private kP4 As Double
Private kP5 As Double
Private kP6 As Double
Private kP7 As Double
Private kP8 As Double
Private kC1 As Double
Private kC2 As Double
Private kC3 As Double
Private vOne As Variant
Private gX As Double
Private gLog As String
Private gOnes(2) As Double

Private Sub Setup()
    gOut = ""
    kA = Made("3FFD2231", "571A0B95")
    kB = Made("3FF9B05B", "FD7C52AB")
    kZero = Made("00000000", "00000000")
    kOne = Made("3FF00000", "00000000")
    kTwo = Made("40000000", "00000000")
    kT = Made("3C300000", "00000000")
    kP1 = Made("3CA00000", "00000000")
    kP2 = Made("3C900000", "00000000")
    kP3 = Made("3C800000", "00000000")
    kP4 = Made("3C700000", "00000000")
    kP5 = Made("3C600000", "00000000")
    kP6 = Made("3C500000", "00000000")
    kP7 = Made("3C400000", "00000000")
    kP8 = Made("3C300000", "00000000")
    kC1 = Made("3FF62D1F", "8E7F446E")
    kC2 = Made("3FF1660B", "A86E3527")
    kC3 = Made("3FF77A9F", "5AEDAA9D")
    vOne = 1#
    gX = 0
    gLog = ""
    gOnes(1) = 1
End Sub

Public Function Run() As String
    Setup
    Ask1
    Ask2
    Ask3
    Ask4
    Ask5
    Ask6
    Ask7
    Ask8
    Ask9
    Ask10
    Ask11
    Ask12
    Ask13
    Ask14
    Ask15
    Ask16
    Ask17
    Ask18
    Ask19
    Ask20
    Ask21
    Ask22
    Ask23
    Ask24
    Ask25
    Ask26
    Ask27
    Ask28
    Ask29
    Ask30
    Ask31
    Ask32
    Ask33
    Ask34
    Ask35
    Ask36
    Ask37
    Ask38
    Ask39
    Run = gOut
End Function

Private Sub Ask1()
    Dim z As Double
    On Error GoTo Failed
    z = ((kOne + kP1) - (kOne + kP2))
    Reply "deep.02", Bits(z)
    Exit Sub
Failed:
    Reply "deep.02", "err " & Err.Number
End Sub

Private Sub Ask2()
    Dim z As Double
    On Error GoTo Failed
    z = ((kOne + kP1) - ((kOne + kP2) - (kOne + kP3))) - kOne
    Reply "deep.03", Bits(z)
    Exit Sub
Failed:
    Reply "deep.03", "err " & Err.Number
End Sub

Private Sub Ask3()
    Dim z As Double
    On Error GoTo Failed
    z = ((kOne + kP1) - ((kOne + kP2) - ((kOne + kP3) - (kOne + kP4))))
    Reply "deep.04", Bits(z)
    Exit Sub
Failed:
    Reply "deep.04", "err " & Err.Number
End Sub

Private Sub Ask4()
    Dim z As Double
    On Error GoTo Failed
    z = ((kOne + kP1) - ((kOne + kP2) - ((kOne + kP3) - ((kOne + kP4) - (kOne + kP5))))) - kOne
    Reply "deep.05", Bits(z)
    Exit Sub
Failed:
    Reply "deep.05", "err " & Err.Number
End Sub

Private Sub Ask5()
    Dim z As Double
    On Error GoTo Failed
    z = ((kOne + kP1) - ((kOne + kP2) - ((kOne + kP3) - ((kOne + kP4) - ((kOne + kP5) - (kOne + kP6))))))
    Reply "deep.06", Bits(z)
    Exit Sub
Failed:
    Reply "deep.06", "err " & Err.Number
End Sub

Private Sub Ask6()
    Dim z As Double
    On Error GoTo Failed
    z = ((kOne + kP1) - ((kOne + kP2) - ((kOne + kP3) - ((kOne + kP4) - ((kOne + kP5) - ((kOne + kP6) - (kOne + kP7))))))) - kOne
    Reply "deep.07", Bits(z)
    Exit Sub
Failed:
    Reply "deep.07", "err " & Err.Number
End Sub

Private Sub Ask7()
    Dim z As Double
    On Error GoTo Failed
    z = ((kOne + kP1) - ((kOne + kP2) - ((kOne + kP3) - ((kOne + kP4) - ((kOne + kP5) - ((kOne + kP6) - ((kOne + kP7) - (kOne + kP8))))))))
    Reply "deep.08", Bits(z)
    Exit Sub
Failed:
    Reply "deep.08", "err " & Err.Number
End Sub

Private Sub Ask8()
    Dim z As Double
    On Error GoTo Failed
    z = ((kA * kB - kA / kB) - (kB * kC1 - kC2 * kC3)) - ((kC1 * kC3 - kA * kC2) - (kB / kC3 - kC1 / kC2))
    Reply "deep.balanced", Bits(z)
    Exit Sub
Failed:
    Reply "deep.balanced", "err " & Err.Number
End Sub

Private Sub Ask9()
    Dim z As Double
    On Error GoTo Failed
    z = (kOne + kT) - OneF()
    Reply "wait.call", Bits(z)
    Exit Sub
Failed:
    Reply "wait.call", "err " & Err.Number
End Sub

Private Sub Ask10()
    Dim z As Double
    On Error GoTo Failed
    z = (kOne + kT) - OneArg(kOne)
    Reply "wait.call.arg", Bits(z)
    Exit Sub
Failed:
    Reply "wait.call.arg", "err " & Err.Number
End Sub

Private Sub Ask11()
    Dim z As Double
    On Error GoTo Failed
    z = (kOne + kT) - CDbl(OneV())
    Reply "wait.call.variant", Bits(z)
    Exit Sub
Failed:
    Reply "wait.call.variant", "err " & Err.Number
End Sub

Private Sub Ask12()
    Dim z As Double
    On Error GoTo Failed
    z = ((kOne + kP8) - ((kOne + kP6) - OneF())) - kOne
    Reply "wait.call.two", Bits(z)
    Exit Sub
Failed:
    Reply "wait.call.two", "err " & Err.Number
End Sub

Private Sub Ask13()
    Dim z As Double
    On Error GoTo Failed
    Dim o As VPrecBox
    Set o = New VPrecBox
    z = (kOne + kT) - o.Unit
    Reply "wait.property", Bits(z)
    Exit Sub
Failed:
    Reply "wait.property", "err " & Err.Number
End Sub

Private Sub Ask14()
    Dim z As Double
    On Error GoTo Failed
    z = ((kOne + kP1) - ((kOne + kP2) - ((kOne + kP3) - ((kOne + kP4) - ((kOne + kP5) - ((kOne + kP6) - OneF())))))) - kOne
    Reply "wait.deep.call", Bits(z)
    Exit Sub
Failed:
    Reply "wait.deep.call", "err " & Err.Number
End Sub

Private Sub Ask15()
    Dim z As Double
    On Error GoTo Failed
    z = (kOne + kT) - Abs(kOne)
    Reply "wait.abs", Bits(z)
    Exit Sub
Failed:
    Reply "wait.abs", "err " & Err.Number
End Sub

Private Sub Ask16()
    Dim z As Double
    On Error GoTo Failed
    z = (kOne + kT) - Sqr(kOne)
    Reply "wait.sqr", Bits(z)
    Exit Sub
Failed:
    Reply "wait.sqr", "err " & Err.Number
End Sub

Private Sub Ask17()
    Dim z As Double
    On Error GoTo Failed
    z = (kOne + kT) - Int(kOne)
    Reply "wait.int", Bits(z)
    Exit Sub
Failed:
    Reply "wait.int", "err " & Err.Number
End Sub

Private Sub Ask18()
    Dim z As Double
    On Error GoTo Failed
    z = (kOne + kT) - Exp(kZero)
    Reply "wait.exp", Bits(z)
    Exit Sub
Failed:
    Reply "wait.exp", "err " & Err.Number
End Sub

Private Sub Ask19()
    Dim z As Double
    On Error GoTo Failed
    z = (kOne + kT) - Cos(kZero)
    Reply "wait.cos", Bits(z)
    Exit Sub
Failed:
    Reply "wait.cos", "err " & Err.Number
End Sub

Private Sub Ask20()
    Dim z As Double
    On Error GoTo Failed
    z = (kOne + kT) - kOne ^ kTwo
    Reply "wait.pow", Bits(z)
    Exit Sub
Failed:
    Reply "wait.pow", "err " & Err.Number
End Sub

Private Sub Ask21()
    Dim z As Double
    On Error GoTo Failed
    z = (kOne + kT) - Round(kOne)
    Reply "wait.round", Bits(z)
    Exit Sub
Failed:
    Reply "wait.round", "err " & Err.Number
End Sub

Private Sub Ask22()
    Dim z As Double
    On Error GoTo Failed
    z = (kOne + kT) - CLng(kOne)
    Reply "wait.clng", Bits(z)
    Exit Sub
Failed:
    Reply "wait.clng", "err " & Err.Number
End Sub

Private Sub Ask23()
    Dim z As Double
    On Error GoTo Failed
    z = (kOne + kT) - Len("a")
    Reply "wait.len", Bits(z)
    Exit Sub
Failed:
    Reply "wait.len", "err " & Err.Number
End Sub

Private Sub Ask24()
    Dim z As Double
    On Error GoTo Failed
    z = (kOne + kT) - CDbl(vOne)
    Reply "wait.cdblvariant", Bits(z)
    Exit Sub
Failed:
    Reply "wait.cdblvariant", "err " & Err.Number
End Sub

Private Sub Ask25()
    Dim z As Double
    On Error GoTo Failed
    z = (kOne + kT) - CDbl(vOne * vOne)
    Reply "wait.variantop", Bits(z)
    Exit Sub
Failed:
    Reply "wait.variantop", "err " & Err.Number
End Sub

Private Sub Ask26()
    Dim z As Double
    On Error GoTo Failed
    z = (kOne + kT) - gOnes(kOne)
    Reply "wait.index", Bits(z)
    Exit Sub
Failed:
    Reply "wait.index", "err " & Err.Number
End Sub

Private Sub Ask27()
    Dim z As Double
    On Error GoTo Failed
    z = (kOne + kT) - CDbl(IIf(kOne > kZero, kOne, kZero))
    Reply "wait.iif", Bits(z)
    Exit Sub
Failed:
    Reply "wait.iif", "err " & Err.Number
End Sub

Private Sub Ask28()
    Dim z As Double
    On Error GoTo Failed
    z = (kOne + kT) - Val("1")
    Reply "wait.val", Bits(z)
    Exit Sub
Failed:
    Reply "wait.val", "err " & Err.Number
End Sub

Private Sub Ask29()
    Dim z As Double
    On Error GoTo Failed
    z = OneF() - (kOne + kT)
    Reply "swap.call", Bits(z)
    Exit Sub
Failed:
    Reply "swap.call", "err " & Err.Number
End Sub

Private Sub Ask30()
    Dim z As Double
    On Error GoTo Failed
    gX = 1
    z = gX + Bump()
    Reply "order.module", Bits(z)
    Exit Sub
Failed:
    Reply "order.module", "err " & Err.Number
End Sub

Private Sub Ask31()
    Dim z As Double
    On Error GoTo Failed
    gX = 1
    z = (gX) + Bump()
    Reply "order.module.paren", Bits(z)
    Exit Sub
Failed:
    Reply "order.module.paren", "err " & Err.Number
End Sub

Private Sub Ask32()
    Dim z As Double
    On Error GoTo Failed
    gX = 1
    z = gX * kOne + Bump()
    Reply "order.module.op", Bits(z)
    Exit Sub
Failed:
    Reply "order.module.op", "err " & Err.Number
End Sub

Private Sub Ask33()
    Dim z As Double
    On Error GoTo Failed
    Dim x As Double
    x = 1
    z = x + BumpR(x)
    Reply "order.local.byref", Bits(z)
    Exit Sub
Failed:
    Reply "order.local.byref", "err " & Err.Number
End Sub

Private Sub Ask34()
    Dim z As Double
    On Error GoTo Failed
    gX = 1
    z = Bump() + gX
    Reply "order.right", Bits(z)
    Exit Sub
Failed:
    Reply "order.right", "err " & Err.Number
End Sub

Private Sub Ask35()
    Dim z As Double
    On Error GoTo Failed
    Dim r(1) As Double
    r(1) = 1
    z = r(1) + BumpR(r(1))
    Reply "order.array", Bits(z)
    Exit Sub
Failed:
    Reply "order.array", "err " & Err.Number
End Sub

Private Sub Ask36()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = Say("A", 2) * Say("B", 3) + Say("C", 4)
    s = gLog
    Reply "order.log.sum", s
    Exit Sub
Failed:
    Reply "order.log.sum", "err " & Err.Number
End Sub

Private Sub Ask37()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = Say("A", 9) - Say("B", 2) * Say("C", 3)
    s = gLog
    Reply "order.log.nested", s
    Exit Sub
Failed:
    Reply "order.log.nested", "err " & Err.Number
End Sub

Private Sub Ask38()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = CDbl(Say("A", 9) > Say("B", 2))
    s = gLog
    Reply "order.log.compare", s
    Exit Sub
Failed:
    Reply "order.log.compare", "err " & Err.Number
End Sub

Private Sub Ask39()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = Say("A", 2) ^ Say("B", 3)
    s = gLog
    Reply "order.log.power", s
    Exit Sub
Failed:
    Reply "order.log.power", "err " & Err.Number
End Sub

Private Function OneF() As Double
    OneF = 1
End Function
Private Function OneV() As Variant
    OneV = 1#
End Function
Private Function OneArg(ByVal x As Double) As Double
    OneArg = x
End Function

Private Function Bump() As Double
    gX = gX + 1
    Bump = 10
End Function
Private Function BumpR(ByRef r As Double) As Double
    r = r + 1
    BumpR = 10
End Function
Private Function Say(ByVal c As String, ByVal x As Double) As Double
    gLog = gLog & c
    Say = x
End Function
