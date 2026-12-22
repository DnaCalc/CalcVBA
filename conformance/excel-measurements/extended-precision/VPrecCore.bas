Attribute VB_Name = "VPrecCore"
Option Explicit
' Operands and helpers of the extended-precision questions (dc-77u9b). Written by gen.py.
Public Type TRec
    x As Double
    y As Double
    w As Double
End Type
Private Type TDouble
    v As Double
End Type
Private Type TWords
    lo As Long
    hi As Long
End Type
Public gOut As String

Public Function Made(ByVal hi As String, ByVal lo As String) As Double
    Dim w As TWords, d As TDouble
    w.hi = CLng("&H" & hi)
    w.lo = CLng("&H" & lo)
    LSet d = w
    Made = d.v
End Function

Public Function Bits(ByVal x As Double) As String
    Dim w As TWords, d As TDouble
    d.v = x
    LSet w = d
    Bits = Right$("0000000" & Hex$(w.hi), 8) & Right$("0000000" & Hex$(w.lo), 8)
End Function

Public Function Dot(ByVal t As String) As String
    Dot = Replace(t, ",", ".")
End Function

Public Sub Reply(ByVal id As String, ByVal text As String)
    gOut = gOut & id & vbTab & text & vbLf
End Sub
