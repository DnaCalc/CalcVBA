Sub Main()
    Dim net As Object
    Set net = CreateObject("WScript.Network")
    Debug.Print (net.UserName = Environ("USERNAME")) & "|" & (net.ComputerName = Environ("COMPUTERNAME")) & "|" & (net.UserDomain = Environ("USERDOMAIN")) & "|" & (Len(net.UserName) > 0)
    On Error Resume Next
    net.MapNetworkDrive "Z:", "\\server\share"
    Debug.Print Err.Number <> 0
End Sub
