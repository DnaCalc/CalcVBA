Attribute VB_Name = "VOrderCalls"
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

Public Function VOrderCallsAnswers() As String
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
    VOrderCallsAnswers = gOut
End Function

Private Sub Ask1()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = DD("A", 2) + DD("B", 3) + DD("C", 4)
    s = gLog
    Reply "Calls.sum.3", s
    Exit Sub
Failed:
    Reply "Calls.sum.3", "err " & Err.Number
End Sub

Private Sub Ask2()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = DD("A", 2) + DD("B", 3) + DD("C", 4) + DD("D", 5)
    s = gLog
    Reply "Calls.sum.4", s
    Exit Sub
Failed:
    Reply "Calls.sum.4", "err " & Err.Number
End Sub

Private Sub Ask3()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = DD("A", 2) * DD("B", 3) + DD("C", 4) * DD("D", 5)
    s = gLog
    Reply "Calls.product.sum", s
    Exit Sub
Failed:
    Reply "Calls.product.sum", "err " & Err.Number
End Sub

Private Sub Ask4()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (DD("A", 2) + DD("B", 3)) * (DD("C", 4) + DD("D", 5))
    s = gLog
    Reply "Calls.sum.product", s
    Exit Sub
Failed:
    Reply "Calls.sum.product", "err " & Err.Number
End Sub

Private Sub Ask5()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = DD("A", 2) - (DD("B", 3) - DD("C", 4))
    s = gLog
    Reply "Calls.right.3", s
    Exit Sub
Failed:
    Reply "Calls.right.3", "err " & Err.Number
End Sub

Private Sub Ask6()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = DD("A", 2) - (DD("B", 3) - (DD("C", 4) - DD("D", 5)))
    s = gLog
    Reply "Calls.right.4", s
    Exit Sub
Failed:
    Reply "Calls.right.4", "err " & Err.Number
End Sub

Private Sub Ask7()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = DD("A", 2) + DD("B", 3) * DD("C", 4) - DD("D", 5) / DD("E", 6)
    s = gLog
    Reply "Calls.five", s
    Exit Sub
Failed:
    Reply "Calls.five", "err " & Err.Number
End Sub

Private Sub Ask8()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = -DD("A", 2) + DD("B", 3)
    s = gLog
    Reply "Calls.neg", s
    Exit Sub
Failed:
    Reply "Calls.neg", "err " & Err.Number
End Sub

Private Sub Ask9()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = 1 + DD("A", 2) * DD("B", 3)
    s = gLog
    Reply "Calls.literal.left", s
    Exit Sub
Failed:
    Reply "Calls.literal.left", "err " & Err.Number
End Sub

Private Sub Ask10()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = DD("A", 2) * 2 + DD("B", 3)
    s = gLog
    Reply "Calls.literal.between", s
    Exit Sub
Failed:
    Reply "Calls.literal.between", "err " & Err.Number
End Sub

Private Sub Ask11()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = DD("A", 2) ^ DD("B", 3) ^ DD("C", 4)
    s = gLog
    Reply "Calls.pow.3", s
    Exit Sub
Failed:
    Reply "Calls.pow.3", "err " & Err.Number
End Sub

Private Sub Ask12()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = DD("A", 2) * DD("B", 3) ^ DD("C", 4)
    s = gLog
    Reply "Calls.mul.pow", s
    Exit Sub
Failed:
    Reply "Calls.mul.pow", "err " & Err.Number
End Sub

Private Sub Ask13()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = DD("A", 2) \ DD("B", 3)
    s = gLog
    Reply "Calls.intdiv", s
    Exit Sub
Failed:
    Reply "Calls.intdiv", "err " & Err.Number
End Sub

Private Sub Ask14()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = DD("A", 2) Mod DD("B", 3) + DD("C", 4)
    s = gLog
    Reply "Calls.mod", s
    Exit Sub
Failed:
    Reply "Calls.mod", "err " & Err.Number
End Sub

Private Sub Ask15()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = DD("A", DD("B", 3)) + DD("C", 4)
    s = gLog
    Reply "Calls.nested.left", s
    Exit Sub
Failed:
    Reply "Calls.nested.left", "err " & Err.Number
End Sub

Private Sub Ask16()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = DD("C", 4) + DD("A", DD("B", 3))
    s = gLog
    Reply "Calls.nested.right", s
    Exit Sub
Failed:
    Reply "Calls.nested.right", "err " & Err.Number
End Sub

Private Sub Ask17()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = DD("A", DD("B", 3) + DD("C", 4)) + DD("D", 5)
    s = gLog
    Reply "Calls.nested.sum", s
    Exit Sub
Failed:
    Reply "Calls.nested.sum", "err " & Err.Number
End Sub

Private Sub Ask18()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = DD("D", 5) + DD("A", DD("B", 3) + DD("C", 4)) * DD("E", 6)
    s = gLog
    Reply "Calls.nested.sum.right", s
    Exit Sub
Failed:
    Reply "Calls.nested.sum.right", "err " & Err.Number
End Sub

Private Sub Ask19()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = DD("A", DD("B", DD("C", 4))) + DD("D", DD("E", 6))
    s = gLog
    Reply "Calls.nested.deep", s
    Exit Sub
Failed:
    Reply "Calls.nested.deep", "err " & Err.Number
End Sub

Private Sub Ask20()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = Two("X", DD("A", 2), DD("B", 3)) + DD("C", 4)
    s = gLog
    Reply "Calls.nested.two", s
    Exit Sub
Failed:
    Reply "Calls.nested.two", "err " & Err.Number
End Sub

Private Sub Ask21()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = DD("C", 4) + Two("X", DD("A", 2), DD("B", 3))
    s = gLog
    Reply "Calls.nested.two.right", s
    Exit Sub
Failed:
    Reply "Calls.nested.two.right", "err " & Err.Number
End Sub

Private Sub Ask22()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = Two("X", DD("A", 2), DD("B", 3))
    s = gLog
    Reply "Calls.args", s
    Exit Sub
Failed:
    Reply "Calls.args", "err " & Err.Number
End Sub

Private Sub Ask23()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = Two("X", DD("A", 2) + DD("B", 3), DD("C", 4) * DD("D", 5))
    s = gLog
    Reply "Calls.args.sum", s
    Exit Sub
Failed:
    Reply "Calls.args.sum", "err " & Err.Number
End Sub

Private Sub Ask24()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = Sqr(DD("A", 2)) + DD("B", 3)
    s = gLog
    Reply "Calls.sqr.left", s
    Exit Sub
Failed:
    Reply "Calls.sqr.left", "err " & Err.Number
End Sub

Private Sub Ask25()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = DD("A", 2) + Sqr(DD("B", 3))
    s = gLog
    Reply "Calls.sqr.right", s
    Exit Sub
Failed:
    Reply "Calls.sqr.right", "err " & Err.Number
End Sub

Private Sub Ask26()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = Sqr(DD("A", 2)) * Sqr(DD("B", 3)) + Sqr(DD("C", 4))
    s = gLog
    Reply "Calls.sqr.three", s
    Exit Sub
Failed:
    Reply "Calls.sqr.three", "err " & Err.Number
End Sub

Private Sub Ask27()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = Abs(DD("A", 2)) + DD("B", 3)
    s = gLog
    Reply "Calls.abs.left", s
    Exit Sub
Failed:
    Reply "Calls.abs.left", "err " & Err.Number
End Sub

Private Sub Ask28()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = Abs(DD("A", 2)) * Abs(DD("B", 3)) + Abs(DD("C", 4))
    s = gLog
    Reply "Calls.abs.three", s
    Exit Sub
Failed:
    Reply "Calls.abs.three", "err " & Err.Number
End Sub

Private Sub Ask29()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = CDbl(DD("A", 2)) * CDbl(DD("B", 3)) + CDbl(DD("C", 4))
    s = gLog
    Reply "Calls.cdbl.three", s
    Exit Sub
Failed:
    Reply "Calls.cdbl.three", "err " & Err.Number
End Sub

Private Sub Ask30()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = CLng(DD("A", 2)) * CLng(DD("B", 3)) + CLng(DD("C", 4))
    s = gLog
    Reply "Calls.clng.three", s
    Exit Sub
Failed:
    Reply "Calls.clng.three", "err " & Err.Number
End Sub

Private Sub Ask31()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = ((DD("A", 2)) * (DD("B", 3))) + (DD("C", 4))
    s = gLog
    Reply "Calls.paren.three", s
    Exit Sub
Failed:
    Reply "Calls.paren.three", "err " & Err.Number
End Sub

Private Sub Ask32()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = LL("A", 2) + LL("B", 3)
    s = gLog
    Reply "Calls.long.2", s
    Exit Sub
Failed:
    Reply "Calls.long.2", "err " & Err.Number
End Sub

Private Sub Ask33()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = LL("A", 2) * LL("B", 3) + LL("C", 4)
    s = gLog
    Reply "Calls.long.3", s
    Exit Sub
Failed:
    Reply "Calls.long.3", "err " & Err.Number
End Sub

Private Sub Ask34()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = LL("A", 2) - LL("B", 3) * LL("C", 4)
    s = gLog
    Reply "Calls.long.right", s
    Exit Sub
Failed:
    Reply "Calls.long.right", "err " & Err.Number
End Sub

Private Sub Ask35()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = LL("A", 2) \ LL("B", 3) + LL("C", 4)
    s = gLog
    Reply "Calls.long.intdiv", s
    Exit Sub
Failed:
    Reply "Calls.long.intdiv", "err " & Err.Number
End Sub

Private Sub Ask36()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = LL("A", 2) / LL("B", 3)
    s = gLog
    Reply "Calls.long.div", s
    Exit Sub
Failed:
    Reply "Calls.long.div", "err " & Err.Number
End Sub

Private Sub Ask37()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = LL("A", 2) * DD("B", 3) + LL("C", 4)
    s = gLog
    Reply "Calls.long.double", s
    Exit Sub
Failed:
    Reply "Calls.long.double", "err " & Err.Number
End Sub

Private Sub Ask38()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = FF("A", 2) * FF("B", 3) + FF("C", 4)
    s = gLog
    Reply "Calls.single.3", s
    Exit Sub
Failed:
    Reply "Calls.single.3", "err " & Err.Number
End Sub

Private Sub Ask39()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = VV("A", 2#) + VV("B", 3#)
    s = gLog
    Reply "Calls.variant.2", s
    Exit Sub
Failed:
    Reply "Calls.variant.2", "err " & Err.Number
End Sub

Private Sub Ask40()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = VV("A", 2#) * VV("B", 3#) + VV("C", 4#)
    s = gLog
    Reply "Calls.variant.3", s
    Exit Sub
Failed:
    Reply "Calls.variant.3", "err " & Err.Number
End Sub

Private Sub Ask41()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = VV("A", 2#) - VV("B", 3#) * VV("C", 4#)
    s = gLog
    Reply "Calls.variant.right", s
    Exit Sub
Failed:
    Reply "Calls.variant.right", "err " & Err.Number
End Sub

Private Sub Ask42()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = DD("A", 2) * VV("B", 3#) + DD("C", 4)
    s = gLog
    Reply "Calls.variant.mixed", s
    Exit Sub
Failed:
    Reply "Calls.variant.mixed", "err " & Err.Number
End Sub

Private Sub Ask43()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = CDbl(VV("A", 2#)) * CDbl(VV("B", 3#)) + CDbl(VV("C", 4#))
    s = gLog
    Reply "Calls.variant.cdbl", s
    Exit Sub
Failed:
    Reply "Calls.variant.cdbl", "err " & Err.Number
End Sub

Private Sub Ask44()
    Dim s As String
    Dim t As String
    On Error GoTo Failed
    gLog = ""
    t = SS("A", "x") & SS("B", "y")
    s = gLog
    Reply "Calls.string.2", s
    Exit Sub
Failed:
    Reply "Calls.string.2", "err " & Err.Number
End Sub

Private Sub Ask45()
    Dim s As String
    Dim t As String
    On Error GoTo Failed
    gLog = ""
    t = SS("A", "x") & SS("B", "y") & SS("C", "z")
    s = gLog
    Reply "Calls.string.3", s
    Exit Sub
Failed:
    Reply "Calls.string.3", "err " & Err.Number
End Sub

Private Sub Ask46()
    Dim s As String
    Dim t As String
    On Error GoTo Failed
    gLog = ""
    t = SS("A", "x") + SS("B", "y")
    s = gLog
    Reply "Calls.string.plus", s
    Exit Sub
Failed:
    Reply "Calls.string.plus", "err " & Err.Number
End Sub

Private Sub Ask47()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = Len(SS("A", "x")) + Len(SS("B", "y")) * Len(SS("C", "z"))
    s = gLog
    Reply "Calls.string.len", s
    Exit Sub
Failed:
    Reply "Calls.string.len", "err " & Err.Number
End Sub

Private Sub Ask48()
    Dim s As String
    Dim t As String
    On Error GoTo Failed
    gLog = ""
    t = CStr(DD("A", 2)) & CStr(DD("B", 3))
    s = gLog
    Reply "Calls.string.cstr", s
    Exit Sub
Failed:
    Reply "Calls.string.cstr", "err " & Err.Number
End Sub

Private Sub Ask49()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    If DD("A", 2) > DD("B", 3) Then z = 1
    s = gLog
    Reply "Calls.compare.if", s
    Exit Sub
Failed:
    Reply "Calls.compare.if", "err " & Err.Number
End Sub

Private Sub Ask50()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    If DD("A", 2) + DD("B", 3) > DD("C", 4) + DD("D", 5) Then z = 1
    s = gLog
    Reply "Calls.compare.sums", s
    Exit Sub
Failed:
    Reply "Calls.compare.sums", "err " & Err.Number
End Sub

Private Sub Ask51()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    If LL("A", 2) > LL("B", 3) Then z = 1
    s = gLog
    Reply "Calls.compare.long", s
    Exit Sub
Failed:
    Reply "Calls.compare.long", "err " & Err.Number
End Sub

Private Sub Ask52()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    If SS("A", "x") = SS("B", "y") Then z = 1
    s = gLog
    Reply "Calls.compare.string", s
    Exit Sub
Failed:
    Reply "Calls.compare.string", "err " & Err.Number
End Sub

Private Sub Ask53()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    If VV("A", 2#) = VV("B", 3#) Then z = 1
    s = gLog
    Reply "Calls.compare.variant", s
    Exit Sub
Failed:
    Reply "Calls.compare.variant", "err " & Err.Number
End Sub

Private Sub Ask54()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    If DD("A", 2) > 0 And DD("B", 3) > 0 Then z = 1
    s = gLog
    Reply "Calls.logic.compares", s
    Exit Sub
Failed:
    Reply "Calls.logic.compares", "err " & Err.Number
End Sub

Private Sub Ask55()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = LL("A", 2) And LL("B", 3)
    s = gLog
    Reply "Calls.logic.long", s
    Exit Sub
Failed:
    Reply "Calls.logic.long", "err " & Err.Number
End Sub

Private Sub Ask56()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    If DD("A", 2) > 0 And DD("B", 3) > 0 Or DD("C", 4) > 0 Then z = 1
    s = gLog
    Reply "Calls.logic.three", s
    Exit Sub
Failed:
    Reply "Calls.logic.three", "err " & Err.Number
End Sub

Private Sub Ask57()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    If Not (DD("A", 2) > DD("B", 3)) Then z = 1
    s = gLog
    Reply "Calls.logic.not", s
    Exit Sub
Failed:
    Reply "Calls.logic.not", "err " & Err.Number
End Sub

Private Sub Ask58()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = gR(LL("A", 2)) + DD("B", 3)
    s = gLog
    Reply "Calls.index.left", s
    Exit Sub
Failed:
    Reply "Calls.index.left", "err " & Err.Number
End Sub

Private Sub Ask59()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = DD("A", 2) + gR(LL("B", 3))
    s = gLog
    Reply "Calls.index.right", s
    Exit Sub
Failed:
    Reply "Calls.index.right", "err " & Err.Number
End Sub

Private Sub Ask60()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = gR(LL("A", 2)) + gR(LL("B", 3)) * gR(LL("C", 4))
    s = gLog
    Reply "Calls.index.two", s
    Exit Sub
Failed:
    Reply "Calls.index.two", "err " & Err.Number
End Sub

Private Sub Ask61()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = gR2(LL("A", 2), LL("B", 3))
    s = gLog
    Reply "Calls.index.pair", s
    Exit Sub
Failed:
    Reply "Calls.index.pair", "err " & Err.Number
End Sub

Private Sub Ask62()
    Dim s As String
    On Error GoTo Failed
    gLog = ""
    gR(LL("A", 2)) = DD("B", 3) + DD("C", 4)
    s = gLog
    Reply "Calls.index.store", s
    Exit Sub
Failed:
    Reply "Calls.index.store", "err " & Err.Number
End Sub

Private Sub Ask63()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = IIf(DD("A", 2) > 0, DD("B", 3), DD("C", 4)) + DD("D", 5)
    s = gLog
    Reply "Calls.byval.iif", s
    Exit Sub
Failed:
    Reply "Calls.byval.iif", "err " & Err.Number
End Sub

Private Sub Ask64()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    Select Case DD("A", 2)
        Case DD("B", 3) To DD("C", 4): z = 1
        Case DD("D", 5): z = 2
    End Select
    s = gLog
    Reply "Calls.select", s
    Exit Sub
Failed:
    Reply "Calls.select", "err " & Err.Number
End Sub

Private Sub Ask65()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    For z = DD("A", 2) To DD("B", 3) Step DD("C", 4)
    Next z
    s = gLog
    Reply "Calls.for", s
    Exit Sub
Failed:
    Reply "Calls.for", "err " & Err.Number
End Sub

Private Sub Ask66()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    Dim o As VOrderBox
    Set o = New VOrderBox
    z = o.Say("A", 2) * o.Say("B", 3) + o.Say("C", 4)
    s = gLog
    Reply "Calls.object.early", s
    Exit Sub
Failed:
    Reply "Calls.object.early", "err " & Err.Number
End Sub

Private Sub Ask67()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    Dim o As Object
    Set o = New VOrderBox
    z = o.Say("A", 2) * o.Say("B", 3) + o.Say("C", 4)
    s = gLog
    Reply "Calls.object.late", s
    Exit Sub
Failed:
    Reply "Calls.object.late", "err " & Err.Number
End Sub

Private Sub Ask68()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    Dim o As VOrderBox
    Set o = New VOrderBox
    z = o.Unit + DD("B", 3) * o.Unit
    s = gLog
    Reply "Calls.object.property", s
    Exit Sub
Failed:
    Reply "Calls.object.property", "err " & Err.Number
End Sub

Private Sub Ask69()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    Dim o As VOrderBox
    Set o = New VOrderBox
    z = DD("A", 2) + o.Say("B", 3) + DD("C", 4)
    s = gLog
    Reply "Calls.object.mixed", s
    Exit Sub
Failed:
    Reply "Calls.object.mixed", "err " & Err.Number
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
