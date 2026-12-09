Option Explicit

Private Declare PtrSafe Function timeGetTime Lib "winmm.dll" () As Long
Private Declare PtrSafe Function GetTickCount Lib "kernel32" () As Long
Private Declare PtrSafe Sub Sleep Lib "kernel32" (ByVal dwMilliseconds As Long)

Public Sub Main()
    Dim a As Long, b As Long, c As Long
    a = timeGetTime()
    Sleep 30
    b = timeGetTime()
    c = GetTickCount()
    Debug.Print (b - a >= 30) & "|" & (Abs(c - b) < 1000)
End Sub
