Attribute VB_Name = "VOrderMore"
Option Explicit
' In what order does VBA run the calls in an expression, and how deep may it nest? (dc-ocdkd)
' Written by order.py.
Private kZero As Double, kHalf As Double, kOne As Double, kTwo As Double, kThree As Double, kA As Double, kB As Double
Private kT As Double, kU As Double, kBig As Double, kTiny As Double, kSng As Single, kLng As Long, kCur As Currency, vOne As Variant
Private gL As Long, gV As Variant, gS As String, gR(5) As Double, gR2(5, 5) As Double
Private gLA(5) As Long, gVA(5) As Variant, gSA(5) As String
Private VarL As Long
Private VarI As Integer
Private VarC As Currency
Private VarB As Boolean
Private VarT As Date
Private VarF As Single

Private Sub Setup()
    Dim i As Long
    gOut = ""
    For i = 1 To 5
        gR(i) = i
    Next i
    kZero = 0: kHalf = 0.5: kOne = 1: kTwo = 2: kThree = 3: kSng = 1: kLng = 1: kCur = 1: vOne = 1#
    kA = Made("3FFD2231", "571A0B95")
    kB = Made("3FF9B05B", "FD7C52AB")
    kT = Made("3C300000", "00000000")
    kU = Made("3C800000", "00000000")
    kBig = Made("7E37E43C", "8800759C")
    kTiny = Made("01A56E1F", "C2F8F359")
End Sub

Public Function VOrderMoreAnswers() As String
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
    Ask40
    Ask41
    Ask42
    Ask43
    Ask44
    Ask45
    Ask46
    Ask47
    Ask48
    Ask49
    Ask50
    Ask51
    Ask52
    Ask53
    Ask54
    Ask55
    Ask56
    Ask57
    Ask58
    Ask59
    Ask60
    Ask61
    Ask62
    Ask63
    Ask64
    Ask65
    Ask66
    Ask67
    Ask68
    Ask69
    Ask70
    Ask71
    Ask72
    Ask73
    Ask74
    Ask75
    Ask76
    Ask77
    Ask78
    Ask79
    Ask80
    Ask81
    Ask82
    Ask83
    Ask84
    Ask85
    Ask86
    Ask87
    Ask88
    Ask89
    Ask90
    Ask91
    Ask92
    Ask93
    Ask94
    Ask95
    Ask96
    Ask97
    Ask98
    Ask99
    Ask100
    Ask101
    Ask102
    Ask103
    Ask104
    Ask105
    Ask106
    Ask107
    Ask108
    Ask109
    Ask110
    Ask111
    Ask112
    Ask113
    Ask114
    Ask115
    Ask116
    VOrderMoreAnswers = gOut
End Function

Private Sub Ask1()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    If DD("A", 2) > 0 And DD("B", 3) + DD("C", 4) > 0 Then z = 1
    s = gLog
    Reply "More.scope.and", s
    Exit Sub
Failed:
    Reply "More.scope.and", "err " & Err.Number
End Sub

Private Sub Ask2()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = LL("A", 2) + CLng(DD("B", 3) + DD("C", 4))
    s = gLog
    Reply "More.scope.long", s
    Exit Sub
Failed:
    Reply "More.scope.long", "err " & Err.Number
End Sub

Private Sub Ask3()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = LL("A", LL("B", 3)) + CLng(DD("C", 4) + DD("D", 5))
    s = gLog
    Reply "More.scope.long.args", s
    Exit Sub
Failed:
    Reply "More.scope.long.args", "err " & Err.Number
End Sub

Private Sub Ask4()
    Dim s As String
    Dim t As String
    On Error GoTo Failed
    gLog = ""
    t = SS("A", "x") & CStr(DD("B", 3) + DD("C", 4))
    s = gLog
    Reply "More.scope.string", s
    Exit Sub
Failed:
    Reply "More.scope.string", "err " & Err.Number
End Sub

Private Sub Ask5()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = VV("A", 2#) + (DD("B", 3) + DD("C", 4))
    s = gLog
    Reply "More.scope.variant", s
    Exit Sub
Failed:
    Reply "More.scope.variant", "err " & Err.Number
End Sub

Private Sub Ask6()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (DD("A", 2) + DD("B", 3)) + VV("C", 4#) + (DD("D", 5) + DD("E", 6))
    s = gLog
    Reply "More.scope.variant.two", s
    Exit Sub
Failed:
    Reply "More.scope.variant.two", "err " & Err.Number
End Sub

Private Sub Ask7()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = IIf(DD("A", 2) + DD("B", 3) > 0, DD("C", 4) + DD("D", 5), DD("E", 6))
    s = gLog
    Reply "More.scope.iif", s
    Exit Sub
Failed:
    Reply "More.scope.iif", "err " & Err.Number
End Sub

Private Sub Ask8()
    Dim s As String
    Dim v As Variant
    On Error GoTo Failed
    gLog = ""
    v = Array(DD("A", 2) + DD("B", 3), DD("C", 4) + DD("D", 5))
    s = gLog
    Reply "More.scope.array", s
    Exit Sub
Failed:
    Reply "More.scope.array", "err " & Err.Number
End Sub

Private Sub Ask9()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    Dim o As Object
    Set o = New VOrderBox
    z = o.Say("A", DD("B", 3) + DD("C", 4))
    s = gLog
    Reply "More.scope.late", s
    Exit Sub
Failed:
    Reply "More.scope.late", "err " & Err.Number
End Sub

Private Sub Ask10()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    Dim o As Object
    Set o = New VOrderBox
    z = DD("D", 5) + o.Say("A", DD("B", 3) + DD("C", 4))
    s = gLog
    Reply "More.scope.late.sum", s
    Exit Sub
Failed:
    Reply "More.scope.late.sum", "err " & Err.Number
End Sub

Private Sub Ask11()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    With Box("A")
        z = .Say("B", 1) + DD("C", 4)
    End With
    s = gLog
    Reply "More.scope.with", s
    Exit Sub
Failed:
    Reply "More.scope.with", "err " & Err.Number
End Sub

Private Sub Ask12()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = Box("A").Say("B", 1) + Box("C").Say("D", 1)
    s = gLog
    Reply "More.scope.object", s
    Exit Sub
Failed:
    Reply "More.scope.object", "err " & Err.Number
End Sub

Private Sub Ask13()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    Select Case DD("A", 2) + DD("B", 3)
        Case DD("C", 4) + DD("D", 5): z = 1
    End Select
    s = gLog
    Reply "More.scope.select", s
    Exit Sub
Failed:
    Reply "More.scope.select", "err " & Err.Number
End Sub

Private Sub Ask14()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    For z = DD("A", 2) + DD("B", 3) To DD("C", 4) + DD("D", 5) Step DD("E", 6) + 1
    Next z
    s = gLog
    Reply "More.scope.for", s
    Exit Sub
Failed:
    Reply "More.scope.for", "err " & Err.Number
End Sub

Private Sub Ask15()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    If DD("A", 2) + DD("B", 3) > 99 Then
    ElseIf DD("C", 4) + DD("D", 5) > 0 Then
    End If
    s = gLog
    Reply "More.scope.if.line", s
    Exit Sub
Failed:
    Reply "More.scope.if.line", "err " & Err.Number
End Sub

Private Sub Ask16()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = TwoL("X", LL("A", 2), LL("B", 3))
    s = gLog
    Reply "More.args.long", s
    Exit Sub
Failed:
    Reply "More.args.long", "err " & Err.Number
End Sub

Private Sub Ask17()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = TwoL("X", LL("A", 2), LL("B", 3)) + DD("C", 4)
    s = gLog
    Reply "More.args.long.sum", s
    Exit Sub
Failed:
    Reply "More.args.long.sum", "err " & Err.Number
End Sub

Private Sub Ask18()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = TwoL("X", LL("A", 2), LL("B", 3)) + LL("C", 4)
    s = gLog
    Reply "More.args.long.long", s
    Exit Sub
Failed:
    Reply "More.args.long.long", "err " & Err.Number
End Sub

Private Sub Ask19()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = TwoS("X", SS("A", "x"), SS("B", "y")) + DD("C", 4)
    s = gLog
    Reply "More.args.string", s
    Exit Sub
Failed:
    Reply "More.args.string", "err " & Err.Number
End Sub

Private Sub Ask20()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = TwoV("X", VV("A", 2#), VV("B", 3#)) + DD("C", 4)
    s = gLog
    Reply "More.args.variant", s
    Exit Sub
Failed:
    Reply "More.args.variant", "err " & Err.Number
End Sub

Private Sub Ask21()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = TwoR("X", DD("A", 2), DD("B", 3)) + DD("C", 4)
    s = gLog
    Reply "More.args.byref", s
    Exit Sub
Failed:
    Reply "More.args.byref", "err " & Err.Number
End Sub

Private Sub Ask22()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    Sink DD("A", 2) + DD("B", 3), DD("C", 4) + DD("D", 5)
    s = gLog
    Reply "More.args.sub", s
    Exit Sub
Failed:
    Reply "More.args.sub", "err " & Err.Number
End Sub

Private Sub Ask23()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    Dim o As VOrderBox
    Set o = New VOrderBox
    o.Take DD("A", 2) + DD("B", 3), DD("C", 4) + DD("D", 5)
    s = gLog
    Reply "More.args.method", s
    Exit Sub
Failed:
    Reply "More.args.method", "err " & Err.Number
End Sub

Private Sub Ask24()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (DD("A", 2) + DD("B", 3)) ^ (DD("C", 4) + DD("D", 5))
    s = gLog
    Reply "More.args.pow", s
    Exit Sub
Failed:
    Reply "More.args.pow", "err " & Err.Number
End Sub

Private Sub Ask25()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    gLA(LL("A", 2)) = LL("B", 3)
    s = gLog
    Reply "More.store.long", s
    Exit Sub
Failed:
    Reply "More.store.long", "err " & Err.Number
End Sub

Private Sub Ask26()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    gLA(LL("A", 2)) = LL("B", 3) + LL("C", 4)
    s = gLog
    Reply "More.store.long.sum", s
    Exit Sub
Failed:
    Reply "More.store.long.sum", "err " & Err.Number
End Sub

Private Sub Ask27()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    gR(LL("A", 2)) = DD("B", 3)
    s = gLog
    Reply "More.store.double", s
    Exit Sub
Failed:
    Reply "More.store.double", "err " & Err.Number
End Sub

Private Sub Ask28()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    gR(LL("A", 2)) = LL("B", 3)
    s = gLog
    Reply "More.store.long.real", s
    Exit Sub
Failed:
    Reply "More.store.long.real", "err " & Err.Number
End Sub

Private Sub Ask29()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    gVA(LL("A", 2)) = VV("B", 3#)
    s = gLog
    Reply "More.store.variant", s
    Exit Sub
Failed:
    Reply "More.store.variant", "err " & Err.Number
End Sub

Private Sub Ask30()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    gSA(LL("A", 2)) = SS("B", "y")
    s = gLog
    Reply "More.store.string", s
    Exit Sub
Failed:
    Reply "More.store.string", "err " & Err.Number
End Sub

Private Sub Ask31()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    gR2(LL("A", 2), LL("B", 3)) = DD("C", 4) + DD("D", 5)
    s = gLog
    Reply "More.store.pair", s
    Exit Sub
Failed:
    Reply "More.store.pair", "err " & Err.Number
End Sub

Private Sub Ask32()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    Dim o As VOrderBox
    Set o = New VOrderBox
    o.Item(LL("A", 2)) = DD("B", 3) + DD("C", 4)
    s = gLog
    Reply "More.store.property", s
    Exit Sub
Failed:
    Reply "More.store.property", "err " & Err.Number
End Sub

Private Sub Ask33()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    Box("A").Unit = DD("B", 3) + DD("C", 4)
    s = gLog
    Reply "More.store.box", s
    Exit Sub
Failed:
    Reply "More.store.box", "err " & Err.Number
End Sub

Private Sub Ask34()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = gR(LL("A", 2) + LL("B", 3)) + gR(CLng(DD("C", 1) + DD("D", 2)))
    s = gLog
    Reply "More.store.array.function", s
    Exit Sub
Failed:
    Reply "More.store.array.function", "err " & Err.Number
End Sub

Private Sub Ask35()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = FF("A", 2) * LL("B", 3) + FF("C", 4)
    s = gLog
    Reply "More.single.long", s
    Exit Sub
Failed:
    Reply "More.single.long", "err " & Err.Number
End Sub

Private Sub Ask36()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = CCur(DD("A", 2)) * CCur(DD("B", 3)) + CCur(DD("C", 4))
    s = gLog
    Reply "More.currency.three", s
    Exit Sub
Failed:
    Reply "More.currency.three", "err " & Err.Number
End Sub

Private Sub Ask37()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = CDate(DD("A", 2)) + CDate(DD("B", 3)) + CDate(DD("C", 4))
    s = gLog
    Reply "More.date.two", s
    Exit Sub
Failed:
    Reply "More.date.two", "err " & Err.Number
End Sub

Private Sub Ask38()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = CBool(DD("A", 2)) + CBool(DD("B", 3)) * CBool(DD("C", 4))
    s = gLog
    Reply "More.bool.three", s
    Exit Sub
Failed:
    Reply "More.bool.three", "err " & Err.Number
End Sub

Private Sub Ask39()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = Round(DD("A", 2), 1) + DD("B", 3)
    s = gLog
    Reply "More.round", s
    Exit Sub
Failed:
    Reply "More.round", "err " & Err.Number
End Sub

Private Sub Ask40()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = Exp(DD("A", 2)) + Log(DD("B", 3)) + Sin(DD("C", 4))
    s = gLog
    Reply "More.max.function", s
    Exit Sub
Failed:
    Reply "More.max.function", "err " & Err.Number
End Sub

Private Sub Ask41()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    Dim x As Double
    On Error Resume Next
    x = kBig * kBig
    Err.Clear
    z = 7
    z = x + kOne
    s = Err.Number & " " & Bits(z)
    Reply "More.infinity.add", s
    Exit Sub
Failed:
    Reply "More.infinity.add", "err " & Err.Number
End Sub

Private Sub Ask42()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    Dim x As Double
    On Error Resume Next
    x = kBig * kBig
    Err.Clear
    z = 7
    z = x - x
    s = Err.Number & " " & Bits(z)
    Reply "More.infinity.sub", s
    Exit Sub
Failed:
    Reply "More.infinity.sub", "err " & Err.Number
End Sub

Private Sub Ask43()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    Dim x As Double
    On Error Resume Next
    x = kBig * kBig
    Err.Clear
    z = 7
    z = x * kTwo
    s = Err.Number & " " & Bits(z)
    Reply "More.infinity.mul", s
    Exit Sub
Failed:
    Reply "More.infinity.mul", "err " & Err.Number
End Sub

Private Sub Ask44()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    Dim x As Double
    On Error Resume Next
    x = kBig * kBig
    Err.Clear
    z = 7
    z = x * kZero
    s = Err.Number & " " & Bits(z)
    Reply "More.infinity.mul.zero", s
    Exit Sub
Failed:
    Reply "More.infinity.mul.zero", "err " & Err.Number
End Sub

Private Sub Ask45()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    Dim x As Double
    On Error Resume Next
    x = kBig * kBig
    Err.Clear
    z = 7
    z = x / kTwo
    s = Err.Number & " " & Bits(z)
    Reply "More.infinity.div", s
    Exit Sub
Failed:
    Reply "More.infinity.div", "err " & Err.Number
End Sub

Private Sub Ask46()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    Dim x As Double
    On Error Resume Next
    x = kBig * kBig
    Err.Clear
    z = 7
    z = kOne / x
    s = Err.Number & " " & Bits(z)
    Reply "More.infinity.div.into", s
    Exit Sub
Failed:
    Reply "More.infinity.div.into", "err " & Err.Number
End Sub

Private Sub Ask47()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    Dim x As Double
    On Error Resume Next
    x = kBig * kBig
    Err.Clear
    z = 7
    z = x / x
    s = Err.Number & " " & Bits(z)
    Reply "More.infinity.div.self", s
    Exit Sub
Failed:
    Reply "More.infinity.div.self", "err " & Err.Number
End Sub

Private Sub Ask48()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    Dim x As Double
    On Error Resume Next
    x = kBig * kBig
    Err.Clear
    z = 7
    z = -x + kOne
    s = Err.Number & " " & Bits(z)
    Reply "More.infinity.neg.add", s
    Exit Sub
Failed:
    Reply "More.infinity.neg.add", "err " & Err.Number
End Sub

Private Sub Ask49()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    Dim x As Double
    On Error Resume Next
    x = kBig * kBig
    Err.Clear
    z = 7
    z = Abs(x + kOne)
    s = Err.Number & " " & Bits(z)
    Reply "More.infinity.abs.add", s
    Exit Sub
Failed:
    Reply "More.infinity.abs.add", "err " & Err.Number
End Sub

Private Sub Ask50()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    Dim x As Double
    On Error Resume Next
    x = kBig * kBig
    Err.Clear
    z = 7
    z = CDbl(x + kOne > kOne)
    s = Err.Number & " " & Bits(z)
    Reply "More.infinity.compare", s
    Exit Sub
Failed:
    Reply "More.infinity.compare", "err " & Err.Number
End Sub

Private Sub Ask51()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    VarL = 1
    z = VarL + UpL()
    s = Dot(CStr(z))
    Reply "More.read.long", s
    Exit Sub
Failed:
    Reply "More.read.long", "err " & Err.Number
End Sub

Private Sub Ask52()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    VarI = 1
    z = VarI + UpI()
    s = Dot(CStr(z))
    Reply "More.read.integer", s
    Exit Sub
Failed:
    Reply "More.read.integer", "err " & Err.Number
End Sub

Private Sub Ask53()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    VarC = 1
    z = VarC + UpC()
    s = Dot(CStr(z))
    Reply "More.read.currency", s
    Exit Sub
Failed:
    Reply "More.read.currency", "err " & Err.Number
End Sub

Private Sub Ask54()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    VarB = 1
    z = VarB + UpB()
    s = Dot(CStr(z))
    Reply "More.read.boolean", s
    Exit Sub
Failed:
    Reply "More.read.boolean", "err " & Err.Number
End Sub

Private Sub Ask55()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    VarT = 1
    z = VarT + UpT()
    s = Dot(CStr(z))
    Reply "More.read.date", s
    Exit Sub
Failed:
    Reply "More.read.date", "err " & Err.Number
End Sub

Private Sub Ask56()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    VarF = 1
    z = VarF + UpF()
    s = Dot(CStr(z))
    Reply "More.read.single", s
    Exit Sub
Failed:
    Reply "More.read.single", "err " & Err.Number
End Sub

Private Sub Ask57()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    VarL = 1
    z = CLng(VarL = UpL() - 9) * 100 + VarL
    s = Dot(CStr(z))
    Reply "More.read.long.compare", s
    Exit Sub
Failed:
    Reply "More.read.long.compare", "err " & Err.Number
End Sub

Private Sub Ask58()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    VarL = 1
    z = VarL * 100 \ UpL()
    s = Dot(CStr(z))
    Reply "More.read.long.intdiv", s
    Exit Sub
Failed:
    Reply "More.read.long.intdiv", "err " & Err.Number
End Sub

Private Sub Ask59()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    VarL = 1
    z = -VarL + UpL()
    s = Dot(CStr(z))
    Reply "More.read.long.negated", s
    Exit Sub
Failed:
    Reply "More.read.long.negated", "err " & Err.Number
End Sub

Private Sub Ask60()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gLA(1) = 1
    z = gLA(1) + UpLA()
    s = Dot(CStr(z))
    Reply "More.read.long.array", s
    Exit Sub
Failed:
    Reply "More.read.long.array", "err " & Err.Number
End Sub

Private Sub Ask61()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    VarL = 1
    z = UpL() + VarL
    s = Dot(CStr(z))
    Reply "More.read.long.right", s
    Exit Sub
Failed:
    Reply "More.read.long.right", "err " & Err.Number
End Sub

Private Sub Ask62()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gV = 1#
    z = CLng(gV = BumpV() - 9) * 100 + gV
    s = Dot(CStr(z))
    Reply "More.read.variant.compare", s
    Exit Sub
Failed:
    Reply "More.read.variant.compare", "err " & Err.Number
End Sub

Private Sub Ask63()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    Dim x As Variant
    x = 1#
    z = x + BumpByV(x)
    s = Dot(CStr(z))
    Reply "More.read.variant.local", s
    Exit Sub
Failed:
    Reply "More.read.variant.local", "err " & Err.Number
End Sub

Private Sub Ask64()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gV = 1#
    z = (gV + 100) + BumpV()
    s = Dot(CStr(z))
    Reply "More.read.variant.number", s
    Exit Sub
Failed:
    Reply "More.read.variant.number", "err " & Err.Number
End Sub

Private Sub Ask65()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gVA(1) = 1#
    z = gVA(1) + UpVA()
    s = Dot(CStr(z))
    Reply "More.read.variant.array", s
    Exit Sub
Failed:
    Reply "More.read.variant.array", "err " & Err.Number
End Sub

Private Sub Ask66()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gX = 1
    gV = 10#
    z = gX + BumpX()
    s = Dot(CStr(z))
    Reply "More.read.variant.double", s
    Exit Sub
Failed:
    Reply "More.read.variant.double", "err " & Err.Number
End Sub

Private Sub Ask67()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    VarL = 1
    z = TwoL("X", VarL, UpL())
    s = Dot(CStr(z))
    Reply "More.arg.long", s
    Exit Sub
Failed:
    Reply "More.arg.long", "err " & Err.Number
End Sub

Private Sub Ask68()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    VarL = 1
    z = TwoL("X", VarL * 100, UpL())
    s = Dot(CStr(z))
    Reply "More.arg.long.expression", s
    Exit Sub
Failed:
    Reply "More.arg.long.expression", "err " & Err.Number
End Sub

Private Sub Ask69()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gX = 1
    z = Two("X", Bump(), gX)
    s = Dot(CStr(z))
    Reply "More.arg.double.right", s
    Exit Sub
Failed:
    Reply "More.arg.double.right", "err " & Err.Number
End Sub

Private Sub Ask70()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gX = 1
    z = Two("X", Bump(), gX * 100)
    s = Dot(CStr(z))
    Reply "More.arg.double.right.expression", s
    Exit Sub
Failed:
    Reply "More.arg.double.right.expression", "err " & Err.Number
End Sub

Private Sub Ask71()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gV = 1#
    z = TwoV("X", gV, BumpV())
    s = Dot(CStr(z))
    Reply "More.arg.variant", s
    Exit Sub
Failed:
    Reply "More.arg.variant", "err " & Err.Number
End Sub

Private Sub Ask72()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gV = 1#
    z = TwoV("X", gV * 100, BumpV())
    s = Dot(CStr(z))
    Reply "More.arg.variant.expression", s
    Exit Sub
Failed:
    Reply "More.arg.variant.expression", "err " & Err.Number
End Sub

Private Sub Ask73()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gX = 1
    z = TwoR("X", gX, Bump())
    s = Dot(CStr(z))
    Reply "More.arg.byref", s
    Exit Sub
Failed:
    Reply "More.arg.byref", "err " & Err.Number
End Sub

Private Sub Ask74()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gX = 1
    z = TwoR("X", gX * 100, Bump())
    s = Dot(CStr(z))
    Reply "More.arg.byref.expression", s
    Exit Sub
Failed:
    Reply "More.arg.byref.expression", "err " & Err.Number
End Sub

Private Sub Ask75()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gX = 1
    Dim o As Object
    Set o = New VOrderBox
    z = o.Two(gX * 100, Bump())
    s = Dot(CStr(z))
    Reply "More.arg.late", s
    Exit Sub
Failed:
    Reply "More.arg.late", "err " & Err.Number
End Sub

Private Sub Ask76()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    VarL = 1
    gR2(1, 1) = 5
    z = gR2(VarL, UpL() - 9)
    s = Dot(CStr(z))
    Reply "More.arg.index", s
    Exit Sub
Failed:
    Reply "More.arg.index", "err " & Err.Number
End Sub

Private Sub Ask77()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = kZero / kZero + kOne / kZero
    s = CStr(Err.Number)
    Reply "More.invalid.then.zero", s
    Exit Sub
Failed:
    Reply "More.invalid.then.zero", "err " & Err.Number
End Sub

Private Sub Ask78()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = kOne / kZero + kZero / kZero
    s = CStr(Err.Number)
    Reply "More.zero.then.invalid", s
    Exit Sub
Failed:
    Reply "More.zero.then.invalid", "err " & Err.Number
End Sub

Private Sub Ask79()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = kBig * kBig + kOne / kZero
    s = CStr(Err.Number)
    Reply "More.wide.then.zero", s
    Exit Sub
Failed:
    Reply "More.wide.then.zero", "err " & Err.Number
End Sub

Private Sub Ask80()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = kOne / kZero + kBig * kBig
    s = CStr(Err.Number)
    Reply "More.zero.then.wide", s
    Exit Sub
Failed:
    Reply "More.zero.then.wide", "err " & Err.Number
End Sub

Private Sub Ask81()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    gR(9) = kBig * kBig
    s = CStr(Err.Number)
    Reply "More.wide.store.index", s
    Exit Sub
Failed:
    Reply "More.wide.store.index", "err " & Err.Number
End Sub

Private Sub Ask82()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    gR(9) = kOne / kZero
    s = CStr(Err.Number)
    Reply "More.zero.store.index", s
    Exit Sub
Failed:
    Reply "More.zero.store.index", "err " & Err.Number
End Sub

Private Sub Ask83()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    If kOne / kZero > gR(9) Then z = 1
    s = CStr(Err.Number)
    Reply "More.zero.compare", s
    Exit Sub
Failed:
    Reply "More.zero.compare", "err " & Err.Number
End Sub

Private Sub Ask84()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = CDbl(kOne / kZero) + gR(9)
    s = CStr(Err.Number)
    Reply "More.zero.cdbl", s
    Exit Sub
Failed:
    Reply "More.zero.cdbl", "err " & Err.Number
End Sub

Private Sub Ask85()
    Dim s As String
    Dim n As Long
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    n = CLng(kOne / kZero) + gLA(9)
    s = CStr(Err.Number)
    Reply "More.zero.clng", s
    Exit Sub
Failed:
    Reply "More.zero.clng", "err " & Err.Number
End Sub

Private Sub Ask86()
    Dim s As String
    Dim n As Long
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    n = CLng(kBig * kBig) + gLA(9)
    s = CStr(Err.Number)
    Reply "More.zero.clng.wide", s
    Exit Sub
Failed:
    Reply "More.zero.clng.wide", "err " & Err.Number
End Sub

Private Sub Ask87()
    Dim s As String
    Dim n As Long
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    n = (kOne / kZero) \ gLA(9)
    s = CStr(Err.Number)
    Reply "More.zero.intdiv", s
    Exit Sub
Failed:
    Reply "More.zero.intdiv", "err " & Err.Number
End Sub

Private Sub Ask88()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = Abs(kOne / kZero) + gR(9)
    s = CStr(Err.Number)
    Reply "More.zero.abs", s
    Exit Sub
Failed:
    Reply "More.zero.abs", "err " & Err.Number
End Sub

Private Sub Ask89()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = -(kOne / kZero) + gR(9)
    s = CStr(Err.Number)
    Reply "More.zero.neg", s
    Exit Sub
Failed:
    Reply "More.zero.neg", "err " & Err.Number
End Sub

Private Sub Ask90()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = (kOne / kZero) ^ kTwo + gR(9)
    s = CStr(Err.Number)
    Reply "More.zero.pow", s
    Exit Sub
Failed:
    Reply "More.zero.pow", "err " & Err.Number
End Sub

Private Sub Ask91()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = Sqr(kOne / kZero) + gR(9)
    s = CStr(Err.Number)
    Reply "More.zero.sqr", s
    Exit Sub
Failed:
    Reply "More.zero.sqr", "err " & Err.Number
End Sub

Private Sub Ask92()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = kOne / (kOne / kZero)
    s = CStr(Err.Number)
    Reply "More.zero.under", s
    Exit Sub
Failed:
    Reply "More.zero.under", "err " & Err.Number
End Sub

Private Sub Ask93()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = kOne / kZero + Fail(5)
    s = CStr(Err.Number)
    Reply "More.zero.call", s
    Exit Sub
Failed:
    Reply "More.zero.call", "err " & Err.Number
End Sub

Private Sub Ask94()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = Two("X", kOne / kZero, gR(9))
    s = CStr(Err.Number)
    Reply "More.zero.arg", s
    Exit Sub
Failed:
    Reply "More.zero.arg", "err " & Err.Number
End Sub

Private Sub Ask95()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = Two("X", gR(9), kOne / kZero)
    s = CStr(Err.Number)
    Reply "More.zero.arg.right", s
    Exit Sub
Failed:
    Reply "More.zero.arg.right", "err " & Err.Number
End Sub

Private Sub Ask96()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = gR(kOne / kZero) + gR(9)
    s = CStr(Err.Number)
    Reply "More.zero.index", s
    Exit Sub
Failed:
    Reply "More.zero.index", "err " & Err.Number
End Sub

Private Sub Ask97()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    Dim v1 As Variant
    v1 = "x"
    z = CDbl(kOne / kZero) + CDbl(v1)
    s = CStr(Err.Number)
    Reply "More.zero.text", s
    Exit Sub
Failed:
    Reply "More.zero.text", "err " & Err.Number
End Sub

Private Sub Ask98()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    Dim v1 As Variant
    v1 = kOne
    z = v1 / kZero + gR(9)
    s = CStr(Err.Number)
    Reply "More.zero.variant", s
    Exit Sub
Failed:
    Reply "More.zero.variant", "err " & Err.Number
End Sub

Private Sub Ask99()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = kLng / (kLng - 1) + gR(9)
    s = CStr(Err.Number)
    Reply "More.zero.long", s
    Exit Sub
Failed:
    Reply "More.zero.long", "err " & Err.Number
End Sub

Private Sub Ask100()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = gR(9) + Sqr(-kOne)
    s = CStr(Err.Number)
    Reply "More.sqr.right", s
    Exit Sub
Failed:
    Reply "More.sqr.right", "err " & Err.Number
End Sub

Private Sub Ask101()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = gR(9) + Log(-kOne)
    s = CStr(Err.Number)
    Reply "More.log.right", s
    Exit Sub
Failed:
    Reply "More.log.right", "err " & Err.Number
End Sub

Private Sub Ask102()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - gR(9)))))))))
    s = CStr(Err.Number)
    Reply "More.deep.index", s
    Exit Sub
Failed:
    Reply "More.deep.index", "err " & Err.Number
End Sub

Private Sub Ask103()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne / kZero)))))))))
    s = CStr(Err.Number)
    Reply "More.deep.zero.right", s
    Exit Sub
Failed:
    Reply "More.deep.zero.right", "err " & Err.Number
End Sub

Private Sub Ask104()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = kZero / kZero + (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - kOne))))))))
    s = CStr(Err.Number)
    Reply "More.deep.invalid", s
    Exit Sub
Failed:
    Reply "More.deep.invalid", "err " & Err.Number
End Sub

Private Sub Ask105()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - ((kOne + kTwo) ^ kTwo))))))))
    s = CStr(Err.Number)
    Reply "More.deep.pow.base", s
    Exit Sub
Failed:
    Reply "More.deep.pow.base", "err " & Err.Number
End Sub

Private Sub Ask106()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne ^ (kOne + kTwo))))))))
    s = CStr(Err.Number)
    Reply "More.deep.pow.right", s
    Exit Sub
Failed:
    Reply "More.deep.pow.right", "err " & Err.Number
End Sub

Private Sub Ask107()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - Len(CStr(kOne + kTwo)))))))))
    s = CStr(Err.Number)
    Reply "More.deep.cstr", s
    Exit Sub
Failed:
    Reply "More.deep.cstr", "err " & Err.Number
End Sub

Private Sub Ask108()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - Sin(kOne + kTwo))))))))
    s = CStr(Err.Number)
    Reply "More.deep.sin", s
    Exit Sub
Failed:
    Reply "More.deep.sin", "err " & Err.Number
End Sub

Private Sub Ask109()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - Int(kOne + kTwo))))))))
    s = CStr(Err.Number)
    Reply "More.deep.int", s
    Exit Sub
Failed:
    Reply "More.deep.int", "err " & Err.Number
End Sub

Private Sub Ask110()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - ((kOne + kTwo) \ kOne))))))))
    s = CStr(Err.Number)
    Reply "More.deep.intdiv", s
    Exit Sub
Failed:
    Reply "More.deep.intdiv", "err " & Err.Number
End Sub

Private Sub Ask111()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - kLng))))))))
    s = CStr(Err.Number)
    Reply "More.deep.long", s
    Exit Sub
Failed:
    Reply "More.deep.long", "err " & Err.Number
End Sub

Private Sub Ask112()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - 2))))))))
    s = CStr(Err.Number)
    Reply "More.deep.literal", s
    Exit Sub
Failed:
    Reply "More.deep.literal", "err " & Err.Number
End Sub

Private Sub Ask113()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - CLng(kOne > kTwo))))))))
    s = CStr(Err.Number)
    Reply "More.deep.compare", s
    Exit Sub
Failed:
    Reply "More.deep.compare", "err " & Err.Number
End Sub

Private Sub Ask114()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - Two("X", kOne + kTwo, kOne))))))))
    s = CStr(Err.Number)
    Reply "More.deep.two", s
    Exit Sub
Failed:
    Reply "More.deep.two", "err " & Err.Number
End Sub

Private Sub Ask115()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - CDbl(IIf(True, kOne + kTwo, 1)))))))))
    s = CStr(Err.Number)
    Reply "More.deep.iif", s
    Exit Sub
Failed:
    Reply "More.deep.iif", "err " & Err.Number
End Sub

Private Sub Ask116()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = kOne / (kBig * kBig)
    s = Dot(CStr(z))
    Reply "More.wide.under", s
    Exit Sub
Failed:
    Reply "More.wide.under", "err " & Err.Number
End Sub

Private Function DD(ByVal c As String, ByVal x As Double) As Double
    gLog = gLog & c: DD = x
End Function
Private Function LL(ByVal c As String, ByVal x As Long) As Long
    gLog = gLog & c: LL = x
End Function
Private Function FF(ByVal c As String, ByVal x As Single) As Single
    gLog = gLog & c: FF = x
End Function
Private Function VV(ByVal c As String, ByVal x As Variant) As Variant
    gLog = gLog & c: VV = x
End Function
Private Function SS(ByVal c As String, ByVal x As String) As String
    gLog = gLog & c: SS = x
End Function
Private Function Two(ByVal c As String, ByVal x As Double, ByVal y As Double) As Double
    gLog = gLog & c: Two = x + y
End Function
Private Function Give(ByVal x As Double) As Double
    Give = x
End Function
Private Function Fail(ByVal n As Long) As Double
    Err.Raise n
End Function
Private Function Bump() As Double
    gX = gX + 1: Bump = 10
End Function
Private Function BumpR() As Double
    gR(1) = gR(1) + 1: BumpR = 10
End Function
Private Function BumpL() As Long
    gL = gL + 1: BumpL = 10
End Function
Private Function BumpV() As Variant
    gV = gV + 1: BumpV = 10#
End Function
Private Function BumpS() As String
    gS = gS & "2": BumpS = "0"
End Function
Private Function BumpBy(ByRef x As Double) As Double
    x = x + 1: BumpBy = 10
End Function
Private Function BumpByL(ByRef x As Long) As Long
    x = x + 1: BumpByL = 10
End Function
Private Function TwoL(ByVal c As String, ByVal x As Long, ByVal y As Long) As Long
    gLog = gLog & c: TwoL = x + y
End Function
Private Function TwoS(ByVal c As String, ByVal x As String, ByVal y As String) As Double
    gLog = gLog & c: TwoS = Len(x & y)
End Function
Private Function TwoV(ByVal c As String, ByVal x As Variant, ByVal y As Variant) As Double
    gLog = gLog & c: TwoV = x + y
End Function
Private Function TwoR(ByVal c As String, ByRef x As Double, ByRef y As Double) As Double
    gLog = gLog & c: TwoR = x + y
End Function
Private Sub Sink(ByVal x As Double, ByVal y As Double)
    gLog = gLog & "X"
End Sub
Private Function Box(ByVal c As String) As VOrderBox
    gLog = gLog & c: Set Box = New VOrderBox
End Function
Private Function BumpByV(ByRef x As Variant) As Variant
    x = x + 1: BumpByV = 10#
End Function
Private Function BumpX() As Variant
    gX = gX + 1: BumpX = 10#
End Function
Private Function UpLA() As Long
    gLA(1) = gLA(1) + 1: UpLA = 10
End Function
Private Function UpVA() As Variant
    gVA(1) = gVA(1) + 1: UpVA = 10#
End Function
Private Function UpL() As Long
    VarL = VarL + 1: UpL = 10
End Function
Private Function UpI() As Integer
    VarI = VarI + 1: UpI = 10
End Function
Private Function UpC() As Currency
    VarC = VarC + 1: UpC = 10
End Function
Private Function UpB() As Boolean
    VarB = 0: UpB = 1
End Function
Private Function UpT() As Date
    VarT = VarT + 1: UpT = 10
End Function
Private Function UpF() As Single
    VarF = VarF + 1: UpF = 10
End Function
