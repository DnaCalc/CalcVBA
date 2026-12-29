Private i As Long
Public answer As String

Sub Main()
    Dim a(0 To 1) As Collection
    AssignItem a(i)
    answer = TypeName(a(0)) & "/" & TypeName(a(1))
End Sub

Private Sub AssignItem(ByRef x As Collection)
    Set x = New Collection
    i = 1
End Sub
