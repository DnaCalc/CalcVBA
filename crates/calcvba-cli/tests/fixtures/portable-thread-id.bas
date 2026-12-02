Option Explicit

Private Declare PtrSafe Function GetCurrentThreadId Lib "kernel32" () As Long

Public Sub Main()
    Dim t As Long
    t = GetCurrentThreadId()
    Debug.Print CStr(t <> 0 And t = GetCurrentThreadId())
End Sub
