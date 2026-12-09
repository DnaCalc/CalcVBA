Option Explicit
' dc-8svfs.8 (shm1): ADODB.Stream Mode, Flush, CopyTo, LineSeparator, SkipLine and ReadText edges
' the ADO reference leaves open. In memory only. Each field is its own statement and Add's
' arguments cannot fail, so one error loses only its own field.
Private out As String

Private Sub Add(ByVal label As String, ByVal value As Variant)
    If Err.Number <> 0 Then
        out = out & "," & label & "=E" & Err.Number & "(" & Err.Description & ")"
        Err.Clear
    Else
        out = out & "," & label & "=" & Replace(Replace(value & "", vbCr, "\r"), vbLf, "\n")
    End If
End Sub

Private Function Bytes(ByVal s As Object) As String
    Dim b As Variant, i As Long, t As String
    s.Position = 0
    s.Type = 1
    b = s.Read
    If IsNull(b) Then Bytes = "Null": Exit Function
    For i = LBound(b) To UBound(b)
        t = t & Right$("0" & Hex$(b(i)), 2)
    Next
    Bytes = t
End Function

Private Function Text(ByVal charset As String, ByVal value As String) As Object
    Dim s As Object
    Set s = CreateObject("ADODB.Stream")
    s.Type = 2
    s.Charset = charset
    s.Open
    s.WriteText value
    Set Text = s
End Function

Private Function Binary() As Object
    Dim s As Object
    Set s = CreateObject("ADODB.Stream")
    s.Type = 1
    s.Open
    Set Binary = s
End Function

Public Function Main() As String
    Dim s As Object, d As Object, v As Variant
    out = "adocopy"
    On Error Resume Next
    Set s = CreateObject("ADODB.Stream")
    v = s.Mode: Add "modeClosed", v
    v = s.LineSeparator: Add "lineSepClosed", v
    s.Mode = 1: v = s.Mode: Add "mode1", v
    s.Mode = 2: v = s.Mode: Add "mode2", v
    s.Mode = 12: v = s.Mode: Add "mode12", v
    s.Mode = 99: v = s.Mode: Add "mode99", v
    s.Mode = 0
    s.Open
    s.Mode = 3: v = s.Mode: Add "modeWhileOpen", v
    s.Flush: Add "flushEmpty", "ok"
    s.LineSeparator = 0: v = s.LineSeparator: Add "lineSep0", v
    s.LineSeparator = 32: v = s.LineSeparator: Add "lineSep32", v
    s.Close
    s.Flush: Add "flushClosed", "ok"
    ' Mode 1 (read only) on an in-memory stream.
    Set s = CreateObject("ADODB.Stream")
    s.Mode = 1
    s.Open
    s.WriteText "x": v = s.Size: Add "readOnlyWrite", v
    s.Close
    ' Text into binary: the source's Position afterwards, a character count, past the end.
    Set s = Text("utf-8", "caf" & ChrW(233))
    s.Position = 3
    Set d = Binary()
    s.CopyTo d: v = s.Position & ":" & s.EOS & ":" & d.Position & ":" & d.Size: Add "textToBin", v
    v = Bytes(d): Add "textToBinBytes", v
    Set s = Text("utf-8", "caf" & ChrW(233))
    s.Position = 3
    Set d = Binary()
    s.CopyTo d, 4: v = s.Position & ":" & d.Size: Add "textToBin4", v
    v = Bytes(d): Add "textToBin4Bytes", v
    Set s = Text("unicode", "ab")
    s.Position = 0
    Set d = Binary()
    s.CopyTo d, 1: v = s.Position & ":" & d.Size: Add "unicodeToBin1", v
    v = Bytes(d): Add "unicodeToBin1Bytes", v
    ' Into the middle of a longer destination: what follows the copy stays.
    Set s = Binary()
    s.Write Bytes2(1, 2)
    s.Position = 0
    Set d = Binary()
    d.Write Bytes2(9, 9, 9, 9)
    d.Position = 1
    s.CopyTo d: v = s.Position & ":" & d.Position & ":" & d.Size: Add "binIntoMiddle", v
    v = Bytes(d): Add "binIntoMiddleBytes", v
    ' Text into text, the same and another charset, at the start of the destination.
    Set s = Text("utf-8", "caf" & ChrW(233))
    s.Position = 0
    Set d = CreateObject("ADODB.Stream")
    d.Type = 2: d.Charset = "utf-8": d.Open
    s.CopyTo d: v = d.Position & ":" & d.Size: Add "textToText", v
    v = Bytes(d): Add "textToTextBytes", v
    Set s = Text("utf-8", "caf" & ChrW(233))
    s.Position = 0
    Set d = CreateObject("ADODB.Stream")
    d.Type = 2: d.Charset = "unicode": d.Open
    s.CopyTo d: v = d.Position & ":" & d.Size: Add "textToUnicode", v
    v = Bytes(d): Add "textToUnicodeBytes", v
    ' Binary into text, into a closed stream, into itself, NumChars -2.
    Set s = Binary()
    s.Write Bytes2(65, 66)
    s.Position = 0
    Set d = Text("utf-8", "")
    s.CopyTo d: v = d.Size: Add "binToText", v
    Set d = CreateObject("ADODB.Stream")
    s.Position = 0
    s.CopyTo d: Add "toClosed", "ok"
    s.Position = 0
    s.CopyTo s: v = s.Size: Add "toItself", v
    Set d = Binary()
    s.Position = 0
    s.CopyTo d, -2: v = d.Size: Add "numCharsMinus2", v
    ' Lines: ReadText(adReadLine) with each separator, SkipLine on CRLF, a lone CR or LF, binary.
    Set s = Text("utf-8", "one" & vbCrLf & "two" & vbLf & "three" & vbCr & "four")
    s.Position = 0
    v = "[" & s.ReadText(-2) & "]:" & s.Position: Add "readLine1", v
    v = "[" & s.ReadText(-2) & "]:" & s.Position: Add "readLine2", v
    v = "[" & s.ReadText(-2) & "]:" & s.Position: Add "readLine3", v
    v = IsNull(s.ReadText(-2)): Add "readLineEnd", v
    s.LineSeparator = 10
    s.Position = 0
    v = "[" & s.ReadText(-2) & "]:" & s.Position: Add "readLineLf", v
    s.LineSeparator = 13
    s.Position = 0
    s.SkipLine: v = s.Position: Add "skipLineCr", v
    s.LineSeparator = -1
    s.SkipLine: v = s.Position: Add "skipLineCrLfAfterCr", v
    s.SkipLine: s.SkipLine: v = s.Position & ":" & s.EOS: Add "skipLinePastEnd", v
    v = IsNull(s.ReadText): Add "readTextAtEnd", v
    v = IsNull(s.ReadText(0)): Add "readText0AtEnd", v
    s.Position = 0
    v = "[" & s.ReadText(0) & "]:" & s.Position: Add "readText0Start", v
    Set s = Text("utf-8", "")
    v = s.Size & ":" & IsNull(s.ReadText): Add "emptyTextReadText", v
    s.Position = 0
    v = IsNull(s.ReadText): Add "bomOnlyReadText", v
    Set s = Binary()
    s.Write Bytes2(65, 13, 10, 66)
    s.Position = 0
    s.SkipLine: v = s.Position: Add "skipLineBinary", v
    Main = out
End Function

Private Function Bytes2(ParamArray values() As Variant) As Variant
    Dim b() As Byte, i As Long
    ReDim b(0 To UBound(values))
    For i = 0 To UBound(values)
        b(i) = values(i)
    Next
    Bytes2 = b
End Function
