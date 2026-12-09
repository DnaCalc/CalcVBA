Option Explicit

Private Declare PtrSafe Sub FillMemory Lib "kernel32" Alias "RtlFillMemory" (Destination As Any, ByVal Length As LongPtr, ByVal Fill As Byte)
Private Declare PtrSafe Sub FillLongs Lib "kernel32.dll" Alias "RtlFillMemory" (Destination As Any, ByVal Length As Long, ByVal Fill As Long)

Public Sub Main()
    Dim b(0 To 4) As Byte, n(0 To 2) As Long, out As String, i As Long
    FillMemory b(1), 3, 171
    For i = 0 To 4
        out = out & b(i) & "|"
    Next
    FillMemory b(0), 0, 7
    out = out & b(0) & "|"
    FillLongs n(0), 8, &H5A
    out = out & Hex$(n(0)) & "|" & Hex$(n(1)) & "|" & n(2)
    Debug.Print out
End Sub
