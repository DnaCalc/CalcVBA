Option Explicit
Public Function Main() As String
    Dim out As String, v As Variant
    On Error Resume Next
    v = Environ$(40000)
    out = "Env40000=" & Err.Number & ":" & Err.Description & ":[" & CStr(v) & "]": Err.Clear
    v = Environ$(0)
    out = out & "|Env0=" & Err.Number & ":" & Err.Description: Err.Clear
    v = Environ$(-1)
    out = out & "|EnvM1=" & Err.Number & ":" & Err.Description: Err.Clear
    v = Environ$(255)
    out = out & "|Env255=" & Err.Number & ":[" & CStr(v) & "]": Err.Clear
    v = Environ$(256)
    out = out & "|Env256=" & Err.Number & ":[" & CStr(v) & "]": Err.Clear
    out = out & "|WinDirU=" & Environ("WINDIR") & "|windirl=" & Environ("windir") & "|WinDir=" & Environ("WinDir")
    out = out & "|Missing=[" & Environ("NO_SUCH_VAR_Q") & "]"
    out = out & "|UCaseNA=" & UCase("äöüßéñ") & "|LCaseNA=" & LCase("ÄÖÜÉÑ")
    out = out & "|Sort=" & StrComp("ä", "a", vbTextCompare) & StrComp("ä", "z", vbTextCompare) & StrComp("ß", "ss", vbTextCompare) & StrComp("I", "ı", vbTextCompare)
    Main = out
End Function
