Attribute VB_Name = "Code"
Option Explicit
Private Type Pt
    X As Long
    S As String
End Type
Private g As Long
Private gs As String

Public Sub Main()
    Numbers
    Texts
    Objects
    Arrays
    Places
    Handlers
    Passing
    Classes
End Sub

Private Function Put(v As Variant, x As Variant) As String
    On Error GoTo bad
    v = x
    Put = "ok " & TypeName(v)
    Exit Function
bad:
    Put = "error " & Err.Number & " " & TypeName(v)
End Function

Private Sub Numbers()
    Dim i As Integer, n As Long, b As Byte, d As Double, s As Single, c As Currency, t As Date, f As Boolean, q As LongLong, x, k
    For Each x In Array(7, 1.6, "12", "abc", 100000, True, Empty, Null, #1/2/2020#, CDec("3.25"), CVErr(2042))
        k = k + 1
        i = 5: Debug.Print k; "Integer"; Put(i, x); i
        n = 5: Debug.Print k; "Long"; Put(n, x); n
        b = 5: Debug.Print k; "Byte"; Put(b, x); b
        d = 5: Debug.Print k; "Double"; Put(d, x); d
        s = 5: Debug.Print k; "Single"; Put(s, x); s
        c = 5: Debug.Print k; "Currency"; Put(c, x); c
        t = 5: Debug.Print k; "Date"; Put(t, x); CDbl(t)
        f = False: Debug.Print k; "Boolean"; Put(f, x); f
        q = 5: Debug.Print k; "LongLong"; Put(q, x); q
    Next
    n = 5: Bump n, 1.4: Debug.Print n
    n = 5: Bump n, 1.4: Bump n, 1.4: Debug.Print n
End Sub

Private Sub Bump(v As Variant, x)
    v = v + x
    Debug.Print v; TypeName(v); VarType(v); IsNumeric(v)
    If v > 5 Then v = v * 2 Else v = 0
End Sub

Private Sub Texts()
    Dim s As String, f As String * 4
    Debug.Print Put(s, 12); "["; s; "]"
    s = "q": Debug.Print Put(s, "long text"); "["; s; "]"
    Debug.Print Put(s, Null); "["; s; "]"
    f = "ab": Debug.Print Put(f, "abcdefg"); "["; f; "]"
    Dim i As Long
    For i = 1 To 3: Grow s: Next
    Debug.Print s
    Middle s: Debug.Print s
End Sub
Private Sub Grow(v)
    v = v & "x"
End Sub
Private Sub Middle(v)
    Mid$(v, 2, 1) = "Z"
End Sub

Private Function PutSet(v As Variant, o As Object) As String
    On Error GoTo bad
    Set v = o
    PutSet = "ok " & TypeName(v)
    Exit Function
bad:
    PutSet = "error " & Err.Number & " " & TypeName(v)
End Function
Private Sub Objects()
    Dim o As Object, c As Collection, r As Rec, n As Long, w As New Rec
    Debug.Print PutSet(o, New Collection); TypeName(o)
    Debug.Print PutSet(c, New Collection); TypeName(c)
    Debug.Print PutSet(r, New Rec); TypeName(r)
    Debug.Print PutSet(o, Nothing); TypeName(o)
    n = 4: Debug.Print PutSet(n, New Rec); n
    Debug.Print Put(c, 5); TypeName(c)
    Set o = New Rec
    UseObject o: Debug.Print o.Tag
    UseObject w: Debug.Print w.Tag
    Debug.Print PutSet(r, New Collection); TypeName(r)
End Sub
Private Sub UseObject(v)
    v.Tag = v.Tag + 3
    Debug.Print TypeName(v); IsObject(v)
End Sub

Private Sub Arrays()
    Dim a() As Long, b(1 To 3) As String, i As Long, e
    ReDim a(2)
    Fill a: Debug.Print a(0); a(1); a(2)
    Fill b: Debug.Print b(1); b(2); b(3)
    Bigger a: Debug.Print UBound(a); a(4)
    a(1) = 5: Debug.Print Put(a(1), "17"); a(1)
    Debug.Print Put(a(1), "zz"); a(1)
    Debug.Print Put(b(2), 3.5); b(2)
    Bigger b
End Sub
Private Sub Fill(v)
    Dim i As Long, e
    Debug.Print TypeName(v); VarType(v); IsArray(v); LBound(v); UBound(v)
    For i = LBound(v) To UBound(v): v(i) = i * 1.6: Next
    For Each e In v: Debug.Print e;: Next
    Debug.Print
End Sub
Private Sub Bigger(v)
    On Error GoTo bad
    ReDim Preserve v(4)
    v(4) = 44
    Exit Sub
bad:
    Debug.Print "bigger"; Err.Number
End Sub

Private Sub Places()
    Dim p As Pt
    g = 3: Alias g: Debug.Print g
    gs = "m": AliasText gs: Debug.Print gs
    p.X = 2: p.S = "s"
    Debug.Print Put((p.X), "9"); p.X
    Twice g, g: Debug.Print g
End Sub
Private Sub Alias(v)
    g = 10
    Debug.Print v
    v = v + 1
    Debug.Print g
End Sub
Private Sub AliasText(v)
    gs = "other"
    Debug.Print v
    v = v & "!"
    Debug.Print gs
End Sub
Private Sub Twice(a, b)
    a = 5
    Debug.Print b
    b = b + 2
    Debug.Print a
End Sub

Private Sub Handlers()
    Dim n As Long, i As Integer
    n = 5
    On Error Resume Next
    Raises n
    Debug.Print Err.Number; n
    Err.Clear
    Skips n: Debug.Print Err.Number; n
    i = 5: Skips i: Debug.Print Err.Number; i
    i = 5: Overflow i: Debug.Print Err.Number; i
    n = 5: Goes n: Debug.Print n
End Sub
Private Sub Raises(v)
    v = 6
    v = "bad"
    v = 7
End Sub
Private Sub Skips(v)
    On Error Resume Next
    v = 8
    v = "bad"
    Debug.Print Err.Number; v
    v = v + 1
End Sub
Private Sub Overflow(v)
    v = 32767
    v = v + 1
End Sub
Private Sub Goes(v)
    On Error GoTo h
    v = 1
again:
    v = v & IIf(v < 10, "1", "x")
    If v < 50 Then GoTo again
    Exit Sub
h:
    Debug.Print "h"; Err.Number; v
    v = 99
    Resume Next
End Sub

Private Sub Passing()
    Dim n As Long, s As String
    n = 1: Outer n, 3: Debug.Print n
    s = "a": Outer s, 2: Debug.Print s
    n = 1: OuterTyped n: Debug.Print n
    n = 6: Debug.Print Fact(n); n
    Opt n: Debug.Print n
    Opt
    n = 3: ByV n: Debug.Print n
    n = 0
    Loops n: Debug.Print n
    Inc n: Debug.Print n
End Sub
Private Sub Outer(v, ByVal depth As Long)
    v = v & "2"
    If depth > 0 Then Outer v, depth - 1
    Debug.Print v; TypeName(v)
End Sub
Private Sub OuterTyped(v)
    TakeLong CLng(v)
    Swap v, 5
End Sub
Private Sub TakeLong(n As Long)
    n = n + 100
End Sub
Private Sub Swap(a, b)
    Dim t: t = a: a = b: b = t
End Sub
Private Function Fact(v)
    If v <= 1 Then Fact = 1 Else Fact = v * Fact(v - 1)
End Function
Private Sub Opt(Optional v)
    If IsMissing(v) Then Debug.Print "missing": Exit Sub
    v = v + 1
End Sub
Private Sub ByV(ByVal v)
    v = v & "k"
    Debug.Print v
End Sub
Private Sub Loops(v)
    Do While v < 10: v = v + 2: Loop
    Select Case v
    Case 10 To 20: v = v * 2
    End Select
End Sub
Private Sub Inc(v)
    TakeAny v
End Sub
Private Sub TakeAny(ByRef z As Variant)
    z = z + 0.6
End Sub

Private Sub Classes()
    Dim r As New Rec, o As Object, n As Long, s As String, c As Collection, v
    Set o = r
    n = 2: Debug.Print r.Take(n, "44"); n
    n = 2: Debug.Print o.Take(n, "45"); n
    s = "h": Debug.Print o.Take(s, 45); s
    Debug.Print o.Take(o.Tag, 45); o.Tag
    n = 2: Debug.Print r.P(n); n; o.P(n); n
    n = 2: Debug.Print CallByName(o, "Take", VbMethod, n, 46); n
    On Error Resume Next
    n = 2: Debug.Print o.Take(n, "x"); n
    Debug.Print Err.Number; n: Err.Clear
    n = 2: Debug.Print r.Take(n, "x"); n
    Debug.Print Err.Number; n: Err.Clear
    Debug.Print o.Take(c, 4)
    Debug.Print Err.Number; TypeName(c)
End Sub
