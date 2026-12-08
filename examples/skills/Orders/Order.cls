VERSION 1.0 CLASS
BEGIN
  MultiUse = -1  'True
END
Attribute VB_Name = "Order"
Attribute VB_GlobalNameSpace = False
Attribute VB_Creatable = False
Attribute VB_PredeclaredId = False
Attribute VB_Exposed = False
Option Explicit

Private mNet As Currency
Private mLines As Long

Public Sub AddLine(ByVal item As String, ByVal quantity As Long, ByVal unitPrice As Currency)
    mNet = mNet + LinePrice(quantity, unitPrice)
    mLines = mLines + 1
End Sub

Public Property Get LineCount() As Long
    LineCount = mLines
End Property

Public Property Get Total() As Currency
    Total = WithVat(mNet)
End Property
