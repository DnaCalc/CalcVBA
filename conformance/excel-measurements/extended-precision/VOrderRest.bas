Attribute VB_Name = "VOrderRest"
Option Explicit
' In what order does VBA run the calls in an expression, and how deep may it nest? (dc-ocdkd)
' Written by order.py.
Private kZero As Double, kHalf As Double, kOne As Double, kTwo As Double, kThree As Double, kA As Double, kB As Double
Private kT As Double, kU As Double, kBig As Double, kTiny As Double, kSng As Single, kLng As Long, kCur As Currency, vOne As Variant
Private gL As Long, gV As Variant, gS As String, gR(5) As Double, gR2(5, 5) As Double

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

Public Function VOrderRestAnswers() As String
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
    VOrderRestAnswers = gOut
End Function

Private Sub Ask1()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    Dim t1 As String
    t1 = "1.1"
    z = t1 * kB - CDbl(t1 * kB)
    s = Bits(z)
    Reply "Rest.string.factor", s
    Exit Sub
Failed:
    Reply "Rest.string.factor", "err " & Err.Number
End Sub

Private Sub Ask2()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    Dim t1 As String
    t1 = "1"
    z = (t1 + kT) - kOne
    s = Bits(z)
    Reply "Rest.string.sum", s
    Exit Sub
Failed:
    Reply "Rest.string.sum", "err " & Err.Number
End Sub

Private Sub Ask3()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    Dim t1 As String
    t1 = "1"
    z = t1 / kThree - CDbl(1 / 3)
    s = Bits(z)
    Reply "Rest.string.div", s
    Exit Sub
Failed:
    Reply "Rest.string.div", "err " & Err.Number
End Sub

Private Sub Ask4()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    Dim y As Boolean
    y = True
    z = (y + kT) + kOne
    s = Bits(z)
    Reply "Rest.boolean.sum", s
    Exit Sub
Failed:
    Reply "Rest.boolean.sum", "err " & Err.Number
End Sub

Private Sub Ask5()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    Dim y As Boolean
    y = True
    z = y / kThree + CDbl(1 / 3)
    s = Bits(z)
    Reply "Rest.boolean.div", s
    Exit Sub
Failed:
    Reply "Rest.boolean.div", "err " & Err.Number
End Sub

Private Sub Ask6()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    Dim y As Date
    y = kA
    z = y / kB - CDbl(kA / kB)
    s = Bits(z)
    Reply "Rest.date.div", s
    Exit Sub
Failed:
    Reply "Rest.date.div", "err " & Err.Number
End Sub

Private Sub Ask7()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kA ^ kOne) * kB - CDbl(kA * kB)
    s = Bits(z)
    Reply "Rest.pow.factor", s
    Exit Sub
Failed:
    Reply "Rest.pow.factor", "err " & Err.Number
End Sub

Private Sub Ask8()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = kCur * kA - CDbl(kCur * kA)
    s = Bits(z)
    Reply "Rest.currency.product", s
    Exit Sub
Failed:
    Reply "Rest.currency.product", "err " & Err.Number
End Sub

Private Sub Ask9()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kCur + kT) - kCur
    s = Bits(z)
    Reply "Rest.currency.sum", s
    Exit Sub
Failed:
    Reply "Rest.currency.sum", "err " & Err.Number
End Sub

Private Sub Ask10()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    Dim y As LongLong
    y = 1
    z = (y + kT) - kOne
    s = Bits(z)
    Reply "Rest.longlong.sum", s
    Exit Sub
Failed:
    Reply "Rest.longlong.sum", "err " & Err.Number
End Sub

Private Sub Ask11()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    Dim y As String
    y = "1.1"
    s = TypeName(y * kB)
    Reply "Rest.type.string", s
    Exit Sub
Failed:
    Reply "Rest.type.string", "err " & Err.Number
End Sub

Private Sub Ask12()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    Dim y As String
    y = "1.1"
    s = TypeName(y + kB)
    Reply "Rest.type.string.sum", s
    Exit Sub
Failed:
    Reply "Rest.type.string.sum", "err " & Err.Number
End Sub

Private Sub Ask13()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    Dim y As Boolean
    s = TypeName(y * kB)
    Reply "Rest.type.boolean", s
    Exit Sub
Failed:
    Reply "Rest.type.boolean", "err " & Err.Number
End Sub

Private Sub Ask14()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    Dim y As Date
    s = TypeName(y * kB)
    Reply "Rest.type.date", s
    Exit Sub
Failed:
    Reply "Rest.type.date", "err " & Err.Number
End Sub

Private Sub Ask15()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    Dim y As Date
    s = TypeName(y + kB)
    Reply "Rest.type.date.sum", s
    Exit Sub
Failed:
    Reply "Rest.type.date.sum", "err " & Err.Number
End Sub

Private Sub Ask16()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    Dim y As Single
    s = TypeName(y * y)
    Reply "Rest.type.single", s
    Exit Sub
Failed:
    Reply "Rest.type.single", "err " & Err.Number
End Sub

Private Sub Ask17()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    Dim y As Single
    y = 1
    s = TypeName(y / y)
    Reply "Rest.type.single.div", s
    Exit Sub
Failed:
    Reply "Rest.type.single.div", "err " & Err.Number
End Sub

Private Sub Ask18()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    Dim y As Integer
    y = 1
    s = TypeName(y / y)
    Reply "Rest.type.integer.div", s
    Exit Sub
Failed:
    Reply "Rest.type.integer.div", "err " & Err.Number
End Sub

Private Sub Ask19()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    Dim y As Currency
    s = TypeName(y * kB)
    Reply "Rest.type.currency", s
    Exit Sub
Failed:
    Reply "Rest.type.currency", "err " & Err.Number
End Sub

Private Sub Ask20()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    Dim y As Currency
    s = TypeName(y + kB)
    Reply "Rest.type.currency.sum", s
    Exit Sub
Failed:
    Reply "Rest.type.currency.sum", "err " & Err.Number
End Sub

Private Sub Ask21()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    Dim y As Date
    s = TypeName(Abs(y))
    Reply "Rest.type.abs.date", s
    Exit Sub
Failed:
    Reply "Rest.type.abs.date", "err " & Err.Number
End Sub

Private Sub Ask22()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    Dim y As Single
    s = TypeName(Int(y))
    Reply "Rest.type.int.single", s
    Exit Sub
Failed:
    Reply "Rest.type.int.single", "err " & Err.Number
End Sub

Private Sub Ask23()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    Dim x As Double, f1 As Single
    f1 = kSng / 3
    x = f1
    s = CStr(kSng / 3 = x)
    Reply "Rest.compare.single.double", s
    Exit Sub
Failed:
    Reply "Rest.compare.single.double", "err " & Err.Number
End Sub

Private Sub Ask24()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    Dim x As Single
    x = kSng / 3
    s = CStr(kSng / 3 = x)
    Reply "Rest.compare.single.sum", s
    Exit Sub
Failed:
    Reply "Rest.compare.single.sum", "err " & Err.Number
End Sub

Private Sub Ask25()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    Dim v1 As Variant
    v1 = kBig
    s = CStr(kBig * kBig > v1)
    Reply "Rest.compare.variant.range", s
    Exit Sub
Failed:
    Reply "Rest.compare.variant.range", "err " & Err.Number
End Sub

Private Sub Ask26()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    Dim y As Long
    y = 1
    s = CStr(kOne + kT = y)
    Reply "Rest.compare.long", s
    Exit Sub
Failed:
    Reply "Rest.compare.long", "err " & Err.Number
End Sub

Private Sub Ask27()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    s = CStr(kOne + kT = kCur)
    Reply "Rest.compare.currency", s
    Exit Sub
Failed:
    Reply "Rest.compare.currency", "err " & Err.Number
End Sub

Private Sub Ask28()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    Dim y As String
    y = "1"
    s = CStr(kOne + kT = y)
    Reply "Rest.compare.string", s
    Exit Sub
Failed:
    Reply "Rest.compare.string", "err " & Err.Number
End Sub

Private Sub Ask29()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    Dim y As LongLong
    y = 7
    s = CStr((kHalf + kT) And y)
    Reply "Rest.logic.longlong", s
    Exit Sub
Failed:
    Reply "Rest.logic.longlong", "err " & Err.Number
End Sub

Private Sub Ask30()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    Dim y As Variant
    y = 7
    s = CStr((kHalf + kT) And y)
    Reply "Rest.logic.variant", s
    Exit Sub
Failed:
    Reply "Rest.logic.variant", "err " & Err.Number
End Sub

Private Sub Ask31()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    Dim y As Variant
    y = 1
    s = CStr((kHalf + kT) \ y)
    Reply "Rest.intdiv.variant", s
    Exit Sub
Failed:
    Reply "Rest.intdiv.variant", "err " & Err.Number
End Sub

Private Sub Ask32()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = Sgn(kTiny * kTiny) * kA * kB - CDbl(kA * kB)
    s = Bits(z)
    Reply "Rest.sgn.sum", s
    Exit Sub
Failed:
    Reply "Rest.sgn.sum", "err " & Err.Number
End Sub

Private Sub Ask33()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kZero + kZero) / kZero
    s = Bits(z)
    Reply "Rest.zero.div.zero", s
    Exit Sub
Failed:
    Reply "Rest.zero.div.zero", "err " & Err.Number
End Sub

Private Sub Ask34()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = kBig * kBig * kBig * kBig * kBig * kBig * kBig * kBig * kBig * kBig * kBig * kBig * kBig * kBig * kBig * kBig * kBig * kBig
    s = Bits(z)
    Reply "Rest.range.wide", s
    Exit Sub
Failed:
    Reply "Rest.range.wide", "err " & Err.Number
End Sub

Private Sub Ask35()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    s = CStr(kBig * kBig - kBig * kBig = kZero)
    Reply "Rest.range.minus", s
    Exit Sub
Failed:
    Reply "Rest.range.minus", "err " & Err.Number
End Sub

Private Sub Ask36()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = -(kZero * kOne)
    s = Bits(z)
    Reply "Rest.negative.zero", s
    Exit Sub
Failed:
    Reply "Rest.negative.zero", "err " & Err.Number
End Sub

Private Sub Ask37()
    Dim s As String
    Dim n As Long
    On Error GoTo Failed
    gLog = ""
    Dim v1 As Variant
    For v1 = kU To 1
        n = n + 1
    Next v1
    s = CStr(n)
    Reply "Rest.next.variant", s
    Exit Sub
Failed:
    Reply "Rest.next.variant", "err " & Err.Number
End Sub

Private Sub Ask38()
    Dim s As String
    Dim n As Long
    On Error GoTo Failed
    gLog = ""
    Dim x As Double
    For x = kU To 1 Step 0.5
        n = n + 1
    Next x
    s = CStr(n)
    Reply "Rest.next.step", s
    Exit Sub
Failed:
    Reply "Rest.next.step", "err " & Err.Number
End Sub

Private Sub Ask39()
    Dim s As String
    Dim n As Long
    On Error GoTo Failed
    gLog = ""
    Dim x As Double
    For x = 1 - kU To -1 Step -1
        n = n + 1
    Next x
    s = CStr(n)
    Reply "Rest.next.down", s
    Exit Sub
Failed:
    Reply "Rest.next.down", "err " & Err.Number
End Sub

Private Sub Ask40()
    Dim s As String
    Dim n As Long
    On Error GoTo Failed
    gLog = ""
    Dim x As Currency
    For x = 0.1 To 1 Step 0.3
        n = n + 1
    Next x
    s = CStr(n)
    Reply "Rest.next.currency", s
    Exit Sub
Failed:
    Reply "Rest.next.currency", "err " & Err.Number
End Sub

Private Sub Ask41()
    Dim s As String
    Dim n As Long
    On Error GoTo Failed
    gLog = ""
    Dim x As Date
    For x = kU To 1
        n = n + 1
    Next x
    s = CStr(n)
    Reply "Rest.next.date", s
    Exit Sub
Failed:
    Reply "Rest.next.date", "err " & Err.Number
End Sub

Private Sub Ask42()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    Const cS As Double = 1.5016414562461 + 0.00001998268990
    z = cS
    s = Bits(z)
    Reply "Rest.const.sum.twice", s
    Exit Sub
Failed:
    Reply "Rest.const.sum.twice", "err " & Err.Number
End Sub

Private Sub Ask43()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = 1.5016414562461 + 0.00001998268990
    s = Bits(z)
    Reply "Rest.literal.sum.twice", s
    Exit Sub
Failed:
    Reply "Rest.literal.sum.twice", "err " & Err.Number
End Sub

Private Sub Ask44()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    Dim v1 As Variant
    v1 = 1.5016414562461 + 0.00001998268990
    z = v1
    s = Bits(z)
    Reply "Rest.variant.literal.twice", s
    Exit Sub
Failed:
    Reply "Rest.variant.literal.twice", "err " & Err.Number
End Sub

Private Sub Ask45()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    Const cP As Double = 0.1 * 0.1 - 0.01
    z = cP
    s = Bits(z)
    Reply "Rest.const.used", s
    Exit Sub
Failed:
    Reply "Rest.const.used", "err " & Err.Number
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
