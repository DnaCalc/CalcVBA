Sub Main()
    Dim text As Object, bin As Object, check As Object, bytes As Variant
    ' The UTF-8-without-BOM idiom: write text, skip the BOM, copy the bytes to a binary stream.
    Set text = CreateObject("ADODB.Stream")
    text.Type = 2
    text.Charset = "utf-8"
    Debug.Print text.Mode
    text.Mode = 3
    text.Open
    Debug.Print text.Mode & "|" & text.LineSeparator
    text.WriteText "caf" & ChrW(233)
    text.Position = 3
    Set bin = CreateObject("ADODB.Stream")
    bin.Type = 1
    bin.Mode = 3
    bin.Open
    text.CopyTo bin
    text.Flush
    Debug.Print bin.Size & "|" & bin.Position
    bin.SaveToFile "C:\Data\NoBom.txt", 2
    bin.Close
    text.Close
    Set check = CreateObject("ADODB.Stream")
    check.Type = 1
    check.Open
    check.LoadFromFile "C:\Data\NoBom.txt"
    bytes = check.Read
    Debug.Print UBound(bytes) + 1 & "|" & bytes(0) & "|" & bytes(3) & "|" & bytes(4)
    check.Close
    ' Lines: SkipLine skips up to and including the next LineSeparator.
    Set text = CreateObject("ADODB.Stream")
    text.Open
    text.Charset = "utf-8"
    text.LineSeparator = 10
    text.WriteText "one" & vbLf & "two" & vbLf & "three"
    text.Position = 0
    text.SkipLine
    Debug.Print text.LineSeparator & "|" & text.ReadText(3)
    text.SkipLine
    text.SkipLine
    text.SkipLine
    Debug.Print text.EOS & "|" & IsNull(text.ReadText)
    text.Close
End Sub
