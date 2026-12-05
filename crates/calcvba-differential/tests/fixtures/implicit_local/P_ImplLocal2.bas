Attribute VB_Name = "P_ImplLocal2"

Public Function Main(ByVal ReadFirst As Boolean) As Variant
    If Not ReadFirst Then
        a = Array(10, 20)
    End If
    Main = a(1)
End Function
Public Function Run() As String
    Dim s As String, v As Variant, k As Long
    For k = 1 To 2
        On Error Resume Next
        Err.Clear
        v = Empty
        v = Main(k = 1)
        If Err.Number <> 0 Then
            s = s & "ImplLocal2." & k & "=ERR" & Err.Number & vbLf
        Else
            s = s & "ImplLocal2." & k & "=" & Sh(v) & vbLf
        End If
    Next
    Run = s
End Function

