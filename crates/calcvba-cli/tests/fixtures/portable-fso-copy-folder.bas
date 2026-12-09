Sub Main()
    Dim fso As Object
    Dim out As String
    Set fso = CreateObject("Scripting.FileSystemObject")
    fso.CreateFolder "C:\Data\Src"
    fso.CreateFolder "C:\Data\Src\Inner"
    fso.CopyFile "C:\Data\Note.txt", "C:\Data\Src\Inner\"
    ' A destination that does not exist is the name of the copy.
    fso.CopyFolder "C:\Data\Src", "C:\Data\Copy"
    out = fso.FileExists("C:\Data\Copy\Inner\Note.txt")
    ' A destination ending in a separator is the folder that receives the copy.
    fso.CreateFolder "C:\Data\Shelf"
    fso.CopyFolder "C:\Data\Src", "C:\Data\Shelf\"
    out = out & "|" & fso.FileExists("C:\Data\Shelf\Src\Inner\Note.txt")
    ' An existing folder named as the copy receives the source's contents.
    fso.CopyFolder "C:\Data\Src", "C:\Data\Shelf"
    out = out & "|" & fso.FileExists("C:\Data\Shelf\Inner\Note.txt")
    ' Overwrite False stops at a file that is already there.
    On Error Resume Next
    fso.CopyFolder "C:\Data\Src", "C:\Data\Copy", False
    out = out & "|" & Err.Number
    Err.Clear
    On Error GoTo 0
    ' Folder.Copy is CopyFolder on the folder's own path.
    fso.GetFolder("C:\Data\Src").Copy "C:\Data\Again"
    out = out & "|" & fso.FileExists("C:\Data\Again\Inner\Note.txt")
    ' MoveFolder renames, or moves into a folder named with a trailing separator.
    fso.MoveFolder "C:\Data\Again", "C:\Data\Moved"
    out = out & "|" & fso.FolderExists("C:\Data\Again") & ":" & fso.FileExists("C:\Data\Moved\Inner\Note.txt")
    fso.MoveFolder "C:\Data\Moved", "C:\Data\Shelf\"
    out = out & "|" & fso.FileExists("C:\Data\Shelf\Moved\Inner\Note.txt")
    ' Moving onto an existing folder is an error.
    On Error Resume Next
    fso.MoveFolder "C:\Data\Copy", "C:\Data\Shelf"
    out = out & "|" & Err.Number & ":" & fso.FolderExists("C:\Data\Copy")
    On Error GoTo 0
    ' A copy into the source's own subfolder is refused before anything is copied.
    On Error Resume Next
    fso.CopyFolder "C:\Data\Src", "C:\Data\Src\Inner\Self"
    out = out & "|" & (Err.Number <> 0) & ":" & fso.FolderExists("C:\Data\Src\Inner\Self")
    On Error GoTo 0
    ' Leave the folder as it was for the next backend.
    fso.DeleteFolder "C:\Data\Src"
    fso.DeleteFolder "C:\Data\Copy"
    fso.DeleteFolder "C:\Data\Shelf"
    Debug.Print out
End Sub
