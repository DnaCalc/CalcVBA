Option Explicit
' dc-8svfs.5 (fb1): the Windows ANSI code pages as Excel VBA converts with them, through
' StrConv's LocaleID argument, so the PC's own code page stays as it is. For each of fourteen
' locales: every byte 128-255 to Unicode; on the four double-byte pages every lead byte alone
' and with every trail byte; and every BMP code unit to bytes. The answers are checksums
' (two rolling sums, printed a.b), to compare with CalcVBA's line. Touches no file and no
' setting.
Private h1 As Long, h2 As Long

Private Sub Fold(ByVal v As Long)
    h1 = (h1 * 31 + v) Mod 1000003
    h2 = (h2 * 17 + v) Mod 999983
End Sub

Private Function Sum() As String
    Sum = h1 & "." & h2
    h1 = 0
    h2 = 0
End Function

Private Sub FoldText(ByVal s As String)
    Dim i As Long
    Fold Len(s)
    For i = 1 To Len(s)
        Fold AscW(Mid$(s, i, 1)) And &HFFFF&
    Next
End Sub

Private Sub FoldBytes(ByVal s As String)
    Dim b() As Byte, i As Long
    b = s
    Fold UBound(b) + 1
    For i = 0 To UBound(b)
        Fold b(i)
    Next
End Sub

' Bytes 128-255, each alone.
Private Function Singles(ByVal lcid As Long) As String
    Dim b(0 To 0) As Byte, i As Long
    On Error GoTo failed
    For i = 128 To 255
        b(0) = i
        FoldText StrConv(b, vbUnicode, lcid)
    Next
    Singles = Sum()
    Exit Function
failed:
    Singles = "E" & Err.Number
    h1 = 0: h2 = 0
End Function

' Bytes 129-254 each followed by the trail bytes first to last.
Private Function Pairs(ByVal lcid As Long, ByVal first As Long, ByVal last As Long) As String
    Dim b(0 To 1) As Byte, lead As Long, trail As Long
    On Error GoTo failed
    For lead = 129 To 254
        b(0) = lead
        For trail = first To last
            b(1) = trail
            FoldText StrConv(b, vbUnicode, lcid)
        Next
    Next
    Pairs = Sum()
    Exit Function
failed:
    Pairs = "E" & Err.Number
    h1 = 0: h2 = 0
End Function

' Code units hiFirst*256 to hiLast*256+255 (surrogates left out), 256 at a time.
Private Function Wide(ByVal lcid As Long, ByVal hiFirst As Long, ByVal hiLast As Long) As String
    Dim hi As Long, lo As Long, s As String
    On Error GoTo failed
    For hi = hiFirst To hiLast
        If hi < &HD8 Or hi > &HDF Then
            s = Space$(256)
            For lo = 0 To 255
                Mid$(s, lo + 1, 1) = ChrW(hi * 256 + lo)
            Next
            FoldBytes StrConv(s, vbFromUnicode, lcid)
        End If
    Next
    Wide = Sum()
    Exit Function
failed:
    Wide = "E" & Err.Number
    h1 = 0: h2 = 0
End Function

Private Function Page(ByVal lcid As Long, ByVal doubleByte As Boolean) As String
    Dim r As String
    r = "," & lcid & "=" & Singles(lcid)
    If doubleByte Then r = r & "/" & Pairs(lcid, 0, 63) & "/" & Pairs(lcid, 64, 255)
    r = r & "/" & Wide(lcid, 0, 0) & "/" & Wide(lcid, 1, 31) & "/" & Wide(lcid, 32, 47) & "/" & Wide(lcid, 48, 215) & "/" & Wide(lcid, 224, 255)
    Page = r
End Function

Private Function Hex2(ByVal s As String) As String
    Dim b() As Byte, i As Long, r As String
    b = s
    For i = 0 To UBound(b)
        r = r & Right$("0" & Hex$(b(i)), 2)
    Next
    Hex2 = r
End Function

Private Function Codes(ByVal s As String) As String
    Dim i As Long, r As String
    For i = 1 To Len(s)
        r = r & Hex$(AscW(Mid$(s, i, 1)) And &HFFFF&) & " "
    Next
    Codes = Trim$(r)
End Function

' One conversion, or E and the error number.
Private Function Try(ByVal text As String, ByVal mode As Long, ByVal lcid As Variant) As String
    Dim r As String
    On Error GoTo failed
    If IsMissing(lcid) Or IsEmpty(lcid) Then
        r = StrConv(text, mode)
    Else
        r = StrConv(text, mode, lcid)
    End If
    If mode = vbFromUnicode Then Try = Hex2(r) Else Try = Codes(r)
    Exit Function
failed:
    Try = "E" & Err.Number
End Function

Public Function Main() As String
    Dim out As String, cyr As String
    out = "cp1"
    ' The PC's own page: the euro sign and e-acute without a LocaleID, and with 0, 1024 and 2048.
    out = out & ",own=" & Try(ChrW(8364) & ChrW(233), vbFromUnicode, Empty) & ":" & Try(ChrW(233), vbFromUnicode, 0) & ":" & Try(ChrW(233), vbFromUnicode, 1024) & ":" & Try(ChrW(233), vbFromUnicode, 2048)
    ' Russian text with and without the Russian LocaleID.
    cyr = ChrW(1055) & ChrW(1088) & ChrW(1080)
    out = out & ",russian=" & Try(cyr, vbFromUnicode, 1049) & ":" & Try(cyr, vbFromUnicode, Empty) & ":" & Try(ChrB(207) & ChrB(240), vbUnicode, 1049) & ":" & Try(ChrB(207) & ChrB(240), vbUnicode, Empty)
    out = out & ",case=" & Try(cyr, vbUpperCase, 1049) & ":" & Try(cyr, vbUpperCase, Empty) & ":" & Try(cyr, vbLowerCase, 1049) & ":" & Try(cyr, vbProperCase, 1049) & ":" & Try(cyr, vbUpperCase, 1033)
    ' A locale without an ANSI code page (Hindi), a LocaleID that is none, and a neutral one.
    out = out & ",hindi=" & Try(ChrW(233) & ChrW(2309), vbFromUnicode, 1081) & ":" & Try(ChrB(233), vbUnicode, 1081)
    out = out & ",invalid=" & Try("a", vbFromUnicode, 9999) & ":" & Try("a", vbFromUnicode, -1) & ":" & Try("a", vbUnicode, 9999)
    out = out & ",neutral=" & Try(cyr, vbFromUnicode, 25) & ":" & Try(ChrW(&H3042), vbFromUnicode, 17)
    ' Japanese: a lead byte alone, a lead byte before an ASCII letter, a kana pair.
    out = out & ",japanese=" & Try(ChrB(&H82), vbUnicode, 1041) & ":" & Try(ChrB(&H82) & ChrB(&H41), vbUnicode, 1041) & ":" & Try(ChrB(&H82) & ChrB(&HA0), vbUnicode, 1041) & ":" & Try(ChrB(&H82) & ChrB(13) & ChrB(10), vbUnicode, 1041) & ":" & Try(ChrW(&H3042) & ChrW(192) & ChrW(165), vbFromUnicode, 1041)
    ' A character outside the BMP and an unpaired surrogate.
    out = out & ",astral=" & Try(ChrW(&HD83D) & ChrW(&HDE00), vbFromUnicode, 1049) & ":" & Try(ChrW(&HD83D), vbFromUnicode, 1049) & ":" & Try(ChrW(&HD83D) & ChrW(&HDE00), vbFromUnicode, Empty)
    out = out & Page(1054, False)   ' Thai, 874
    out = out & Page(1045, False)   ' Polish, 1250
    out = out & Page(1049, False)   ' Russian, 1251
    out = out & Page(1033, False)   ' English (United States), 1252
    out = out & Page(1032, False)   ' Greek, 1253
    out = out & Page(1055, False)   ' Turkish, 1254
    out = out & Page(1037, False)   ' Hebrew, 1255
    out = out & Page(1025, False)   ' Arabic, 1256
    out = out & Page(1062, False)   ' Latvian, 1257
    out = out & Page(1066, False)   ' Vietnamese, 1258
    out = out & Page(1041, True)    ' Japanese, 932
    out = out & Page(2052, True)    ' Chinese (PRC), 936
    out = out & Page(1042, True)    ' Korean, 949
    out = out & Page(1028, True)    ' Chinese (Taiwan), 950
    Main = out
End Function
