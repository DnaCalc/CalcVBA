Option Explicit
Private s As String
Private zz As Variant
Private Const D As String = "C:\Scratch\"
Private Function Esc(ByVal t As String) As String
    Dim i As Long, c As Long, r As String
    For i = 1 To Len(t)
        c = AscW(Mid$(t, i, 1)) And &HFFFF&
        If c < 32 Or c > 126 Then r = r & "{" & c & "}" Else r = r & Mid$(t, i, 1)
    Next
    Esc = r
End Function
Private Function Sh(ByVal v As Variant) As String
    Dim i As Long, r As String
    If IsObject(v) Then
        Sh = "object " & TypeName(v)
    ElseIf IsNull(v) Then
        Sh = "Null"
    ElseIf IsEmpty(v) Then
        Sh = "Empty"
    ElseIf IsArray(v) Then
        r = TypeName(v) & "(" & LBound(v) & " To " & UBound(v) & ")"
        For i = LBound(v) To UBound(v)
            If i - LBound(v) < 40 Then r = r & " " & CStr(v(i))
        Next
        Sh = r
    Else
        Sh = TypeName(v) & ":" & Esc(CStr(v))
    End If
End Function
Private Sub L(ByVal label As String, Optional ByVal v As Variant)
    Dim n As Long, src As String, t As String
    n = Err.Number: src = Err.Source: t = Err.Description
    If n <> 0 Then
        s = s & label & " -> E" & n & ":" & src & ":" & Esc(t) & vbLf
    ElseIf IsMissing(v) Then
        s = s & label & " -> ok" & vbLf
    Else
        s = s & label & " -> " & Sh(v) & vbLf
    End If
    Err.Clear
End Sub
Public Function Run() As String
    Dim o As Object, v As Variant, b() As Byte
    On Error Resume Next
    Set o = CreateObject("ADODB.Stream"): o.Type = 1: o.Open
    ReDim b(0 To 4): o.Write b: o.Position = 0: L "stream of five bytes"
    v = o.Read: L "v = stream.Read"
    zz = Empty: zz = TypeName(v): L "TypeName(v)", zz
    zz = Empty: zz = LenB(v): L "LenB(v)", zz
    zz = Empty: zz = Len(v): L "Len(v)", zz
    o.Position = 0: zz = Empty: zz = LenB(o.Read): L "LenB(stream.Read)", zz
    o.Position = 0: zz = Empty: zz = Len(o.Read): L "Len(stream.Read)", zz
    b = v: zz = Empty: zz = LenB(StrConv(b, vbUnicode)): L "LenB(StrConv(b, vbUnicode))", zz
    v = Array(1, 2, 3): zz = Empty: zz = LenB(v): L "LenB(a Variant array)", zz
    Dim w As Variant: w = b: zz = Empty: zz = LenB(w): L "LenB(Variant holding Byte())", zz
    ReDim b(0 To 5): w = b: zz = Empty: zz = LenB(w): L "LenB(Variant holding Byte() of six)", zz
    zz = Empty: zz = Len(w): L "Len(Variant holding Byte() of six)", zz
    Run = s
End Function
