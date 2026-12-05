Option Explicit
Private Declare PtrSafe Function Encode Lib "kernel32.dll" Alias "WideCharToMultiByte" (ByVal codePage As Long, ByVal flags As Long, ByVal source As LongPtr, ByVal units As Long, ByVal target As LongPtr, ByVal capacity As Long, ByVal replacement As LongPtr, ByVal usedReplacement As LongPtr) As Long

Public Sub Main()
    Dim source As String, bytes(0 To 11) As Byte, result As Long
    Dim replacement As Byte, usedReplacement As Long
    source = "H" & ChrW(228) & ChrW(8364)
    On Error Resume Next
    result = Encode(65001, 0, StrPtr(source), 3, VarPtr(bytes(0)), 12, 0, 0)
    Debug.Print result; Err.Number; Err.LastDllError; bytes(0); bytes(1); bytes(2); bytes(3); bytes(4); bytes(5)
    Err.Clear
    result = Encode(1252, 0, StrPtr(source), 3, VarPtr(bytes(0)), 12, 0, 0)
    Debug.Print result; Err.Number; Err.LastDllError; bytes(0); bytes(1); bytes(2)
    Err.Clear
    result = Encode(65001, 0, StrPtr(source), -1, 0, 0, 0, 0)
    Debug.Print result; Err.Number; Err.LastDllError
    Err.Clear
    source = ChrW(-10179)
    result = Encode(65001, 128, StrPtr(source), 1, VarPtr(bytes(0)), 12, 0, 0)
    Debug.Print result; Err.Number; Err.LastDllError
    Err.Clear
    result = Encode(65001, 0, StrPtr(source), 1, VarPtr(bytes(0)), 12, 0, 0)
    Debug.Print result; Err.Number; Err.LastDllError; bytes(0); bytes(1); bytes(2)
    Err.Clear
    source = "A" & ChrW(304)
    replacement = 42
    result = Encode(1252, 1024, StrPtr(source), 2, VarPtr(bytes(0)), 12, VarPtr(replacement), VarPtr(usedReplacement))
    Debug.Print result; Err.Number; Err.LastDllError; bytes(0); bytes(1); usedReplacement
    Err.Clear
    result = Encode(65001, 0, StrPtr(source), 2, VarPtr(bytes(0)), 1, 0, 0)
    Debug.Print result; Err.Number; Err.LastDllError
End Sub
