VERSION 1.0 CLASS
BEGIN
  MultiUse = -1
END
Attribute VB_Name = "Setter"
Attribute VB_GlobalNameSpace = False
Attribute VB_Creatable = False
Attribute VB_PredeclaredId = False
Attribute VB_Exposed = False
Option Explicit

Public Sub Change(ByRef v As Variant)
    v = "longer"
End Sub

Public Sub ChangeText(ByRef s As String)
    s = "longer"
End Sub
