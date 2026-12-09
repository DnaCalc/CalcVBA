VERSION 1.0 CLASS
BEGIN
  MultiUse = -1
END
Attribute VB_Name = "Entry"
Attribute VB_Creatable = False
Attribute VB_Exposed = True
Option Explicit
Private posted As Long
Private holder As Account
Friend Sub Record(ByVal owner As Account, ByVal amount As Long)
    Set holder = owner
    posted = amount
End Sub
Public Property Get Amount() As Long
    Amount = posted
End Property
Public Property Get Owner() As Account
    Set Owner = holder
End Property
