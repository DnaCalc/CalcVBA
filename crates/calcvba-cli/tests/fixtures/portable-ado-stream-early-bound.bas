Option Explicit

Public Sub Main()
    Dim text As ADODB.Stream, bytes As Stream, out As String, kind As ADODB.StreamTypeEnum
    Set text = New ADODB.Stream
    text.Type = adTypeText
    text.Charset = "utf-8"
    text.Open
    text.WriteText "caf" & ChrW$(233), adWriteLine
    text.WriteText "b"
    text.SaveToFile "C:\Data\Out.txt", adSaveCreateOverWrite
    text.Position = 0
    out = text.ReadText(adReadLine) & "|" & text.EOS & "|" & text.State & "|"
    text.Close
    Set bytes = New Stream
    kind = ADODB.StreamTypeEnum.adTypeBinary
    With bytes
        .Type = kind
        .Open
        .LoadFromFile "C:\Data\Out.txt"
        out = out & .Size & "|" & UBound(.Read(adReadAll)) & "|" & (.State = adStateOpen)
        .Close
    End With
    Debug.Print out
End Sub
