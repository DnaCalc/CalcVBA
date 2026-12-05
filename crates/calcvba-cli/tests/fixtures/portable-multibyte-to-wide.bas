Option Explicit

Private Declare PtrSafe Function Decode Lib "kernel32.dll" Alias "MultiByteToWideChar" (ByVal codePage As Long, ByVal flags As Long, ByVal source As LongPtr, ByVal bytes As Long, ByVal target As LongPtr, ByVal units As Long) As Long

Public Sub Main()
    Dim src(0 To 3) As Byte, wide As String, n As Long
    src(0) = 72
    src(1) = 195
    src(2) = 164
    wide = String$(6, vbNullChar)
    On Error Resume Next
    n = Decode(65001, 0, VarPtr(src(0)), 3, StrPtr(wide), 6)
    Debug.Print n, Err.Number, Err.LastDllError, AscW(Mid$(wide, 2, 1))
    Err.Clear
    n = Decode(65001, 0, VarPtr(src(0)), -1, 0, 0)
    Debug.Print n, Err.Number, Err.LastDllError
    Err.Clear
    n = Decode(65001, 0, VarPtr(src(0)), -1, StrPtr(wide), 2)
    Debug.Print n, Err.Number, Err.LastDllError
    Err.Clear
    src(1) = 228
    n = Decode(1252, 0, VarPtr(src(0)), 2, StrPtr(wide), 6)
    Debug.Print n, Err.Number, Err.LastDllError, AscW(Mid$(wide, 2, 1))
    Err.Clear
    n = Decode(65001, 0, VarPtr(src(0)), 2, StrPtr(wide), 6)
    Debug.Print n, Err.Number, Err.LastDllError, AscW(Mid$(wide, 2, 1))
    Err.Clear
    n = Decode(65001, 8, VarPtr(src(0)), 2, StrPtr(wide), 6)
    Debug.Print n, Err.Number, Err.LastDllError
    Err.Clear
    n = Decode(9999999, 0, VarPtr(src(0)), 2, StrPtr(wide), 6)
    Debug.Print n, Err.Number, Err.LastDllError
    Err.Clear
    src(0) = 240
    src(1) = 159
    src(2) = 152
    src(3) = 128
    n = Decode(65001, 8, VarPtr(src(0)), 4, StrPtr(wide), 6)
    Debug.Print n, Err.Number, Err.LastDllError, AscW(Left$(wide, 1)), AscW(Mid$(wide, 2, 1))
End Sub
