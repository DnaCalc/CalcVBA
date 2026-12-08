Option Explicit

Public Sub Main()
    Dim fso As Object, folder As Object, entry As Object, out As String, names As String, n As Integer
    Set fso = CreateObject("Scripting.FileSystemObject")
    ' The VM3 and JIT runs share the folder.
    If Not fso.FolderExists("C:\Data\beta") Then fso.CreateFolder "C:\Data\beta"
    If Not fso.FolderExists("C:\Data\Alpha") Then fso.CreateFolder "C:\Data\Alpha"
    n = FreeFile
    Open "C:\Data\b.txt" For Output As #n
    Print #n, "x"
    Close #n
    Open "C:\Data\A.csv" For Output As #n
    Print #n, "y"
    Close #n
    Set folder = fso.GetFolder("C:\Data")
    out = folder.Files.Count & "|" & folder.SubFolders.Count
    For Each entry In folder.Files
        names = names & entry.Name & ":" & entry.Path & ","
    Next
    out = out & "|" & names
    names = ""
    For Each entry In folder.SubFolders
        names = names & entry.Name & ":" & TypeName(entry) & ":" & entry.Files.Count & ","
    Next
    out = out & "|" & names & "|" & TypeName(folder.Files) & "|" & TypeName(folder.SubFolders)
    Set entry = fso.GetFile("C:\Data\Note.txt")
    out = out & "|" & entry.ParentFolder.Path & "|" & TypeName(entry.ParentFolder) & "|" & _
        CStr(entry.DateLastModified = FileDateTime("C:\Data\Note.txt")) & "|" & VarType(entry.DateLastModified) & "|" & _
        entry.Attributes & "|" & VarType(entry.Attributes) & "|" & CStr(folder.Attributes = GetAttr("C:\Data"))
    Debug.Print out
End Sub
