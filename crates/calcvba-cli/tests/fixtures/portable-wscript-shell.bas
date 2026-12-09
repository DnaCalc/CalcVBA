Sub Main()
    Dim shellObject As Object
    Dim variables As Object
    Dim initial As String
    Dim expanded As String
    Set shellObject = CreateObject("WScript.Shell")
    initial = shellObject.CurrentDirectory
    shellObject.CurrentDirectory = "C:\Data"
    expanded = shellObject.ExpandEnvironmentStrings("%TEMP%\file.txt|%CALCVBA_PORTABLE_UNMAPPED%")
    Debug.Print CStr(shellObject.CurrentDirectory = CurDir$) & "|" & CStr(CurDir$ = "C:\Data")
    Debug.Print CStr(expanded = Environ$("TEMP") & "\file.txt|%CALCVBA_PORTABLE_UNMAPPED%")
    shellObject.CurrentDirectory = initial
    Set variables = shellObject.Environment("PROCESS")
    Debug.Print CStr(variables("temp") = Environ$("TEMP")) & "|" & _
        CStr(shellObject.Environment("Process").Item("USERNAME") = Environ$("USERNAME")) & "|" & _
        Len(variables("CALCVBA_PORTABLE_UNMAPPED")) & "|" & CStr(variables.Count > 3)
    Debug.Print shellObject.Popup("finished", 2, "title", vbInformation + vbYesNo) & "|" & _
        shellObject.Popup("finished", Type:=1)
    Debug.Print shellObject.AppActivate("no such window")
    On Error Resume Next
    shellObject.Run "notepad.exe"
    Debug.Print CStr(Err.Number <> 0 And Err.Number <> 438)
    Err.Clear
    Debug.Print shellObject.RegRead("HKCU\Software\None")
    Debug.Print CStr(Err.Number <> 0 And Err.Number <> 438)
End Sub
