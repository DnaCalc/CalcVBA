Attribute VB_Name = "FileSteps"
Option Explicit
' Where FileLines spends its time: the median of nine rounds for each step, in milliseconds.
' Excel: run FileSteps.Report. CalcVBA: calcvba-cli run FileSteps.bas --backend jit
' The file goes into the current folder: use the same one for both.
Private Declare PtrSafe Function QueryPerformanceCounter Lib "kernel32" (ByRef c As LongLong) As Long
Private Declare PtrSafe Function QueryPerformanceFrequency Lib "kernel32" (ByRef f As LongLong) As Long
Private Const ROUNDS As Long = 9
Private Const STEPS As Long = 10

Private Function Ticks() As LongLong
    QueryPerformanceCounter Ticks
End Function

Private Sub OneRound(ByVal n As Long, ByVal path As String, ByRef t() As LongLong)
    Dim f As Integer, i As Long, text As String
    f = FreeFile
    t(0) = Ticks()
    Open path For Output As #f
    t(1) = Ticks()
    For i = 1 To n
        Print #f, "invoice-" & CStr(i)
    Next i
    t(2) = Ticks()
    Close #f
    t(3) = Ticks()
    Open path For Input As #f
    t(4) = Ticks()
    For i = 1 To n
        Line Input #f, text
    Next i
    t(5) = Ticks()
    Close #f
    t(6) = Ticks()
    ' The same file again, not changed since it was last read.
    Open path For Input As #f
    Line Input #f, text
    t(7) = Ticks()
    Close #f
    t(8) = Ticks()
    Open path For Append As #f
    Close #f
    t(9) = Ticks()
    Kill path
    t(10) = Ticks()
End Sub

Private Function Row(ByVal n As Long, ByVal path As String) As String
    Dim t(0 To STEPS) As LongLong, ms(1 To STEPS, 1 To ROUNDS) As Double
    Dim f As LongLong, r As Long, s As Long, k As Long, swap As Double
    QueryPerformanceFrequency f
    OneRound n, path, t
    For r = 1 To ROUNDS
        OneRound n, path, t
        For s = 1 To STEPS
            ms(s, r) = CDbl(t(s) - t(s - 1)) * 1000# / CDbl(f)
            For k = r To 2 Step -1
                If ms(s, k) >= ms(s, k - 1) Then Exit For
                swap = ms(s, k): ms(s, k) = ms(s, k - 1): ms(s, k - 1) = swap
            Next k
        Next s
    Next r
    Row = CStr(n)
    For s = 1 To STEPS
        Row = Row & vbTab & Trim$(Str$(Round(ms(s, (ROUNDS + 1) \ 2), 3)))
    Next s
    Row = Row & vbLf
End Function

Public Function Report() As String
    Dim path As String
    path = CurDir$ & "\calcvba-file-steps.txt"
    Report = "lines" & vbTab & "open out" & vbTab & "print" & vbTab & "close" & vbTab & "open in" & vbTab & _
        "line input" & vbTab & "close" & vbTab & "reopen, one line" & vbTab & "close" & vbTab & _
        "open append, close" & vbTab & "kill" & vbLf
    Report = Report & Row(10, path) & Row(40, path) & Row(100, path) & Row(300, path) & Row(1000, path) & Row(10000, path)
End Function

Public Sub Main()
    Debug.Print Report()
End Sub
