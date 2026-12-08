Option Explicit
' dc-8svfs.7 (shm1): RtlZeroMemory, CoCreateGuid, lstrlenA as CalcVBA emulates them.
Private Type GUID
    Data1 As Long
    Data2 As Integer
    Data3 As Integer
    Data4(0 To 7) As Byte
End Type
Private Declare PtrSafe Sub ZeroMemory Lib "kernel32" Alias "RtlZeroMemory" (Destination As Any, ByVal Length As LongPtr)
Private Declare PtrSafe Function CoCreateGuid Lib "ole32" (pguid As GUID) As Long
Private Declare PtrSafe Function CoCreateGuidBytes Lib "OLE32.DLL" Alias "CoCreateGuid" (ByRef pguid As Byte) As Long
Private Declare PtrSafe Function lstrlenA Lib "kernel32" (ByVal lpString As String) As Long
Private Declare PtrSafe Sub SetLastError Lib "kernel32" (ByVal dwErrCode As Long)

Public Function Main() As String
    Dim data(0 To 3) As Byte, out As String, r As Long, i As Long, versions As Long, variants As Long
    Dim g As GUID, b(0 To 15) As Byte
    data(0) = 1: data(1) = 2: data(2) = 3: data(3) = 4
    SetLastError 5
    ZeroMemory data(1), 2
    out = "zero=" & data(0) & "," & data(1) & "," & data(2) & "," & data(3) & " dll=" & Err.LastDllError
    For i = 1 To 200
        r = CoCreateGuid(g)
        If (g.Data3 And &HF000) = &H4000 Then versions = versions + 1
        If (g.Data4(0) And &HC0) = &H80 Then variants = variants + 1
    Next
    out = out & "|guid r=" & r & " v4=" & versions & "/200 variant=" & variants & "/200"
    SetLastError 5
    r = CoCreateGuidBytes(b(0))
    out = out & "|guidBytes r=" & r & " v4=" & ((b(7) And &HF0) = &H40) & " variant=" & ((b(8) And &HC0) = &H80) & " dll=" & Err.LastDllError
    SetLastError 5
    out = out & "|lstrlenA " & lstrlenA("abc") & "," & lstrlenA("a" & vbNullChar & "b") & "," & lstrlenA(ChrW(228) & "x") & "," & _
        lstrlenA(ChrW(&H4E2D) & "x") & "," & lstrlenA(vbNullString) & "," & lstrlenA("") & " dll=" & Err.LastDllError
    Main = out
End Function
