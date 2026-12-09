Option Explicit
Public Function Run() As String
    Dim t As New mscorlib.Hashtable
    t.Add "k", 1
    Run = TypeName(t) & " " & t.Count
End Function
