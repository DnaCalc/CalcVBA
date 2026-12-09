VERSION 1.0 CLASS
BEGIN
  MultiUse = -1
END
Attribute VB_Name = "Account"
Attribute VB_Creatable = True
Attribute VB_Exposed = True
Option Explicit
Private balance As Long
Private label As String
Private Sub Class_Initialize()
    balance = 10
    Opened = Opened + 1
End Sub
Private Sub Class_Terminate()
    Closed = Closed + 1
End Sub
Public Function Add(ByVal left As Long, ByVal right As Long) As Long
    balance = balance + left + right
    Add = balance
End Function
Public Function Echo(ByVal text As String) As String
    Echo = text & ":" & CStr(balance)
End Function
Public Function Exchange(ByRef value As Long) As Long
    Exchange = value
    value = balance
    balance = balance + 1
End Function
Public Property Get Value() As Long
    Value = balance
End Property
Public Property Let Value(ByVal value As Long)
    balance = value
End Property
Public Function Ratio(ByVal numerator As Double, ByVal denominator As Double) As Double
    Ratio = numerator / denominator
End Function
Public Function Fail() As Long
    Err.Raise 513, "Ledger", "compiled failure"
End Function
Public Function Describe(Optional ByVal note As Variant) As Variant
    If IsMissing(note) Then
        Describe = "none"
    Else
        Describe = TypeName(note) & ":" & CStr(note)
    End If
End Function
Public Sub Rename(ByRef name As String)
    label = name
    name = UCase$(name) & "!"
End Sub
Public Function Flag(ByVal state As Boolean) As Boolean
    Flag = Not state
End Function
Public Function OpenCount() As Long
    OpenCount = Opened - Closed
End Function
