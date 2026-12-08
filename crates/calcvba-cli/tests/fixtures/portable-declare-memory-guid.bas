Option Explicit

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

Public Sub Main()
    Dim data(0 To 3) As Byte, out As String, r As Long
    Dim g As GUID, h As GUID, b(0 To 15) As Byte
    data(0) = 1: data(1) = 2: data(2) = 3: data(3) = 4
    ZeroMemory data(1), 2
    out = data(0) & "|" & data(1) & "|" & data(2) & "|" & data(3)
    r = CoCreateGuid(g)
    out = out & "|" & r & "|" & CStr((g.Data3 And &HF000) = &H4000) & "|" & CStr((g.Data4(0) And &HC0) = &H80)
    r = CoCreateGuid(h)
    out = out & "|" & CStr(g.Data1 <> h.Data1 Or g.Data2 <> h.Data2 Or g.Data4(7) <> h.Data4(7))
    r = CoCreateGuidBytes(b(0))
    out = out & "|" & r & "|" & CStr((b(7) And &HF0) = &H40) & "|" & CStr((b(8) And &HC0) = &H80)
    out = out & "|" & lstrlenA("abc") & "|" & lstrlenA("a" & vbNullChar & "b") & "|" & lstrlenA(ChrW(228) & "x") & "|" & lstrlenA(vbNullString)
    Debug.Print out
End Sub
