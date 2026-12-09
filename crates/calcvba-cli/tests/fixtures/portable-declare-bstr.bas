Private Declare PtrSafe Function SysAllocString Lib "oleaut32" (ByVal psz As LongPtr) As LongPtr
Private Declare PtrSafe Sub SysFreeString Lib "oleaut32" (ByVal bstrString As LongPtr)
Private Declare PtrSafe Function SysStringLen Lib "oleaut32" (ByVal pbstr As LongPtr) As Long
Private Declare PtrSafe Function SysReAllocString Lib "oleaut32" (ByRef pbstr As LongPtr, ByVal psz As LongPtr) As Long
Private Declare PtrSafe Sub CopyMemory Lib "kernel32" Alias "RtlMoveMemory" (ByRef Destination As Any, ByRef Source As Any, ByVal Length As LongPtr)

Sub Main()
    Dim p As LongPtr, q As LongPtr, s As String, r As Long, text As String
    text = "caf" & ChrW(233)
    p = SysAllocString(StrPtr(text))
    Debug.Print (p <> 0) & "|" & (p <> StrPtr(text)) & "|" & SysStringLen(p) & "|" & SysStringLen(0) & "|" & SysStringLen(StrPtr("abc"))
    r = SysReAllocString(p, StrPtr("longer text"))
    Debug.Print r & "|" & SysStringLen(p)
    ' The pointer-to-String idiom: the String variable takes the BSTR over.
    CopyMemory ByVal VarPtr(s), p, LenB(p)
    Debug.Print s & "|" & Len(s)
    q = SysAllocString(0)
    Debug.Print q & "|" & SysStringLen(q)
    SysFreeString 0
    p = SysAllocString(StrPtr(vbNullString))
    Debug.Print p
    p = SysAllocString(StrPtr(""))
    Debug.Print SysStringLen(p)
    SysFreeString p
End Sub
