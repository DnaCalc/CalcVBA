Private Type GUID
    Data1 As Long
    Data2 As Integer
    Data3 As Integer
    Data4(0 To 7) As Byte
End Type

Private Declare PtrSafe Function IIDFromString Lib "ole32" (ByVal lpsz As LongPtr, ByRef lpiid As GUID) As Long
Private Declare PtrSafe Function CLSIDFromString Lib "ole32" (ByVal lpsz As LongPtr, ByRef pclsid As GUID) As Long

Sub Main()
    Dim g As GUID, h As GUID, r As Long, s As Long
    r = IIDFromString(StrPtr("{00020400-0000-0000-C000-000000000046}"), g)
    Debug.Print r & "|" & Hex$(g.Data1) & "|" & Hex$(g.Data2) & "|" & Hex$(g.Data3) & "|" & Hex$(g.Data4(0)) & "|" & Hex$(g.Data4(7))
    s = CLSIDFromString(StrPtr("{0d452ee1-e08f-101a-852e-02608c4d0bb4}"), h)
    Debug.Print s & "|" & Hex$(h.Data1) & "|" & Hex$(h.Data2) & "|" & Hex$(h.Data3) & "|" & Hex$(h.Data4(0)) & "|" & Hex$(h.Data4(7))
    On Error Resume Next
    r = CLSIDFromString(StrPtr("Scripting.Dictionary"), h)
    Debug.Print r & "|" & Hex$(h.Data1) & "|" & Hex$(h.Data4(7)) & "|" & Err.Number
    r = CLSIDFromString(StrPtr("No.SuchProgId"), h)
    Debug.Print Hex$(r) & "|" & Hex$(h.Data1) & "|" & Err.Number
End Sub
