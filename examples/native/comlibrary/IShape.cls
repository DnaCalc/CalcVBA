VERSION 1.0 CLASS
BEGIN
  MultiUse = -1
END
Attribute VB_Name = "IShape"
Attribute VB_Creatable = False
Attribute VB_Exposed = True
Option Explicit
Public Function Area() As Double
End Function
Public Function Grow(ByVal factor As Double) As Double
End Function
Public Property Get Label() As String
End Property
Public Property Let Label(ByVal text As String)
End Property
Public Function Larger(ByVal other As IShape) As Boolean
End Function
