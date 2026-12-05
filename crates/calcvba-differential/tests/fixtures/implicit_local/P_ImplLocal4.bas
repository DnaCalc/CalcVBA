Attribute VB_Name = "P_ImplLocal4"
DefInt A
Public Function Main(ByVal ReadFirst As Boolean) As Variant
    If ReadFirst Then
        a = 12
        Main = a(1)
    Else
        a = 12
        Main = a(1)
    End If
End Function
Public Function Run() As String
    Dim s As String, v As Variant, k As Long
    For k = 1 To 2
        On Error Resume Next
        Err.Clear
        v = Empty
        v = Main(k = 1)
        If Err.Number <> 0 Then
            s = s & "ImplLocal4." & k & "=ERR" & Err.Number & vbLf
        Else
            s = s & "ImplLocal4." & k & "=" & Sh(v) & vbLf
        End If
    Next
    Run = s
End Function

