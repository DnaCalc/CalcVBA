Attribute VB_Name = "VPrecMixed"
Option Explicit
' Where does VBA round a Double expression? (dc-77u9b) Written by gen.py; predictions.tsv has
' each case's question and the answers that would settle it.
Private kA As Double
Private kB As Double
Private kAB As Double
Private kOne As Double
Private kT As Double
Private kU As Double
Private kThird As Double
Private k62 As Double
Private k32nd As Double
Private kTenth As Double
Private sA As Single
Private sB As Single
Private sC As Single
Private kSABC As Double
Private kSQ As Double
Private kCurD As Double
Private kCurQ As Double
Private sOne As Single
Private cA As Currency
Private cB As Currency

Private Sub Setup()
    gOut = ""
    kA = Made("3FFD2231", "571A0B95")
    kB = Made("3FF9B05B", "FD7C52AB")
    kAB = Made("40076346", "5B6F3DD9")
    kOne = Made("3FF00000", "00000000")
    kT = Made("3C300000", "00000000")
    kU = Made("3C800000", "00000000")
    kThird = Made("3FD55555", "55555555")
    k62 = Made("43D00000", "00000000")
    k32nd = Made("3FA00000", "00000000")
    kTenth = Made("3FB99999", "9999999A")
    sA = Made("3FFDC2A1", "60000000")
    sB = Made("3FF44299", "20000000")
    sC = Made("3FF89C0B", "20000000")
    kSABC = Made("400CFB22", "0D6720BF")
    kSQ = Made("3FF780A4", "A2F9AEAB")
    kCurD = Made("4132D687", "E3FE5C92")
    kCurQ = Made("41191DD3", "A72765A7")
    sOne = 1
    cA = 1234567.8906@
    cB = 3.0001@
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
    Dim v As Variant
    v = kAB
    z = kA * kB - v
    Reply "var.sub", Bits(z)
    Exit Sub
Failed:
    Reply "var.sub", "err " & Err.Number
End Sub

Private Sub Ask2()
    Dim z As Double
    On Error GoTo Failed
    Dim v As Variant
    v = kA
    z = v * kB - kAB
    Reply "var.mul", Bits(z)
    Exit Sub
Failed:
    Reply "var.mul", "err " & Err.Number
End Sub

Private Sub Ask3()
    Dim z As Double
    On Error GoTo Failed
    Dim v As Variant, w As Variant
    v = kA: w = kB
    z = v * w - kAB
    Reply "var.var", Bits(z)
    Exit Sub
Failed:
    Reply "var.var", "err " & Err.Number
End Sub

Private Sub Ask4()
    Dim z As Double
    On Error GoTo Failed
    Dim v As Variant
    v = kA
    z = CDbl(v) * kB - kAB
    Reply "var.cdbl", Bits(z)
    Exit Sub
Failed:
    Reply "var.cdbl", "err " & Err.Number
End Sub

Private Sub Ask5()
    Dim z As Double
    On Error GoTo Failed
    Dim v As Variant
    v = kA
    z = -(v * kB) + kAB
    Reply "var.neg", Bits(z)
    Exit Sub
Failed:
    Reply "var.neg", "err " & Err.Number
End Sub

Private Sub Ask6()
    Dim z As Double
    On Error GoTo Failed
    z = sA * sB
    Reply "sng.mul", Bits(z)
    Exit Sub
Failed:
    Reply "sng.mul", "err " & Err.Number
End Sub

Private Sub Ask7()
    Dim z As Double
    On Error GoTo Failed
    z = sA * sB * sC
    Reply "sng.mul3", Bits(z)
    Exit Sub
Failed:
    Reply "sng.mul3", "err " & Err.Number
End Sub

Private Sub Ask8()
    Dim z As Double
    On Error GoTo Failed
    z = sA * sB * sC - kSABC
    Reply "sng.mul3.residual", Bits(z)
    Exit Sub
Failed:
    Reply "sng.mul3.residual", "err " & Err.Number
End Sub

Private Sub Ask9()
    Dim z As Double
    On Error GoTo Failed
    Dim f As Single
    f = sA * sB * sC
    z = f
    Reply "sng.mul3.store", Bits(z)
    Exit Sub
Failed:
    Reply "sng.mul3.store", "err " & Err.Number
End Sub

Private Sub Ask10()
    Dim z As Double
    On Error GoTo Failed
    z = sA / sB
    Reply "sng.div", Bits(z)
    Exit Sub
Failed:
    Reply "sng.div", "err " & Err.Number
End Sub

Private Sub Ask11()
    Dim z As Double
    On Error GoTo Failed
    z = sA / sB - kSQ
    Reply "sng.div.residual", Bits(z)
    Exit Sub
Failed:
    Reply "sng.div.residual", "err " & Err.Number
End Sub

Private Sub Ask12()
    Dim z As Double
    On Error GoTo Failed
    Dim f As Single
    f = kU
    z = (f + sOne) - sOne
    Reply "sng.add", Bits(z)
    Exit Sub
Failed:
    Reply "sng.add", "err " & Err.Number
End Sub

Private Sub Ask13()
    Dim z As Double
    On Error GoTo Failed
    Dim i As Integer
    i = 12347
    z = sA * i
    Reply "sng.integer", Bits(z)
    Exit Sub
Failed:
    Reply "sng.integer", "err " & Err.Number
End Sub

Private Sub Ask14()
    Dim z As Double
    On Error GoTo Failed
    Dim l As Long
    l = 123456789
    z = sA * l
    Reply "sng.long", Bits(z)
    Exit Sub
Failed:
    Reply "sng.long", "err " & Err.Number
End Sub

Private Sub Ask15()
    Dim z As Double
    On Error GoTo Failed
    z = sA * kB - CDbl(sA * kB)
    Reply "sng.double", Bits(z)
    Exit Sub
Failed:
    Reply "sng.double", "err " & Err.Number
End Sub

Private Sub Ask16()
    Dim s As String
    On Error GoTo Failed
    Dim f As Single
    f = sA * sB
    s = CStr(f = sA * sB)
    Reply "sng.compare", s
    Exit Sub
Failed:
    Reply "sng.compare", "err " & Err.Number
End Sub

Private Sub Ask17()
    Dim z As Double
    On Error GoTo Failed
    z = CSng(sA * sB) - sA * sB
    Reply "sng.csng", Bits(z)
    Exit Sub
Failed:
    Reply "sng.csng", "err " & Err.Number
End Sub

Private Sub Ask18()
    Dim z As Double
    On Error GoTo Failed
    z = TakeS(sA * sB)
    Reply "sng.byval", Bits(z)
    Exit Sub
Failed:
    Reply "sng.byval", "err " & Err.Number
End Sub

Private Sub Ask19()
    Dim z As Double
    On Error GoTo Failed
    z = -(sA * sB)
    Reply "sng.neg", Bits(z)
    Exit Sub
Failed:
    Reply "sng.neg", "err " & Err.Number
End Sub

Private Sub Ask20()
    Dim z As Double
    On Error GoTo Failed
    z = Sqr(sA)
    Reply "sng.sqr", Bits(z)
    Exit Sub
Failed:
    Reply "sng.sqr", "err " & Err.Number
End Sub

Private Sub Ask21()
    Dim z As Double
    On Error GoTo Failed
    z = cA * kOne - kCurD
    Reply "cur.load", Bits(z)
    Exit Sub
Failed:
    Reply "cur.load", "err " & Err.Number
End Sub

Private Sub Ask22()
    Dim z As Double
    On Error GoTo Failed
    z = CDbl(cA) * kOne - kCurD
    Reply "cur.cdbl", Bits(z)
    Exit Sub
Failed:
    Reply "cur.cdbl", "err " & Err.Number
End Sub

Private Sub Ask23()
    Dim z As Double
    On Error GoTo Failed
    z = cA / cB - kCurQ
    Reply "cur.div", Bits(z)
    Exit Sub
Failed:
    Reply "cur.div", "err " & Err.Number
End Sub

Private Sub Ask24()
    Dim n As Long
    On Error GoTo Failed
    Dim c As Currency
    c = 0
    n = CLng((c + (k32nd + kT)) * 10000)
    Reply "cur.add", CStr(n)
    Exit Sub
Failed:
    Reply "cur.add", "err " & Err.Number
End Sub

Private Sub Ask25()
    Dim s As String
    On Error GoTo Failed
    s = CStr(cA = kCurD)
    Reply "cur.compare", s
    Exit Sub
Failed:
    Reply "cur.compare", "err " & Err.Number
End Sub

Private Sub Ask26()
    Dim z As Double
    On Error GoTo Failed
    Dim l As LongLong
    l = CLngLng(k62) + 1
    z = l * kOne - k62
    Reply "int.longlong", Bits(z)
    Exit Sub
Failed:
    Reply "int.longlong", "err " & Err.Number
End Sub

Private Sub Ask27()
    Dim z As Double
    On Error GoTo Failed
    Dim l As LongLong
    l = CLngLng(k62) + 1
    z = CDbl(l) - k62
    Reply "int.longlong.cdbl", Bits(z)
    Exit Sub
Failed:
    Reply "int.longlong.cdbl", "err " & Err.Number
End Sub

Private Sub Ask28()
    Dim z As Double
    On Error GoTo Failed
    Dim l As LongLong
    l = CLngLng(k62) + 257
    z = l
    Reply "int.longlong.store", Bits(z)
    Exit Sub
Failed:
    Reply "int.longlong.store", "err " & Err.Number
End Sub

Private Sub Ask29()
    Dim z As Double
    On Error GoTo Failed
    Dim i As Integer, k As Integer
    i = 1: k = 3
    z = i / k - kThird
    Reply "int.div.integer", Bits(z)
    Exit Sub
Failed:
    Reply "int.div.integer", "err " & Err.Number
End Sub

Private Sub Ask30()
    Dim z As Double
    On Error GoTo Failed
    Dim l As Long, k As Long
    l = 1: k = 3
    z = l / k - kThird
    Reply "int.div", Bits(z)
    Exit Sub
Failed:
    Reply "int.div", "err " & Err.Number
End Sub

Private Sub Ask31()
    Dim z As Double
    On Error GoTo Failed
    Dim t As Date
    t = kA
    z = t * kB - kAB
    Reply "date.mul", Bits(z)
    Exit Sub
Failed:
    Reply "date.mul", "err " & Err.Number
End Sub

Private Sub Ask32()
    Dim z As Double
    On Error GoTo Failed
    Dim t As Date
    t = kOne
    z = (t + kU) - kOne
    Reply "date.add", Bits(z)
    Exit Sub
Failed:
    Reply "date.add", "err " & Err.Number
End Sub

Private Sub Ask33()
    Dim z As Double
    On Error GoTo Failed
    z = 0.1 * 0.1 - 0.01
    Reply "const.literals", Bits(z)
    Exit Sub
Failed:
    Reply "const.literals", "err " & Err.Number
End Sub

Private Sub Ask34()
    Dim z As Double
    On Error GoTo Failed
    z = 0.1 + 0.2 - 0.3
    Reply "const.sum", Bits(z)
    Exit Sub
Failed:
    Reply "const.sum", "err " & Err.Number
End Sub

Private Sub Ask35()
    Dim z As Double
    On Error GoTo Failed
    Const cP As Double = 0.1 * 0.1
    z = cP - 0.01
    Reply "const.declared", Bits(z)
    Exit Sub
Failed:
    Reply "const.declared", "err " & Err.Number
End Sub

Private Sub Ask36()
    Dim z As Double
    On Error GoTo Failed
    z = kTenth * 0.1 - 0.01
    Reply "const.variable", Bits(z)
    Exit Sub
Failed:
    Reply "const.variable", "err " & Err.Number
End Sub

Private Sub Ask37()
    Dim z As Double
    On Error GoTo Failed
    z = 1 / 3 - kThird
    Reply "const.integers", Bits(z)
    Exit Sub
Failed:
    Reply "const.integers", "err " & Err.Number
End Sub

Private Function TakeS(ByVal x As Single) As Double
    TakeS = x
End Function
