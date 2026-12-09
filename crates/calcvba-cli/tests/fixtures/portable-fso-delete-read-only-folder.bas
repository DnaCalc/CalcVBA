Attribute VB_Name = "Probe"
Option Explicit

Public Sub Main()
    Dim fso As Object, out As String
    Set fso = CreateObject("Scripting.FileSystemObject")
    fso.CreateFolder "C:\Data\Locked"
    SetAttr "C:\Data\Locked", vbReadOnly
    out = ((GetAttr("C:\Data\Locked") And vbReadOnly) <> 0) & "|"
    On Error Resume Next
    fso.DeleteFolder "C:\Data\Locked"
    out = out & (Err.Number <> 0) & "|" & fso.FolderExists("C:\Data\Locked") & "|"
    Err.Clear
    fso.GetFolder("C:\Data\Locked").Delete
    out = out & (Err.Number <> 0) & "|" & fso.FolderExists("C:\Data\Locked") & "|"
    Err.Clear
    fso.DeleteFolder "C:\Data\Lock*", False
    out = out & (Err.Number <> 0) & "|" & fso.FolderExists("C:\Data\Locked")
    Err.Clear
    Debug.Print out
    fso.GetFolder("C:\Data\Locked").Delete True
    out = Err.Number & "|" & fso.FolderExists("C:\Data\Locked") & "|"
    fso.CreateFolder "C:\Data\Locked"
    SetAttr "C:\Data\Locked", vbReadOnly
    fso.DeleteFolder "C:\Data\Locked", True
    out = out & Err.Number & "|" & fso.FolderExists("C:\Data\Locked") & "|"
    fso.CreateFolder "C:\Data\Outer"
    fso.CreateFolder "C:\Data\Outer\Inner"
    fso.CreateTextFile("C:\Data\Outer\Inner\g.txt").Close
    SetAttr "C:\Data\Outer\Inner", vbReadOnly
    fso.DeleteFolder "C:\Data\Outer", True
    Debug.Print out & Err.Number & "|" & fso.FolderExists("C:\Data\Outer")
End Sub
