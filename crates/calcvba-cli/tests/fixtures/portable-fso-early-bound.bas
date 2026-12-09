Attribute VB_Name = "Probe"
Option Explicit

Sub Main()
    Dim fso As New Scripting.FileSystemObject
    Dim stream As Scripting.TextStream
    Dim folder As Folder
    Dim item As Scripting.File
    Dim text As String
    Set stream = fso.CreateTextFile(fso.BuildPath("C:\Data", "Early.txt"), True)
    stream.WriteLine "early"
    stream.Close
    Set stream = fso.OpenTextFile("C:\Data\Early.txt", ForReading, False, TristateFalse)
    text = stream.ReadLine & "|" & stream.AtEndOfStream
    stream.Close
    Set folder = fso.GetFolder("C:\Data")
    For Each item In folder.Files
        text = text & "|" & item.Name
    Next
    text = text & "|" & folder.Files.Count & "|" & ForAppending & "|" & TristateTrue
    fso.DeleteFile "C:\Data\Early.txt"
    Debug.Print text & "|" & fso.FileExists("C:\Data\Early.txt")
End Sub
