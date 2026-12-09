Option Explicit
Private s As String
Private zz As Variant
Private Const D As String = "C:\Scratch\"
Private Function Esc(ByVal t As String) As String
    Dim i As Long, c As Long, r As String
    For i = 1 To Len(t)
        c = AscW(Mid$(t, i, 1)) And &HFFFF&
        If c < 32 Or c > 126 Then r = r & "{" & c & "}" Else r = r & Mid$(t, i, 1)
    Next
    Esc = r
End Function
Private Function Sh(ByVal v As Variant) As String
    Dim i As Long, r As String
    If IsObject(v) Then
        Sh = "object " & TypeName(v)
    ElseIf IsNull(v) Then
        Sh = "Null"
    ElseIf IsEmpty(v) Then
        Sh = "Empty"
    ElseIf IsArray(v) Then
        r = TypeName(v) & "(" & LBound(v) & " To " & UBound(v) & ")"
        For i = LBound(v) To UBound(v)
            If i - LBound(v) < 40 Then r = r & " " & CStr(v(i))
        Next
        Sh = r
    Else
        Sh = TypeName(v) & ":" & Esc(CStr(v))
    End If
End Function
Private Sub L(ByVal label As String, Optional ByVal v As Variant)
    Dim n As Long, src As String, t As String
    n = Err.Number: src = Err.Source: t = Err.Description
    If n <> 0 Then
        s = s & label & " -> E" & n & ":" & src & ":" & Esc(t) & vbLf
    ElseIf IsMissing(v) Then
        s = s & label & " -> ok" & vbLf
    Else
        s = s & label & " -> " & Sh(v) & vbLf
    End If
    Err.Clear
End Sub
Public Function Run() As String
    Dim o As Object, sh As Object, v As Variant, c As Collection, i As Variant
    On Error Resume Next
    s = "== 9 DataObject" & vbLf
    Set o = CreateObject("new:{1C3B4210-F441-11CE-B9EA-00AA006B1A69}"): L "CreateObject(new:{...})"
    zz = Empty: zz = TypeName(o): L "TypeName", zz
    zz = Empty: zz = o.GetText: L "GetText on a new one", zz
    zz = Empty: zz = o.GetFormat(1): L "GetFormat(1) on a new one", zz
    o.SetText "x": L "SetText x"
    zz = Empty: zz = o.GetText: L "GetText", zz
    zz = Empty: zz = o.GetText(1): L "GetText(1)", zz
    zz = Empty: zz = o.GetFormat(1): L "GetFormat(1)", zz
    zz = Empty: zz = o.GetFormat("Text"): L "GetFormat(Text)", zz
    zz = Empty: zz = o.GetFormat(13): L "GetFormat(13)", zz
    zz = Empty: zz = o.GetText(13): L "GetText(13)", zz
    o.SetText "y", "Mine": L "SetText y, Mine"
    zz = Empty: zz = o.GetText("mine"): L "GetText(mine)", zz
    zz = Empty: zz = o.GetText("nosuch"): L "GetText(nosuch)", zz
    zz = Empty: zz = o.GetFormat("MINE"): L "GetFormat(MINE)", zz
    zz = Empty: zz = o.GetText: L "GetText", zz
    o.SetText 5: L "SetText 5": zz = Empty: zz = o.GetText: L "  GetText", zz
    o.SetText Null: L "SetText Null": zz = Empty: zz = o.GetText: L "  GetText", zz
    o.SetText "": L "SetText empty": zz = Empty: zz = o.GetText: L "  GetText", zz
    o.Clear: L "Clear": zz = Empty: zz = o.GetFormat(1): L "  GetFormat(1)", zz
    zz = Empty: zz = o.GetText: L "  GetText", zz
    zz = Empty: zz = CStr(o): L "CStr(d) (default member)", zz
    Set o = Nothing: Set o = GetObject("new:{1C3B4210-F441-11CE-B9EA-00AA006B1A69}"): L "GetObject(new:{...})"
    zz = Empty: zz = TypeName(o): L "  TypeName", zz
    s = s & "== 9b WScript.Shell" & vbLf
    Set sh = CreateObject("WScript.Shell")
    zz = Empty: zz = TypeName(sh): L "TypeName(sh)", zz
    zz = Empty: zz = TypeName(sh.Environment("PROCESS")): L "TypeName(sh.Environment(PROCESS))", zz
    zz = Empty: zz = sh.Environment("PROCESS")("NoSuchName"): L "Environment(PROCESS)(NoSuchName)", zz
    zz = Empty: zz = sh.Environment("PROCESS").Count > 5: L "Environment(PROCESS).Count > 5", zz
    zz = Empty: zz = TypeName(sh.Environment("PROCESS").Count): L "TypeName(Count)", zz
    zz = Empty: zz = sh.Environment("NOSUCH").Count: L "Environment(NOSUCH).Count", zz
    zz = Empty: zz = sh.Popup("x", 1): L "Popup(x, 1)", zz
    zz = Empty: zz = sh.Run("nosuchprogram_calcvba.exe"): L "Run nosuchprogram_calcvba.exe", zz
    zz = Empty: zz = sh.RegRead("HKCU\Software\NoSuchKeyCalcVba\"): L "RegRead a missing key", zz
    zz = Empty: zz = sh.RegRead("HKCU\Software\NoSuchValueCalcVba"): L "RegRead a missing value", zz
    zz = Empty: zz = sh.AppActivate("no such window calcvba"): L "AppActivate no such window", zz
    zz = Empty: zz = Len(sh.CurrentDirectory) > 0: L "CurrentDirectory not empty", zz
    zz = Empty: zz = sh.ExpandEnvironmentStrings("%NOSUCH_CALCVBA%"): L "ExpandEnvironmentStrings of none", zz
    zz = Empty: zz = sh.SpecialFolders("NoSuch"): L "SpecialFolders(NoSuch)", zz
    Run = s
End Function
