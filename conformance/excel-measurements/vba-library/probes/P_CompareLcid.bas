Attribute VB_Name = "P_CompareLcid"
Option Explicit
Option Compare Binary
' The compare argument as an LCID beyond the five P_InStr57 measured (1031, 2055, 1033, 1041,
' 1055): sharp s and other expansions in InStr/InStrRev, start positions inside a sharp s, and the
' same LCIDs in StrComp, Replace, Split and Filter (dc-q6brh.57, dc-q6brh.6). Not yet measured.
Private Const N As Long = 62

Private Function S5() As String
    S5 = "Stra" & ChrW(&HDF) & "e"
End Function

Private Function T(ByVal k As Long) As String
    Dim v As Variant
    On Error GoTo fail
    Select Case k
        Case 1: v = InStr(1, S5, "SS", 2052)                  ' Chinese (PRC)
        Case 2: v = InStr(1, S5, "SS", 1028)                  ' Chinese (Taiwan)
        Case 3: v = InStr(1, S5, "SS", 1042)                  ' Korean
        Case 4: v = InStr(1, S5, "SS", 1030)                  ' Danish
        Case 5: v = InStr(1, S5, "SS", 1053)                  ' Swedish
        Case 6: v = InStr(1, S5, "SS", 1036)                  ' French
        Case 7: v = InStr(1, S5, "SS", 1049)                  ' Russian
        Case 8: v = InStr(1, S5, "SS", 1025)                  ' Arabic (Saudi Arabia)
        Case 9: v = InStr(1, S5, "SS", 1054)                  ' Thai
        Case 10: v = InStr(1, S5, "SS", 7177)                 ' English (South Africa), the host's
        Case 11: v = InStr(1, S5, "SS", 3082)                 ' Spanish (modern sort)
        Case 12: v = InStr(1, S5, "SS", 1029)                 ' Czech
        Case 13: v = InStr(1, S5, "SS", 3)                    ' compare 3
        Case 14: v = InStr(1, S5, "SS", 4)                    ' compare 4
        Case 15: v = InStr(1, S5, "SS", 1024)                 ' LOCALE_SYSTEM_DEFAULT
        Case 16: v = InStr(1, S5, "SS", 2048)                 ' LOCALE_USER_DEFAULT
        Case 17: v = InStr(1, S5, "SS", 5)                    ' compare 5
        Case 18: v = InStr(1, S5, "SS", 1041)                 ' control: Japanese gave 0
        Case 19: v = InStr(2, ChrW(&HDF) & "a", "sa", 1031)   ' start after the sharp s
        Case 20: v = InStr(2, ChrW(&HDF) & "a", "a", 1031)    ' control
        Case 21: v = InStr(5, S5, "se", 1033)                 ' start at the sharp s, match in its second half
        Case 22: v = InStr(6, S5, "se", 1033)                 ' start after the sharp s
        Case 23: v = InStrRev(S5, "ss", 4, 1033)              ' region ends before the sharp s
        Case 24: v = InStrRev(S5, "ss", 5, 1033)              ' region ends with the sharp s
        Case 25: v = InStrRev(S5, "as", 4, 1033)              ' match would end inside the sharp s
        Case 26: v = InStrRev(ChrW(&HDF) & "a", "sa", 1, 1031) ' match would end past the region
        Case 27: v = InStrRev(S5, "se", 6, 1033)              ' match starts inside the sharp s
        Case 28: v = InStr(1, "STRA" & ChrW(&H1E9E) & "E", "ss", 1031)       ' capital sharp s
        Case 29: v = InStr(1, "strasse", ChrW(&H1E9E), 1033)
        Case 30: v = InStr(1, "STRA" & ChrW(&H1E9E) & "E", ChrW(&HDF), 1031)
        Case 31: v = InStr(1, "STRA" & ChrW(&H1E9E) & "E", ChrW(&HDF), vbTextCompare)
        Case 32: v = InStr(1, "C" & ChrW(&HE6) & "sar", "ae", 1033)          ' ae ligature
        Case 33: v = InStr(1, "C" & ChrW(&HE6) & "sar", "ae", 1030)
        Case 34: v = InStr(1, "c" & ChrW(&H153) & "ur", "oe", 1036)          ' oe ligature
        Case 35: v = InStr(1, ChrW(&HFB01) & "le", "fi", 1033)               ' fi ligature
        Case 36: v = InStr(1, "C" & ChrW(&HE6) & "sar", "ae", vbTextCompare)
        Case 37: v = InStr(1, "Caesar", ChrW(&HE6), 1033)
        Case 38: v = InStr(1, "ABC", ChrW(&HFF42), 1041)      ' fullwidth b
        Case 39: v = InStr(1, "ABC", ChrW(&HFF42), 1033)
        Case 40: v = InStr(1, "ABC", ChrW(&HFF42), vbTextCompare)
        Case 41: v = StrComp(S5, "STRASSE", 1031)
        Case 42: v = StrComp(ChrW(&HDF), "ss", 1033)
        Case 43: v = StrComp(ChrW(&HDF), "ss", 1041)
        Case 44: v = StrComp(ChrW(&HDF), "ss", vbTextCompare)
        Case 45: v = StrComp(ChrW(&HDF), "ss", vbBinaryCompare)
        Case 46: v = StrComp("a", "B", 1033)
        Case 47: v = StrComp("C" & ChrW(&HE6) & "sar", "Caesar", 1033)
        Case 48: v = StrComp(ChrW(&HFF42), "b", 1041)
        Case 49: v = Replace(S5, "SS", "x", 1, -1, 1031)
        Case 50: v = Replace(S5, "ss", "x", 1, -1, 1033)
        Case 51: v = Replace("abc", "B", "x", 1, -1, 1033)    ' an LCID: text or binary?
        Case 52: v = Replace("a" & ChrW(&HDF), "as", "x", 1, -1, 1031)
        Case 53: v = Replace("abc", "B", "x", 1, -1, 1041)
        Case 54: v = Replace("abc", "B", "x", 1, -1, 3)
        Case 55: v = Replace("abc", "B", "x", 1, -1, 5)
        Case 56: v = Join(Split("a" & ChrW(&HDF) & "b", "SS", -1, 1031), "|")
        Case 57: v = Join(Split("aBc", "b", -1, 1033), "|")
        Case 58: v = Join(Split("aBc", "b", -1, 1041), "|")
        Case 59: v = Join(Split("a" & ChrW(&HDF) & "b", "s", -1, 1031), "|")
        Case 60: v = Join(Filter(Array(S5, "Weg"), "SS", True, 1031), "|")
        Case 61: v = Join(Filter(Array("ABC", "x"), "b", True, 1033), "|")
        Case 62: v = Join(Filter(Array("ABC", "x"), "b", True, 1041), "|")
    End Select
    T = "CompareLcid." & k & "=" & Sh(v)
    Exit Function
fail:
    T = "CompareLcid." & k & "=ERR" & Err.Number
End Function

Public Function Run() As String
    Dim k As Long, s As String
    For k = 1 To N
        s = s & T(k) & vbLf
    Next
    Run = s
End Function
