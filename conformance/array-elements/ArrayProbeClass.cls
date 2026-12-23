VERSION 1.0 CLASS
BEGIN
  MultiUse = -1  'True
END
Attribute VB_Name = "ArrayProbeClass"
Attribute VB_GlobalNameSpace = False
Attribute VB_Creatable = False
Attribute VB_PredeclaredId = False
Attribute VB_Exposed = False
Option Explicit
Private Type Rec
    n As Long
    s As String
End Type
Private own() As Long
Private recs() As Rec
Private texts() As String * 3
Private log_ As String

Private Sub Note(ByVal text As String)
    log_ = log_ & text & vbLf
End Sub

Private Sub Resize(x As Long)
    On Error Resume Next
    x = 5
    ReDim Preserve own(9)
    Note "class Preserve: " & Err.Number: Err.Clear
    ReDim own(9)
    Note "class ReDim: " & Err.Number: Err.Clear
    Erase own
    Note "class Erase: " & Err.Number
End Sub

Public Function LockTest() As String
    On Error Resume Next
    ReDim own(3)
    Resize own(1)
    Note "class: " & UBound(own) & " " & own(1): Err.Clear
    Erase recs: Note "Erase records never dimensioned: " & Err.Number: Err.Clear
    ReDim recs(2): recs(1).n = 4: Note "records: " & recs(1).n & " " & Err.Number: Err.Clear
    Erase recs: Note "Erase records: " & Err.Number: Err.Clear
    ReDim texts(2): Note "texts: " & Len(texts(1)) & " " & Err.Number
    LockTest = log_
End Function
