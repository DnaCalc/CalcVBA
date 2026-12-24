Attribute VB_Name = "B_Work"
Option Explicit
' VBA performance benchmark workloads (dc-tey4.7). Each function does n units of work and returns
' a Double checksum, so Excel VBA and CalcVBA can be compared for correctness as well as time.
' Both runners read the workload sizes from cases.tsv.

Private Type Rec
    Id As Long
    Amount As Double
    Name As String
End Type

Private Type ValueBuffer
    Values() As Long
    Length As Long
End Type

Private mCount As Long
Private mTotal As Double

Public Function LoopLong(ByVal n As Long) As Double
    Dim i As Long, acc As Long
    For i = 1 To n
        acc = (acc + (i Mod 17) * 3) Mod 1000003
    Next i
    LoopLong = acc
End Function

Public Function LoopDouble(ByVal n As Long) As Double
    Dim i As Long, x As Double, acc As Double
    For i = 1 To n
        x = i * 0.5
        acc = acc + Sqr(x) / (1# + x)
    Next i
    LoopDouble = acc
End Function

Public Function StrBuild(ByVal n As Long) As Double
    Dim i As Long, s As String
    For i = 1 To n
        s = s & Chr$(65 + i Mod 26)
    Next i
    StrBuild = Len(s) + Asc(Mid$(s, n \ 2, 1))
End Function

Public Function StrFuncs(ByVal n As Long) As Double
    Dim i As Long, s As String, t As String, acc As Double
    s = "The quick brown fox jumps over the lazy dog"
    For i = 1 To n
        t = UCase$(Mid$(s, 1 + i Mod 20, 10))
        acc = acc + InStr(1, s, "o", vbBinaryCompare) + Len(Replace(t, "O", "00")) + Len(Trim$(" " & t & " "))
    Next i
    StrFuncs = acc
End Function

Private Sub QSort(a() As Double, ByVal lo As Long, ByVal hi As Long)
    Dim i As Long, j As Long, p As Double, t As Double
    i = lo: j = hi: p = a((lo + hi) \ 2)
    Do While i <= j
        Do While a(i) < p: i = i + 1: Loop
        Do While a(j) > p: j = j - 1: Loop
        If i <= j Then
            t = a(i): a(i) = a(j): a(j) = t
            i = i + 1: j = j - 1
        End If
    Loop
    If lo < j Then QSort a, lo, j
    If i < hi Then QSort a, i, hi
End Sub

Public Function ArraySort(ByVal n As Long) As Double
    Dim a() As Double, i As Long, seed As Long, acc As Double
    ReDim a(1 To n)
    seed = 12345
    For i = 1 To n
        seed = (seed * 1103 + 12345) Mod 65521
        a(i) = seed / 7#
    Next i
    QSort a, 1, n
    For i = 1 To n Step 97
        acc = acc + a(i) * i
    Next i
    ArraySort = acc
End Function

Public Function Coll(ByVal n As Long) As Double
    Dim c As New Collection, i As Long, v As Variant, acc As Double
    For i = 1 To n
        c.Add i * 2, "k" & i
    Next i
    For i = 1 To n Step 3
        acc = acc + c("k" & i)
    Next i
    For Each v In c
        acc = acc + v
    Next v
    Coll = acc + c.Count
End Function

Public Function Dict(ByVal n As Long) As Double
    Dim d As Object, i As Long, acc As Double
    Set d = CreateObject("Scripting.Dictionary")
    For i = 1 To n
        d("k" & i) = i
    Next i
    For i = 1 To n * 2 Step 2
        If d.Exists("k" & i) Then acc = acc + d("k" & i)
    Next i
    Dict = acc + d.Count
End Function

Public Function ClassCalls(ByVal n As Long) As Double
    Dim a As B_Acc, i As Long
    Set a = New B_Acc
    For i = 1 To n
        a.AddValue i Mod 7
    Next i
    ClassCalls = a.Total + a.Calls
End Function

Public Function VariantMix(ByVal n As Long) As Double
    Dim i As Long, v As Variant, w As Variant, acc As Variant
    acc = 0
    For i = 1 To n
        v = i
        w = "2"
        If i Mod 2 = 0 Then v = CDbl(i) / 4
        acc = acc + v * w - (i Mod 3)
    Next i
    VariantMix = CDbl(acc)
End Function

Public Function Amort(ByVal n As Long) As Double
    ' Corpus-style: monthly loan schedules with the financial and date functions.
    Dim i As Long, m As Long, rate As Double, pv As Double, pay As Double, acc As Double
    Dim d As Date
    For i = 1 To n
        rate = (5 + i Mod 7) / 1200#
        pv = 10000 + (i Mod 50) * 1000
        pay = Pmt(rate, 12, -pv)
        d = DateSerial(2024, 1 + i Mod 12, 1)
        For m = 1 To 12
            acc = acc + Round(IPmt(rate, m, 12, -pv), 2)
            d = DateAdd("m", 1, d)
        Next m
        acc = acc + pay + Month(d)
    Next i
    Amort = acc
End Function

Public Function UdtArray(ByVal n As Long) As Double
    Dim r() As Rec, i As Long, k As Long, acc As Double
    ReDim r(1 To 1000)
    For i = 1 To 1000
        r(i).Id = i
        r(i).Name = "R" & i
    Next i
    For i = 1 To n
        k = 1 + i Mod 1000
        r(k).Amount = r(k).Amount + i * 0.25
    Next i
    For i = 1 To 1000
        acc = acc + r(i).Amount + Len(r(i).Name)
    Next i
    UdtArray = acc
End Function

Public Function ArrayScan(ByVal n As Long) As Double
    Dim a() As Long, i As Long, acc As Double
    ReDim a(1 To n)
    For i = 1 To n
        a(i) = i Mod 101
    Next i
    For i = n To 1 Step -1
        acc = acc + a(i) * (i Mod 13)
    Next i
    ArrayScan = acc
End Function

Public Function LateClassCalls(ByVal n As Long) As Double
    Dim a As Object, i As Long
    Set a = New B_Acc
    For i = 1 To n
        a.AddValue CDbl(i Mod 7)
    Next i
    LateClassCalls = a.Total + a.Calls
End Function

Public Function WorksheetSum(ByVal n As Long, ByVal functions As Object) As Double
    Dim i As Long, acc As Double
    For i = 1 To n
        acc = acc + functions.Sum(i, 1 + i Mod 7)
    Next i
    WorksheetSum = acc
End Function

Public Function FileLines(ByVal n As Long, ByVal path As String) As Double
    Dim f As Integer, i As Long, line As String, acc As Double
    f = FreeFile
    Open path For Output As #f
    For i = 1 To n
        Print #f, "invoice-" & CStr(i)
    Next i
    Close #f
    Open path For Input As #f
    For i = 1 To n
        Line Input #f, line
        acc = acc + Len(line)
    Next i
    Close #f
    Kill path
    FileLines = acc
End Function

Private Function Fib(ByVal n As Long) As Long
    If n < 2 Then
        Fib = n
    Else
        Fib = Fib(n - 1) + Fib(n - 2)
    End If
End Function

Public Function Recursion(ByVal n As Long) As Double
    Recursion = Fib(n)
End Function

' Call the checked-in reflection-wrapper samples with deterministic inputs.
Public Function SampleInvoices(ByVal n As Long) As Double
    Dim i As Long, price As Double, revenue As Double
    For i = 1 To n
        price = 100 + i Mod 64
        revenue = BusinessCalc.ApplyDiscount(price, 0.125)
        SampleInvoices = SampleInvoices + revenue * BusinessCalc.GrossMargin(revenue, revenue * 0.75)
        SampleInvoices = SampleInvoices + BusinessCalc.UnitsAfterBundle(10, i Mod 8)
    Next i
End Function

Public Function SampleLoads(ByVal n As Long) As Double
    Dim i As Long, factor As Long, span As Double
    For i = 1 To n
        factor = EngineeringMath.AddLongs(1, i Mod 64)
        span = EngineeringMath.Hypotenuse(3# * factor, 4# * factor)
        SampleLoads = SampleLoads + EngineeringMath.ScaleLoad(span, 1.25)
    Next i
End Function

' A loop over module-level variables, half of it in another procedure.
Private Sub AddToTotal(ByVal amount As Double)
    mCount = mCount + 1
    mTotal = mTotal + amount
End Sub

Public Function ModuleState(ByVal n As Long) As Double
    Dim i As Long
    mCount = 0
    mTotal = 0
    For i = 1 To n
        mTotal = mTotal + (i Mod 5)
        AddToTotal i * 0.5
    Next i
    ModuleState = mTotal + mCount
End Function

Public Function MatrixMultiply(ByVal n As Long) As Double
    Dim a() As Double, b() As Double, c() As Double
    Dim i As Long, j As Long, k As Long, acc As Double
    ReDim a(1 To n, 1 To n)
    ReDim b(1 To n, 1 To n)
    ReDim c(1 To n, 1 To n)
    For i = 1 To n
        For j = 1 To n
            a(i, j) = (i + j) Mod 7
            b(i, j) = (i * j) Mod 5
        Next j
    Next i
    For i = 1 To n
        For j = 1 To n
            acc = 0
            For k = 1 To n
                acc = acc + a(i, k) * b(k, j)
            Next k
            c(i, j) = acc
        Next j
    Next i
    For i = 1 To n
        MatrixMultiply = MatrixMultiply + c(i, n + 1 - i)
    Next i
End Function

' The shape Range.Value gives: a two-dimensional Variant array of numbers, texts and empty cells.
Public Function VariantGrid(ByVal n As Long) As Double
    Dim data As Variant, r As Long, c As Long, acc As Double
    ReDim data(1 To n, 1 To 4)
    For r = 1 To n
        data(r, 1) = CDbl(r)
        data(r, 2) = r * 0.25
        If r Mod 3 = 0 Then data(r, 3) = "text"
        data(r, 4) = (r Mod 2 = 0)
    Next r
    For r = 1 To UBound(data, 1)
        For c = 1 To UBound(data, 2)
            If IsEmpty(data(r, c)) Then
                acc = acc + 1
            ElseIf VarType(data(r, c)) = vbDouble Then
                acc = acc + data(r, c)
            ElseIf data(r, c) = "text" Then
                acc = acc + 2
            End If
        Next c
        data(r, 3) = data(r, 1) + data(r, 2)
        acc = acc + data(r, 3)
    Next r
    VariantGrid = acc
End Function

Public Function SelectCases(ByVal n As Long) As Double
    Dim i As Long, acc As Double
    For i = 1 To n
        Select Case i Mod 11
            Case 0
                acc = acc + 1
            Case 1, 3, 5
                acc = acc + 2
            Case 6 To 8
                acc = acc + 3
            Case Is > 9
                acc = acc + 4
            Case Else
                acc = acc - 1
        End Select
    Next i
    SelectCases = acc
End Function

' Every tenth division fails and the next statement goes on, as code that skips bad cells does.
Public Function ErrorResume(ByVal n As Long) As Double
    Dim i As Long, d As Double, acc As Double
    On Error Resume Next
    For i = 1 To n
        d = 0
        d = 64 / (i Mod 10)
        If Err.Number <> 0 Then
            acc = acc + Err.Number
            Err.Clear
        ElseIf i Mod 10 = 4 Then
            acc = acc + d
        End If
    Next i
    ErrorResume = acc
End Function

' Splits a text at its commas with Mid$, one character at a time.
Public Function CharScan(ByVal n As Long) As Double
    Dim i As Long, p As Long, s As String, part As Long, acc As Double
    s = "north,12,south,305,east,7,west,41,"
    For i = 1 To n
        part = 0
        For p = 1 To Len(s)
            If Mid$(s, p, 1) = "," Then
                acc = acc + part
                part = 0
            Else
                part = part + Asc(Mid$(s, p, 1)) Mod 16
            End If
        Next p
    Next i
    CharScan = acc
End Function

' A growing buffer in a Type that is passed ByRef, as text and pattern libraries keep one.
Private Sub PushValue(ByRef target As ValueBuffer, ByVal value As Long)
    With target
        If .Length > UBound(.Values) Then ReDim Preserve .Values(0 To 2 * .Length - 1)
        .Values(.Length) = value
        .Length = .Length + 1
    End With
End Sub

Private Function BufferSum(ByRef source As ValueBuffer) As Double
    Dim i As Long, acc As Double
    With source
        i = 1
        Do While i < .Length
            .Values(i) = .Values(i) + .Values(i - 1) Mod 7
            acc = acc + .Values(i)
            i = i + 1
        Loop
    End With
    BufferSum = acc
End Function

Public Function RecordBuffer(ByVal n As Long) As Double
    Dim values As ValueBuffer, i As Long
    ReDim values.Values(0 To 15)
    For i = 1 To n
        PushValue values, i Mod 1000
    Next i
    RecordBuffer = BufferSum(values) + values.Length
End Function

' Walks the parts of a form as a hit test does: small properties that return an object, a text or
' a Variant, through the class and through its interface.
Public Function ObjectWalk(ByVal n As Long) As Double
    Dim parts(0 To 15) As B_IPart, own(0 To 15) As B_Part, i As Long, k As Long, acc As Double
    For i = 0 To 15
        Set own(i) = New B_Part
        If i = 0 Then own(i).Core.Start "p0", Nothing, 0 Else own(i).Core.Start "p" & i, own(i - 1).Core, i
        Set parts(i) = own(i)
    Next i
    Dim hit As B_Core
    For i = 1 To n
        k = i And 15
        Set hit = parts(k).Core
        If hit.Name = "p7" Then acc = acc + 1
        If Not hit.Parent Is Nothing Then acc = acc + hit.Left
        If own(k).Core.Tag = "p9!" Then acc = acc + own(k).Core.Left
    Next i
    ObjectWalk = acc
End Function
