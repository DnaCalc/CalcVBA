VERSION 1.0 CLASS
BEGIN
  MultiUse = -1  'True
END
Attribute VB_Name = "B_Core"
Attribute VB_GlobalNameSpace = False
Attribute VB_Creatable = False
Attribute VB_PredeclaredId = False
Attribute VB_Exposed = False
Option Explicit
' The state of one part of a form: small properties over fields, as form libraries have them.
Private mName As String
Private mParent As Object
Private mTag As Variant
Private mLeft As Double

Public Sub Start(ByVal PartName As String, ByVal Container As Object, ByVal X As Double)
    mName = PartName
    Set mParent = Container
    mLeft = X
    mTag = PartName & "!"
End Sub

Public Property Get Name() As String
    Name = mName
End Property

Public Property Get Parent() As Object
    Set Parent = mParent
End Property

Public Property Get Tag() As Variant
    Tag = mTag
End Property

Public Property Get Left() As Double
    Left = mLeft
End Property
