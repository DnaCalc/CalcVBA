Attribute VB_Name = "VPrecStore"
Option Explicit
' Where does VBA round a Double expression? (dc-77u9b) Written by gen.py; predictions.tsv has
' each case's question and the answers that would settle it.
Private kA As Double
Private kB As Double
Private kAB As Double
Private kHalf As Double
Private kT As Double
Private kTiny As Double
Private k32nd As Double
Private kMid24 As Double
Private kTie As Double
Private kTieT As Double
Private gX As Double

Private Sub Setup()
    gOut = ""
    kA = Made("3FFD2231", "571A0B95")
    kB = Made("3FF9B05B", "FD7C52AB")
    kAB = Made("40076346", "5B6F3DD9")
    kHalf = Made("3FE00000", "00000000")
    kT = Made("3C300000", "00000000")
    kTiny = Made("01A56E1F", "C2F8F359")
    k32nd = Made("3FA00000", "00000000")
    kMid24 = Made("3FF00000", "10000000")
    kTie = Made("43118B54", "F22AEAFC")
    kTieT = Made("3F900000", "00000000")
    gX = 0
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
    Run = gOut
End Function

Private Sub Ask1()
    Dim z As Double
    On Error GoTo Failed
    Dim x As Double
    x = kA * kB
    z = x - kAB
    Reply "store.local", Bits(z)
    Exit Sub
Failed:
    Reply "store.local", "err " & Err.Number
End Sub

Private Sub Ask2()
    Dim z As Double
    On Error GoTo Failed
    Dim x As Double
    x = kA * kB: z = x - kAB
    Reply "store.sameline", Bits(z)
    Exit Sub
Failed:
    Reply "store.sameline", "err " & Err.Number
End Sub

Private Sub Ask3()
    Dim z As Double
    On Error GoTo Failed
    gX = kA * kB
    z = gX - kAB
    Reply "store.module", Bits(z)
    Exit Sub
Failed:
    Reply "store.module", "err " & Err.Number
End Sub

Private Sub Ask4()
    Dim z As Double
    On Error GoTo Failed
    Static x As Double
    x = kA * kB
    z = x - kAB
    Reply "store.static", Bits(z)
    Exit Sub
Failed:
    Reply "store.static", "err " & Err.Number
End Sub

Private Sub Ask5()
    Dim s As String
    On Error GoTo Failed
    Dim x As Double
    x = kA * kB
    s = CStr(x = kA * kB)
    Reply "store.compare", s
    Exit Sub
Failed:
    Reply "store.compare", "err " & Err.Number
End Sub

Private Sub Ask6()
    Dim z As Double
    On Error GoTo Failed
    Dim r(3) As Double
    r(1) = kA * kB
    z = r(1) - kAB
    Reply "store.array", Bits(z)
    Exit Sub
Failed:
    Reply "store.array", "err " & Err.Number
End Sub

Private Sub Ask7()
    Dim z As Double
    On Error GoTo Failed
    Dim r() As Double
    ReDim r(1 To 3)
    r(2) = kA * kB
    z = r(2) - kAB
    Reply "store.dynarray", Bits(z)
    Exit Sub
Failed:
    Reply "store.dynarray", "err " & Err.Number
End Sub

Private Sub Ask8()
    Dim z As Double
    On Error GoTo Failed
    Dim r(1, 2) As Double
    r(1, 1) = kA * kB
    z = r(1, 1) - kAB
    Reply "store.array2", Bits(z)
    Exit Sub
Failed:
    Reply "store.array2", "err " & Err.Number
End Sub

Private Sub Ask9()
    Dim z As Double
    On Error GoTo Failed
    Dim r As TRec
    r.x = kA * kB
    z = r.x - kAB
    Reply "store.record", Bits(z)
    Exit Sub
Failed:
    Reply "store.record", "err " & Err.Number
End Sub

Private Sub Ask10()
    Dim z As Double
    On Error GoTo Failed
    Dim r(2) As TRec
    r(1).y = kA * kB
    z = r(1).y - kAB
    Reply "store.record.array", Bits(z)
    Exit Sub
Failed:
    Reply "store.record.array", "err " & Err.Number
End Sub

Private Sub Ask11()
    Dim z As Double
    On Error GoTo Failed
    Dim r As TRec
    With r
        .x = kA * kB
        z = .x - kAB
    End With
    Reply "store.with", Bits(z)
    Exit Sub
Failed:
    Reply "store.with", "err " & Err.Number
End Sub

Private Sub Ask12()
    Dim z As Double
    On Error GoTo Failed
    Dim o As VPrecBox
    Set o = New VPrecBox
    With o
        .Amount = kA * kB
        z = .Amount - kAB
    End With
    Reply "store.with.object", Bits(z)
    Exit Sub
Failed:
    Reply "store.with.object", "err " & Err.Number
End Sub

Private Sub Ask13()
    Dim z As Double
    On Error GoTo Failed
    Dim v As Variant
    v = kA * kB
    z = v - kAB
    Reply "store.variant", Bits(z)
    Exit Sub
Failed:
    Reply "store.variant", "err " & Err.Number
End Sub

Private Sub Ask14()
    Dim z As Double
    On Error GoTo Failed
    Dim v As Variant
    v = Array(kA * kB)
    z = v(0) - kAB
    Reply "store.variant.array", Bits(z)
    Exit Sub
Failed:
    Reply "store.variant.array", "err " & Err.Number
End Sub

Private Sub Ask15()
    Dim z As Double
    On Error GoTo Failed
    Dim c As Collection
    Set c = New Collection
    c.Add kA * kB
    z = c(1) - kAB
    Reply "store.collection", Bits(z)
    Exit Sub
Failed:
    Reply "store.collection", "err " & Err.Number
End Sub

Private Sub Ask16()
    Dim n As Long
    On Error GoTo Failed
    Dim l As Long
    l = kHalf + kT
    n = l
    Reply "store.long", CStr(n)
    Exit Sub
Failed:
    Reply "store.long", "err " & Err.Number
End Sub

Private Sub Ask17()
    Dim n As Long
    On Error GoTo Failed
    Dim i As Integer
    i = kHalf + kT
    n = i
    Reply "store.integer", CStr(n)
    Exit Sub
Failed:
    Reply "store.integer", "err " & Err.Number
End Sub

Private Sub Ask18()
    Dim n As Long
    On Error GoTo Failed
    Dim y As Byte
    y = kHalf + kT
    n = y
    Reply "store.byte", CStr(n)
    Exit Sub
Failed:
    Reply "store.byte", "err " & Err.Number
End Sub

Private Sub Ask19()
    Dim n As Long
    On Error GoTo Failed
    Dim l As LongLong
    l = kHalf + kT
    n = CLng(l)
    Reply "store.longlong", CStr(n)
    Exit Sub
Failed:
    Reply "store.longlong", "err " & Err.Number
End Sub

Private Sub Ask20()
    Dim n As Long
    On Error GoTo Failed
    Dim c As Currency
    c = k32nd + kT
    n = CLng(c * 10000)
    Reply "store.currency", CStr(n)
    Exit Sub
Failed:
    Reply "store.currency", "err " & Err.Number
End Sub

Private Sub Ask21()
    Dim z As Double
    On Error GoTo Failed
    Dim f As Single
    f = kMid24 + kT
    z = f
    Reply "store.single", Bits(z)
    Exit Sub
Failed:
    Reply "store.single", "err " & Err.Number
End Sub

Private Sub Ask22()
    Dim z As Double
    On Error GoTo Failed
    Dim t As Date
    t = kA * kB
    z = CDbl(t) - kAB
    Reply "store.date", Bits(z)
    Exit Sub
Failed:
    Reply "store.date", "err " & Err.Number
End Sub

Private Sub Ask23()
    Dim s As String
    On Error GoTo Failed
    Dim b As Boolean
    b = kTiny * kTiny
    s = CStr(b)
    Reply "store.boolean", s
    Exit Sub
Failed:
    Reply "store.boolean", "err " & Err.Number
End Sub

Private Sub Ask24()
    Dim s As String
    On Error GoTo Failed
    s = kTie - kTieT
    s = Dot(s)
    Reply "store.string", s
    Exit Sub
Failed:
    Reply "store.string", "err " & Err.Number
End Sub
