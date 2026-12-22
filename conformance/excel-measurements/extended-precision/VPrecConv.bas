Attribute VB_Name = "VPrecConv"
Option Explicit
' Where does VBA round a Double expression? (dc-77u9b) Written by gen.py; predictions.tsv has
' each case's question and the answers that would settle it.
Private kA As Double
Private kB As Double
Private kAB As Double
Private kOne As Double
Private kTwo As Double
Private kHalf As Double
Private kT As Double
Private kU As Double
Private kTwoHalf As Double
Private kTiny As Double
Private kEighth As Double
Private k32nd As Double
Private kMid24 As Double
Private kTie As Double
Private kTieT As Double
Private kThousand As Double
Private kSinU As Double
Private kSinV As Double
Private kCosU As Double
Private kCosV As Double
Private kTanU As Double
Private kTanV As Double
Private kAtnU As Double
Private kAtnV As Double
Private kExpU As Double
Private kExpV As Double
Private kSqrU As Double
Private kSqrV As Double
Private kPowU As Double
Private kPowV As Double
Private kFinU As Double
Private kFinV As Double

Private Sub Setup()
    gOut = ""
    kA = Made("3FFD2231", "571A0B95")
    kB = Made("3FF9B05B", "FD7C52AB")
    kAB = Made("40076346", "5B6F3DD9")
    kOne = Made("3FF00000", "00000000")
    kTwo = Made("40000000", "00000000")
    kHalf = Made("3FE00000", "00000000")
    kT = Made("3C300000", "00000000")
    kU = Made("3C800000", "00000000")
    kTwoHalf = Made("40040000", "00000000")
    kTiny = Made("01A56E1F", "C2F8F359")
    kEighth = Made("3FC00000", "00000000")
    k32nd = Made("3FA00000", "00000000")
    kMid24 = Made("3FF00000", "10000000")
    kTie = Made("43118B54", "F22AEAFC")
    kTieT = Made("3F900000", "00000000")
    kThousand = Made("408F4000", "00000000")
    kSinU = Made("3FF5F532", "FA4FE481")
    kSinV = Made("40025040", "1C6745B0")
    kCosU = Made("3FFB1F6D", "DF2546D9")
    kCosV = Made("3FEDA6F1", "8820C6E1")
    kTanU = Made("3FFC4FBE", "BB7F4786")
    kTanV = Made("3FFC6837", "AF7E0AC5")
    kAtnU = Made("3FFF65FC", "110C9DE0")
    kAtnV = Made("3FF15770", "7506DED8")
    kExpU = Made("3FF9714D", "13A4A514")
    kExpV = Made("407B834F", "69E0A643")
    kSqrU = Made("3FFFEFCF", "5B7BCB1E")
    kSqrV = Made("3FFF80BC", "41590DC7")
    kPowU = Made("3FF4335F", "9DAF2A50")
    kPowV = Made("4088C06B", "CB2DC983")
    kFinU = Made("3FFDA191", "733AB265")
    kFinV = Made("3FE9EB2F", "5B482EA2")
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
    z = CSng(kMid24 + kT)
    Reply "conv.csng", Bits(z)
    Exit Sub
Failed:
    Reply "conv.csng", "err " & Err.Number
End Sub

Private Sub Ask2()
    Dim n As Long
    On Error GoTo Failed
    n = CLng(kHalf + kT)
    Reply "conv.clng", CStr(n)
    Exit Sub
Failed:
    Reply "conv.clng", "err " & Err.Number
End Sub

Private Sub Ask3()
    Dim n As Long
    On Error GoTo Failed
    n = CLng(CInt(kHalf + kT))
    Reply "conv.cint", CStr(n)
    Exit Sub
Failed:
    Reply "conv.cint", "err " & Err.Number
End Sub

Private Sub Ask4()
    Dim n As Long
    On Error GoTo Failed
    n = CLng(CByte(kHalf + kT))
    Reply "conv.cbyte", CStr(n)
    Exit Sub
Failed:
    Reply "conv.cbyte", "err " & Err.Number
End Sub

Private Sub Ask5()
    Dim n As Long
    On Error GoTo Failed
    n = CLng(CLngLng(kHalf + kT))
    Reply "conv.clnglng", CStr(n)
    Exit Sub
Failed:
    Reply "conv.clnglng", "err " & Err.Number
End Sub

Private Sub Ask6()
    Dim n As Long
    On Error GoTo Failed
    n = CLng(CCur(k32nd + kT) * 10000)
    Reply "conv.ccur", CStr(n)
    Exit Sub
Failed:
    Reply "conv.ccur", "err " & Err.Number
End Sub

Private Sub Ask7()
    Dim s As String
    On Error GoTo Failed
    s = CStr(CBool(kTiny * kTiny))
    Reply "conv.cbool", s
    Exit Sub
Failed:
    Reply "conv.cbool", "err " & Err.Number
End Sub

Private Sub Ask8()
    Dim s As String
    On Error GoTo Failed
    s = Dot(CStr(kTie - kTieT))
    Reply "conv.cstr", s
    Exit Sub
Failed:
    Reply "conv.cstr", "err " & Err.Number
End Sub

Private Sub Ask9()
    Dim s As String
    On Error GoTo Failed
    s = Dot((kTie - kTieT) & "")
    Reply "conv.concat", s
    Exit Sub
Failed:
    Reply "conv.concat", "err " & Err.Number
End Sub

Private Sub Ask10()
    Dim s As String
    On Error GoTo Failed
    s = Dot(Str$(kTie - kTieT))
    Reply "conv.str", s
    Exit Sub
Failed:
    Reply "conv.str", "err " & Err.Number
End Sub

Private Sub Ask11()
    Dim s As String
    On Error GoTo Failed
    s = Format$(kHalf - kT, "0")
    Reply "conv.format", s
    Exit Sub
Failed:
    Reply "conv.format", "err " & Err.Number
End Sub

Private Sub Ask12()
    Dim n As Long
    On Error GoTo Failed
    n = (kHalf + kT) \ 1
    Reply "conv.intdiv", CStr(n)
    Exit Sub
Failed:
    Reply "conv.intdiv", "err " & Err.Number
End Sub

Private Sub Ask13()
    Dim n As Long
    On Error GoTo Failed
    n = (kHalf + kT) Mod 5
    Reply "conv.mod", CStr(n)
    Exit Sub
Failed:
    Reply "conv.mod", "err " & Err.Number
End Sub

Private Sub Ask14()
    Dim n As Long
    On Error GoTo Failed
    n = (kHalf + kT) And 7
    Reply "conv.and", CStr(n)
    Exit Sub
Failed:
    Reply "conv.and", "err " & Err.Number
End Sub

Private Sub Ask15()
    Dim n As Long
    On Error GoTo Failed
    Dim r(1) As Long
    r(1) = 1
    n = r(kHalf + kT)
    Reply "conv.index", CStr(n)
    Exit Sub
Failed:
    Reply "conv.index", "err " & Err.Number
End Sub

Private Sub Ask16()
    Dim n As Long
    On Error GoTo Failed
    n = Len(Left$("abc", kHalf + kT))
    Reply "conv.count", CStr(n)
    Exit Sub
Failed:
    Reply "conv.count", "err " & Err.Number
End Sub

Private Sub Ask17()
    Dim z As Double
    On Error GoTo Failed
    z = Abs(-(kA * kB)) - kAB
    Reply "arg.abs", Bits(z)
    Exit Sub
Failed:
    Reply "arg.abs", "err " & Err.Number
End Sub

Private Sub Ask18()
    Dim n As Long
    On Error GoTo Failed
    n = Sgn(kTiny * kTiny)
    Reply "arg.sgn", CStr(n)
    Exit Sub
Failed:
    Reply "arg.sgn", "err " & Err.Number
End Sub

Private Sub Ask19()
    Dim z As Double
    On Error GoTo Failed
    z = Int(kOne - kU)
    Reply "arg.int", Bits(z)
    Exit Sub
Failed:
    Reply "arg.int", "err " & Err.Number
End Sub

Private Sub Ask20()
    Dim z As Double
    On Error GoTo Failed
    z = Fix(kOne - kU)
    Reply "arg.fix", Bits(z)
    Exit Sub
Failed:
    Reply "arg.fix", "err " & Err.Number
End Sub

Private Sub Ask21()
    Dim z As Double
    On Error GoTo Failed
    z = Round(kTwoHalf + kT)
    Reply "arg.round", Bits(z)
    Exit Sub
Failed:
    Reply "arg.round", "err " & Err.Number
End Sub

Private Sub Ask22()
    Dim z As Double
    On Error GoTo Failed
    z = Round(kEighth + kT, 2)
    Reply "arg.round2", Bits(z)
    Exit Sub
Failed:
    Reply "arg.round2", "err " & Err.Number
End Sub

Private Sub Ask23()
    Dim z As Double
    On Error GoTo Failed
    z = Sqr(kSqrU * kSqrV)
    Reply "arg.sqr", Bits(z)
    Exit Sub
Failed:
    Reply "arg.sqr", "err " & Err.Number
End Sub

Private Sub Ask24()
    Dim z As Double
    On Error GoTo Failed
    z = Sin(kSinU * kSinV)
    Reply "arg.sin", Bits(z)
    Exit Sub
Failed:
    Reply "arg.sin", "err " & Err.Number
End Sub

Private Sub Ask25()
    Dim z As Double
    On Error GoTo Failed
    z = Cos(kCosU * kCosV)
    Reply "arg.cos", Bits(z)
    Exit Sub
Failed:
    Reply "arg.cos", "err " & Err.Number
End Sub

Private Sub Ask26()
    Dim z As Double
    On Error GoTo Failed
    z = Tan(kTanU * kTanV)
    Reply "arg.tan", Bits(z)
    Exit Sub
Failed:
    Reply "arg.tan", "err " & Err.Number
End Sub

Private Sub Ask27()
    Dim z As Double
    On Error GoTo Failed
    z = Atn(kAtnU * kAtnV)
    Reply "arg.atn", Bits(z)
    Exit Sub
Failed:
    Reply "arg.atn", "err " & Err.Number
End Sub

Private Sub Ask28()
    Dim z As Double
    On Error GoTo Failed
    z = Exp(kExpU * kExpV)
    Reply "arg.exp", Bits(z)
    Exit Sub
Failed:
    Reply "arg.exp", "err " & Err.Number
End Sub

Private Sub Ask29()
    Dim z As Double
    On Error GoTo Failed
    z = Log(kOne + kT)
    Reply "arg.log", Bits(z)
    Exit Sub
Failed:
    Reply "arg.log", "err " & Err.Number
End Sub

Private Sub Ask30()
    Dim z As Double
    On Error GoTo Failed
    z = kTwo ^ (kPowU * kPowV)
    Reply "arg.pow.exponent", Bits(z)
    Exit Sub
Failed:
    Reply "arg.pow.exponent", "err " & Err.Number
End Sub

Private Sub Ask31()
    Dim z As Double
    On Error GoTo Failed
    z = (kFinU * kFinV) ^ kThousand
    Reply "arg.pow.base", Bits(z)
    Exit Sub
Failed:
    Reply "arg.pow.base", "err " & Err.Number
End Sub

Private Sub Ask32()
    Dim z As Double
    On Error GoTo Failed
    Dim y As Double
    y = Sqr(kA)
    z = Sqr(kA) - y
    Reply "res.sqr", Bits(z)
    Exit Sub
Failed:
    Reply "res.sqr", "err " & Err.Number
End Sub

Private Sub Ask33()
    Dim z As Double
    On Error GoTo Failed
    Dim y As Double
    y = Sin(kA)
    z = Sin(kA) - y
    Reply "res.sin", Bits(z)
    Exit Sub
Failed:
    Reply "res.sin", "err " & Err.Number
End Sub

Private Sub Ask34()
    Dim z As Double
    On Error GoTo Failed
    Dim y As Double
    y = Cos(kA)
    z = Cos(kA) - y
    Reply "res.cos", Bits(z)
    Exit Sub
Failed:
    Reply "res.cos", "err " & Err.Number
End Sub

Private Sub Ask35()
    Dim z As Double
    On Error GoTo Failed
    Dim y As Double
    y = Tan(kA)
    z = Tan(kA) - y
    Reply "res.tan", Bits(z)
    Exit Sub
Failed:
    Reply "res.tan", "err " & Err.Number
End Sub

Private Sub Ask36()
    Dim z As Double
    On Error GoTo Failed
    Dim y As Double
    y = Atn(kA)
    z = Atn(kA) - y
    Reply "res.atn", Bits(z)
    Exit Sub
Failed:
    Reply "res.atn", "err " & Err.Number
End Sub

Private Sub Ask37()
    Dim z As Double
    On Error GoTo Failed
    Dim y As Double
    y = Exp(kA)
    z = Exp(kA) - y
    Reply "res.exp", Bits(z)
    Exit Sub
Failed:
    Reply "res.exp", "err " & Err.Number
End Sub

Private Sub Ask38()
    Dim z As Double
    On Error GoTo Failed
    Dim y As Double
    y = Log(kA)
    z = Log(kA) - y
    Reply "res.log", Bits(z)
    Exit Sub
Failed:
    Reply "res.log", "err " & Err.Number
End Sub

Private Sub Ask39()
    Dim z As Double
    On Error GoTo Failed
    Dim y As Double
    y = kA ^ kB
    z = kA ^ kB - y
    Reply "res.pow", Bits(z)
    Exit Sub
Failed:
    Reply "res.pow", "err " & Err.Number
End Sub
