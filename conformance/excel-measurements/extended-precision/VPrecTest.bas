Attribute VB_Name = "VPrecTest"
Option Explicit
' Where does VBA round a Double expression? (dc-77u9b) Written by gen.py; predictions.tsv has
' each case's question and the answers that would settle it.
Private kA As Double
Private kB As Double
Private kAB As Double
Private kZero As Double
Private kOne As Double
Private kTwo As Double
Private kT As Double
Private kU As Double
Private kTwoHalf As Double
Private kTiny As Double
Private kStart As Double
Private kStep As Double
Private kThousand As Double
Private kLoop As Double
Private kLoopEnd As Double

Private Sub Setup()
    gOut = ""
    kA = Made("3FFD2231", "571A0B95")
    kB = Made("3FF9B05B", "FD7C52AB")
    kAB = Made("40076346", "5B6F3DD9")
    kZero = Made("00000000", "00000000")
    kOne = Made("3FF00000", "00000000")
    kTwo = Made("40000000", "00000000")
    kT = Made("3C300000", "00000000")
    kU = Made("3C800000", "00000000")
    kTwoHalf = Made("40040000", "00000000")
    kTiny = Made("01A56E1F", "C2F8F359")
    kStart = Made("3C904000", "00000000")
    kStep = Made("3C900000", "00000000")
    kThousand = Made("408F4000", "00000000")
    kLoop = Made("3FE00000", "000007FF")
    kLoopEnd = Made("40A77000", "00000000")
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
    Run = gOut
End Function

Private Sub Ask1()
    Dim s As String
    On Error GoTo Failed
    s = CStr(kA * kB = kAB)
    Reply "cmp.eq", s
    Exit Sub
Failed:
    Reply "cmp.eq", "err " & Err.Number
End Sub

Private Sub Ask2()
    Dim s As String
    On Error GoTo Failed
    s = CStr(kA * kB <> kAB)
    Reply "cmp.ne", s
    Exit Sub
Failed:
    Reply "cmp.ne", "err " & Err.Number
End Sub

Private Sub Ask3()
    Dim n As Long
    On Error GoTo Failed
    If kA * kB > kAB Then n = 1
    Reply "cmp.gt", CStr(n)
    Exit Sub
Failed:
    Reply "cmp.gt", "err " & Err.Number
End Sub

Private Sub Ask4()
    Dim n As Long
    On Error GoTo Failed
    If kAB < kA * kB Then n = 1
    Reply "cmp.gt.right", CStr(n)
    Exit Sub
Failed:
    Reply "cmp.gt.right", "err " & Err.Number
End Sub

Private Sub Ask5()
    Dim n As Long
    On Error GoTo Failed
    If kOne < kZero Then
        n = 5
    ElseIf kA * kB > kAB Then
        n = 1
    End If
    Reply "cmp.elseif", CStr(n)
    Exit Sub
Failed:
    Reply "cmp.elseif", "err " & Err.Number
End Sub

Private Sub Ask6()
    Dim s As String
    On Error GoTo Failed
    s = CStr(kA * kB = kB * kA)
    Reply "cmp.both", s
    Exit Sub
Failed:
    Reply "cmp.both", "err " & Err.Number
End Sub

Private Sub Ask7()
    Dim s As String
    On Error GoTo Failed
    Dim v As Variant
    v = kAB
    s = CStr(kA * kB = v)
    Reply "cmp.variant", s
    Exit Sub
Failed:
    Reply "cmp.variant", "err " & Err.Number
End Sub

Private Sub Ask8()
    Dim n As Long
    On Error GoTo Failed
    Do While kA * kB > kAB
        n = n + 1
        If n > 2 Then Exit Do
    Loop
    Reply "cmp.while", CStr(n)
    Exit Sub
Failed:
    Reply "cmp.while", "err " & Err.Number
End Sub

Private Sub Ask9()
    Dim n As Long
    On Error GoTo Failed
    If kTiny * kTiny Then n = 1
    Reply "cmp.if.value", CStr(n)
    Exit Sub
Failed:
    Reply "cmp.if.value", "err " & Err.Number
End Sub

Private Sub Ask10()
    Dim s As String
    On Error GoTo Failed
    s = CStr(Not (kA * kB > kAB))
    Reply "cmp.not", s
    Exit Sub
Failed:
    Reply "cmp.not", "err " & Err.Number
End Sub

Private Sub Ask11()
    Dim n As Long
    On Error GoTo Failed
    Select Case kA * kB
        Case kAB: n = 1
        Case Else: n = 2
    End Select
    Reply "case.selector", CStr(n)
    Exit Sub
Failed:
    Reply "case.selector", "err " & Err.Number
End Sub

Private Sub Ask12()
    Dim n As Long
    On Error GoTo Failed
    Select Case kAB
        Case kA * kB: n = 1
        Case Else: n = 2
    End Select
    Reply "case.value", CStr(n)
    Exit Sub
Failed:
    Reply "case.value", "err " & Err.Number
End Sub

Private Sub Ask13()
    Dim n As Long
    On Error GoTo Failed
    Select Case kAB
        Case Is < kA * kB: n = 1
        Case Else: n = 2
    End Select
    Reply "case.is", CStr(n)
    Exit Sub
Failed:
    Reply "case.is", "err " & Err.Number
End Sub

Private Sub Ask14()
    Dim n As Long
    On Error GoTo Failed
    Select Case kAB
        Case kA * kB To kThousand: n = 1
        Case Else: n = 2
    End Select
    Reply "case.to", CStr(n)
    Exit Sub
Failed:
    Reply "case.to", "err " & Err.Number
End Sub

Private Sub Ask15()
    Dim z As Double
    On Error GoTo Failed
    Dim x As Double
    For x = kA * kB To kThousand
        z = x - kAB
        Exit For
    Next x
    Reply "for.start", Bits(z)
    Exit Sub
Failed:
    Reply "for.start", "err " & Err.Number
End Sub

Private Sub Ask16()
    Dim n As Long
    On Error GoTo Failed
    Dim x As Double
    For x = kOne To kOne - kU
        n = n + 1
    Next x
    Reply "for.limit", CStr(n)
    Exit Sub
Failed:
    Reply "for.limit", "err " & Err.Number
End Sub

Private Sub Ask17()
    Dim z As Double
    Dim n As Long
    On Error GoTo Failed
    Dim x As Double
    For x = kStart To kTwo Step kOne + kStep
        n = n + 1
        If n = 2 Then z = x
    Next x
    Reply "for.step", Bits(z)
    Exit Sub
Failed:
    Reply "for.step", "err " & Err.Number
End Sub

Private Sub Ask18()
    Dim n As Long
    On Error GoTo Failed
    Dim x As Double
    For x = kU To kOne
        n = n + 1
    Next x
    Reply "for.next", CStr(n)
    Exit Sub
Failed:
    Reply "for.next", "err " & Err.Number
End Sub

Private Sub Ask19()
    Dim n As Long
    On Error GoTo Failed
    Dim x As Single
    For x = kU To kOne
        n = n + 1
    Next x
    Reply "for.next.single", CStr(n)
    Exit Sub
Failed:
    Reply "for.next.single", "err " & Err.Number
End Sub

Private Sub Ask20()
    Dim n As Long
    On Error GoTo Failed
    Dim x As Variant
    For x = kU To kOne
        n = n + 1
    Next x
    Reply "for.next.variant", CStr(n)
    Exit Sub
Failed:
    Reply "for.next.variant", "err " & Err.Number
End Sub

Private Sub Ask21()
    Dim n As Long
    On Error GoTo Failed
    Dim i As Long
    For i = 1 To kTwoHalf + kT
        n = n + 1
    Next i
    Reply "for.long.limit", CStr(n)
    Exit Sub
Failed:
    Reply "for.long.limit", "err " & Err.Number
End Sub

Private Sub Ask22()
    Dim z As Double
    On Error GoTo Failed
    For z = kZero To kLoopEnd Step kLoop
    Next z
    Reply "for.counter", Bits(z)
    Exit Sub
Failed:
    Reply "for.counter", "err " & Err.Number
End Sub
