Option Explicit
Private Function H(ByVal s As String) As String
    Dim i As Long, r As String
    For i = 1 To Len(s): r = r & Hex(AscW(Mid$(s, i, 1))) & " ": Next
    H = Trim$(r)
End Function
Public Function Main() As String
    Dim out As String, s As String
    s = ChrW(&HE4) & ChrW(&HF6) & ChrW(&HFC) & ChrW(&HDF) & ChrW(&HE9) & ChrW(&HF1) & ChrW(&H3B1) & ChrW(&H44F) & ChrW(&H131) & ChrW(&H130) & ChrW(&H17F) & ChrW(&HFF)
    out = "in=" & H(s) & "|UCase=" & H(UCase(s)) & "|LCase=" & H(LCase(s))
    s = ChrW(&HC4) & ChrW(&HD6) & ChrW(&HDC) & ChrW(&HC9) & ChrW(&HD1) & ChrW(&H391) & ChrW(&H42F) & ChrW(&H178)
    out = out & "|UC2=" & H(UCase(s)) & "|LC2=" & H(LCase(s))
    out = out & "|StrComp textcmp a-umlaut/a=" & StrComp(ChrW(&HE4), "a", vbTextCompare) & " ss=" & StrComp(ChrW(&HDF), "ss", vbTextCompare) & " dotlessi=" & StrComp("I", ChrW(&H131), vbTextCompare) & " AE=" & StrComp(ChrW(&HC4), ChrW(&HE4), vbTextCompare)
    out = out & "|Environ umlaut name=[" & Environ("W" & ChrW(&HEF) & "NDIR") & "]"
    Main = out
End Function
