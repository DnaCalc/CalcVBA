Option Explicit

Public Sub Main()
    Dim sh As New IWshRuntimeLibrary.WshShell, net As WshNetwork, out As String
    Dim fso As IWshRuntimeLibrary.FileSystemObject, stream As IWshRuntimeLibrary.TextStream
    Set net = New WshNetwork
    sh.CurrentDirectory = "C:\Data"
    out = sh.CurrentDirectory & "|" & (net.UserName = Environ$("USERNAME"))
    out = out & "|" & (sh.ExpandEnvironmentStrings("%USERNAME%") = net.UserName)
    Set fso = New IWshRuntimeLibrary.FileSystemObject
    Set stream = fso.OpenTextFile("C:\Data\Note.txt", ForReading)
    out = out & "|" & stream.ReadAll
    stream.Close
    Debug.Print out
End Sub
