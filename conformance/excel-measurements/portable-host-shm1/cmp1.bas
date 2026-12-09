Option Explicit
' dc-8svfs.7 (shm1): shlwapi StrCmpLogicalW (2 corpus projects). The Win32 reference says digits
' compare as numbers, case is ignored, the result is -1/0/1, and the ordering "can change from
' release to release", so CalcVBA waits for Excel's answers. Each pair prints its result
' (sign only) in order; E marks an error. Touches no files.
Private Declare PtrSafe Function StrCmpLogicalW Lib "shlwapi" (ByVal psz1 As LongPtr, ByVal psz2 As LongPtr) As Long

Public Function Main() As String
    Dim pairs As Variant, i As Long, out As String, r As Long
    pairs = Array("a2", "a10", "a10", "a2", "a", "A", "abc", "ABD", "1.5", "1.10", "x01", "x1", _
        "x001", "x01", "", "a", "a", "", "", "", "-1", "1", "1 2", "12", "a b", "ab", _
        ChrW(233), "f", ChrW(228), "b", "Z", ChrW(228), "_a", "a", "!a", "a", "a-b", "ab", _
        "09", "9", "99999999999999999999", "1", "99999999999999999999", "99999999999999999998", _
        "a1b2", "a1b10", "aa", "a", " a", "a", ChrW(223), "ss", "1a", "a1", "a" & ChrW(&HFF11), "a2", _
        "file(2)", "file(10)", "v1.2.10", "v1.2.9", "0", "00", "a0", "a00", "~", "a", "'a", "a")
    out = "cmp1,"
    On Error Resume Next
    For i = 0 To UBound(pairs) Step 2
        r = -7
        r = StrCmpLogicalW(StrPtr(pairs(i)), StrPtr(pairs(i + 1)))
        If Err.Number <> 0 Then
            out = out & "E" & Err.Number
            Err.Clear
        Else
            out = out & Mid$("-0+", Sgn(r) + 2, 1)
        End If
    Next
    Main = out
End Function
