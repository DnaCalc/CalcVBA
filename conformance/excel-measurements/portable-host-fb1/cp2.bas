Option Explicit
' dc-8svfs.5 (fb1): which code page StrConv takes from a LocaleID that names a language without
' a country, and from a few others, in each kind of conversion. Excel has answered two of
' these: 25 and 17 convert to bytes with 1251 and 932 (cp1), and 1 changes case through the
' PC's own page (the atlas's text-edges.2121-2126). Touches no file and no setting.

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
Private Function Try(ByVal text As String, ByVal mode As Long, ByVal lcid As Long) As String
    Dim r As String
    On Error GoTo failed
    r = StrConv(text, mode, lcid)
    If mode = vbFromUnicode Then Try = Hex2(r) Else Try = Codes(r)
    Exit Function
failed:
    Try = "E" & Err.Number
End Function

Public Function Main() As String
    Dim out As String, ids As Variant, i As Long, wide As String, bytes As String, cased As String
    ' Sharp s, Cyrillic Pe, Hiragana A, dotless i, Hebrew Alef, Arabic Alef: the bytes that come
    ' back name the page (1252 gives DF 3F 3F 69 3F 3F).
    wide = ChrW(&HDF) & ChrW(&H41F) & ChrW(&H3042) & ChrW(&H131) & ChrW(&H5D0) & ChrW(&H627)
    ' Two bytes that are one character on a double-byte page and two letters elsewhere.
    bytes = ChrB(&H82) & ChrB(&HA0) & ChrB(&HCF) & ChrB(&HF0)
    ' Sharp s, small Cyrillic pe, dotless i, i, capital I with dot.
    cased = ChrW(&HDF) & ChrW(&H43F) & ChrW(&H131) & "i" & ChrW(&H130)
    ' Arabic, English, Hebrew, Japanese, Russian, Greek, Thai, Turkish, Chinese and Hindi alone;
    ' the invariant locale; Arabic (Saudi Arabia), Hebrew (Israel); traditional Chinese alone;
    ' the two custom-locale identifiers; Serbian alone and its Cyrillic and Latin neutrals.
    ids = Array(1, 9, 13, 17, 25, 8, 30, 31, 4, 57, 127, 1025, 1037, &H7C04, &HC00, &H1000, &H7C1A, &H6C1A, &H701A)
    out = "cp2"
    For i = LBound(ids) To UBound(ids)
        out = out & "," & "L" & Hex$(ids(i)) & "=" & Try(wide, vbFromUnicode, ids(i)) & ":" & Try(bytes, vbUnicode, ids(i)) & ":" & Try(cased, vbUpperCase, ids(i)) & ":" & Try(cased, vbLowerCase, ids(i)) & ":" & Try(cased, vbProperCase, ids(i))
    Next
    Main = out
End Function
