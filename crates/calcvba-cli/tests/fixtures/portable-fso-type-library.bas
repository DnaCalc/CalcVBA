Option Explicit

Public Sub Main()
    Dim fso As New Scripting.FileSystemObject, m As IOMode, t As Scripting.Tristate
    Dim d As Drive, f As File, b As Folder, kind As Scripting.DriveTypeConst, out As String
    m = IOMode.ForAppending
    t = Scripting.Tristate.TristateTrue
    out = m & "|" & t & "|" & Scripting.IOMode.ForWriting & "|" & TextCompare & "|" & TristateMixed
    Set d = fso.GetDrive("C")
    kind = d.DriveType
    out = out & "|" & d & "|" & (kind = Fixed) & "|" & fso.Drives("C").DriveLetter & "|" & d.RootFolder
    Set b = fso.GetFolder("C:\Data")
    Set f = b.Files("NOTE.TXT")
    out = out & "|" & f.Name & "|" & b & "|" & f
    fso.CopyFile Source:=f, Destination:="C:\Data\Copy.txt", OverWriteFiles:=True
    out = out & "|" & b.Files.Count
    Debug.Print out
End Sub
