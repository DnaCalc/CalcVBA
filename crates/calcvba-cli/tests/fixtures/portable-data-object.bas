Option Explicit

Public Sub Main()
    Const Moniker As String = "{1C3B4210-F441-11CE-B9EA-00AA006B1A69}"
    Dim data As Object, other As Object, out As String
    Set data = CreateObject("new:" & Moniker)
    data.SetText "caf" & ChrW$(233)
    out = TypeName(data) & "|" & data.GetText & "|" & data.GetFormat(1) & data.GetFormat("Mine")
    data.SetText "custom", "Mine"
    data.PutInClipboard
    data.Clear
    Set other = GetObject("New:" & Moniker)
    out = out & "|" & other.GetFormat(1)
    other.GetFromClipboard
    out = out & "|" & other.GetText(1) & "|" & other.GetText("mine") & "|" & data.GetFormat(1)
    On Error Resume Next
    data.GetText
    Debug.Print out & "|" & Err.Number & "|" & Err.Description
End Sub
