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
    Dim v As Variant, c As Collection, o As Object, a As Variant, i As Long
    On Error Resume Next
    For i = 1 To 8
        Select Case i
            Case 1: v = 5
            Case 2: v = "x"
            Case 3: v = True
            Case 4: v = Array(1)
            Case 5: v = Null
            Case 6: v = CVErr(2042)
            Case 7: v = Empty
            Case 8: Set v = Nothing
        End Select
        Err.Clear
        zz = "not assigned": zz = TypeOf v Is Collection: L i & " TypeOf Variant holding " & TypeName(v) & " Is Collection", zz
    Next
    Set v = New Collection
    zz = "not assigned": zz = TypeOf v Is Collection: L "TypeOf Variant holding a Collection Is Collection", zz
    zz = "not assigned": zz = TypeOf c Is Collection: L "TypeOf unset Dim c As Collection Is Collection", zz
    zz = "not assigned": zz = TypeOf o Is Collection: L "TypeOf unset Dim o As Object Is Collection", zz
    Set o = New Collection
    zz = "not assigned": zz = TypeOf o Is Collection: L "TypeOf Object holding a Collection Is Collection", zz
    zz = "not assigned": v = 5: If TypeOf v Is Collection Then zz = "then" Else zz = "else"
    L "If TypeOf 5 Is Collection Then ... Else", zz
    Run = s
End Function
