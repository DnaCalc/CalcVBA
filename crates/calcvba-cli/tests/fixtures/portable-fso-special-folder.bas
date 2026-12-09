Function Code(ByVal spec As Long) As String
    On Error Resume Next
    Dim f As Object
    Set f = CreateObject("Scripting.FileSystemObject").GetSpecialFolder(spec)
    Code = CStr(Err.Number)
End Function

Sub Main()
    Dim fso As Object
    Dim temp As Object
    Set fso = CreateObject("Scripting.FileSystemObject")
    Set temp = fso.GetSpecialFolder(2)
    Debug.Print TypeName(temp) & "|" & (temp.Path = Environ("TEMP")) & "|" & fso.FolderExists(temp.Path) & "|" & Code(0) & "|" & Code(1) & "|" & Code(3)
End Sub
