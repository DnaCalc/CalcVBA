Function Hexed(ByVal charset As String, ByVal value As String) As String
    Dim s As Object, b As Variant, i As Long
    Set s = CreateObject("ADODB.Stream")
    s.Charset = charset
    s.Open
    s.WriteText value
    s.Position = 0
    s.Type = 1
    b = s.Read
    For i = LBound(b) To UBound(b)
        Hexed = Hexed & Right$("0" & Hex$(b(i)), 2)
    Next
    s.Position = 0
    s.Type = 2
    s.Charset = charset
    Hexed = s.Charset & ":" & Hexed & ":" & (s.ReadText = value)
End Function

Function Failed(ByVal label As String) As String
    Failed = label & ":" & Err.Number & ":" & Err.Source & ":" & Err.Description
    Err.Clear
End Function

Sub Main()
    Dim s As Object
    Debug.Print Hexed("iso-8859-1", "caf" & ChrW(233))
    Debug.Print Hexed("Windows-1252", ChrW(8364) & "1")
    Debug.Print Hexed("us-ascii", "caf" & ChrW(233))
    Debug.Print Hexed("shift_jis", ChrW(26085) & "a")
    Set s = CreateObject("ADODB.Stream")
    s.Charset = "windows-1252"
    s.LineSeparator = 10
    s.Open
    s.WriteText "one", 1
    s.WriteText "two", 1
    Debug.Print s.Size & ""
    s.Position = 0
    Debug.Print s.ReadText(-2) & "|" & s.ReadText(1) & "|" & s.Position
    On Error Resume Next
    s.Type = 1
    Debug.Print Failed("type")
    s.SaveToFile "C:\Data\Taken.txt", 1
    s.SaveToFile "C:\Data\Taken.txt", 1
    Debug.Print Failed("save")
    s.LoadFromFile "C:\Data\Missing.txt"
    Debug.Print Failed("load")
    s.Close
    s.Close
    Debug.Print Failed("close")
    s.Charset = "no-such-charset"
    Debug.Print Err.Number & ""
End Sub
