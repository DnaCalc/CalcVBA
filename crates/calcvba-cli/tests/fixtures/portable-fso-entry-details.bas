Sub Main()
    Dim fso As Object
    Dim d As Object
    Dim f As Object
    Dim out As String
    Set fso = CreateObject("Scripting.FileSystemObject")
    fso.CreateFolder "C:\Data\Sized"
    fso.CreateFolder "C:\Data\Sized\Inner"
    Set f = fso.CreateTextFile("C:\Data\Sized\a.txt", True)
    f.Write "12345"
    f.Close
    Set f = fso.CreateTextFile("C:\Data\Sized\Inner\b.txt", True)
    f.Write "123"
    f.Close
    ' A folder's Size is the bytes of every file below it.
    Set d = fso.GetFolder("C:\Data\Sized")
    out = d.Size & ":" & TypeName(d.Size)
    out = out & "|" & d.IsRootFolder & ":" & fso.GetFolder("C:\").IsRootFolder & ":" & d.ParentFolder.ParentFolder.IsRootFolder
    ' DateCreated and DateLastAccessed are Dates, as DateLastModified is.
    Set f = fso.GetFile("C:\Data\Sized\a.txt")
    out = out & "|" & TypeName(f.DateCreated) & ":" & TypeName(f.DateLastAccessed) & ":" & TypeName(d.DateCreated)
    out = out & ":" & (Abs(f.DateCreated - Now) < 1 / 24) & ":" & (Abs(f.DateLastAccessed - Now) < 1 / 24)
    fso.DeleteFolder "C:\Data\Sized"
    Debug.Print out
End Sub
