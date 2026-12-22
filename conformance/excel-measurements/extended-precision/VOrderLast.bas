Attribute VB_Name = "VOrderLast"
Option Explicit
' In what order does VBA run the calls in an expression, and how deep may it nest? (dc-ocdkd)
' Written by order.py.
Private kZero As Double, kHalf As Double, kOne As Double, kTwo As Double, kThree As Double, kA As Double, kB As Double
Private kT As Double, kU As Double, kBig As Double, kTiny As Double, kSng As Single, kLng As Long, kCur As Currency, vOne As Variant
Private gL As Long, gV As Variant, gS As String, gR(5) As Double, gR2(5, 5) As Double
Private Type Pair
    x As Double
    v As Variant
End Type
Private gU(5) As Pair, gFA(5) As Single, gCA(5) As Currency, gTA(5) As Date, gLA2(5, 5) As Long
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

Public Function VOrderLastAnswers() As String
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
    VOrderLastAnswers = gOut
End Function

Private Sub Ask1()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = 7
    z = kOne / kZero
    s = Err.Number & " " & Bits(z)
    Reply "Last.kept.zero", s
    Exit Sub
Failed:
    Reply "Last.kept.zero", "err " & Err.Number
End Sub

Private Sub Ask2()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = 7
    z = kZero / kZero
    s = Err.Number & " " & Bits(z)
    Reply "Last.kept.invalid", s
    Exit Sub
Failed:
    Reply "Last.kept.invalid", "err " & Err.Number
End Sub

Private Sub Ask3()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = 7
    gR(1) = kBig * kBig
    z = gR(1)
    s = Err.Number & " " & Bits(z)
    Reply "Last.kept.element", s
    Exit Sub
Failed:
    Reply "Last.kept.element", "err " & Err.Number
End Sub

Private Sub Ask4()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = 7
    gR(1) = 1
    gR(1) = kOne / kZero
    z = gR(1)
    s = Err.Number & " " & Bits(z)
    Reply "Last.kept.element.zero", s
    Exit Sub
Failed:
    Reply "Last.kept.element.zero", "err " & Err.Number
End Sub

Private Sub Ask5()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = 7
    Dim sg As Single
    sg = 7
    sg = kBig * kBig
    z = sg
    s = Err.Number & " " & Bits(z)
    Reply "Last.kept.single", s
    Exit Sub
Failed:
    Reply "Last.kept.single", "err " & Err.Number
End Sub

Private Sub Ask6()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = 7
    Dim x As Double
    x = kBig * kBig
    Err.Clear
    Dim sg As Single
    sg = 7
    sg = x + kOne
    z = sg
    s = Err.Number & " " & Bits(z)
    Reply "Last.kept.single.infinite", s
    Exit Sub
Failed:
    Reply "Last.kept.single.infinite", "err " & Err.Number
End Sub

Private Sub Ask7()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = 7
    Dim x As Double
    x = kBig * kBig
    Err.Clear
    Dim dt As Date
    dt = 7
    dt = x + kOne
    z = dt
    s = Err.Number & " " & Bits(z)
    Reply "Last.kept.date.infinite", s
    Exit Sub
Failed:
    Reply "Last.kept.date.infinite", "err " & Err.Number
End Sub

Private Sub Ask8()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = 7
    Dim x As Double
    x = kBig * kBig
    Err.Clear
    Dim n1 As Long
    n1 = 7
    n1 = x + kOne
    z = n1
    s = Err.Number & " " & Bits(z)
    Reply "Last.kept.long.infinite", s
    Exit Sub
Failed:
    Reply "Last.kept.long.infinite", "err " & Err.Number
End Sub

Private Sub Ask9()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = 7
    z = kOne / CDbl(kBig * kBig)
    s = Err.Number & " " & Bits(z)
    Reply "Last.kept.cdbl.under", s
    Exit Sub
Failed:
    Reply "Last.kept.cdbl.under", "err " & Err.Number
End Sub

Private Sub Ask10()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = 7
    z = kOne / (kBig * kBig * kBig * kBig * kBig * kBig * kBig * kBig * kBig * kBig * kBig * kBig * kBig * kBig * kBig * kBig * kBig * kBig)
    s = Err.Number & " " & Bits(z)
    Reply "Last.kept.range.under", s
    Exit Sub
Failed:
    Reply "Last.kept.range.under", "err " & Err.Number
End Sub

Private Sub Ask11()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = 7
    Dim x As Double
    x = kBig * kBig
    Err.Clear
    z = CDbl(x - x > kOne)
    s = Err.Number & " " & Bits(z)
    Reply "Last.kept.compare.invalid", s
    Exit Sub
Failed:
    Reply "Last.kept.compare.invalid", "err " & Err.Number
End Sub

Private Sub Ask12()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = 7
    z = CDbl(kOne / kZero > kOne)
    s = Err.Number & " " & Bits(z)
    Reply "Last.kept.compare.zero", s
    Exit Sub
Failed:
    Reply "Last.kept.compare.zero", "err " & Err.Number
End Sub

Private Sub Ask13()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = 7
    z = (kOne / kZero) ^ (-kOne)
    s = Err.Number & " " & Bits(z)
    Reply "Last.pow.minus", s
    Exit Sub
Failed:
    Reply "Last.pow.minus", "err " & Err.Number
End Sub

Private Sub Ask14()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = 7
    z = (kOne / kZero) ^ kZero
    s = Err.Number & " " & Bits(z)
    Reply "Last.pow.zero", s
    Exit Sub
Failed:
    Reply "Last.pow.zero", "err " & Err.Number
End Sub

Private Sub Ask15()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = 7
    z = kTwo ^ (kOne / kZero)
    s = Err.Number & " " & Bits(z)
    Reply "Last.pow.exponent", s
    Exit Sub
Failed:
    Reply "Last.pow.exponent", "err " & Err.Number
End Sub

Private Sub Ask16()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = 7
    z = (kZero / kZero) ^ kTwo
    s = Err.Number & " " & Bits(z)
    Reply "Last.pow.invalid", s
    Exit Sub
Failed:
    Reply "Last.pow.invalid", "err " & Err.Number
End Sub

Private Sub Ask17()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = 7
    z = kHalf ^ (kOne / kZero)
    s = Err.Number & " " & Bits(z)
    Reply "Last.pow.half", s
    Exit Sub
Failed:
    Reply "Last.pow.half", "err " & Err.Number
End Sub

Private Sub Ask18()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = 7
    z = (kBig * kBig) ^ kTwo
    s = Err.Number & " " & Bits(z)
    Reply "Last.pow.wide", s
    Exit Sub
Failed:
    Reply "Last.pow.wide", "err " & Err.Number
End Sub

Private Sub Ask19()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = 7
    Dim x As Double
    x = kBig * kBig
    Err.Clear
    z = x ^ kTwo
    s = Err.Number & " " & Bits(z)
    Reply "Last.pow.infinite", s
    Exit Sub
Failed:
    Reply "Last.pow.infinite", "err " & Err.Number
End Sub

Private Sub Ask20()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = CSng(kOne / kZero) + gR(9)
    s = CStr(Err.Number)
    Reply "Last.zero.csng", s
    Exit Sub
Failed:
    Reply "Last.zero.csng", "err " & Err.Number
End Sub

Private Sub Ask21()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = CDate(kOne / kZero) + gR(9)
    s = CStr(Err.Number)
    Reply "Last.zero.cdate", s
    Exit Sub
Failed:
    Reply "Last.zero.cdate", "err " & Err.Number
End Sub

Private Sub Ask22()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    gLA(9) = kOne / kZero
    s = CStr(Err.Number)
    Reply "Last.zero.store.long", s
    Exit Sub
Failed:
    Reply "Last.zero.store.long", "err " & Err.Number
End Sub

Private Sub Ask23()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    gFA(9) = kOne / kZero
    s = CStr(Err.Number)
    Reply "Last.zero.store.single", s
    Exit Sub
Failed:
    Reply "Last.zero.store.single", "err " & Err.Number
End Sub

Private Sub Ask24()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = Choose(1, DD("A", 2) + DD("B", 3), DD("C", 4) + DD("D", 5))
    s = gLog
    Reply "Last.choose", s
    Exit Sub
Failed:
    Reply "Last.choose", "err " & Err.Number
End Sub

Private Sub Ask25()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = Switch(DD("A", 2) + DD("B", 3) > 0, DD("C", 4) + DD("D", 5))
    s = gLog
    Reply "Last.switch", s
    Exit Sub
Failed:
    Reply "Last.switch", "err " & Err.Number
End Sub

Private Sub Ask26()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = DD("E", 6) + CDbl(IIf(DD("A", 2) + DD("B", 3) > 0, DD("C", 4) + DD("D", 5), 0))
    s = gLog
    Reply "Last.iif.right", s
    Exit Sub
Failed:
    Reply "Last.iif.right", "err " & Err.Number
End Sub

Private Sub Ask27()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = IIf(True, DD("A", DD("B", 3) + DD("C", 4)) + DD("D", 5), 0)
    s = gLog
    Reply "Last.iif.nested", s
    Exit Sub
Failed:
    Reply "Last.iif.nested", "err " & Err.Number
End Sub

Private Sub Ask28()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gX = 1
    z = IIf(True, gX * 100 + Bump(), 0)
    s = Dot(CStr(z))
    Reply "Last.iif.read", s
    Exit Sub
Failed:
    Reply "Last.iif.read", "err " & Err.Number
End Sub

Private Sub Ask29()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gX = 1
    z = Len(CStr(gX * 10)) * 100 + Bump() / 10
    s = Dot(CStr(z))
    Reply "Last.cstr.read", s
    Exit Sub
Failed:
    Reply "Last.cstr.read", "err " & Err.Number
End Sub

Private Sub Ask30()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = Box("A").Say("B", DD("C", 4))
    s = gLog
    Reply "Last.receiver", s
    Exit Sub
Failed:
    Reply "Last.receiver", "err " & Err.Number
End Sub

Private Sub Ask31()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = Box("A").Say("B", DD("C", 4) + DD("D", 5)) + DD("E", 6)
    s = gLog
    Reply "Last.receiver.sum", s
    Exit Sub
Failed:
    Reply "Last.receiver.sum", "err " & Err.Number
End Sub

Private Sub Ask32()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = DD("E", 6) + Box("A").Say("B", DD("C", 4))
    s = gLog
    Reply "Last.receiver.right", s
    Exit Sub
Failed:
    Reply "Last.receiver.right", "err " & Err.Number
End Sub

Private Sub Ask33()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    Box("A").Take DD("B", 3), DD("C", 4) + DD("D", 5)
    s = gLog
    Reply "Last.receiver.sub", s
    Exit Sub
Failed:
    Reply "Last.receiver.sub", "err " & Err.Number
End Sub

Private Sub Ask34()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    With New VOrderBox
        .Take DD("A", 2) + DD("B", 3), DD("C", 4) + DD("D", 5)
    End With
    s = gLog
    Reply "Last.receiver.with", s
    Exit Sub
Failed:
    Reply "Last.receiver.with", "err " & Err.Number
End Sub

Private Sub Ask35()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    Dim o As VOrderBox
    Set o = New VOrderBox
    z = o.TwoR(DD("A", 2), DD("B", 3)) + DD("C", 4)
    s = gLog
    Reply "Last.receiver.byref", s
    Exit Sub
Failed:
    Reply "Last.receiver.byref", "err " & Err.Number
End Sub

Private Sub Ask36()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    Dim o As Object
    Set o = New VOrderBox
    o.Take DD("A", 2) + DD("B", 3), DD("C", 4) + DD("D", 5)
    s = gLog
    Reply "Last.receiver.late", s
    Exit Sub
Failed:
    Reply "Last.receiver.late", "err " & Err.Number
End Sub

Private Sub Ask37()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    Dim o As Collection
    Set o = New Collection
    o.Add DD("A", 2) + DD("B", 3), CStr(DD("C", 4) + DD("D", 5))
    s = gLog
    Reply "Last.collection", s
    Exit Sub
Failed:
    Reply "Last.collection", "err " & Err.Number
End Sub

Private Sub Ask38()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = DR("A", DD("B", 3)) + DD("C", 4)
    s = gLog
    Reply "Last.byref.one", s
    Exit Sub
Failed:
    Reply "Last.byref.one", "err " & Err.Number
End Sub

Private Sub Ask39()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = DR("A", DD("B", 3) + DD("C", 4)) + DD("D", 5)
    s = gLog
    Reply "Last.byref.one.sum", s
    Exit Sub
Failed:
    Reply "Last.byref.one.sum", "err " & Err.Number
End Sub

Private Sub Ask40()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = TwoM("X", DD("A", 2), DD("B", 3)) + DD("C", 4)
    s = gLog
    Reply "Last.byref.mixed", s
    Exit Sub
Failed:
    Reply "Last.byref.mixed", "err " & Err.Number
End Sub

Private Sub Ask41()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = TwoN("X", DD("A", 2), DD("B", 3)) + DD("C", 4)
    s = gLog
    Reply "Last.byref.mixed.two", s
    Exit Sub
Failed:
    Reply "Last.byref.mixed.two", "err " & Err.Number
End Sub

Private Sub Ask42()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    gR(DD("A", 2) + CDbl(LL("A", 2))) = DD("B", 3) + DD("C", 4)
    s = gLog
    Reply "Last.index.floating", s
    Exit Sub
Failed:
    Reply "Last.index.floating", "err " & Err.Number
End Sub

Private Sub Ask43()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    gLA(DD("A", 2) + DD("B", 1)) = LL("C", 4)
    s = gLog
    Reply "Last.index.long.floating", s
    Exit Sub
Failed:
    Reply "Last.index.long.floating", "err " & Err.Number
End Sub

Private Sub Ask44()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    gLA2(LL("A", 2), LL("B", 3)) = LL("C", 4)
    s = gLog
    Reply "Last.index.long.pair", s
    Exit Sub
Failed:
    Reply "Last.index.long.pair", "err " & Err.Number
End Sub

Private Sub Ask45()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = gR2(LL("A", 2), LL("B", 3)) + DD("C", 4)
    s = gLog
    Reply "Last.index.load.pair", s
    Exit Sub
Failed:
    Reply "Last.index.load.pair", "err " & Err.Number
End Sub

Private Sub Ask46()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    gFA(LL("A", 2)) = FF("B", 3) + FF("C", 4)
    s = gLog
    Reply "Last.index.single", s
    Exit Sub
Failed:
    Reply "Last.index.single", "err " & Err.Number
End Sub

Private Sub Ask47()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    gCA(LL("A", 2)) = CCur(DD("B", 3))
    s = gLog
    Reply "Last.index.currency", s
    Exit Sub
Failed:
    Reply "Last.index.currency", "err " & Err.Number
End Sub

Private Sub Ask48()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    gTA(LL("A", 2)) = CDate(DD("B", 3))
    s = gLog
    Reply "Last.index.date", s
    Exit Sub
Failed:
    Reply "Last.index.date", "err " & Err.Number
End Sub

Private Sub Ask49()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    gU(LL("A", 2)).x = DD("B", 3) + DD("C", 4)
    s = gLog
    Reply "Last.index.record", s
    Exit Sub
Failed:
    Reply "Last.index.record", "err " & Err.Number
End Sub

Private Sub Ask50()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    Dim o(5) As VOrderBox
    Set o(LL("A", 2)) = Box("B")
    s = gLog
    Reply "Last.index.object", s
    Exit Sub
Failed:
    Reply "Last.index.object", "err " & Err.Number
End Sub

Private Sub Ask51()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    VarL = 1
    gLA(UpL() - 9) = VarL
    z = gLA(1)
    s = Dot(CStr(z))
    Reply "Last.index.value", s
    Exit Sub
Failed:
    Reply "Last.index.value", "err " & Err.Number
End Sub

Private Sub Ask52()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gV = 1#
    gVA(BumpV() - 9) = gV
    z = gVA(1)
    s = Dot(CStr(z))
    Reply "Last.index.value.variant", s
    Exit Sub
Failed:
    Reply "Last.index.value.variant", "err " & Err.Number
End Sub

Private Sub Ask53()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    VarC = 1
    z = CLng(VarC = UpC() - 9)
    s = Dot(CStr(z))
    Reply "Last.read.currency.compare", s
    Exit Sub
Failed:
    Reply "Last.read.currency.compare", "err " & Err.Number
End Sub

Private Sub Ask54()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gS = "1"
    z = CLng(gS = "1" & Mid$(BumpS(), 2))
    s = Dot(CStr(z))
    Reply "Last.read.string.compare", s
    Exit Sub
Failed:
    Reply "Last.read.string.compare", "err " & Err.Number
End Sub

Private Sub Ask55()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gU(1).v = 1#
    z = gU(1).v + UpU()
    s = Dot(CStr(z))
    Reply "Last.read.variant.field", s
    Exit Sub
Failed:
    Reply "Last.read.variant.field", "err " & Err.Number
End Sub

Private Sub Ask56()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gR(1) = 1
    gV = 10#
    z = gR(1) + CVar(BumpR())
    s = Dot(CStr(z))
    Reply "Last.read.double.array", s
    Exit Sub
Failed:
    Reply "Last.read.double.array", "err " & Err.Number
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
Private Function DR(ByVal c As String, ByRef x As Double) As Double
    gLog = gLog & c: DR = x
End Function
Private Function TwoM(ByVal c As String, ByRef x As Double, ByVal y As Double) As Double
    gLog = gLog & c: TwoM = x + y
End Function
Private Function TwoN(ByVal c As String, ByVal x As Double, ByRef y As Double) As Double
    gLog = gLog & c: TwoN = x + y
End Function
Private Function UpU() As Variant
    gU(1).v = gU(1).v + 1: UpU = 10#
End Function
