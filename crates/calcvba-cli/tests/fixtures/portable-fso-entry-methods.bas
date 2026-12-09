Sub Main()
    Dim fso As Object
    Dim f As Object
    Dim d As Object
    Dim out As String
    Set fso = CreateObject("Scripting.FileSystemObject")
    Set f = fso.CreateTextFile("C:\Data\One.txt", True)
    f.Write "12345"
    f.Close
    Set f = fso.GetFile("C:\Data\One.txt")
    f.Copy "C:\Data\Two.txt"
    out = f.Size & "|" & fso.FileExists("C:\Data\Two.txt")
    f.Name = "Three.txt"
    out = out & "|" & f.Name & ":" & f.Path & ":" & fso.FileExists("C:\Data\One.txt")
    Set d = fso.GetFolder("C:\Data").SubFolders.Add("Box")
    out = out & "|" & d.Path & ":" & fso.FolderExists("C:\Data\Box")
    f.Move "C:\Data\Box\"
    out = out & "|" & f.Path & ":" & fso.FileExists("C:\Data\Box\Three.txt")
    d.Move "C:\Data\Crate"
    out = out & "|" & d.Path & ":" & fso.FolderExists("C:\Data\Crate")
    fso.GetFile("C:\Data\Two.txt").Delete
    d.Delete
    out = out & "|" & fso.FileExists("C:\Data\Two.txt") & ":" & fso.FolderExists("C:\Data\Crate")
    Debug.Print out
End Sub
