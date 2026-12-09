Option Explicit
' dc-8svfs.7 (shm1): SetEnvironmentVariableW (3 corpus projects) and what VBA's Environ sees after
' it. CalcVBA has no SetEnvironmentVariableW yet (error 53). Uses only the names SHM1ENV1 and
' SHM1ENV2 and removes both at the end; no other variable of Excel's process is changed. Each
' row: SetEnvironmentVariableW's return and LastDllError (SetLastError 5 precedes it), then
' Environ$ by name, GetEnvironmentVariableW's answer and the number of Environ$(n) entries.
Private Declare PtrSafe Function SetEnvironmentVariableW Lib "kernel32" (ByVal lpName As LongPtr, ByVal lpValue As LongPtr) As Long
Private Declare PtrSafe Function GetEnvironmentVariableW Lib "kernel32" (ByVal lpName As LongPtr, ByVal lpBuffer As LongPtr, ByVal nSize As Long) As Long
Private Declare PtrSafe Sub SetLastError Lib "kernel32" (ByVal dwErrCode As Long)

Private Function Raised() As String
    If Err.Number <> 0 Then Raised = ":E" & Err.Number
    Err.Clear
End Function

Private Function Count() As Long
    On Error Resume Next
    Do While Environ$(Count + 1) <> "" And Count < 5000
        Count = Count + 1
    Loop
End Function

Private Function Seen(ByVal name As String) As String
    Dim buffer As String, r As Long
    On Error Resume Next
    buffer = String$(100, "x")
    SetLastError 5
    r = -7
    r = GetEnvironmentVariableW(StrPtr(name), StrPtr(buffer), Len(buffer))
    Seen = ":[" & Environ$(name) & "]" & Raised() & ":" & r & ":" & Err.LastDllError
    If r > 0 And r < Len(buffer) Then Seen = Seen & ":[" & Left$(buffer, r) & "]"
    Seen = Seen & Raised()
End Function

Private Function SetVar(ByVal label As String, ByVal name As String, ByVal value As Variant, ByVal check As String, ByVal before As Long) As String
    Dim r As Long
    On Error Resume Next
    SetLastError 5
    r = -7
    If IsNull(value) Then
        r = SetEnvironmentVariableW(StrPtr(name), 0)
    Else
        r = SetEnvironmentVariableW(StrPtr(name), StrPtr(CStr(value)))
    End If
    SetVar = "," & label & "=" & r & ":" & Err.LastDllError & Raised() & Seen(check) & ":" & (Count() - before)
End Function

Public Function Main() As String
    Dim out As String, before As Long
    On Error Resume Next
    before = Count()
    out = "env1,before=" & (before > 0) & Seen("SHM1ENV1")
    out = out & SetVar("create", "SHM1ENV1", "one", "SHM1ENV1", before)
    out = out & SetVar("lowerRead", "SHM1ENV1", "one", "shm1env1", before)
    out = out & SetVar("replace", "SHM1ENV1", "two", "SHM1ENV1", before)
    out = out & SetVar("lowerSet", "shm1env1", "three", "SHM1ENV1", before)
    out = out & SetVar("emptyValue", "SHM1ENV1", "", "SHM1ENV1", before)
    out = out & SetVar("remove", "SHM1ENV1", Null, "SHM1ENV1", before)
    out = out & SetVar("removeMissing", "SHM1ENV1", Null, "SHM1ENV1", before)
    out = out & SetVar("unicode", "SHM1ENV2", ChrW(&H3A9) & "x", "SHM1ENV2", before)
    out = out & SetVar("equalsInName", "SHM1=ENV", "x", "SHM1=ENV", before)
    out = out & SetVar("emptyName", "", "x", "SHM1ENV1", before)
    out = out & SetVar("cleanup", "SHM1ENV2", Null, "SHM1ENV2", before)
    Main = out & Raised()
End Function
