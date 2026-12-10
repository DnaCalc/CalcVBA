Attribute VB_Name = "NativeDeclareProbe"
Option Explicit

Private Type ProbeRecord
    n As Double
    count As Long
End Type

Private Declare PtrSafe Function NativeLong Lib "NAT1_LIBRARY" Alias "ProbeLong" (ByVal x As Long) As Long
Private Declare PtrSafe Function NativeByVal Lib "NAT1_LIBRARY" Alias "ProbeByVal" (ByVal b As Byte, ByVal i As Integer, ByVal l As Long, ByVal ll As LongLong, ByVal p As LongPtr, ByVal flag As Boolean, ByVal s As Single, ByVal d As Double, ByVal cy As Currency, ByVal dt As Date, ByVal v As Variant) As Long
Private Declare PtrSafe Sub NativeByRef Lib "NAT1_LIBRARY" Alias "ProbeByRef" (ByRef b As Byte, ByRef i As Integer, ByRef l As Long, ByRef ll As LongLong, ByRef p As LongPtr, ByRef flag As Boolean, ByRef s As Single, ByRef d As Double, ByRef cy As Currency, ByRef dt As Date, ByRef v As Variant)
Private Declare PtrSafe Function NativeText Lib "NAT1_LIBRARY" Alias "ProbeText" (ByVal a As String, ByRef b As String) As Long
Private Declare PtrSafe Function NativeAny Lib "NAT1_LIBRARY" Alias "ProbeAny" (ByRef a As Any, ByRef b As Long) As Long
Private Declare PtrSafe Function NativeArray Lib "NAT1_LIBRARY" Alias "ProbeArrayWrite" (ByRef a() As Long) As Long
Private Declare PtrSafe Function NativeRecord Lib "NAT1_LIBRARY" Alias "ProbeRecordResult" (ByVal n As Double, ByVal count As Long) As ProbeRecord
Private Declare PtrSafe Function NativeVariant Lib "NAT1_LIBRARY" Alias "ProbeVariantResult" (ByVal value As Long) As Variant
Private Declare PtrSafe Function MissingEntry Lib "NAT1_LIBRARY" Alias "NoSuchEntry" () As Long
Private Declare PtrSafe Function MissingLibrary Lib "NAT1_MISSING_LIBRARY" Alias "ProbeLong" (ByVal value As Long) As Long

Public result As String

Public Sub Main()
    Dim b As Byte, i As Integer, l As Long, ll As LongLong, p As LongPtr
    Dim flag As Boolean, s As Single, d As Double, cy As Currency, dt As Date
    Dim v As Variant, a As String, z As String, fields As ProbeRecord
    Dim arrayValues(4 To 6) As Long, code As Long, lastError As Long

    v = 0&
    NativeByRef b, i, l, ll, p, flag, s, d, cy, dt, v
    result = CStr(NativeByVal(b, i, l, ll, p, flag, s, d, cy, dt, v))
    a = "abc": z = "def"
    code = NativeText(a, z)
    result = result & "|" & CStr(code) & ":" & a & ":" & z
    l = 8
    code = NativeAny(l, l)
    result = result & "|" & CStr(code) & ":" & CStr(l)
    code = NativeArray(arrayValues)
    result = result & "|" & CStr(code) & ":" & CStr(arrayValues(5))
    fields = NativeRecord(2.5, 17)
    result = result & "|" & CStr(fields.n = 2.5 And fields.count = 17)
    v = NativeVariant(19)
    result = result & "|" & CStr(VarType(v)) & ":" & CStr(v)
    code = NativeLong(41)
    lastError = Err.LastDllError
    result = result & "|" & CStr(code) & ":" & CStr(lastError)
    On Error Resume Next
    code = MissingEntry()
    result = result & "|" & CStr(Err.Number)
    Err.Clear
    code = MissingLibrary(1)
    result = result & "|" & CStr(Err.Number)
End Sub
