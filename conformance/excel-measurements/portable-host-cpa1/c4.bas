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
Private Function St() As Object
    Set St = CreateObject("ADODB.Stream")
End Function
' A new open text stream (charset) over the bytes.
Private Function Over(ByVal cs As String, ParamArray b() As Variant) As Object
    Dim o As Object, a() As Byte, i As Long
    ReDim a(0 To UBound(b))
    For i = 0 To UBound(b): a(i) = b(i): Next
    Set o = CreateObject("ADODB.Stream")
    o.Type = 1: o.Open: o.Write a
    o.Position = 0: o.Type = 2: o.Charset = cs
    Set Over = o
End Function
Private Function Codes(ByVal t As String) As String
    Dim i As Long
    For i = 1 To Len(t): Codes = Codes & Hex$(AscW(Mid$(t, i, 1)) And &HFFFF&) & " ": Next
    Codes = "len " & Len(t) & ": " & Trim$(Codes)
End Function
Public Function Run() As String
    Dim o As Object, i As Variant, p As String, n As Long, t As String, b() As Byte
    On Error Resume Next
    p = D & "t4.txt"
    Open p For Output As #1: Print #1, "hello";: Close #1
    Set o = St(): o.Mode = 2: L "Mode=2": o.Open: L "  Open": o.WriteText "x": L "  WriteText x": o.Position = 0: L "  Position=0"
    zz = Empty: zz = o.ReadText: L "  ReadText", zz
    Set o = St(): o.Mode = 1: L "Mode=1": o.Open: L "  Open": o.LoadFromFile p: L "  LoadFromFile"
    zz = Empty: zz = o.Size: L "  Size", zz
    zz = Empty: zz = o.ReadText: L "  ReadText", zz
    o.Position = 0: o.WriteText "y": L "  WriteText"
    Set o = St(): o.Mode = 1: o.Open: o.SetEOS: L "Mode=1, Open: SetEOS"
    o.Position = 5: L "  Position=5"
    For Each i In Array(0, 1, 2, 3, 4, 7, 8, 12, 16, 20, 28, 32, &H400000, &H400003, -1)
        Set o = St(): o.Mode = i: L "Mode = " & i
        zz = Empty: zz = o.Mode: L "  reads", zz
        o.Open: L "  Open"
        o.WriteText "x": L "  WriteText"
    Next
    Set o = St(): o.Type = 2: o.Charset = "us-ascii": L "Charset=us-ascii": o.Open: o.WriteText "caf" & ChrW(233): L "  WriteText caf+E9"
    o.Position = 0: o.Type = 1: zz = Empty: zz = o.Read: L "  the bytes", zz
    For Each i In Array("us-ascii", "iso-8859-1", "windows-1252", "utf-8")
        zz = Empty: zz = Codes(Over(i, &H63, &HE9, &H80).ReadText): L "bytes 63 E9 80 read as " & i, zz
    Next
    For Each i In Array("UTF-8", "utf-8", "ISO-8859-1", "Windows-1252", "US-ASCII", "unicode", "Unicode", "UTF-16", "utf-7", "unicodeFFFE", "utf-16be", "_autodetect", "_autodetect_all", "x-user-defined", "shift_jis", "nonsense", "")
        Set o = St(): o.Charset = i: L "Charset = '" & i & "'"
        zz = Empty: zz = o.Charset: L "  reads", zz
        o.Open: o.WriteText "a" & ChrW(233): L "  WriteText a+E9"
        o.Position = 0: o.Type = 1: zz = Empty: zz = o.Read: L "  the bytes", zz
    Next
    Set o = St(): zz = Empty: zz = o.Charset & "|" & o.Type & "|" & o.Mode & "|" & o.State & "|" & o.LineSeparator: L "new stream Charset|Type|Mode|State|LineSeparator", zz
    zz = Empty: zz = Codes(Over("utf-8", &HC3, &H28).ReadText): L "utf-8 bytes C3 28", zz
    zz = Empty: zz = Codes(Over("utf-8", &HEF, &HBB, &HBF, &H61).ReadText): L "utf-8 with a byte order mark", zz
    zz = Empty: zz = Codes(Over("utf-8", &HE2, &H82).ReadText): L "utf-8 bytes E2 82 (cut off)", zz
    zz = Empty: zz = Codes(Over("unicode", &H61, 0, &H62).ReadText): L "unicode, three bytes 61 00 62", zz
    zz = Empty: zz = Codes(Over("unicode", &HFF, &HFE, &H61, 0).ReadText): L "unicode with a byte order mark", zz
    Set o = St(): o.Charset = "utf-8": o.Open: o.WriteText ChrW(&HD83D) & ChrW(&HDE00) & "ab": L "utf-8 WriteText emoji+ab"
    zz = Empty: zz = o.Size: L "  Size", zz
    o.Position = 0: t = "": t = o.ReadText(2): L "  ReadText(2)", Codes(t)
    zz = Empty: zz = Codes(o.ReadText(1)): L "  ReadText(1)", zz
    zz = Empty: zz = Codes(o.ReadText): L "  ReadText rest", zz
    o.Position = 0: zz = Empty: zz = Codes(o.ReadText(1)): L "  from 0: ReadText(1)", zz
    Set o = St(): o.Type = 1: o.Open: ReDim b(0 To 2): b(0) = 1: b(1) = 2: b(2) = 3: o.Write b: L "binary Write 3 bytes"
    o.Position = 0
    zz = Empty: zz = o.Read(0): L "  Read(0)", zz
    zz = Empty: zz = o.Read(2): L "  Read(2)", zz
    zz = Empty: zz = o.Read(9): L "  Read(9) with one left", zz
    zz = Empty: zz = o.Read: L "  Read at the end", zz
    zz = Empty: zz = IsNull(o.Read(1)): L "  IsNull(Read(1)) at the end", zz
    zz = Empty: zz = o.EOS: L "  EOS", zz
    Set o = St(): o.Charset = "us-ascii": o.LineSeparator = 10: L "LineSeparator=10": o.Open: o.WriteText "ab", 1: L "  WriteText ab, adWriteLine"
    zz = Empty: zz = o.Size: L "  Size", zz
    For Each i In Array(13, -1, 0, 99)
        Set o = St(): o.Charset = "us-ascii": o.LineSeparator = i: L "LineSeparator=" & i: o.Open: o.WriteText "ab", 1
        zz = Empty: zz = o.Size: L "  Size", zz
    Next
    o.Close: L "Close"
    o.Close: L "Close twice"
    Set o = St(): o.Open: o.LoadFromFile D & "nosuch.txt": L "LoadFromFile missing"
    o.SaveToFile p: L "SaveToFile over an existing file, default option"
    Set o = St(): o.Type = 1: o.Open: ReDim b(0 To 1): b(0) = 1: b(1) = 2: o.Write b: o.Position = 0
    o.CopyTo o: L "CopyTo itself, Position 0 of 2 bytes"
    zz = Empty: zz = o.Position & "/" & o.Size: L "  Position/Size", zz
    Set o = St(): o.Open: o.Cancel: L "Cancel on an open stream"
    Set o = St(): o.Cancel: L "Cancel on a closed stream"
    zz = Empty: zz = o.Size: L "Size of a closed stream", zz
    zz = Empty: zz = o.ReadText: L "ReadText of a closed stream", zz
    zz = Empty: zz = o.Nonsense: L "a member _Stream has not, late bound", zz
    Kill p
    Run = s
End Function
