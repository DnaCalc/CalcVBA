Attribute VB_Name = "VOrderDepths"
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

Public Function VOrderDepthsAnswers() As String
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
    VOrderDepthsAnswers = gOut
End Function

Private Sub Ask1()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - kOne))))))
    s = Dot(CStr(z))
    Reply "Depths.plain.7", s
    Exit Sub
Failed:
    Reply "Depths.plain.7", "err " & Err.Number
End Sub

Private Sub Ask2()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kSng - (kSng - (kSng - (kSng - (kSng - (kSng - kSng))))))
    s = Dot(CStr(z))
    Reply "Depths.single.7", s
    Exit Sub
Failed:
    Reply "Depths.single.7", "err " & Err.Number
End Sub

Private Sub Ask3()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kLng / 3 - (kLng / 3 - (kLng / 3 - (kLng / 3 - (kLng / 3 - (kLng / 3 - kLng / 3))))))
    s = Dot(CStr(z))
    Reply "Depths.long.sum.7", s
    Exit Sub
Failed:
    Reply "Depths.long.sum.7", "err " & Err.Number
End Sub

Private Sub Ask4()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - Sqr(kOne)))))))
    s = Dot(CStr(z))
    Reply "Depths.last.sqr.7", s
    Exit Sub
Failed:
    Reply "Depths.last.sqr.7", "err " & Err.Number
End Sub

Private Sub Ask5()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - Sqr(kOne + kTwo)))))))
    s = Dot(CStr(z))
    Reply "Depths.last.sqr.sum.7", s
    Exit Sub
Failed:
    Reply "Depths.last.sqr.sum.7", "err " & Err.Number
End Sub

Private Sub Ask6()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - Abs(kOne + kTwo)))))))
    s = Dot(CStr(z))
    Reply "Depths.last.abs.sum.7", s
    Exit Sub
Failed:
    Reply "Depths.last.abs.sum.7", "err " & Err.Number
End Sub

Private Sub Ask7()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne ^ kTwo)))))))
    s = Dot(CStr(z))
    Reply "Depths.last.pow.7", s
    Exit Sub
Failed:
    Reply "Depths.last.pow.7", "err " & Err.Number
End Sub

Private Sub Ask8()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - Give(kOne)))))))
    s = Dot(CStr(z))
    Reply "Depths.last.call.7", s
    Exit Sub
Failed:
    Reply "Depths.last.call.7", "err " & Err.Number
End Sub

Private Sub Ask9()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - Give(kOne + kTwo)))))))
    s = Dot(CStr(z))
    Reply "Depths.last.call.sum.7", s
    Exit Sub
Failed:
    Reply "Depths.last.call.sum.7", "err " & Err.Number
End Sub

Private Sub Ask10()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - gR(kOne + kTwo)))))))
    s = Dot(CStr(z))
    Reply "Depths.last.index.7", s
    Exit Sub
Failed:
    Reply "Depths.last.index.7", "err " & Err.Number
End Sub

Private Sub Ask11()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - CLng(kOne + kTwo)))))))
    s = Dot(CStr(z))
    Reply "Depths.last.clng.7", s
    Exit Sub
Failed:
    Reply "Depths.last.clng.7", "err " & Err.Number
End Sub

Private Sub Ask12()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - CDbl(kOne + kTwo)))))))
    s = Dot(CStr(z))
    Reply "Depths.last.cdbl.7", s
    Exit Sub
Failed:
    Reply "Depths.last.cdbl.7", "err " & Err.Number
End Sub

Private Sub Ask13()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (-kTwo)))))))
    s = Dot(CStr(z))
    Reply "Depths.last.neg.7", s
    Exit Sub
Failed:
    Reply "Depths.last.neg.7", "err " & Err.Number
End Sub

Private Sub Ask14()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    If kTwo > (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - kOne)))))) Then z = 1
    s = Dot(CStr(z))
    Reply "Depths.compare.7", s
    Exit Sub
Failed:
    Reply "Depths.compare.7", "err " & Err.Number
End Sub

Private Sub Ask15()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = Give((kOne - (kOne - (kOne - (kOne - (kOne - (kOne - kOne)))))))
    s = Dot(CStr(z))
    Reply "Depths.argument.7", s
    Exit Sub
Failed:
    Reply "Depths.argument.7", "err " & Err.Number
End Sub

Private Sub Ask16()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (Give(kOne) - (Give(kOne) - (Give(kOne) - (Give(kOne) - (Give(kOne) - (Give(kOne) - Give(kOne)))))))
    s = Dot(CStr(z))
    Reply "Depths.first.call.7", s
    Exit Sub
Failed:
    Reply "Depths.first.call.7", "err " & Err.Number
End Sub

Private Sub Ask17()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - kOne)))))))
    s = Dot(CStr(z))
    Reply "Depths.plain.8", s
    Exit Sub
Failed:
    Reply "Depths.plain.8", "err " & Err.Number
End Sub

Private Sub Ask18()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kSng - (kSng - (kSng - (kSng - (kSng - (kSng - (kSng - kSng)))))))
    s = Dot(CStr(z))
    Reply "Depths.single.8", s
    Exit Sub
Failed:
    Reply "Depths.single.8", "err " & Err.Number
End Sub

Private Sub Ask19()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kLng / 3 - (kLng / 3 - (kLng / 3 - (kLng / 3 - (kLng / 3 - (kLng / 3 - (kLng / 3 - kLng / 3)))))))
    s = Dot(CStr(z))
    Reply "Depths.long.sum.8", s
    Exit Sub
Failed:
    Reply "Depths.long.sum.8", "err " & Err.Number
End Sub

Private Sub Ask20()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - Sqr(kOne))))))))
    s = Dot(CStr(z))
    Reply "Depths.last.sqr.8", s
    Exit Sub
Failed:
    Reply "Depths.last.sqr.8", "err " & Err.Number
End Sub

Private Sub Ask21()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - Sqr(kOne + kTwo))))))))
    s = Dot(CStr(z))
    Reply "Depths.last.sqr.sum.8", s
    Exit Sub
Failed:
    Reply "Depths.last.sqr.sum.8", "err " & Err.Number
End Sub

Private Sub Ask22()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - Abs(kOne + kTwo))))))))
    s = Dot(CStr(z))
    Reply "Depths.last.abs.sum.8", s
    Exit Sub
Failed:
    Reply "Depths.last.abs.sum.8", "err " & Err.Number
End Sub

Private Sub Ask23()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne ^ kTwo))))))))
    s = Dot(CStr(z))
    Reply "Depths.last.pow.8", s
    Exit Sub
Failed:
    Reply "Depths.last.pow.8", "err " & Err.Number
End Sub

Private Sub Ask24()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - Give(kOne))))))))
    s = Dot(CStr(z))
    Reply "Depths.last.call.8", s
    Exit Sub
Failed:
    Reply "Depths.last.call.8", "err " & Err.Number
End Sub

Private Sub Ask25()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - Give(kOne + kTwo))))))))
    s = Dot(CStr(z))
    Reply "Depths.last.call.sum.8", s
    Exit Sub
Failed:
    Reply "Depths.last.call.sum.8", "err " & Err.Number
End Sub

Private Sub Ask26()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - gR(kOne + kTwo))))))))
    s = Dot(CStr(z))
    Reply "Depths.last.index.8", s
    Exit Sub
Failed:
    Reply "Depths.last.index.8", "err " & Err.Number
End Sub

Private Sub Ask27()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - CLng(kOne + kTwo))))))))
    s = Dot(CStr(z))
    Reply "Depths.last.clng.8", s
    Exit Sub
Failed:
    Reply "Depths.last.clng.8", "err " & Err.Number
End Sub

Private Sub Ask28()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - CDbl(kOne + kTwo))))))))
    s = Dot(CStr(z))
    Reply "Depths.last.cdbl.8", s
    Exit Sub
Failed:
    Reply "Depths.last.cdbl.8", "err " & Err.Number
End Sub

Private Sub Ask29()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (-kTwo))))))))
    s = Dot(CStr(z))
    Reply "Depths.last.neg.8", s
    Exit Sub
Failed:
    Reply "Depths.last.neg.8", "err " & Err.Number
End Sub

Private Sub Ask30()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    If kTwo > (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - kOne))))))) Then z = 1
    s = Dot(CStr(z))
    Reply "Depths.compare.8", s
    Exit Sub
Failed:
    Reply "Depths.compare.8", "err " & Err.Number
End Sub

Private Sub Ask31()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = Give((kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - kOne))))))))
    s = Dot(CStr(z))
    Reply "Depths.argument.8", s
    Exit Sub
Failed:
    Reply "Depths.argument.8", "err " & Err.Number
End Sub

Private Sub Ask32()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (Give(kOne) - (Give(kOne) - (Give(kOne) - (Give(kOne) - (Give(kOne) - (Give(kOne) - (Give(kOne) - Give(kOne))))))))
    s = Dot(CStr(z))
    Reply "Depths.first.call.8", s
    Exit Sub
Failed:
    Reply "Depths.first.call.8", "err " & Err.Number
End Sub

Private Sub Ask33()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - kOne))))))))
    s = Dot(CStr(z))
    Reply "Depths.plain.9", s
    Exit Sub
Failed:
    Reply "Depths.plain.9", "err " & Err.Number
End Sub

Private Sub Ask34()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kSng - (kSng - (kSng - (kSng - (kSng - (kSng - (kSng - (kSng - kSng))))))))
    s = Dot(CStr(z))
    Reply "Depths.single.9", s
    Exit Sub
Failed:
    Reply "Depths.single.9", "err " & Err.Number
End Sub

Private Sub Ask35()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kLng / 3 - (kLng / 3 - (kLng / 3 - (kLng / 3 - (kLng / 3 - (kLng / 3 - (kLng / 3 - (kLng / 3 - kLng / 3))))))))
    s = Dot(CStr(z))
    Reply "Depths.long.sum.9", s
    Exit Sub
Failed:
    Reply "Depths.long.sum.9", "err " & Err.Number
End Sub

Private Sub Ask36()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - Sqr(kOne)))))))))
    s = Dot(CStr(z))
    Reply "Depths.last.sqr.9", s
    Exit Sub
Failed:
    Reply "Depths.last.sqr.9", "err " & Err.Number
End Sub

Private Sub Ask37()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - Sqr(kOne + kTwo)))))))))
    s = Dot(CStr(z))
    Reply "Depths.last.sqr.sum.9", s
    Exit Sub
Failed:
    Reply "Depths.last.sqr.sum.9", "err " & Err.Number
End Sub

Private Sub Ask38()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - Abs(kOne + kTwo)))))))))
    s = Dot(CStr(z))
    Reply "Depths.last.abs.sum.9", s
    Exit Sub
Failed:
    Reply "Depths.last.abs.sum.9", "err " & Err.Number
End Sub

Private Sub Ask39()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne ^ kTwo)))))))))
    s = Dot(CStr(z))
    Reply "Depths.last.pow.9", s
    Exit Sub
Failed:
    Reply "Depths.last.pow.9", "err " & Err.Number
End Sub

Private Sub Ask40()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - Give(kOne)))))))))
    s = Dot(CStr(z))
    Reply "Depths.last.call.9", s
    Exit Sub
Failed:
    Reply "Depths.last.call.9", "err " & Err.Number
End Sub

Private Sub Ask41()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - Give(kOne + kTwo)))))))))
    s = Dot(CStr(z))
    Reply "Depths.last.call.sum.9", s
    Exit Sub
Failed:
    Reply "Depths.last.call.sum.9", "err " & Err.Number
End Sub

Private Sub Ask42()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - gR(kOne + kTwo)))))))))
    s = Dot(CStr(z))
    Reply "Depths.last.index.9", s
    Exit Sub
Failed:
    Reply "Depths.last.index.9", "err " & Err.Number
End Sub

Private Sub Ask43()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - CLng(kOne + kTwo)))))))))
    s = Dot(CStr(z))
    Reply "Depths.last.clng.9", s
    Exit Sub
Failed:
    Reply "Depths.last.clng.9", "err " & Err.Number
End Sub

Private Sub Ask44()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - CDbl(kOne + kTwo)))))))))
    s = Dot(CStr(z))
    Reply "Depths.last.cdbl.9", s
    Exit Sub
Failed:
    Reply "Depths.last.cdbl.9", "err " & Err.Number
End Sub

Private Sub Ask45()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (-kTwo)))))))))
    s = Dot(CStr(z))
    Reply "Depths.last.neg.9", s
    Exit Sub
Failed:
    Reply "Depths.last.neg.9", "err " & Err.Number
End Sub

Private Sub Ask46()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    If kTwo > (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - kOne)))))))) Then z = 1
    s = Dot(CStr(z))
    Reply "Depths.compare.9", s
    Exit Sub
Failed:
    Reply "Depths.compare.9", "err " & Err.Number
End Sub

Private Sub Ask47()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = Give((kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - kOne)))))))))
    s = Dot(CStr(z))
    Reply "Depths.argument.9", s
    Exit Sub
Failed:
    Reply "Depths.argument.9", "err " & Err.Number
End Sub

Private Sub Ask48()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (Give(kOne) - (Give(kOne) - (Give(kOne) - (Give(kOne) - (Give(kOne) - (Give(kOne) - (Give(kOne) - (Give(kOne) - Give(kOne)))))))))
    s = Dot(CStr(z))
    Reply "Depths.first.call.9", s
    Exit Sub
Failed:
    Reply "Depths.first.call.9", "err " & Err.Number
End Sub

Private Sub Ask49()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kLng - (kLng - (kLng - (kLng - (kLng - (kLng - (kLng - (kLng - kLng))))))))
    s = Dot(CStr(z))
    Reply "Depths.long.9", s
    Exit Sub
Failed:
    Reply "Depths.long.9", "err " & Err.Number
End Sub

Private Sub Ask50()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (vOne - (vOne - (vOne - (vOne - (vOne - (vOne - (vOne - (vOne - vOne))))))))
    s = Dot(CStr(z))
    Reply "Depths.variant.9", s
    Exit Sub
Failed:
    Reply "Depths.variant.9", "err " & Err.Number
End Sub

Private Sub Ask51()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kCur - (kCur - (kCur - (kCur - (kCur - (kCur - (kCur - (kCur - kCur))))))))
    s = Dot(CStr(z))
    Reply "Depths.currency.9", s
    Exit Sub
Failed:
    Reply "Depths.currency.9", "err " & Err.Number
End Sub

Private Sub Ask52()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kLng - (kLng - (kLng - (kLng - (kLng - (kLng - (kLng - (kLng - (kLng - (kLng - (kLng - kLng)))))))))))
    s = Dot(CStr(z))
    Reply "Depths.long.12", s
    Exit Sub
Failed:
    Reply "Depths.long.12", "err " & Err.Number
End Sub

Private Sub Ask53()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (vOne - (vOne - (vOne - (vOne - (vOne - (vOne - (vOne - (vOne - (vOne - (vOne - (vOne - vOne)))))))))))
    s = Dot(CStr(z))
    Reply "Depths.variant.12", s
    Exit Sub
Failed:
    Reply "Depths.variant.12", "err " & Err.Number
End Sub

Private Sub Ask54()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    z = (kCur - (kCur - (kCur - (kCur - (kCur - (kCur - (kCur - (kCur - (kCur - (kCur - (kCur - kCur)))))))))))
    s = Dot(CStr(z))
    Reply "Depths.currency.12", s
    Exit Sub
Failed:
    Reply "Depths.currency.12", "err " & Err.Number
End Sub

Private Sub Ask55()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    gX = 1
    On Error Resume Next
    z = (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - Bump()))))))))
    s = Err.Number & " " & gX
    Reply "Depths.error.runs.call", s
    Exit Sub
Failed:
    Reply "Depths.error.runs.call", "err " & Err.Number
End Sub

Private Sub Ask56()
    Dim s As String
    Dim z As Double
    On Error GoTo Failed
    gLog = ""
    On Error Resume Next
    z = kOne / kZero + (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - (kOne - kOne))))))))
    s = CStr(Err.Number)
    Reply "Depths.error.or.div", s
    Exit Sub
Failed:
    Reply "Depths.error.or.div", "err " & Err.Number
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
