Option Explicit

Public Sub Main()
    Dim bytes(0 To 3) As Byte
    bytes(0) = &H81
    bytes(1) = &H21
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
    For i = 1 To 3
        value = source.ReadText(1)
        Debug.Print value & "|" & CStr(source.Position)
    Next

    source.Position = 0
    Dim target As Object
    Set target = CreateObject("ADODB.Stream")
    target.Open
    target.Charset = "gb2312"
    source.CopyTo target, 1
    target.Position = 0
    Debug.Print target.ReadText(1) & "|" & CStr(source.Position)
    Debug.Print source.ReadText(1) & "|" & CStr(source.Position)
    target.Close
    source.Close
End Sub
