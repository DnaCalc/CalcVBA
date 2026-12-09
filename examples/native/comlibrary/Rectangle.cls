VERSION 1.0 CLASS
BEGIN
  MultiUse = -1
END
Attribute VB_Name = "Rectangle"
Attribute VB_Creatable = True
Attribute VB_Exposed = True
Option Explicit
Implements IShape
Public Width As Double
Public Height As Double
Private title As String
Private Sub Class_Initialize()
    Width = 2
    Height = 5
    title = "rectangle"
End Sub
Private Function IShape_Area() As Double
    IShape_Area = Width * Height
End Function
Private Function IShape_Grow(ByVal factor As Double) As Double
    Width = Width * factor
    IShape_Grow = IShape_Area()
End Function
Private Property Get IShape_Label() As String
    IShape_Label = title & " " & CStr(Width) & "x" & CStr(Height)
End Property
Private Property Let IShape_Label(ByVal text As String)
    title = text
End Property
Private Function IShape_Larger(ByVal other As IShape) As Boolean
    IShape_Larger = IShape_Area() > other.Area()
End Function
