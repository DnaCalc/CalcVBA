Option Explicit
Public Function Say(ByVal c As String, ByVal x As Double) As Double
    gLog = gLog & c: Say = x
End Function
Public Property Get Unit() As Double
    gLog = gLog & "u": Unit = 1
End Property
Public Property Get Bump() As Double
    gX = gX + 1: Bump = 10
End Property
Public Property Let Unit(ByVal x As Double)
    gLog = gLog & "U"
End Property
Public Property Get Item(ByVal i As Long) As Double
    Item = i
End Property
Public Property Let Item(ByVal i As Long, ByVal x As Double)
    gLog = gLog & "I"
End Property
Public Sub Take(ByVal x As Double, ByVal y As Double)
    gLog = gLog & "X"
End Sub
Public Function Two(ByVal x As Double, ByVal y As Double) As Double
    Two = x + y
End Function
Public Function TwoR(ByRef x As Double, ByRef y As Double) As Double
    gLog = gLog & "X": TwoR = x + y
End Function
