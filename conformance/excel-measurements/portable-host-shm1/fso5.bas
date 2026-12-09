Option Explicit
' dc-8svfs.8 (shm1): GetTempName's shape and the Drive object (GetDrive, DriveExists, Drives,
' File/Folder.Drive). Reads only; creates nothing.

Private Function Code() As String
    Code = "E" & Err.Number & "(" & Err.Description & ")"
    Err.Clear
End Function

Public Function Main() As String
    Dim fso As Object, out As String, i As Long, s As Variant, d As Object, n As Long
    Set fso = CreateObject("Scripting.FileSystemObject")
    On Error Resume Next
    For i = 1 To 5
        s = fso.GetTempName: out = out & IIf(i = 1, "temp=", ",") & s & ":" & TypeName(s) & ":" & Len(s)
    Next
    out = out & ":" & Code()

    out = out & "|exists=" & fso.DriveExists("C") & ":" & fso.DriveExists("c:") & ":" & fso.DriveExists("C:\") & ":" & fso.DriveExists("C:\Windows") & ":" & fso.DriveExists("Q") & ":" & fso.DriveExists("") & ":" & Code()
    Set d = fso.GetDrive("c"): out = out & "|getDrive=" & TypeName(d) & ":" & Code()
    out = out & ",letter=" & d.DriveLetter & ",path=" & d.Path & ",text=" & d & ",type=" & d.DriveType & ":" & TypeName(d.DriveType)
    out = out & ",fs=" & d.FileSystem & ",ready=" & d.IsReady & ",root=" & TypeName(d.RootFolder) & ":" & d.RootFolder.Path & ":" & d.RootFolder.IsRootFolder
    out = out & ",total=" & TypeName(d.TotalSize) & ",free=" & TypeName(d.FreeSpace) & ",avail=" & TypeName(d.AvailableSpace) & ",freeLEtotal=" & (d.FreeSpace <= d.TotalSize)
    out = out & ",serial=" & TypeName(d.SerialNumber) & ",share=[" & d.ShareName & "],volume=" & TypeName(d.VolumeName) & ":" & Code()
    Set d = fso.GetDrive("C:\"): out = out & "|getDriveRoot=" & Code()
    Set d = fso.GetDrive("C:\Windows"): out = out & ",getDriveFolder=" & Code()
    Set d = fso.GetDrive("Q"): out = out & ",getDriveMissing=" & Code()
    Set d = fso.GetDrive(""): out = out & ",getDriveEmpty=" & Code()
    Set d = fso.GetDrive("\\server\share"): out = out & ",getDriveUnc=" & Code()
    n = fso.Drives.Count: out = out & "|drives=" & TypeName(fso.Drives) & ":" & (n > 0) & ":" & TypeName(fso.Drives("C")) & ":" & Code()
    For Each d In fso.Drives
        out = out & ":" & d.DriveLetter
        Exit For
    Next
    out = out & "|fileDrive=" & TypeName(fso.GetFile(Environ$("ComSpec")).Drive) & ":" & fso.GetFolder(Environ$("TEMP")).Drive & ":" & Code()
    Main = out
End Function
