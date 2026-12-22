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
