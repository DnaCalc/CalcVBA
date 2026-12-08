Attribute VB_Name = "Main"
Option Explicit

' Builds two orders and prints their totals.
Public Sub Main()
    Dim first As Order
    Set first = New Order
    first.AddLine "Pens", 3, 1.5
    first.AddLine "Paper", 1, 4.25
    Debug.Print "First order: "; FormatTotal(first.Total)

    Dim second As New Order
    second.AddLine "Stapler", 1, 12
    Debug.Print "Second order: "; FormatTotal(second.Total)
End Sub

Private Function FormatTotal(ByVal amount As Currency) As String
    FormatTotal = Format$(amount, "0.00")
End Function
