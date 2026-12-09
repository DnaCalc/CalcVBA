Option Explicit
' dc-8svfs.4 (fb1): SaveSetting, GetSetting, GetAllSettings and DeleteSetting where the VBA
' reference leaves the answer open. Uses only VBA's own settings statements, under the
' application names CalcVbaFb1Probe, CalcVbaFb1Probe2 and names that start with CalcVbaFb1Probe
' (HKCU\Software\VB and VBA Program Settings\CalcVbaFb1Probe*), and removes them at the end:
' the last row must read left=00,00,00,00, and then the answer for the 256-character name
' (55 when Excel cannot make it, as CalcVBA answers).
Private Const A As String = "CalcVbaFb1Probe"

Private Function E() As String
    E = CStr(Err.Number)
    Err.Clear
End Function

' The value under a name, or <gone>; an error is shown as E and its number.
Private Function G(ByVal app As String, ByVal section As String, ByVal key As String) As String
    Dim v As String
    On Error Resume Next
    Err.Clear
    v = GetSetting(app, section, key, "<gone>")
    If Err.Number <> 0 Then v = "E" & Err.Number
    Err.Clear
    G = v
End Function

Private Function Save(ByVal app As String, ByVal section As String, ByVal key As String, ByVal value As String) As String
    On Error Resume Next
    Err.Clear
    SaveSetting app, section, key, value
    Save = E()
End Function

Private Function DelKey(ByVal app As String, ByVal section As String, ByVal key As String) As String
    On Error Resume Next
    Err.Clear
    DeleteSetting app, section, key
    DelKey = E()
End Function

Private Function DelSection(ByVal app As String, ByVal section As String) As String
    On Error Resume Next
    Err.Clear
    DeleteSetting app, section
    DelSection = E()
End Function

Private Function DelApp(ByVal app As String) As String
    On Error Resume Next
    Err.Clear
    DeleteSetting app
    DelApp = E()
End Function

Private Function All(ByVal app As String, ByVal section As String) As String
    Dim g As Variant, i As Long, r As String
    On Error Resume Next
    Err.Clear
    g = GetAllSettings(app, section)
    If Err.Number <> 0 Then
        All = "E" & E()
        Exit Function
    End If
    If Not IsArray(g) Then
        All = TypeName(g)
        Exit Function
    End If
    For i = LBound(g, 1) To UBound(g, 1)
        r = r & g(i, 0) & "=" & g(i, 1) & ";"
    Next
    All = r
End Function

' 1 when a name saved as x is read back as y, else 0 (E and the number for an error).
Private Function Same(ByVal x As String, ByVal y As String) As String
    Dim v As String
    On Error Resume Next
    Err.Clear
    SaveSetting A, "Fold", "k" & x, "1"
    If Err.Number <> 0 Then
        Same = "E" & E()
        Exit Function
    End If
    v = GetSetting(A, "Fold", "k" & y, "0")
    If Err.Number <> 0 Then v = "E" & E()
    DeleteSetting A, "Fold", "k" & x
    Err.Clear
    Same = v
End Function

Private Function Folding() As String
    Dim r As String
    r = Same(ChrW(196), ChrW(228))                      ' A with diaeresis
    r = r & Same(ChrW(1046), ChrW(1078))                ' Cyrillic zhe
    r = r & Same(ChrW(931), ChrW(963))                  ' Greek sigma
    r = r & Same(ChrW(931), ChrW(962))                  ' capital sigma and final sigma
    r = r & Same(ChrW(963), ChrW(962))                  ' sigma and final sigma
    r = r & Same(ChrW(181), ChrW(924))                  ' micro sign and capital mu
    r = r & Same(ChrW(181), ChrW(956))                  ' micro sign and small mu
    r = r & Same(ChrW(255), ChrW(376))                  ' y with diaeresis
    r = r & Same(ChrW(305), "I")                        ' dotless i and I
    r = r & Same(ChrW(305), "i")                        ' dotless i and i
    r = r & Same(ChrW(304), "i")                        ' dotted capital I and i
    r = r & Same(ChrW(383), "S")                        ' long s and S
    r = r & Same(ChrW(223), "SS")                       ' sharp s and SS
    r = r & Same(ChrW(223), ChrW(7838))                 ' sharp s and capital sharp s
    r = r & Same(ChrW(454), ChrW(452))                  ' dz with caron digraph, small and capital
    r = r & Same(ChrW(453), ChrW(452))                  ' its title case and capital
    r = r & Same(ChrW(8490), "k")                       ' Kelvin sign and k
    r = r & Same(ChrW(8491), ChrW(229))                 ' Angstrom sign and a with ring
    r = r & Same(ChrW(1377), ChrW(1329))                ' Armenian ayb
    r = r & Same(ChrW(8560), ChrW(8544))                ' Roman numeral one
    r = r & Same(ChrW(9424), ChrW(9398))                ' circled a
    r = r & Same(ChrW(-191), ChrW(-223))                ' full-width a (FF41, FF21)
    r = r & Same(ChrW(4304), ChrW(7312))                ' Georgian an (10D0, 1C90)
    r = r & Same(ChrW(-21648), ChrW(5024))              ' Cherokee a (AB70, 13A0)
    r = r & Same(ChrW(-10239) & ChrW(-9176), ChrW(-10239) & ChrW(-9216))   ' Deseret long i (surrogates)
    r = r & Same("e" & ChrW(769), ChrW(233))            ' e with a combining acute and e acute
    r = r & Same("a", ChrW(-191))                       ' a and full-width a
    Folding = r
End Function

' Deletes every section the probe can have made, children first, then each application. Each
' application is then proved gone: a new section is saved and the application deleted, which
' only succeeds (00) when no section with a child section is left under it.
Private Function Cleanup() As String
    Dim r As String, n As Variant, app As Variant
    On Error Resume Next
    For Each n In Array("P\C", "P", "E\C", "E", "\Lead", "Lead", "Trail\", "Trail", "Dbl\\In", "Dbl\In", "Dbl\", "Dbl", _
                        "Fwd/In", "Fwd\In", "Fwd", "Sub\S", "Sub", "S\a", "Q\C", "Q", "a\" & String(255, "s"), "a\" & String(256, "s"), "a", "\")
        DeleteSetting A, CStr(n)
    Next
    DeleteSetting A & "\Sub", "S"
    DeleteSetting A & "\Sub"
    DeleteSetting A & "2", "SB\child"
    For Each app In Array(A, A & "2", A & ChrW(214), A & String(255 - Len(A), "p"), A & String(256 - Len(A), "p"))
        DeleteSetting CStr(app)
        Err.Clear
        r = r & Save(CStr(app), "Z", "K", "1") & DelApp(CStr(app)) & ","
    Next
    Cleanup = r
End Function

Public Function Main() As String
    Dim out As String, v As String, long255 As String, long256 As String
    On Error Resume Next
    Cleanup
    out = "settings1"

    ' Names in another case, beyond ASCII.
    out = out & ",caseKey=" & Save(A, "S", ChrW(201) & "key", "1") & ":" & G(A, "S", ChrW(233) & "KEY")
    out = out & ",caseSection=" & Save(A, ChrW(196) & "sec", "K", "2") & ":" & G(A, ChrW(228) & "SEC", "K")
    out = out & ",caseApp=" & Save(A & ChrW(214), "S", "K", "3") & ":" & G(A & ChrW(246), "S", "K")
    out = out & ",caseAll=" & All(A, "s")
    out = out & ",fold=" & Folding()

    ' A section that has a child section.
    out = out & ",parent=" & Save(A, "P", "K", "1") & Save(A, "P\C", "K", "2")
    out = out & ",parentAll=" & All(A, "P") & "|" & All(A, "P\C")
    out = out & ",parentDelete=" & DelSection(A, "P") & ":" & G(A, "P", "K") & ":" & G(A, "P\C", "K")
    out = out & ",parentDeleteAgain=" & DelSection(A, "P") & ":" & G(A, "P", "K") & ":" & G(A, "P\C", "K")
    out = out & ",parentSaveAgain=" & Save(A, "P", "K", "3") & ":" & G(A, "P", "K") & ":" & G(A, "P\C", "K")
    out = out & ",childDelete=" & DelSection(A, "P\C") & ":" & G(A, "P", "K") & ":" & G(A, "P\C", "K")
    out = out & ",parentDeleteLast=" & DelSection(A, "P") & ":" & G(A, "P", "K")
    out = out & ",emptyParent=" & Save(A, "E\C", "K", "2") & ":" & All(A, "E") & ":" & G(A, "E", "K")
    out = out & ",emptyParentKey=" & DelKey(A, "E", "K")
    out = out & ",emptyParentDelete=" & DelSection(A, "E") & ":" & G(A, "E\C", "K")
    out = out & ",emptyParentChild=" & DelSection(A, "E\C") & ":" & DelSection(A, "E") & ":" & DelSection(A, "E")

    ' Backslashes and slashes in names.
    out = out & ",leadSlash=" & Save(A, "\Lead", "K", "1") & ":" & G(A, "Lead", "K") & ":" & G(A, "\Lead", "K")
    out = out & ",trailSlash=" & Save(A, "Trail\", "K", "1") & ":" & G(A, "Trail", "K") & ":" & G(A, "Trail\", "K")
    out = out & ",doubleSlash=" & Save(A, "Dbl\\In", "K", "1") & ":" & G(A, "Dbl\In", "K") & ":" & G(A, "Dbl\\In", "K")
    out = out & ",forwardSlash=" & Save(A, "Fwd/In", "K", "1") & ":" & G(A, "Fwd\In", "K") & ":" & G(A, "Fwd/In", "K")
    out = out & ",appSlash=" & Save(A & "\Sub", "S", "K", "1") & ":" & G(A, "Sub\S", "K") & ":" & G(A & "\Sub", "S", "K")
    out = out & ",keySlash=" & Save(A, "S", "a\b", "1") & ":" & G(A, "S", "a\b") & ":" & G(A, "S\a", "b")
    out = out & ",onlySlash=" & Save(A, "\", "K", "1") & ":" & G(A, "\", "K")
    out = out & ",spaces=" & Save(A, " Sp ", " k ", "1") & ":" & G(A, "Sp", "k") & ":" & G(A, " Sp ", " k ")

    ' Empty names on the reading side.
    out = out & ",emptyRead=" & G(A, "", "K") & ":" & G(A, "S", "") & ":" & G("", "S", "K")
    out = out & ",emptyDelete=" & DelApp("") & ":" & DelSection(A, "") & ":" & DelKey(A, "S", "")

    ' Registry name lengths: a key name of 255 and 256, a value name of 16383 and 16384.
    long255 = A & String(255 - Len(A), "p")
    long256 = A & String(256 - Len(A), "p")
    out = out & ",section255=" & Save(A, String(255, "s"), "K", "v") & ":" & G(A, String(255, "s"), "K")
    out = out & ",section256=" & Save(A, String(256, "s"), "K", "v") & ":" & G(A, String(256, "s"), "K")
    out = out & ",nested255=" & Save(A, "a\" & String(255, "s"), "K", "v") & ":" & G(A, "a\" & String(255, "s"), "K")
    out = out & ",nested256=" & Save(A, "a\" & String(256, "s"), "K", "v") & ":" & G(A, "a\" & String(256, "s"), "K")
    out = out & ",app255=" & Save(long255, "S", "K", "v") & ":" & G(long255, "S", "K")
    out = out & ",app256=" & Save(long256, "S", "K", "v") & ":" & G(long256, "S", "K")
    out = out & ",key16383=" & Save(A, "S", String(16383, "k"), "v") & ":" & G(A, "S", String(16383, "k"))
    out = out & ",key16384=" & Save(A, "S", String(16384, "k"), "v") & ":" & G(A, "S", String(16384, "k"))
    out = out & ",longDelete=" & DelSection(A, String(255, "s")) & ":" & DelSection(A, String(256, "s")) & ":" & DelKey(A, "S", String(16383, "k")) & ":" & DelKey(A, "S", String(16384, "k"))
    out = out & ",value100000=" & Save(A, "S", "big", String(100000, "x")) & ":" & Len(G(A, "S", "big"))

    ' A NUL character in a value and in a name.
    out = out & ",nulValue=" & Save(A, "S", "nul", "a" & vbNullChar & "b")
    v = G(A, "S", "nul")
    out = out & ":" & Len(v) & ":" & AscW(Mid$(v & "###", 2, 1)) & ":" & AscW(Mid$(v & "###", 3, 1))
    out = out & ",nulKey=" & Save(A, "S", "n" & vbNullChar & "z", "1") & ":" & G(A, "S", "n") & ":" & G(A, "S", "n" & vbNullChar & "z") & ":" & G(A, "S", "n" & vbNullChar & "y")
    out = out & ",nulSection=" & Save(A, "N" & vbNullChar & "z", "K", "1") & ":" & G(A, "N", "K") & ":" & G(A, "N" & vbNullChar & "z", "K")
    out = out & ",nulApp=" & Save(A & vbNullChar & "z", "NA", "K", "1") & ":" & G(A, "NA", "K")

    ' GetAllSettings: order after a delete and a new value, a rewrite in another case, twelve names.
    out = out & ",childOnlyAll=" & Save(A, "Q\C", "K", "2") & ":" & All(A, "Q")
    out = out & ",order=" & Save(A, "O", "b", "1") & Save(A, "O", "a", "2") & Save(A, "O", "c", "3") & DelKey(A, "O", "b") & Save(A, "O", "b", "4") & Save(A, "O", "A", "5") & ":" & All(A, "O")
    out = out & ",order12=" & Save(A, "T", "k10", "") & Save(A, "T", "k2", "") & Save(A, "T", "K1", "") & Save(A, "T", "z", "") & Save(A, "T", "_u", "") & Save(A, "T", "9", "") _
        & Save(A, "T", "B", "") & Save(A, "T", "a", "") & Save(A, "T", "k3", "") & Save(A, "T", "!", "") & Save(A, "T", "Y", "") & Save(A, "T", "k1", "x") & ":" & All(A, "T")

    ' DeleteSetting of an application whose sections are S_a, SB (with a child and a value) and SZ:
    ' which sections go before the error, and whether SB keeps its value.
    out = out & ",appOrder=" & Save(A & "2", "S_a", "K", "1") & Save(A & "2", "SB", "K", "2") & Save(A & "2", "SB\child", "K", "3") & Save(A & "2", "SZ", "K", "4")
    out = out & ":" & DelApp(A & "2") & ":" & G(A & "2", "S_a", "K") & ":" & G(A & "2", "SB", "K") & ":" & G(A & "2", "SB\child", "K") & ":" & G(A & "2", "SZ", "K")
    out = out & ":" & DelSection(A & "2", "SB\child") & ":" & DelApp(A & "2") & ":" & DelApp(A & "2")

    out = out & ",left=" & Cleanup()
    Main = out
End Function
