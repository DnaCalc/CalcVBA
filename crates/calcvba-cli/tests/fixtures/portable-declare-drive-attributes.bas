Option Explicit
Private Declare PtrSafe Function GetFileAttributesW Lib "kernel32" (ByVal path As LongPtr) As Long

Private Function Reading(ByVal path As String) As String
    Reading = Hex$(GetFileAttributesW(StrPtr(path)))
End Function

Public Function Main() As String
    Dim old As String, here As String, root As String, drive As String, answer As String
    old = CurDir$
    drive = Left$(Environ$("TEMP"), 2)
    here = CurDir$(Left$(drive, 1))
    root = Environ$("TEMP") & "\CalcVbaSmc8DriveAttrs"
    MkDir root
    answer = "before=" & Reading(drive) & ":" & Reading(here)
    ChDrive Left$(drive, 1)
    ChDir root
    answer = answer & ",fresh=" & Reading(drive) & ":" & Reading(root)
    SetAttr root, vbReadOnly
    answer = answer & ",readonly=" & Reading(drive) & ":" & Reading(root)
    SetAttr root, vbNormal
    ChDir here
    ChDrive Left$(old, 1)
    ChDir old
    RmDir root
    Main = answer
End Function
