VERSION 1.0 CLASS
BEGIN
  MultiUse = -1
END
Attribute VB_Name = "Square"
Attribute VB_Creatable = True
Attribute VB_Exposed = True
Option Explicit
Implements IShape
Private edge As Double
Private title As String
Private Sub Class_Initialize()
    edge = 3
    title = "square"
End Sub
Public Property Get Side() As Double
    Side = edge
End Property
Public Property Let Side(ByVal length As Double)
    edge = length
End Property
Public Function Shape() As IShape
    Set Shape = Me
End Function
Public Function Same(ByVal other As Object) As Boolean
    Same = other Is Me
End Function
Private Function IShape_Area() As Double
    IShape_Area = edge * edge
End Function
Private Function IShape_Grow(ByVal factor As Double) As Double
    edge = edge * factor
    IShape_Grow = IShape_Area()
End Function
Private Property Get IShape_Label() As String
    IShape_Label = title & " " & CStr(edge)
End Property
Private Property Let IShape_Label(ByVal text As String)
    title = text
End Property
Private Function IShape_Larger(ByVal other As IShape) As Boolean
    IShape_Larger = IShape_Area() > other.Area()
End Function
