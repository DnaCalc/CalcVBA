Option Explicit
Public r As Variant
Private Function Caught() As String
 If Err.Number = 0 Then Caught = "done" Else Caught = "error " & Err.Number & " " & Err.Description
End Function
Private Sub Say(ByVal what As String, ByVal answer As String)
 r = r & what & vbTab & answer & vbLf
End Sub
Private Sub Cases(ByVal what As String, ByVal v As Variant)
 Dim one As Variant, words As Variant, told As String, n As Long, s As String
 one = 1: words = "1"
 On Error Resume Next
 told = "?": Select Case v
 Case 1: told = "yes"
 Case Else: told = "no"
 End Select
 If Err.Number <> 0 Then told = Caught()
 Say what & ", Case 1", told: Err.Clear
 told = IIf(v = 1, "yes", "no"): If Err.Number <> 0 Then told = Caught()
 Say what & " = 1", told: Err.Clear
 told = "?": Select Case v
 Case 1 To 3: told = "yes"
 Case Else: told = "no"
 End Select
 If Err.Number <> 0 Then told = Caught()
 Say what & ", Case 1 To 3", told: Err.Clear
 told = "?": Select Case v
 Case Is > 0: told = "yes"
 Case Else: told = "no"
 End Select
 If Err.Number <> 0 Then told = Caught()
 Say what & ", Case Is > 0", told: Err.Clear
 told = IIf(v > 0, "yes", "no"): If Err.Number <> 0 Then told = Caught()
 Say what & " > 0", told: Err.Clear
 told = "?": Select Case v
 Case one: told = "yes"
 Case Else: told = "no"
 End Select
 If Err.Number <> 0 Then told = Caught()
 Say what & ", Case Variant 1", told: Err.Clear
 told = "?": Select Case v
 Case "1": told = "yes"
 Case Else: told = "no"
 End Select
 If Err.Number <> 0 Then told = Caught()
 Say what & ", Case ""1""", told: Err.Clear
 told = "?": Select Case v
 Case True: told = "yes"
 Case Else: told = "no"
 End Select
 If Err.Number <> 0 Then told = Caught()
 Say what & ", Case True", told: Err.Clear
 told = "?": Select Case v
 Case #1/1/2000#: told = "yes"
 Case Else: told = "no"
 End Select
 If Err.Number <> 0 Then told = Caught()
 Say what & ", Case date", told: Err.Clear
 told = "?": Select Case 1
 Case v: told = "yes"
 Case Else: told = "no"
 End Select
 If Err.Number <> 0 Then told = Caught()
 Say "1, Case " & what, told: Err.Clear
 told = "?": Select Case True
 Case v: told = "yes"
 Case Else: told = "no"
 End Select
 If Err.Number <> 0 Then told = Caught()
 Say "True, Case " & what, told: Err.Clear
End Sub
Public Sub Main()
 Cases "text 1", "1": Cases "number 1", 1: Cases "text 2.5", "2.5": Cases "text abc", "abc": Cases "empty text", ""
 Cases "Empty", Empty: Cases "Null", Null: Cases "True", True: Cases "text True", "True": Cases "date", #1/1/2000#
 Cases "text date", "1/1/2000": Cases "Double 1", 1#: Cases "error", CVErr(2042)
End Sub
