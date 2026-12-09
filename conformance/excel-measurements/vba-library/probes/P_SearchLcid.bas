Attribute VB_Name = "P_SearchLcid"
Option Explicit
Option Compare Binary
' The compare argument of InStr, Replace, Split and Filter beyond P_CompareLcid (dc-q6brh.6): which
' locales find sharp s as "ss" and the ligatures as two letters, matches that end inside a sharp
' s, and compare values that name no locale. Not yet measured.
Private Const N As Long = 68

Private Function S5() As String
    S5 = "Stra" & ChrW(&HDF) & "e"
End Function

Private Function T(ByVal k As Long) As String
    Dim v As Variant
    On Error GoTo fail
    Select Case k
        Case 1: v = InStr(1, S5, "SS", 2057)                                       ' English (UK)
        Case 2: v = InStr(1, S5, "SS", 3081)                                       ' English (Australia)
        Case 3: v = InStr(1, S5, "SS", 4105)                                       ' English (Canada)
        Case 4: v = InStr(1, S5, "SS", 5129)                                       ' English (New Zealand)
        Case 5: v = InStr(1, S5, "SS", 3079)                                       ' German (Austria)
        Case 6: v = InStr(1, S5, "SS", 1043)                                       ' Dutch
        Case 7: v = InStr(1, S5, "SS", 1040)                                       ' Italian
        Case 8: v = InStr(1, S5, "SS", 1035)                                       ' Finnish
        Case 9: v = InStr(1, S5, "SS", 1044)                                       ' Norwegian
        Case 10: v = InStr(1, S5, "SS", 1039)                                      ' Icelandic
        Case 11: v = InStr(1, S5, "SS", 1045)                                      ' Polish
        Case 12: v = InStr(1, S5, "SS", 1038)                                      ' Hungarian
        Case 13: v = InStr(1, S5, "SS", 1050)                                      ' Croatian
        Case 14: v = InStr(1, S5, "SS", 1061)                                      ' Estonian
        Case 15: v = InStr(1, S5, "SS", 1063)                                      ' Lithuanian
        Case 16: v = InStr(1, S5, "SS", 1066)                                      ' Vietnamese
        Case 17: v = InStr(1, S5, "SS", 1078)                                      ' Afrikaans
        Case 18: v = InStr(1, S5, "SS", 1046)                                      ' Portuguese (Brazil)
        Case 19: v = InStr(1, S5, "SS", 1057)                                      ' Indonesian
        Case 20: v = InStr(1, S5, "SS", 1032)                                      ' Greek
        Case 21: v = InStr(1, S5, "SS", 1037)                                      ' Hebrew
        Case 22: v = InStr(1, S5, "SS", 1058)                                      ' Ukrainian
        Case 23: v = InStr(1, S5, "SS", 1081)                                      ' Hindi
        Case 24: v = InStr(1, S5, "SS", 2074)                                      ' Serbian (Latin)
        Case 25: v = InStr(1, S5, "SS", 7)                                         ' German, no country
        Case 26: v = InStr(1, S5, "SS", 9)                                         ' English, no country
        Case 27: v = InStr(1, S5, "SS", 3072)                                      ' LOCALE_CUSTOM_DEFAULT
        Case 28: v = InStr(1, "C" & ChrW(&HE6) & "sar", "ae", 1031)                ' ae ligature, German
        Case 29: v = InStr(1, "C" & ChrW(&HE6) & "sar", "ae", 1053)                ' ae ligature, Swedish
        Case 30: v = InStr(1, "C" & ChrW(&HE6) & "sar", "ae", 1035)                ' ae ligature, Finnish
        Case 31: v = InStr(1, "C" & ChrW(&HE6) & "sar", "ae", 1044)                ' ae ligature, Norwegian
        Case 32: v = InStr(1, "C" & ChrW(&HE6) & "sar", "ae", 1039)                ' ae ligature, Icelandic
        Case 33: v = InStr(1, "C" & ChrW(&HE6) & "sar", "ae", 1029)                ' ae ligature, Czech
        Case 34: v = InStr(1, "C" & ChrW(&HE6) & "sar", "ae", 1045)                ' ae ligature, Polish
        Case 35: v = InStr(1, "C" & ChrW(&HE6) & "sar", "ae", 1055)                ' ae ligature, Turkish
        Case 36: v = InStr(1, "C" & ChrW(&HE6) & "sar", "ae", 2057)                ' ae ligature, English (UK)
        Case 37: v = InStr(1, "c" & ChrW(&H153) & "ur", "oe", 1029)                ' oe ligature, Czech
        Case 38: v = InStr(1, "c" & ChrW(&H153) & "ur", "oe", 1030)                ' oe ligature, Danish
        Case 39: v = InStr(1, ChrW(&HFE) & "ing", "th", 1033)                      ' thorn
        Case 40: v = InStr(1, ChrW(&HFE) & "ing", "th", 1039)                      ' thorn, Icelandic
        Case 41: v = InStr(1, ChrW(&H133) & "s", "ij", 1043)                       ' ij ligature, Dutch
        Case 42: v = InStr(1, "caf" & ChrW(&HE9), "e", 1033)                       ' accent
        Case 43: v = InStr(1, ChrW(&H2126), ChrW(&H3C9), vbTextCompare)            ' ohm sign and omega
        Case 44: v = InStr(1, ChrW(&H30AB), ChrW(&H304B), vbTextCompare)           ' katakana and hiragana
        Case 45: v = InStr(1, ChrW(&H30AB), ChrW(&H304B), 1041)                    ' katakana and hiragana, Japanese
        Case 46: v = StrComp(ChrW(&H1E9E), ChrW(&HDF), vbTextCompare)              ' capital sharp s
        Case 47: v = Replace(S5, "ss", "x", 1, -1, vbTextCompare)                  ' sharp s as vbTextCompare
        Case 48: v = Replace(S5, "ss", "x", 1, -1, 1041)                           ' sharp s, Japanese
        Case 49: v = Replace(S5, "ss", "x", 1, -1, 7177)                           ' the host's own locale
        Case 50: v = Replace("s" & ChrW(&HDF), "ss", "x", 1, -1, 1031)             ' a match that ends inside, then one that does not
        Case 51: v = Replace(ChrW(&HDF) & "s", "ss", "x", 1, -1, 1031)
        Case 52: v = Replace(ChrW(&HDF) & ChrW(&HDF), "sss", "x", 1, -1, 1031)
        Case 53: v = Replace("strasse", ChrW(&HDF), "x", 1, -1, 1031)              ' the sharp s in the text searched for
        Case 54: v = Replace("ABC", ChrW(&HFF42), "x", 1, -1, vbTextCompare)       ' fullwidth b
        Case 55: v = Replace("ABC", ChrW(&HFF42), "x", 1, -1, 1041)                ' fullwidth b, Japanese
        Case 56: v = Replace("abc", "B", "x", 1, -1, -1)                           ' compare -1
        Case 57: v = Replace("abc", "B", "x", 1, -1, 65535)                        ' no such locale
        Case 58: v = Join(Split("aBc", "b", -1, 2), "|")                           ' vbDatabaseCompare
        Case 59: v = Join(Split("aBc", "b", -1, 3), "|")                           ' compare 3
        Case 60: v = Join(Split("aBc", "b", -1, -1), "|")                          ' compare -1
        Case 61: v = Join(Split("aBc", "b", -1, 65535), "|")                       ' no such locale
        Case 62: v = Join(Split("a" & ChrW(&HDF) & "b", "ss", -1, vbTextCompare), "|")
        Case 63: v = Join(Filter(Array("ABC", "x"), "b", True, 2), "|")            ' vbDatabaseCompare
        Case 64: v = Join(Filter(Array("ABC", "x"), "b", True, 3), "|")            ' compare 3
        Case 65: v = Join(Filter(Array("ABC", "x"), "b", True, -1), "|")           ' compare -1
        Case 66: v = Join(Filter(Array("ABC", "x"), "b", True, 65535), "|")        ' no such locale
        Case 67: v = Join(Filter(Array("a" & ChrW(&HDF), "x"), "as", True, 1031), "|") ' a match that ends inside a sharp s
        Case 68: v = Join(Filter(Array(S5, "x"), "ss", True, vbTextCompare), "|")
    End Select
    T = "SearchLcid." & k & "=" & Sh(v)
    Exit Function
fail:
    T = "SearchLcid." & k & "=ERR" & Err.Number
End Function

Public Function Run() As String
    Dim k As Long, s As String
    For k = 1 To N
        s = s & T(k) & vbLf
    Next
    Run = s
End Function
