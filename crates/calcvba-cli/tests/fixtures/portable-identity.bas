Option Explicit
Private Declare PtrSafe Function UserName Lib "advapi32.dll" Alias "GetUserNameW" (ByVal buffer As LongPtr, ByRef units As Long) As Long
Private Declare PtrSafe Function ComputerName Lib "kernel32.dll" Alias "GetComputerNameW" (ByVal buffer As LongPtr, ByRef units As Long) As Long

Public Sub Main()
    Dim buffer As String, units As Long, result As Long, fault As Long, needed As Long
    On Error Resume Next
    buffer = String$(32, "x")
    needed = Len(Environ$("USERNAME"))
    units = needed + 1
    result = UserName(StrPtr(buffer), units)
    fault = Err.Number
    Debug.Print "user|"; result = 1; "|"; units = needed + 1; "|"; Left$(buffer, needed) = Environ$("USERNAME"); "|"; Mid$(buffer, needed + 1, 1) = vbNullChar; "|"; fault
    Err.Clear

    buffer = String$(32, "x")
    units = needed
    result = UserName(StrPtr(buffer), units)
    fault = Err.Number
    Debug.Print "user-short|"; result = 0; "|"; units = needed + 1; "|"; Err.LastDllError; "|"; fault
    Err.Clear

    buffer = String$(32, "x")
    needed = Len(Environ$("COMPUTERNAME"))
    units = needed + 1
    result = ComputerName(StrPtr(buffer), units)
    fault = Err.Number
    Debug.Print "computer|"; result = 1; "|"; units = needed; "|"; Left$(buffer, needed) = Environ$("COMPUTERNAME"); "|"; Mid$(buffer, needed + 1, 1) = vbNullChar; "|"; fault
    Err.Clear

    buffer = String$(32, "x")
    units = needed
    result = ComputerName(StrPtr(buffer), units)
    fault = Err.Number
    Debug.Print "computer-short|"; result = 0; "|"; units = needed + 1; "|"; Err.LastDllError; "|"; fault
End Sub
