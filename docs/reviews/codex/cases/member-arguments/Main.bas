Attribute VB_Name = "Main"
Public answer As Long, reads As Long
Public Sub Main()
    Dim p As Object
    Set p = New Pair
    On Error Resume Next
    p.Take "bad", p
    answer = Err.Number
End Sub
