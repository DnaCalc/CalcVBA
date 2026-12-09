Attribute VB_Name = "P_LcidSweep"
Option Explicit
Option Compare Binary
' Which locale IDs InStr's compare argument finds two-letter characters with, beyond P_SearchLcid
' (dc-q6brh.6). Case k asks every locale of language k (its sublanguages 0 to 63), case 151 some
' alternate sorts. The answer lists the locales that find any, each with a letter for what it finds.
' Not yet measured.
Private Const N As Long = 151

Private Function Finds(ByVal lcid As Long) As String
    Dim s As String
    On Error GoTo fail
    If InStr(1, ChrW(&HDF), "ss", lcid) > 0 Then s = s & "s"
    If InStr(1, ChrW(&HE6), "ae", lcid) > 0 Then s = s & "a"
    If InStr(1, ChrW(&H153), "oe", lcid) > 0 Then s = s & "o"
    If InStr(1, ChrW(&HFE), "th", lcid) > 0 Then s = s & "t"
    If InStr(1, ChrW(&HF0), "d", lcid) > 0 Then s = s & "d"          ' eth
    If InStr(1, ChrW(&HE4), "ae", lcid) > 0 Then s = s & "A"         ' a with diaeresis
    If InStr(1, ChrW(&HF6), "oe", lcid) > 0 Then s = s & "O"         ' o with diaeresis
    If InStr(1, ChrW(&HFC), "ue", lcid) > 0 Then s = s & "U"         ' u with diaeresis
    If InStr(1, ChrW(&HF8), "oe", lcid) > 0 Then s = s & "E"         ' o with stroke
    If InStr(1, ChrW(&HE5), "aa", lcid) > 0 Then s = s & "R"         ' a with ring
    If InStr(1, ChrW(&H142), "l", lcid) > 0 Then s = s & "L"         ' l with stroke
    If InStr(1, ChrW(&H2026), "...", lcid) > 0 Then s = s & "."      ' ellipsis
    If InStr(1, ChrW(&HBD), "1/2", lcid) > 0 Then s = s & "2"        ' one half
    If InStr(1, ChrW(&H2122), "tm", lcid) > 0 Then s = s & "m"       ' trade mark
    If InStr(1, "ach", "c", lcid) = 0 Then s = s & "C"               ' ch as one letter
    If InStr(1, "all", "l", lcid) = 0 Then s = s & "l"               ' ll as one letter
    If InStr(1, ChrW(&H212A), "k", lcid) > 0 Then s = s & "K"        ' kelvin sign
    If InStr(1, "A" & ChrW(&H308), ChrW(&HC4), lcid) > 0 Then s = s & "+" ' combining diaeresis
    If InStr(1, "i", "I", lcid) = 0 Then s = s & "i"                 ' Turkish i
    Finds = s
    Exit Function
fail:
    Finds = ""
End Function

Private Function Listed(ByVal lcid As Long) As String
    Dim s As String
    s = Finds(lcid)
    If Len(s) > 0 Then Listed = Right$("0000" & Hex$(lcid), 5) & s & " "
End Function

Private Function T(ByVal k As Long) As String
    Dim v As Variant, s As String, i As Long
    On Error GoTo fail
    If k <= 150 Then
        For i = 0 To 63
            s = s & Listed(i * 1024 + k)
        Next
    Else
        For i = 1 To 5
            s = s & Listed(i * 65536 + &H407) & Listed(i * 65536 + &H40E) & Listed(i * 65536 + &H411)
        Next
    End If
    v = s
    T = "LcidSweep." & k & "=" & Sh(v)
    Exit Function
fail:
    T = "LcidSweep." & k & "=ERR" & Err.Number
End Function

Public Function Run() As String
    Dim k As Long, s As String
    For k = 1 To N
        s = s & T(k) & vbLf
    Next
    Run = s
End Function
