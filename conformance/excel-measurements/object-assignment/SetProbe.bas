Attribute VB_Name = "SetProbe"
Option Explicit
' dc-17aqo.2 (vdiff1): error numbers the two CalcVBA engines disagreed on, or agree on without
' an Excel record. Each line of the result is  name=error number  (0 for none).
Private report As String

Private Sub Note(ByVal name As String)
    report = report & name & "=" & Err.Number & vbLf
    Err.Clear
End Sub

Private Function Source(ByVal kind As Long) As Variant
    Select Case kind
        Case 0: Source = Empty
        Case 1: Source = Null
        Case 2: Source = 5
        Case 3: Source = "a"
        Case 4: Source = Array(1, 2)
        Case 5: Set Source = Nothing
    End Select
End Function

Public Function RunSetProbe() As String
    Dim k As Long, v As Variant, o As Object, c As Collection, z As Variant, r As Range
    Dim t As SetTarget, late As Object, item As Variant
    report = ""
    On Error Resume Next
    For k = 0 To 5
        If k = 5 Then Set v = Nothing Else v = Source(k)
        Set o = v: Note "object" & k
        Set c = v: Note "collection" & k
        Set z = v: Note "variant" & k
        Set r = v: Note "range" & k
        Set t = New SetTarget
        t.SetField v: Note "field" & k
        t.SetVariantField v: Note "variantfield" & k
        Set t.AnyValue = v: Note "propertysetvariant" & k
        Set t.AnyObject = v: Note "propertysetobject" & k
        Set late = t
        Set late.AnyValue = v: Note "latepropertyset" & k
    Next
    ' For Each over Nothing, by declared type.
    Set o = Nothing: Set c = Nothing: Set z = Nothing
    For Each item In o: Next
    Note "foreachobject"
    For Each item In c: Next
    Note "foreachcollection"
    For Each item In z: Next
    Note "foreachvariant"
    z = Empty
    For Each item In z: Next
    Note "foreachempty"
    ' An object assigned without Set to a Property Let whose value is an object.
    Set r = ThisWorkbook.Worksheets(1).Range("B2")
    r.Value = 7
    Set t = New SetTarget
    t.Cell = r: Note "letrange"
    report = report & "letrangevalue=" & t.Kind & vbLf
    t.Thing = r: Note "letobject"
    report = report & "letobjectvalue=" & t.Kind & vbLf
    t.Whole = r: Note "letvariant"
    report = report & "letvariantvalue=" & t.Kind & vbLf
    Set late = t
    late.Cell = r: Note "lateletrange"
    report = report & "lateletrangevalue=" & t.Kind & vbLf
    RunSetProbe = report
End Function
