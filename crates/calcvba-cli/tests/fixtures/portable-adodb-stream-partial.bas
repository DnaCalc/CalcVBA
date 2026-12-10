Option Explicit

Public Sub Main()
    ProbePair &H21
    ProbePair &H40
End Sub

Private Sub ProbePair(ByVal trail As Byte)
    Dim bytes(0 To 3) As Byte
    bytes(0) = &H81
    bytes(1) = trail
    bytes(2) = &H41
    bytes(3) = &H42

    Dim source As Object
    Set source = CreateObject("ADODB.Stream")
    source.Type = 1
    source.Open
    source.Write bytes
    source.Position = 0
    source.Type = 2
    source.Charset = "gb2312"

    Dim value As String, i As Long
    For i = 1 To 4
        value = source.ReadText(1)
        Debug.Print UnitHex(value) & "|" & CStr(source.Position)
    Next

    source.Position = 0
    Dim target As Object
    For i = 1 To 4
        Set target = CreateObject("ADODB.Stream")
        target.Open
        target.Charset = "gb2312"
        source.CopyTo target, 1
        target.Position = 0
        value = target.ReadText(1)
        Debug.Print UnitHex(value) & "|" & CStr(source.Position)
        target.Close
    Next
    source.Close
End Sub

Private Function UnitHex(ByVal value As String) As String
    If Len(value) <> 0 Then UnitHex = Hex$(CLng(AscW(value)) And &HFFFF&)
End Function
