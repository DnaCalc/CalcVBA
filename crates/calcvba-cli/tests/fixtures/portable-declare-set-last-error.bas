Option Explicit

Private Declare PtrSafe Sub SetLastError Lib "kernel32" (ByVal dwErrCode As Long)
Private Declare PtrSafe Sub SetLastErrorAlias Lib "kernel32.dll" Alias "SetLastError" (ByVal dwErrCode As Long)

Public Sub Main()
    Dim out As String
    SetLastError 5
    out = Err.LastDllError
    SetLastError 0
    out = out & "|" & Err.LastDllError
    SetLastErrorAlias 1234
    out = out & "|" & Err.LastDllError
    SetLastError &HE0000001
    out = out & "|" & Err.LastDllError
    Debug.Print out
End Sub
