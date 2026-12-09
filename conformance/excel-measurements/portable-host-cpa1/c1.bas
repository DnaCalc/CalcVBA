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
    Dim fso As Object, ts As Object, p As String
    On Error Resume Next
    Set fso = CreateObject("Scripting.FileSystemObject")
    p = D & "t1.txt"
    Set ts = fso.CreateTextFile(p, True): ts.Write "abc": ts.Close: L "write abc"
    Set ts = fso.OpenTextFile(p, 1)
    zz = Empty: zz = ts.ReadAll: L "ReadAll", zz
    zz = Empty: zz = ts.ReadAll: L "ReadAll at end of file", zz
    zz = Empty: zz = ts.ReadLine: L "ReadLine at end of file", zz
    zz = Empty: zz = ts.Read(1): L "Read(1) at end of file", zz
    zz = Empty: zz = ts.Read(0): L "Read(0) at end of file", zz
    ts.SkipLine: L "SkipLine at end of file"
    ts.Skip 1: L "Skip 1 at end of file"
    ts.Close: L "Close"
    ts.Close: L "Close twice"
    zz = Empty: zz = ts.AtEndOfStream: L "AtEndOfStream after Close", zz
    zz = Empty: zz = ts.Line: L "Line after Close", zz
    zz = Empty: zz = ts.ReadAll: L "ReadAll after Close", zz
    ts.Write "x": L "Write after Close"
    Set ts = fso.CreateTextFile(D & "empty.txt", True): ts.Close
    Set ts = fso.OpenTextFile(D & "empty.txt", 1)
    zz = Empty: zz = ts.AtEndOfStream: L "empty file: AtEndOfStream", zz
    zz = Empty: zz = ts.AtEndOfLine: L "empty file: AtEndOfLine", zz
    zz = Empty: zz = ts.ReadAll: L "empty file: ReadAll", zz
    ts.Close
    Set ts = fso.CreateTextFile(p, True): ts.Write "a" & vbCr & "b" & vbLf & "c" & vbCrLf & "d": ts.Close
    Set ts = fso.OpenTextFile(p, 1)
    zz = Empty: zz = ts.ReadLine: L "a CR b LF c CRLF d: ReadLine 1", zz
    zz = Empty: zz = ts.Line & "," & ts.Column: L "  Line,Column", zz
    zz = Empty: zz = ts.ReadLine: L "  ReadLine 2", zz
    zz = Empty: zz = ts.Line & "," & ts.Column: L "  Line,Column", zz
    zz = Empty: zz = ts.ReadLine: L "  ReadLine 3", zz
    ts.Close
    Set ts = fso.OpenTextFile(p, 1)
    zz = Empty: zz = ts.Read(1): L "  Read(1)", zz
    zz = Empty: zz = ts.AtEndOfLine: L "  AtEndOfLine in front of a lone CR", zz
    zz = Empty: zz = ts.Read(1): L "  Read(1)", zz
    zz = Empty: zz = ts.AtEndOfLine: L "  AtEndOfLine after a lone CR", zz
    zz = Empty: zz = ts.Line & "," & ts.Column: L "  Line,Column after a lone CR", zz
    zz = Empty: zz = ts.Read(1): L "  Read(1)", zz
    zz = Empty: zz = ts.AtEndOfLine: L "  AtEndOfLine in front of a lone LF", zz
    zz = Empty: zz = ts.Read(1): L "  Read(1)", zz
    zz = Empty: zz = ts.Line & "," & ts.Column: L "  Line,Column after a lone LF", zz
    ts.Close
    Set ts = fso.CreateTextFile(p, True): ts.Write "ab" & vbCrLf & "cd": ts.Close
    Set ts = fso.OpenTextFile(p, 1)
    zz = Empty: zz = ts.AtEndOfLine: L "ab CRLF cd: AtEndOfLine at the start", zz
    zz = Empty: zz = ts.Read(2): L "  Read(2)", zz
    zz = Empty: zz = ts.AtEndOfLine: L "  AtEndOfLine in front of CRLF", zz
    zz = Empty: zz = ts.Read(1): L "  Read(1)", zz
    zz = Empty: zz = ts.AtEndOfLine: L "  AtEndOfLine between CR and LF", zz
    zz = Empty: zz = ts.Line & "," & ts.Column: L "  Line,Column between CR and LF", zz
    zz = Empty: zz = ts.Read(1): L "  Read(1)", zz
    zz = Empty: zz = ts.AtEndOfLine: L "  AtEndOfLine after CRLF", zz
    zz = Empty: zz = ts.Line & "," & ts.Column: L "  Line,Column after CRLF", zz
    zz = Empty: zz = ts.Read(99): L "  Read(99)", zz
    zz = Empty: zz = ts.AtEndOfLine & "," & ts.AtEndOfStream: L "  AtEndOfLine,AtEndOfStream at the end", zz
    ts.Close
    Set ts = fso.OpenTextFile(p, 8): ts.Write "x": L "append Write"
    zz = Empty: zz = ts.ReadAll: L "ReadAll on a ForAppending stream", zz
    zz = Empty: zz = ts.AtEndOfStream: L "AtEndOfStream on a ForAppending stream", zz
    ts.Close
    Set ts = fso.OpenTextFile(p, 1): ts.Write "x": L "Write on a ForReading stream"
    ts.Close
    Run = s
End Function
