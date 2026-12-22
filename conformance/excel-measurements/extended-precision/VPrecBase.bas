Attribute VB_Name = "VPrecBase"
Option Explicit
' Where does VBA round a Double expression? (dc-77u9b) Written by gen.py; predictions.tsv has
' each case's question and the answers that would settle it.
Private kA As Double
Private kB As Double
Private kAB As Double
Private kQ As Double
Private kOne As Double
Private kT As Double
Private kU As Double
Private kBig As Double
Private kTiny As Double
Private kH As Double
Private kMax As Double
Private kMaxHalf As Double
Private kAddX As Double
Private kAddY As Double
Private kSubX As Double
Private kSubY As Double
Private kMulX As Double
Private kMulY As Double
Private kDivX As Double
Private kDivY As Double
Private kSmX As Double
Private kSmY As Double
Private kSdX As Double
Private kSdY As Double
Private kRootX As Double
Private kC1 As Double
Private kC2 As Double
Private kC3 As Double

Private Sub Setup()
    gOut = ""
    kA = Made("3FFD2231", "571A0B95")
    kB = Made("3FF9B05B", "FD7C52AB")
    kAB = Made("40076346", "5B6F3DD9")
    kQ = Made("3FF2253D", "0CF9C43F")
    kOne = Made("3FF00000", "00000000")
    kT = Made("3C300000", "00000000")
    kU = Made("3C800000", "00000000")
    kBig = Made("7E37E43C", "8800759C")
    kTiny = Made("01A56E1F", "C2F8F359")
    kH = Made("43B00000", "00000000")
    kMax = Made("7FEFFFFF", "FFFFFFFF")
    kMaxHalf = Made("7C8FFFFF", "FFFFFFFF")
    kAddX = Made("3FF11F45", "050E3ADB")
    kAddY = Made("3E6F818F", "8300090F")
    kSubX = Made("3FF150AE", "6B674E9D")
    kSubY = Made("3F095CD2", "C2F23FFB")
    kMulX = Made("3FFF2360", "5038ABB6")
    kMulY = Made("3FF8EBBB", "35B783F7")
    kDivX = Made("3FFB2614", "80413432")
    kDivY = Made("3FF1178B", "D6F3B958")
    kSmX = Made("1FFA8FEB", "5F02165B")
    kSmY = Made("1FF8D675", "CACE3739")
    kSdX = Made("0176E494", "A3C7C52F")
    kSdY = Made("416FC8C3", "E96248B0")
    kRootX = Made("400953F6", "EDF1013A")
    kC1 = Made("3FF62D1F", "8E7F446E")
    kC2 = Made("3FF1660B", "A86E3527")
    kC3 = Made("3FF77A9F", "5AEDAA9D")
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
    Run = gOut
End Function

Private Sub Ask1()
    Dim z As Double
    On Error GoTo Failed
    z = kA * kB - kAB
    Reply "base.mul", Bits(z)
    Exit Sub
Failed:
    Reply "base.mul", "err " & Err.Number
End Sub

Private Sub Ask2()
    Dim z As Double
    On Error GoTo Failed
    z = kAB - kA * kB
    Reply "base.mul.right", Bits(z)
    Exit Sub
Failed:
    Reply "base.mul.right", "err " & Err.Number
End Sub

Private Sub Ask3()
    Dim z As Double
    On Error GoTo Failed
    z = kA / kB - kQ
    Reply "base.div", Bits(z)
    Exit Sub
Failed:
    Reply "base.div", "err " & Err.Number
End Sub

Private Sub Ask4()
    Dim z As Double
    On Error GoTo Failed
    z = (kOne + kT) - kOne
    Reply "base.add", Bits(z)
    Exit Sub
Failed:
    Reply "base.add", "err " & Err.Number
End Sub

Private Sub Ask5()
    Dim z As Double
    On Error GoTo Failed
    z = (kOne - kU) - kOne
    Reply "base.sub", Bits(z)
    Exit Sub
Failed:
    Reply "base.sub", "err " & Err.Number
End Sub

Private Sub Ask6()
    Dim z As Double
    On Error GoTo Failed
    z = kH + kOne - kH
    Reply "base.add.noparen", Bits(z)
    Exit Sub
Failed:
    Reply "base.add.noparen", "err " & Err.Number
End Sub

Private Sub Ask7()
    Dim z As Double
    On Error GoTo Failed
    z = (kA * kB) - kAB
    Reply "base.paren", Bits(z)
    Exit Sub
Failed:
    Reply "base.paren", "err " & Err.Number
End Sub

Private Sub Ask8()
    Dim z As Double
    On Error GoTo Failed
    z = -(kA * kB) + kAB
    Reply "base.neg", Bits(z)
    Exit Sub
Failed:
    Reply "base.neg", "err " & Err.Number
End Sub

Private Sub Ask9()
    Dim z As Double
    On Error GoTo Failed
    z = kC1 * kC2 * kC3
    Reply "base.chain", Bits(z)
    Exit Sub
Failed:
    Reply "base.chain", "err " & Err.Number
End Sub

Private Sub Ask10()
    Dim z As Double
    On Error GoTo Failed
    z = kA * kB - kA * kB
    Reply "base.fused", Bits(z)
    Exit Sub
Failed:
    Reply "base.fused", "err " & Err.Number
End Sub

Private Sub Ask11()
    Dim z As Double
    On Error GoTo Failed
    Dim x As Double, y As Double, w As Double
    x = kA: y = kB: w = kAB
    z = x * y - w
    Reply "base.locals", Bits(z)
    Exit Sub
Failed:
    Reply "base.locals", "err " & Err.Number
End Sub

Private Sub Ask12()
    Dim z As Double
    On Error GoTo Failed
    Dim r(2) As Double
    r(0) = kA: r(1) = kB: r(2) = kAB
    z = r(0) * r(1) - r(2)
    Reply "base.array.operands", Bits(z)
    Exit Sub
Failed:
    Reply "base.array.operands", "err " & Err.Number
End Sub

Private Sub Ask13()
    Dim z As Double
    On Error GoTo Failed
    Dim r As TRec
    r.x = kA: r.y = kB: r.w = kAB
    z = r.x * r.y - r.w
    Reply "base.record.operands", Bits(z)
    Exit Sub
Failed:
    Reply "base.record.operands", "err " & Err.Number
End Sub

Private Sub Ask14()
    Dim z As Double
    On Error GoTo Failed
    Dim r As TRec
    r.x = kA: r.y = kB: r.w = kAB
    With r
        z = .x * .y - .w
    End With
    Reply "base.with.operands", Bits(z)
    Exit Sub
Failed:
    Reply "base.with.operands", "err " & Err.Number
End Sub

Private Sub Ask15()
    Dim z As Double
    On Error GoTo Failed
    z = kBig * kBig / kBig
    Reply "base.range.over", Bits(z)
    Exit Sub
Failed:
    Reply "base.range.over", "err " & Err.Number
End Sub

Private Sub Ask16()
    Dim z As Double
    On Error GoTo Failed
    z = kTiny * kTiny / kTiny
    Reply "base.range.under", Bits(z)
    Exit Sub
Failed:
    Reply "base.range.under", "err " & Err.Number
End Sub

Private Sub Ask17()
    Dim z As Double
    On Error GoTo Failed
    z = kBig * kBig
    Reply "base.range.store", Bits(z)
    Exit Sub
Failed:
    Reply "base.range.store", "err " & Err.Number
End Sub

Private Sub Ask18()
    Dim z As Double
    On Error GoTo Failed
    z = kMax + kMaxHalf
    Reply "base.range.edge", Bits(z)
    Exit Sub
Failed:
    Reply "base.range.edge", "err " & Err.Number
End Sub

Private Sub Ask19()
    Dim s As String
    On Error GoTo Failed
    s = CStr(kBig * kBig > kBig)
    Reply "base.range.cmp", s
    Exit Sub
Failed:
    Reply "base.range.cmp", "err " & Err.Number
End Sub

Private Sub Ask20()
    Dim z As Double
    On Error GoTo Failed
    z = kAddX + kAddY
    Reply "dr.add", Bits(z)
    Exit Sub
Failed:
    Reply "dr.add", "err " & Err.Number
End Sub

Private Sub Ask21()
    Dim z As Double
    On Error GoTo Failed
    z = kSubX - kSubY
    Reply "dr.sub", Bits(z)
    Exit Sub
Failed:
    Reply "dr.sub", "err " & Err.Number
End Sub

Private Sub Ask22()
    Dim z As Double
    On Error GoTo Failed
    z = kMulX * kMulY
    Reply "dr.mul", Bits(z)
    Exit Sub
Failed:
    Reply "dr.mul", "err " & Err.Number
End Sub

Private Sub Ask23()
    Dim z As Double
    On Error GoTo Failed
    z = kDivX / kDivY
    Reply "dr.div", Bits(z)
    Exit Sub
Failed:
    Reply "dr.div", "err " & Err.Number
End Sub

Private Sub Ask24()
    Dim z As Double
    On Error GoTo Failed
    z = kSmX * kSmY
    Reply "dr.mul.subnormal", Bits(z)
    Exit Sub
Failed:
    Reply "dr.mul.subnormal", "err " & Err.Number
End Sub

Private Sub Ask25()
    Dim z As Double
    On Error GoTo Failed
    z = kSdX / kSdY
    Reply "dr.div.subnormal", Bits(z)
    Exit Sub
Failed:
    Reply "dr.div.subnormal", "err " & Err.Number
End Sub

Private Sub Ask26()
    Dim z As Double
    On Error GoTo Failed
    z = Sqr(kRootX)
    Reply "dr.sqr", Bits(z)
    Exit Sub
Failed:
    Reply "dr.sqr", "err " & Err.Number
End Sub

Private Sub Ask27()
    Dim z As Double
    On Error GoTo Failed
    z = kAddX
    z = z + kAddY
    Reply "dr.self", Bits(z)
    Exit Sub
Failed:
    Reply "dr.self", "err " & Err.Number
End Sub

Private Sub Ask28()
    Dim z As Double
    On Error GoTo Failed
    Dim r(1) As Double
    r(1) = kAddX
    r(1) = r(1) + kAddY
    z = r(1)
    Reply "dr.array", Bits(z)
    Exit Sub
Failed:
    Reply "dr.array", "err " & Err.Number
End Sub

Private Sub Ask29()
    Dim z As Double
    On Error GoTo Failed
    z = AddThem(kAddX, kAddY)
    Reply "dr.return", Bits(z)
    Exit Sub
Failed:
    Reply "dr.return", "err " & Err.Number
End Sub

Private Sub Ask30()
    Dim z As Double
    On Error GoTo Failed
    z = Same(kAddX + kAddY)
    Reply "dr.arg", Bits(z)
    Exit Sub
Failed:
    Reply "dr.arg", "err " & Err.Number
End Sub

Private Sub Ask31()
    Dim z As Double
    On Error GoTo Failed
    z = CDbl(kAddX + kAddY)
    Reply "dr.cdbl", Bits(z)
    Exit Sub
Failed:
    Reply "dr.cdbl", "err " & Err.Number
End Sub

Private Sub Ask32()
    Dim z As Double
    On Error GoTo Failed
    Dim v As Variant
    v = kAddX + kAddY
    z = v
    Reply "dr.variant.target", Bits(z)
    Exit Sub
Failed:
    Reply "dr.variant.target", "err " & Err.Number
End Sub

Private Sub Ask33()
    Dim z As Double
    On Error GoTo Failed
    Dim v As Variant, w As Variant
    v = kAddX: w = kAddY
    z = v + w
    Reply "dr.variant.add", Bits(z)
    Exit Sub
Failed:
    Reply "dr.variant.add", "err " & Err.Number
End Sub

Private Sub Ask34()
    Dim z As Double
    On Error GoTo Failed
    Dim v As Variant, w As Variant
    v = kSubX: w = kSubY
    z = v - w
    Reply "dr.variant.sub", Bits(z)
    Exit Sub
Failed:
    Reply "dr.variant.sub", "err " & Err.Number
End Sub

Private Sub Ask35()
    Dim z As Double
    On Error GoTo Failed
    Dim v As Variant, w As Variant
    v = kMulX: w = kMulY
    z = v * w
    Reply "dr.variant.mul", Bits(z)
    Exit Sub
Failed:
    Reply "dr.variant.mul", "err " & Err.Number
End Sub

Private Sub Ask36()
    Dim z As Double
    On Error GoTo Failed
    Dim v As Variant, w As Variant
    v = kDivX: w = kDivY
    z = v / w
    Reply "dr.variant.div", Bits(z)
    Exit Sub
Failed:
    Reply "dr.variant.div", "err " & Err.Number
End Sub

Private Sub Ask37()
    Dim z As Double
    On Error GoTo Failed
    Dim v As Variant
    v = kAddX
    z = v + kAddY
    Reply "dr.variant.mixed", Bits(z)
    Exit Sub
Failed:
    Reply "dr.variant.mixed", "err " & Err.Number
End Sub

Private Function AddThem(ByVal x As Double, ByVal y As Double) As Double
    AddThem = x + y
End Function

Private Function Same(ByVal x As Double) As Double
    Same = x
End Function
