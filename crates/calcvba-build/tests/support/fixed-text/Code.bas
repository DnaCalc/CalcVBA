Attribute VB_Name = "Code"
Option Explicit
' Does a change made through a ByRef Variant parameter reach a fixed-length string?
' Answers returns one line per question: name, tab, what was seen. Nothing in the workbook changes.
Private Type Part
    Code As String * 4
    Count As Long
End Type
Private out As String
Private kept As String * 4

Private Sub Note(ByVal what As String, ByVal seen As String)
    out = out & what & vbTab & Replace(seen, vbNullChar, "~") & vbLf
End Sub

Private Sub SetTo(ByRef v As Variant, ByVal value As Variant)
    v = value
End Sub

Private Sub SetText(ByRef s As String, ByVal value As String)
    s = value
End Sub

Private Function Inside(ByRef v As Variant) As String
    Inside = TypeName(v) & " " & VarType(v) & " " & Len(v)
End Function

Private Sub HandOn(ByRef v As Variant, ByVal value As Variant)
    SetTo v, value
End Sub

Private Sub WhileInside(ByRef v As Variant)
    v = "new"
    Note "module variable, seen inside the call", "[" & kept & "] parameter [" & v & "]"
End Sub

Private Sub Twice(ByRef a As Variant, ByRef b As Variant)
    a = a + 1
    b = b + 1
End Sub

Private Sub SetAndFail(ByRef v As Variant)
    v = "new"
    Err.Raise 1000
End Sub

Public Function Answers() As String
    Dim f As String * 4, a(1 To 2) As String * 4, p As Part, q(1 To 2) As Part
    Dim n As Long, ns(1 To 2) As Long, t As String, o As Object
    out = ""
    Set o = New Setter

    f = "ab": Note "inside: variable", Inside(f)
    a(1) = "ab": Note "inside: element", Inside(a(1))
    p.Code = "ab": Note "inside: field", Inside(p.Code)

    f = "ab": SetText f, "longer": Note "ByRef String: variable", "[" & f & "]"
    a(1) = "ab": SetText a(1), "longer": Note "ByRef String: element", "[" & a(1) & "]"
    p.Code = "ab": SetText p.Code, "longer": Note "ByRef String: field", "[" & p.Code & "]"

    t = "ab": SetTo t, "longer": Note "ByRef Variant: ordinary string", "[" & t & "]"
    f = "ab": SetTo f, "longer": Note "ByRef Variant: variable, longer text", "[" & f & "]"
    f = "ab": SetTo f, "x": Note "ByRef Variant: variable, shorter text", "[" & f & "]"
    f = "ab": SetTo f, 12: Note "ByRef Variant: variable, a number", "[" & f & "]"
    a(1) = "ab": SetTo a(1), "longer": Note "ByRef Variant: element", "[" & a(1) & "] [" & a(2) & "]"
    p.Code = "ab": p.Count = 7: SetTo p.Code, "longer": Note "ByRef Variant: field", "[" & p.Code & "] " & p.Count
    q(2).Code = "ab": SetTo q(2).Code, "longer": Note "ByRef Variant: field of an element", "[" & q(2).Code & "]"
    f = "ab": HandOn f, "longer": Note "ByRef Variant: handed on", "[" & f & "]"
    f = "ab": o.Change f: Note "ByRef Variant: late call", "[" & f & "]"
    f = "ab": o.ChangeText f: Note "ByRef String: late call", "[" & f & "]"

    kept = "ab": WhileInside kept: Note "module variable, after the call", "[" & kept & "]"

    On Error Resume Next
    f = "ab": SetAndFail f
    Note "ByRef Variant: callee ends with an error", Err.Number & " [" & f & "]": Err.Clear
    f = "ab": SetTo f, Null
    Note "ByRef Variant: variable, Null", Err.Number & " [" & f & "]": Err.Clear
    On Error GoTo 0

    n = 1: Twice n, n: Note "twice: Long variable", CStr(n)
    ns(1) = 1: Twice ns(1), ns(1): Note "twice: Long element", CStr(ns(1))
    p.Count = 1: Twice p.Count, p.Count: Note "twice: Long field", CStr(p.Count)
    Answers = out
End Function

Public Sub Main()
    Dim line
    For Each line In Split(Answers(), vbLf)
        If Len(line) > 0 Then Debug.Print line
    Next
End Sub
