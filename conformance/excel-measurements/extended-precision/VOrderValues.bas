Attribute VB_Name = "VOrderValues"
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

Public Function VOrderValuesAnswers() As String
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
    VOrderValuesAnswers = gOut
End Function

Private Sub Ask1()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gX = 1
    z = Bump() * 100 + gX
    s = Dot(CStr(z))
    Reply "Values.read.after.call", s
    Exit Sub
Failed:
    Reply "Values.read.after.call", "err " & Err.Number
End Sub

Private Sub Ask2()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gX = 1
    z = gX * 100 + Bump()
    s = Dot(CStr(z))
    Reply "Values.read.product", s
    Exit Sub
Failed:
    Reply "Values.read.product", "err " & Err.Number
End Sub

Private Sub Ask3()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gX = 1
    z = gX + 100 * Bump() + 1000 * gX
    s = Dot(CStr(z))
    Reply "Values.read.both", s
    Exit Sub
Failed:
    Reply "Values.read.both", "err " & Err.Number
End Sub

Private Sub Ask4()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gX = 1
    z = (gX + 100) * Bump()
    s = Dot(CStr(z))
    Reply "Values.read.sum.paren", s
    Exit Sub
Failed:
    Reply "Values.read.sum.paren", "err " & Err.Number
End Sub

Private Sub Ask5()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gX = 1
    z = gX * 100 + DD("A", gX) + Bump()
    s = Dot(CStr(z))
    Reply "Values.read.argument", s
    Exit Sub
Failed:
    Reply "Values.read.argument", "err " & Err.Number
End Sub

Private Sub Ask6()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gX = 1
    z = gX * 100 + DD("A", Bump())
    s = Dot(CStr(z))
    Reply "Values.read.argument.call", s
    Exit Sub
Failed:
    Reply "Values.read.argument.call", "err " & Err.Number
End Sub

Private Sub Ask7()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gX = 1
    z = Sqr(gX) * 100 + Bump()
    s = Dot(CStr(z))
    Reply "Values.read.sqr", s
    Exit Sub
Failed:
    Reply "Values.read.sqr", "err " & Err.Number
End Sub

Private Sub Ask8()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gX = 1
    z = CDbl(gX) * 100 + Bump()
    s = Dot(CStr(z))
    Reply "Values.read.cdbl", s
    Exit Sub
Failed:
    Reply "Values.read.cdbl", "err " & Err.Number
End Sub

Private Sub Ask9()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gR(1) = 1
    z = gR(1) * 100 + BumpR()
    s = Dot(CStr(z))
    Reply "Values.read.array", s
    Exit Sub
Failed:
    Reply "Values.read.array", "err " & Err.Number
End Sub

Private Sub Ask10()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gL = 1
    gR(1) = 1
    gR(2) = 2
    z = gR(gL) * 100 + BumpL()
    s = Dot(CStr(z))
    Reply "Values.read.index", s
    Exit Sub
Failed:
    Reply "Values.read.index", "err " & Err.Number
End Sub

Private Sub Ask11()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gL = 1
    z = gL * 100 + BumpL()
    s = Dot(CStr(z))
    Reply "Values.read.long", s
    Exit Sub
Failed:
    Reply "Values.read.long", "err " & Err.Number
End Sub

Private Sub Ask12()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gL = 1
    z = gL + BumpL()
    s = Dot(CStr(z))
    Reply "Values.read.long.plain", s
    Exit Sub
Failed:
    Reply "Values.read.long.plain", "err " & Err.Number
End Sub

Private Sub Ask13()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gV = 1#
    z = gV * 100 + BumpV()
    s = Dot(CStr(z))
    Reply "Values.read.variant", s
    Exit Sub
Failed:
    Reply "Values.read.variant", "err " & Err.Number
End Sub

Private Sub Ask14()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gV = 1#
    z = gV + BumpV()
    s = Dot(CStr(z))
    Reply "Values.read.variant.plain", s
    Exit Sub
Failed:
    Reply "Values.read.variant.plain", "err " & Err.Number
End Sub

Private Sub Ask15()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gX = 1
    z = CDbl(gX = 1) * 100 + Bump()
    s = Dot(CStr(z))
    Reply "Values.read.compare", s
    Exit Sub
Failed:
    Reply "Values.read.compare", "err " & Err.Number
End Sub

Private Sub Ask16()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gX = 1
    If gX = Bump() - 9 Then z = 1
    s = Dot(CStr(z))
    Reply "Values.read.compare.direct", s
    Exit Sub
Failed:
    Reply "Values.read.compare.direct", "err " & Err.Number
End Sub

Private Sub Ask17()
    Dim s As String
    Dim z As Double
    Dim t As String
    On Error GoTo Failed
    gLog = ""
    gS = "1"
    t = gS & BumpS()
    z = Val(t)
    s = Dot(CStr(z))
    Reply "Values.read.string", s
    Exit Sub
Failed:
    Reply "Values.read.string", "err " & Err.Number
End Sub

Private Sub Ask18()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    Dim x As Double
    x = 1
    z = x * 100 + BumpBy(x)
    s = Dot(CStr(z))
    Reply "Values.read.local", s
    Exit Sub
Failed:
    Reply "Values.read.local", "err " & Err.Number
End Sub

Private Sub Ask19()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    Dim x As Long
    x = 1
    z = x * 100 + BumpByL(x)
    s = Dot(CStr(z))
    Reply "Values.read.local.long", s
    Exit Sub
Failed:
    Reply "Values.read.local.long", "err " & Err.Number
End Sub

Private Sub Ask20()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gX = 1
    z = Two("X", gX, Bump())
    s = Dot(CStr(z))
    Reply "Values.read.argument.byref", s
    Exit Sub
Failed:
    Reply "Values.read.argument.byref", "err " & Err.Number
End Sub

Private Sub Ask21()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gX = 1
    z = Two("X", gX * 100, Bump())
    s = Dot(CStr(z))
    Reply "Values.read.argument.expression", s
    Exit Sub
Failed:
    Reply "Values.read.argument.expression", "err " & Err.Number
End Sub

Private Sub Ask22()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gX = 1
    Dim o As VOrderBox
    Set o = New VOrderBox
    z = gX * 100 + o.Bump
    s = Dot(CStr(z))
    Reply "Values.read.property", s
    Exit Sub
Failed:
    Reply "Values.read.property", "err " & Err.Number
End Sub

Private Sub Ask23()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gX = 1
    Dim o As Object
    Set o = New VOrderBox
    z = gX * 100 + o.Bump
    s = Dot(CStr(z))
    Reply "Values.read.property.late", s
    Exit Sub
Failed:
    Reply "Values.read.property.late", "err " & Err.Number
End Sub

Private Sub Ask24()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    Rnd -1
    Dim p As Single, r As Single
    p = Rnd: r = Rnd
    Rnd -1
    z = CDbl(Rnd - Rnd)
    z = IIf(z = CDbl(p) - CDbl(r), 1, 2)
    s = Dot(CStr(z))
    Reply "Values.read.rnd", s
    Exit Sub
Failed:
    Reply "Values.read.rnd", "err " & Err.Number
End Sub

Private Sub Ask25()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    Rnd -1
    Dim p As Single, r As Single, w As Single
    p = Rnd: r = Rnd: w = Rnd
    Rnd -1
    z = Rnd * 4 + Rnd * 2 + Rnd
    gX = p * 4 + r * 2 + w
    z = IIf(z = gX, 1, 2)
    s = Dot(CStr(z))
    Reply "Values.read.rnd.three", s
    Exit Sub
Failed:
    Reply "Values.read.rnd.three", "err " & Err.Number
End Sub

Private Sub Ask26()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gX = 1
    On Error Resume Next
    z = kOne / kZero + Bump()
    s = Err.Number & " " & gX
    Reply "Values.error.div.call", s
    Exit Sub
Failed:
    Reply "Values.error.div.call", "err " & Err.Number
End Sub

Private Sub Ask27()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gX = 1
    On Error Resume Next
    z = gR(9) + Bump()
    s = Err.Number & " " & gX
    Reply "Values.error.index.call", s
    Exit Sub
Failed:
    Reply "Values.error.index.call", "err " & Err.Number
End Sub

Private Sub Ask28()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = kOne / kZero + gR(9)
    s = CStr(Err.Number)
    Reply "Values.error.div.index", s
    Exit Sub
Failed:
    Reply "Values.error.div.index", "err " & Err.Number
End Sub

Private Sub Ask29()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = gR(9) + kOne / kZero
    s = CStr(Err.Number)
    Reply "Values.error.index.div", s
    Exit Sub
Failed:
    Reply "Values.error.index.div", "err " & Err.Number
End Sub

Private Sub Ask30()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = kOne + kOne / kZero * gR(9)
    s = CStr(Err.Number)
    Reply "Values.error.right.div.index", s
    Exit Sub
Failed:
    Reply "Values.error.right.div.index", "err " & Err.Number
End Sub

Private Sub Ask31()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = Sqr(-kOne) + gR(9)
    s = CStr(Err.Number)
    Reply "Values.error.sqr.index", s
    Exit Sub
Failed:
    Reply "Values.error.sqr.index", "err " & Err.Number
End Sub

Private Sub Ask32()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = Fail(5) + Fail(9)
    s = CStr(Err.Number)
    Reply "Values.error.call.call", s
    Exit Sub
Failed:
    Reply "Values.error.call.call", "err " & Err.Number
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
