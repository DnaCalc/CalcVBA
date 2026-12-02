Option Explicit
Private Function E(ByVal tag As String) As String
    E = tag & "=" & Err.Number & ":" & Err.Description & "|": Err.Clear
End Function
Public Function Main() As String
    Dim out As String, a As Long, f As Integer, u As String, d As String, s As String
    d = "C:\Work\DnaCalc\codex-runs\ww33\scratch\fso"
    u = "\\localhost\C$\Work\DnaCalc\codex-runs\ww33\scratch\fso"
    On Error Resume Next
    a = GetAttr("NUL"): out = out & "GetAttrNUL=" & a & "/" & E("e")
    a = GetAttr("C:\NUL"): out = out & "GetAttrC:NUL=" & a & "/" & E("e")
    a = GetAttr("CON"): out = out & "GetAttrCON=" & a & "/" & E("e")
    a = GetAttr(d): out = out & "GetAttrDir=" & a & "/" & E("e")
    a = GetAttr(u): out = out & "GetAttrUNCdir=" & a & "/" & E("e")
    a = GetAttr("\\localhost\C$"): out = out & "GetAttrUNCroot=" & a & "/" & E("e")
    a = GetAttr("\\nosuchhost.invalid\share\x.txt"): out = out & "GetAttrBadHost=" & a & "/" & E("e")
    f = FreeFile: Open u & "\unc.txt" For Output As #f: Print #f, "hello": Close #f: out = out & "UNCOutput:" & E("e")
    f = FreeFile: Open u & "\unc.txt" For Input As #f: Line Input #f, s: Close #f: out = out & "UNCInput=" & s & ":" & E("e")
    f = FreeFile: Open u & "\unc.txt" For Append As #f: Print #f, "more": Close #f: out = out & "UNCAppend:" & E("e")
    f = FreeFile: Open u & "\unc.txt" For Binary Access Read Lock Write As #f: Close #f: out = out & "UNCBinLockW:" & E("e")
    out = out & "UNCDir=" & Dir(u & "\unc.txt") & ":" & E("e")
    out = out & "UNCFileLen=" & FileLen(u & "\unc.txt") & ":" & E("e")
    SetAttr d & "\unc.txt", vbReadOnly: out = out & "SetAttrRO:" & E("e")
    a = GetAttr(d & "\unc.txt"): out = out & "AttrAfterRO=" & a & ":" & E("e")
    f = FreeFile: Open d & "\unc.txt" For Output As #f: out = out & "OpenOutputRO:" & E("e"): Close #f
    SetAttr d & "\unc.txt", vbNormal
    SetAttr d & "\unc.txt", vbHidden + vbSystem + vbArchive: a = GetAttr(d & "\unc.txt"): out = out & "AttrHSA=" & a & ":" & E("e")
    SetAttr d & "\unc.txt", vbNormal
    Kill d & "\unc.txt": out = out & "Kill:" & E("e")
    Main = out
End Function
