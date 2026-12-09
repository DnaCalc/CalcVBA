Option Explicit
' dc-8svfs.8 (shm1): WScript.Network identity against Environ, the TypeNames CalcVBA's portable
' WSH objects answer, and the Scriptlet.TypeLib GUID idiom. Reads only; nothing is mapped.
' Each field is its own statement and Add's arguments cannot fail, so one error loses only its own
' field.
Private out As String

Private Sub Add(ByVal label As String, ByVal value As Variant)
    If Err.Number <> 0 Then
        out = out & "," & label & "=E" & Err.Number & "(" & Err.Description & ")"
        Err.Clear
    Else
        out = out & "," & label & "=" & Replace(Replace(value & "", vbCr, "\r"), vbLf, "\n")
    End If
End Sub

Private Function Codes(ByVal s As String) As String
    Dim i As Long, t As String
    For i = 1 To Len(s)
        t = t & " " & AscW(Mid$(s, i, 1))
    Next
    Codes = Mid$(t, 2)
End Function

Public Function Main() As String
    Dim net As Object, sh As Object, lib As Object, g As String, h As String, v As Variant
    out = "wshnet"
    On Error Resume Next
    Set net = CreateObject("WScript.Network")
    v = TypeName(net): Add "networkType", v
    v = (net.UserName = Environ("USERNAME")): Add "userIsEnviron", v
    v = (net.ComputerName = Environ("COMPUTERNAME")): Add "computerIsEnviron", v
    v = (net.UserDomain = Environ("USERDOMAIN")): Add "domainIsEnviron", v
    v = (net.ComputerName = UCase$(net.ComputerName)): Add "computerUpper", v
    v = VarType(net.UserName): Add "userVarType", v
    v = TypeName(CreateObject("WScript.Network.1")): Add "networkVersioned", v
    Set sh = CreateObject("WScript.Shell")
    v = TypeName(sh): Add "shellType", v
    Set lib = CreateObject("Scriptlet.TypeLib")
    v = TypeName(lib): Add "typeLibType", v
    g = lib.GUID: h = lib.GUID
    v = Len(g): Add "guidLen", v
    v = Codes(Mid$(g, 37)): Add "guidTailCodes", v
    v = (g = h): Add "guidSameObjectRepeat", v
    v = (g Like "{????????-????-????-????-????????????}*"): Add "guidShape", v
    v = (UCase$(Left$(g, 38)) = Left$(g, 38)): Add "guidUpper", v
    v = Mid$(g, 16, 1): Add "guidVersionDigit", v
    v = (lib.GUID = CreateObject("Scriptlet.TypeLib").GUID): Add "guidNewObjectRepeat", v
    Main = out
End Function
