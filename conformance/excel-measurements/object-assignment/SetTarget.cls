VERSION 1.0 CLASS
BEGIN
  MultiUse = -1  'True
END
Attribute VB_Name = "SetTarget"
Attribute VB_GlobalNameSpace = False
Attribute VB_Creatable = False
Attribute VB_PredeclaredId = False
Attribute VB_Exposed = False
Option Explicit
Private held As Collection
Private heldVariant As Variant
Public Kind As String

Public Sub SetField(v As Variant)
    Set held = v
End Sub
Public Sub SetVariantField(v As Variant)
    Set heldVariant = v
End Sub
Public Property Set AnyValue(v As Variant)
End Property
Public Property Set AnyObject(v As Object)
End Property
Public Property Let Cell(v As Range)
    Kind = TypeName(v)
End Property
Public Property Let Thing(v As Object)
    Kind = TypeName(v)
End Property
Public Property Let Whole(v As Variant)
    Kind = TypeName(v)
End Property
