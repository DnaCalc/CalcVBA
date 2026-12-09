Option Explicit
' dc-8svfs.7 (shm1): MakeSureDirectoryPathExists (imagehlp) where the Win32 reference leaves the
' answer open: a file in the way (first or last folder of the path), LastDllError
' after success with new and with existing folders, a relative name, a forward slash, .., a
' doubled backslash, a trailing dot or space, an empty name and the drive root. SetLastError 5
' precedes each call. Works in a scratch folder under %TEMP% and removes it.
Private Declare PtrSafe Function MakeSureDirectoryPathExists Lib "imagehlp.dll" (ByVal DirPath As String) As Long
Private Declare PtrSafe Sub SetLastError Lib "kernel32" (ByVal dwErrCode As Long)

Private root As String

Private Function Raised() As String
    If Err.Number <> 0 Then Raised = ":E" & Err.Number
    Err.Clear
End Function

Private Function There(ByVal name As String) As String
    On Error Resume Next
    There = "e"
    There = IIf(Dir$(root & "\" & name, vbDirectory) <> "", "y", "n")
    Err.Clear
End Function

Private Function Make(ByVal label As String, ByVal path As String, ByVal check As String) As String
    Dim r As Long
    On Error Resume Next
    SetLastError 5
    r = -7
    r = MakeSureDirectoryPathExists(path)
    Make = "," & label & "=" & r & ":" & Err.LastDllError & Raised()
    If check <> "" Then Make = Make & ":" & There(check)
End Function

' Removes a scratch folder and what the probe put in it (bounded, so a host whose Dir raises
' cannot loop).
Private Sub Clear(ByVal folder As String, Optional ByVal depth As Long)
    Dim name As String, names As New Collection, item As Variant, n As Long, folderBit As Long
    On Error Resume Next
    If depth > 4 Then Exit Sub
    name = Dir$(folder & "\*", vbDirectory Or vbHidden Or vbReadOnly)
    Do While name <> "" And Err.Number = 0 And n < 50
        If name <> "." And name <> ".." Then names.Add name
        n = n + 1
        name = Dir$()
    Loop
    Err.Clear
    For Each item In names
        folderBit = 0
        folderBit = GetAttr(folder & "\" & item) And vbDirectory
        If folderBit <> 0 Then
            Clear folder & "\" & item, depth + 1
        Else
            SetAttr folder & "\" & item, vbNormal
            Kill folder & "\" & item
        End If
    Next
    RmDir folder
End Sub

Public Function Main() As String
    Dim out As String, f As Integer
    root = Environ$("TEMP")
    If Right$(root, 1) = "\" Then root = Left$(root, Len(root) - 1)
    root = root & "\shm1mkpath1"
    Clear root
    MkDir root
    f = FreeFile
    Open root & "\Block" For Output As #f
    Close #f
    On Error Resume Next

    out = "mkpath1" & Make("new", root & "\A\B\file.txt", "A\B")
    out = out & ":" & There("A\B\file.txt")
    out = out & Make("existing", root & "\A\B\", "A\B")
    out = out & Make("fileOnly", root & "\top.txt", "top.txt")
    out = out & Make("blockedFirst", root & "\Block\E\", "Block\E")
    out = out & Make("blockedLast", root & "\Block\", "Block")
    out = out & Make("forward", root & "/F/G/", "F")
    out = out & Make("dotDot", root & "\H\..\I\", "I")
    out = out & ":" & There("H")
    out = out & Make("double", root & "\J\\K\", "J\K")
    out = out & Make("trailingDot", root & "\L.\", "L")
    out = out & Make("trailingSpace", root & "\M \", "M")
    out = out & Make("relative", "shm1mkpath1rel\N\", "")
    out = out & ":" & IIf(Dir$(CurDir$ & "\shm1mkpath1rel", vbDirectory) <> "", "y", "n")
    Clear CurDir$ & "\shm1mkpath1rel"
    out = out & Make("empty", "", "")
    out = out & Make("driveRoot", Left$(root, 3), "")
    out = out & Make("driveOnly", Left$(root, 2), "")

    Clear root
    Main = out & Raised()
End Function
