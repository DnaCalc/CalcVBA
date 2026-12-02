Option Explicit

Public Sub Main()
    Dim fso As Object
    Dim folder As Object
    Dim file As Object
    Dim out As String
    Set fso = CreateObject("Scripting.FileSystemObject")
    Set folder = fso.CreateFolder("C:\Data\Made")
    out = folder.Path & "|" & folder.Name & "|" & CStr(fso.FolderExists("C:\Data\Made"))
    Set folder = fso.GetFolder("C:\Data")
    out = out & "|" & folder.Name & "|" & TypeName(folder)
    Set file = fso.GetFile("C:\Data\Note.txt")
    out = out & "|" & file.Name & "|" & CStr(file.Size) & "|" & file.Path & "|" & TypeName(file)
    On Error Resume Next
    fso.CreateFolder "C:\Data\Made"
    out = out & "|" & CStr(Err.Number)
    Err.Clear
    Set file = fso.GetFile("C:\Data\Nope.txt")
    out = out & "|" & CStr(Err.Number)
    Err.Clear
    Set folder = fso.GetFolder("C:\Data\Nope")
    out = out & "|" & CStr(Err.Number)
    Err.Clear
    fso.DeleteFolder "C:\Data\Made"
    out = out & "|" & CStr(fso.FolderExists("C:\Data\Made"))
    Debug.Print out
End Sub
