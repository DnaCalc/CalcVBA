VERSION 1.0 CLASS
BEGIN
  MultiUse = -1  'True
END
Attribute VB_Name = "B_Part"
Attribute VB_GlobalNameSpace = False
Attribute VB_Creatable = False
Attribute VB_PredeclaredId = False
Attribute VB_Exposed = False
Option Explicit
Implements B_IPart
Private mCore As B_Core

Private Sub Class_Initialize()
    Set mCore = New B_Core
End Sub

Public Property Get Core() As B_Core
    Set Core = mCore
End Property

Private Property Get B_IPart_Core() As B_Core
    Set B_IPart_Core = mCore
End Property
