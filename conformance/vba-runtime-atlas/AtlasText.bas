Attribute VB_Name = "AtlasText"
Option Explicit
Option Compare Text
' VBA runtime atlas (dc-759hh.5): the calls whose answer depends on Option Compare Text. AtlasProbe
' calls these for the rows "LikeText", "=Text", "<Text" and "InStrText".

Public Function LikeText(a As Variant, b As Variant) As Variant
    LikeText = (a Like b)
End Function

Public Function EqualText(a As Variant, b As Variant) As Variant
    EqualText = (a = b)
End Function

Public Function LessText(a As Variant, b As Variant) As Variant
    LessText = (a < b)
End Function

Public Function InStrText(a As Variant, b As Variant) As Variant
    InStrText = InStr(a, b)
End Function
