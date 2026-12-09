Private Declare PtrSafe Function lstrcpyA Lib "kernel32" (ByVal lpString1 As String, ByVal lpString2 As LongPtr) As LongPtr
Private Declare PtrSafe Function lstrcpyW Lib "kernel32" (ByVal lpString1 As LongPtr, ByVal lpString2 As LongPtr) As LongPtr
Private Declare PtrSafe Function lstrcpy Lib "kernel32" Alias "lstrcpyA" (ByVal lpString1 As String, ByVal lpString2 As String) As Long
Private Declare PtrSafe Function lstrlenA Lib "kernel32" (ByVal lpString As LongPtr) As Long

Sub Main()
    Dim source() As Byte, target As String, wide As String, r As LongPtr, n As Long, copied As String
    ' A C string at an address into a VBA String buffer, as read back from an API's pointer.
    source = StrConv("hello" & vbNullChar, vbFromUnicode)
    target = String$(8, "x")
    r = lstrcpyA(target, VarPtr(source(0)))
    Debug.Print (r <> 0) & "|" & Left$(target, InStr(target, vbNullChar) - 1) & "|" & Mid$(target, 7) & "|" & lstrlenA(VarPtr(source(0)))
    ' The wide form copies UTF-16 units and the terminator; it returns the destination.
    wide = String$(6, "y")
    r = lstrcpyW(StrPtr(wide), StrPtr("caf" & ChrW(233)))
    Debug.Print (r = StrPtr(wide)) & "|" & Left$(wide, 4) & "|" & AscW(Mid$(wide, 5, 1)) & "|" & Mid$(wide, 6)
    ' String to String through the alias.
    copied = String$(4, "z")
    n = lstrcpy(copied, "ab")
    Debug.Print (n <> 0) & "|" & AscW(Mid$(copied, 3, 1)) & "|" & Left$(copied, 2) & "|" & Right$(copied, 1)
End Sub
