Attribute VB_Name = "Pricing"
Option Explicit

Public Const VatRate As Double = 0.2


' The price of one line, before VAT.
Public Function LinePrice(ByVal quantity As Long, ByVal unitPrice As Currency) As Currency
    LinePrice = quantity * unitPrice
End Function

' A net amount with VAT added.
Public Function WithVat(ByVal net As Currency) As Currency
    WithVat = net * (1 + VatRate)
End Function
