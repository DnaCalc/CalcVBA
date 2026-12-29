VERSION 1.0 CLASS
BEGIN
  MultiUse = -1
END
Attribute VB_Name = "Rec"
Attribute VB_GlobalNameSpace = False
Attribute VB_Creatable = False
Attribute VB_PredeclaredId = False
Attribute VB_Exposed = False
Public Tag As Long
Public Function Take(v As Variant, ByVal x As Variant) As String
    Take = TypeName(v)
    v = x
End Function
Public Property Get P(v As Variant) As String
    v = v & "1"
    P = TypeName(v)
End Property
