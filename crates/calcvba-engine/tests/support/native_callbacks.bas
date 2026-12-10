Attribute VB_Name = "NativeCallbackProbe"
Option Explicit

Private Declare PtrSafe Sub NativeSort Lib "NAT1_LIBRARY" Alias "ProbeSort" (ByRef first As Long, ByVal length As Long, ByVal compare As LongPtr)
Private Declare PtrSafe Function NativeRead Lib "NAT1_LIBRARY" Alias "ProbeReadLong" (ByVal address As LongPtr) As Long
Private Declare PtrSafe Function NativeEnumerate Lib "NAT1_LIBRARY" Alias "ProbeEnumerate" (ByVal visit As LongPtr, ByVal context As LongPtr) As Long
Private Declare PtrSafe Function NativeFault Lib "NAT1_LIBRARY" Alias "ProbeFault" (ByVal visit As LongPtr) As Long

Public result As String
Private visited As String
Private faultVisits As String

Private Function CompareItems(ByVal leftAddress As LongPtr, ByVal rightAddress As LongPtr) As Long
    CompareItems = Sgn(NativeRead(leftAddress) - NativeRead(rightAddress))
End Function

Private Function VisitItem(ByVal item As Long, ByVal context As LongPtr) As Long
    visited = visited & CStr(item) & ":" & CStr(context) & ";"
    If item < 0 Then VisitItem = 1
End Function

Private Function FaultInsideHandler(ByVal item As Long, ByVal context As LongPtr) As Long
    On Error Resume Next
    Err.Raise item
    FaultInsideHandler = Err.Number
End Function

Private Function UnhandledFault(ByVal item As Long, ByVal context As LongPtr) As Long
    faultVisits = faultVisits & CStr(item) & ";"
    If item = -1 Then Err.Raise 17
    UnhandledFault = 1
End Function

Public Sub Main()
    Dim data(1 To 4) As Long, count As Long, code As Long, unhandled As Long
    data(1) = 4: data(2) = -2: data(3) = 4: data(4) = 1
    NativeSort data(1), 4, AddressOf CompareItems
    count = NativeEnumerate(AddressOf VisitItem, 4294967303^)
    code = NativeFault(AddressOf FaultInsideHandler)
    On Error Resume Next
    unhandled = 55
    unhandled = NativeEnumerate(AddressOf UnhandledFault, 0)
    result = CStr(data(1)) & "," & CStr(data(2)) & "," & CStr(data(3)) & "," & CStr(data(4)) _
        & "|" & CStr(count) & ":" & visited & "|" & CStr(code) & "|" & CStr(unhandled) & ":" & CStr(Err.Number) & ":" & faultVisits
End Sub
