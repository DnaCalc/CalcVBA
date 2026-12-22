Attribute VB_Name = "VPrecCall"
Option Explicit
' Where does VBA round a Double expression? (dc-77u9b) Written by gen.py; predictions.tsv has
' each case's question and the answers that would settle it.
Private kA As Double
Private kB As Double
Private kAB As Double
Private kZero As Double
Private kOne As Double
Private kHalf As Double
Private kT As Double
Private kU As Double
Private kMid24 As Double

Private Sub Setup()
    gOut = ""
    kA = Made("3FFD2231", "571A0B95")
    kB = Made("3FF9B05B", "FD7C52AB")
    kAB = Made("40076346", "5B6F3DD9")
    kZero = Made("00000000", "00000000")
    kOne = Made("3FF00000", "00000000")
    kHalf = Made("3FE00000", "00000000")
    kT = Made("3C300000", "00000000")
    kU = Made("3C800000", "00000000")
    kMid24 = Made("3FF00000", "10000000")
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
    Run = gOut
End Function

Private Sub Ask1()
    Dim z As Double
    On Error GoTo Failed
    z = LessV(kA * kB)
    Reply "call.byval", Bits(z)
    Exit Sub
Failed:
    Reply "call.byval", "err " & Err.Number
End Sub

Private Sub Ask2()
    Dim z As Double
    On Error GoTo Failed
    z = LessR(kA * kB)
    Reply "call.byref", Bits(z)
    Exit Sub
Failed:
    Reply "call.byref", "err " & Err.Number
End Sub

Private Sub Ask3()
    Dim z As Double
    On Error GoTo Failed
    z = LessVV(kA * kB)
    Reply "call.byval.variant", Bits(z)
    Exit Sub
Failed:
    Reply "call.byval.variant", "err " & Err.Number
End Sub

Private Sub Ask4()
    Dim z As Double
    On Error GoTo Failed
    z = LessRV(kA * kB)
    Reply "call.byref.variant", Bits(z)
    Exit Sub
Failed:
    Reply "call.byref.variant", "err " & Err.Number
End Sub

Private Sub Ask5()
    Dim z As Double
    On Error GoTo Failed
    z = SingV(kMid24 + kT)
    Reply "call.byval.single", Bits(z)
    Exit Sub
Failed:
    Reply "call.byval.single", "err " & Err.Number
End Sub

Private Sub Ask6()
    Dim n As Long
    On Error GoTo Failed
    n = LongV(kHalf + kT)
    Reply "call.byval.long", CStr(n)
    Exit Sub
Failed:
    Reply "call.byval.long", "err " & Err.Number
End Sub

Private Sub Ask7()
    Dim z As Double
    On Error GoTo Failed
    z = LessO(x:=kA * kB)
    Reply "call.optional", Bits(z)
    Exit Sub
Failed:
    Reply "call.optional", "err " & Err.Number
End Sub

Private Sub Ask8()
    Dim z As Double
    On Error GoTo Failed
    z = LessP(kA * kB)
    Reply "call.paramarray", Bits(z)
    Exit Sub
Failed:
    Reply "call.paramarray", "err " & Err.Number
End Sub

Private Sub Ask9()
    Dim z As Double
    On Error GoTo Failed
    Dim o As VPrecBox
    Set o = New VPrecBox
    z = o.Less(kA * kB)
    Reply "call.method", Bits(z)
    Exit Sub
Failed:
    Reply "call.method", "err " & Err.Number
End Sub

Private Sub Ask10()
    Dim z As Double
    On Error GoTo Failed
    Dim o As VPrecBox
    Set o = New VPrecBox
    o.Total = kA * kB
    z = o.Total - kAB
    Reply "call.let", Bits(z)
    Exit Sub
Failed:
    Reply "call.let", "err " & Err.Number
End Sub

Private Sub Ask11()
    Dim z As Double
    On Error GoTo Failed
    Dim x As Double
    GiveR x
    z = x - kAB
    Reply "call.outparam", Bits(z)
    Exit Sub
Failed:
    Reply "call.outparam", "err " & Err.Number
End Sub

Private Sub Ask12()
    Dim z As Double
    On Error GoTo Failed
    Dim x As Double
    z = GiveS(x)
    Reply "call.byref.same", Bits(z)
    Exit Sub
Failed:
    Reply "call.byref.same", "err " & Err.Number
End Sub

Private Sub Ask13()
    Dim z As Double
    On Error GoTo Failed
    z = Prod() - kAB
    Reply "ret.double", Bits(z)
    Exit Sub
Failed:
    Reply "ret.double", "err " & Err.Number
End Sub

Private Sub Ask14()
    Dim z As Double
    On Error GoTo Failed
    z = ProdV() - kAB
    Reply "ret.variant", Bits(z)
    Exit Sub
Failed:
    Reply "ret.variant", "err " & Err.Number
End Sub

Private Sub Ask15()
    Dim z As Double
    On Error GoTo Failed
    z = ProdS()
    Reply "ret.single", Bits(z)
    Exit Sub
Failed:
    Reply "ret.single", "err " & Err.Number
End Sub

Private Sub Ask16()
    Dim z As Double
    On Error GoTo Failed
    z = ProdT() - kOne
    Reply "ret.single.used", Bits(z)
    Exit Sub
Failed:
    Reply "ret.single.used", "err " & Err.Number
End Sub

Private Sub Ask17()
    Dim z As Double
    On Error GoTo Failed
    z = ProdN()
    Reply "ret.reread", Bits(z)
    Exit Sub
Failed:
    Reply "ret.reread", "err " & Err.Number
End Sub

Private Sub Ask18()
    Dim z As Double
    On Error GoTo Failed
    Dim o As VPrecBox
    Set o = New VPrecBox
    z = o.Product - kAB
    Reply "ret.property", Bits(z)
    Exit Sub
Failed:
    Reply "ret.property", "err " & Err.Number
End Sub

Private Sub Ask19()
    Dim z As Double
    On Error GoTo Failed
    Dim o As Object
    Set o = New VPrecBox
    z = o.Product - kAB
    Reply "ret.method.late", Bits(z)
    Exit Sub
Failed:
    Reply "ret.method.late", "err " & Err.Number
End Sub

Private Sub Ask20()
    Dim s As String
    On Error GoTo Failed
    s = CStr(ProdC() = kA * kB)
    Reply "ret.compare", s
    Exit Sub
Failed:
    Reply "ret.compare", "err " & Err.Number
End Sub

Private Sub Ask21()
    Dim z As Double
    On Error GoTo Failed
    z = IIf(kOne > kZero, kA * kB, kZero) - kAB
    Reply "pass.iif", Bits(z)
    Exit Sub
Failed:
    Reply "pass.iif", "err " & Err.Number
End Sub

Private Sub Ask22()
    Dim z As Double
    On Error GoTo Failed
    z = Choose(1, kA * kB) - kAB
    Reply "pass.choose", Bits(z)
    Exit Sub
Failed:
    Reply "pass.choose", "err " & Err.Number
End Sub

Private Sub Ask23()
    Dim z As Double
    On Error GoTo Failed
    z = Switch(kOne > kZero, kA * kB) - kAB
    Reply "pass.switch", Bits(z)
    Exit Sub
Failed:
    Reply "pass.switch", "err " & Err.Number
End Sub

Private Sub Ask24()
    Dim z As Double
    On Error GoTo Failed
    z = CVar(kA * kB) - kAB
    Reply "pass.cvar", Bits(z)
    Exit Sub
Failed:
    Reply "pass.cvar", "err " & Err.Number
End Sub

Private Sub Ask25()
    Dim z As Double
    On Error GoTo Failed
    z = CDbl(kA * kB) - kAB
    Reply "pass.cdbl", Bits(z)
    Exit Sub
Failed:
    Reply "pass.cdbl", "err " & Err.Number
End Sub

Private Sub Ask26()
    Dim z As Double
    On Error GoTo Failed
    z = CDbl(kOne + kT) * kOne - kOne
    Reply "pass.cdbl.op", Bits(z)
    Exit Sub
Failed:
    Reply "pass.cdbl.op", "err " & Err.Number
End Sub

Private Sub Ask27()
    Dim z As Double
    On Error GoTo Failed
    z = CDbl(CDate(kA * kB)) - kAB
    Reply "pass.cdate", Bits(z)
    Exit Sub
Failed:
    Reply "pass.cdate", "err " & Err.Number
End Sub

Private Function LessV(ByVal x As Double) As Double
    LessV = x - kAB
End Function

Private Function LessR(ByRef x As Double) As Double
    LessR = x - kAB
End Function

Private Function LessVV(ByVal x As Variant) As Double
    LessVV = x - kAB
End Function

Private Function LessRV(ByRef x As Variant) As Double
    LessRV = x - kAB
End Function

Private Function SingV(ByVal x As Single) As Double
    SingV = x
End Function

Private Function LongV(ByVal x As Long) As Long
    LongV = x
End Function

Private Function LessO(Optional ByVal x As Double) As Double
    LessO = x - kAB
End Function

Private Function LessP(ParamArray x() As Variant) As Double
    LessP = x(0) - kAB
End Function

Private Sub GiveR(ByRef r As Double)
    r = kA * kB
End Sub

Private Function GiveS(ByRef r As Double) As Double
    r = kA * kB
    GiveS = r - kAB
End Function

Private Function Prod() As Double
    Prod = kA * kB
End Function

Private Function ProdV() As Variant
    ProdV = kA * kB
End Function

Private Function ProdS() As Single
    ProdS = kMid24 + kT
End Function

Private Function ProdT() As Single
    ProdT = kOne + kU
End Function

Private Function ProdN() As Double
    ProdN = kA * kB
    ProdN = ProdN - kAB
End Function

Private Function ProdC() As Double
    ProdC = kA * kB
End Function
