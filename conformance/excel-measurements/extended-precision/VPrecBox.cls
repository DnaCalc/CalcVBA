Option Explicit
Public Amount As Double
Private mTotal As Double
Private kA As Double
Private kB As Double
Private kAB As Double

Private Sub Class_Initialize()
    kA = Made("3FFD2231", "571A0B95")
    kB = Made("3FF9B05B", "FD7C52AB")
    kAB = Made("40076346", "5B6F3DD9")
End Sub

Public Property Get Total() As Double
    Total = mTotal
End Property
Public Property Let Total(ByVal x As Double)
    mTotal = x
End Property
Public Property Get Product() As Double
    Product = kA * kB
End Property
Public Property Get Unit() As Double
    Unit = 1
End Property
Public Function Less(ByVal x As Double) As Double
    Less = x - kAB
End Function
