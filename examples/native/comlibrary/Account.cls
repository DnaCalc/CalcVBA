VERSION 1.0 CLASS
BEGIN
  MultiUse = -1
END
Attribute VB_Name = "Account"
Attribute VB_Creatable = True
Attribute VB_Exposed = True
Option Explicit
Private balance As Long
Private label As String
Private kept As Object
Private Sub Class_Initialize()
    balance = 10
    Opened = Opened + 1
End Sub
Private Sub Class_Terminate()
    Closed = Closed + 1
End Sub
Public Function Add(ByVal left As Long, ByVal right As Long) As Long
    balance = balance + left + right
    Add = balance
End Function
Public Function Echo(ByVal text As String) As String
    Echo = text & ":" & CStr(balance)
End Function
Public Function Exchange(ByRef value As Long) As Long
    Exchange = value
    value = balance
    balance = balance + 1
End Function
Public Sub Adjust(ByRef value As Long, ByVal amount As Long)
    value = value + amount + 1
    If amount = 0 Then Err.Raise 513, "Ledger", "after changing value"
End Sub
Public Property Get Value() As Long
    Value = balance
End Property
Public Property Let Value(ByVal value As Long)
    balance = value
End Property
Public Function Ratio(ByVal numerator As Double, ByVal denominator As Double) As Double
    Ratio = numerator / denominator
End Function
Public Function Fail() As Long
    Err.Raise 513, "Ledger", "compiled failure"
End Function
Public Function Describe(Optional ByVal note As Variant) As Variant
    If IsMissing(note) Then
        Describe = "none"
    Else
        Describe = TypeName(note) & ":" & CStr(note)
    End If
End Function
Public Sub Rename(ByRef name As String)
    label = name
    name = UCase$(name) & "!"
End Sub
Public Function Flag(ByVal state As Boolean) As Boolean
    Flag = Not state
End Function
Public Function OpenCount() As Long
    OpenCount = Opened - Closed
End Function
Public Function Self() As Account
    Set Self = Me
End Function
Public Function Same(ByVal other As Object) As Boolean
    Same = other Is Me
End Function
Public Function Sum(ByVal other As Account) As Long
    Sum = balance + other.Value
End Function
Public Function Post(ByVal amount As Long) As Entry
    Dim made As Entry
    Set made = New Entry
    made.Record Me, amount
    balance = balance + amount
    Set Post = made
End Function
Public Function Pick(ByVal own As Boolean) As Variant
    If own Then
        Set Pick = Me
    Else
        Pick = balance
    End If
End Function
Public Function Ask(ByVal source As Object, ByVal question As Long) As Long
    Ask = source.Answer(question) + balance
End Function
Public Function Probe(ByVal source As Object) As String
    Dim tally As Long
    tally = 5
    source.Bump tally
    source.Note = "posted"
    Probe = source.Note & ":" & CStr(tally) & ":" & CStr(source.Answer(question:=2))
End Function
Public Sub Refused(ByVal source As Object)
    source.Fail
End Sub
Public Sub Unknown(ByVal source As Object)
    source.Missing
End Sub
Public Function Total(ByVal source As Object) As Long
    Dim item As Variant
    For Each item In source
        Total = Total + item
    Next
End Function
Public Function Fourth(ByVal source As Object) As Long
    Fourth = source(4)
End Function
Public Function Chain(ByVal source As Object) As Long
    Chain = source.Child.Answer(2)
End Function
Public Sub Hold(ByVal source As Object)
    Set kept = source
    Set source.Owner = Me
    source.Keep Me
End Sub
Public Function Held() As Long
    Held = kept.Answer(5)
    Set kept = Nothing
End Function
Public Function Cells(ByVal source As Object) As String
    source.Cell(2, 3) = 7
    source(4) = 9
    With source
        .Note = "with"
        Cells = .Note & ":" & CStr(.Cell(2, 3)) & ":" & CStr(source Is Nothing) & ":" & CStr(source Is kept)
    End With
End Function
Public Function Kind(ByVal source As Object) As String
    Kind = TypeName(source)
End Function
Public Function Plus(ByVal source As Object) As Long
    Plus = source + 1
End Function
Public Function Shown(ByVal source As Object) As String
    Dim value As Variant
    value = source
    Shown = TypeName(value) & ":" & CStr(value)
End Function
Public Function Added(ByVal source As Object) As Long
    Dim held As Variant
    Set held = source
    Added = held + 1
End Function
Public Function Text(ByVal source As Object) As String
    Dim held As Variant
    Set held = source
    Text = CStr(source) & "|" & CStr(held) & "|" & held & "x" & "|" & CStr(-held)
End Function
Public Function Alike(ByVal source As Object, ByVal other As Object) As Boolean
    Alike = source Is other
End Function
Public Function Unset() As String
    Dim z As Variant, o As Object, n As Variant, s As String
    Set z = Nothing
    On Error Resume Next
    n = z + 1: Unset = CStr(Err.Number): Err.Clear
    n = 1 - z: Unset = Unset & ":" & CStr(Err.Number): Err.Clear
    n = z * 2: Unset = Unset & ":" & CStr(Err.Number): Err.Clear
    n = z / 2: Unset = Unset & ":" & CStr(Err.Number): Err.Clear
    n = z \ 2: Unset = Unset & ":" & CStr(Err.Number): Err.Clear
    n = z Mod 2: Unset = Unset & ":" & CStr(Err.Number): Err.Clear
    n = z ^ 2: Unset = Unset & ":" & CStr(Err.Number): Err.Clear
    s = z & "x": Unset = Unset & "|" & CStr(Err.Number): Err.Clear
    s = "x" & z: Unset = Unset & ":" & CStr(Err.Number): Err.Clear
    n = (z < 1): Unset = Unset & "|" & CStr(Err.Number): Err.Clear
    n = (z = "a"): Unset = Unset & ":" & CStr(Err.Number): Err.Clear
    n = z And 1: Unset = Unset & "|" & CStr(Err.Number): Err.Clear
    n = z Or 1: Unset = Unset & ":" & CStr(Err.Number): Err.Clear
    n = Not z: Unset = Unset & ":" & CStr(Err.Number): Err.Clear
    n = -z: Unset = Unset & ":" & CStr(Err.Number): Err.Clear
    s = CStr(z): Unset = Unset & "|" & CStr(Err.Number): Err.Clear
    s = CStr(o): Unset = Unset & ":" & CStr(Err.Number): Err.Clear
    n = Len(z): Unset = Unset & ":" & CStr(Err.Number): Err.Clear
    n = Abs(z): Unset = Unset & ":" & CStr(Err.Number): Err.Clear
    n = z Like "x": Unset = Unset & ":" & CStr(Err.Number): Err.Clear
    n = o + 1: Unset = Unset & "|" & CStr(Err.Number): Err.Clear
    n = z + Null: Unset = Unset & ":" & CStr(Err.Number): Err.Clear
    n = Null + z: Unset = Unset & ":" & CStr(Err.Number): Err.Clear
    n = Null & z: Unset = Unset & ":" & CStr(Err.Number): Err.Clear
End Function
Public Function Parts() As Variant
    Parts = Array(1, "two", 3.5)
End Function
Public Function Count(ByVal items As Variant) As Long
    Count = UBound(items) - LBound(items) + 1
End Function
Public Function Relay(ByVal peer As Object, ByVal amount As Long) As String
    Dim entry As Object, got As Variant, part As Variant, listed As String
    peer.Value = amount
    Set entry = peer.Post(amount)
    got = peer.Parts()
    For Each part In got
        listed = listed & CStr(part) & ","
    Next
    Relay = peer.Echo("relay") & ":" & CStr(peer.Add(amount, 1)) & ":" & CStr(entry.Amount) & ":" & CStr(entry.Owner Is peer) & ":" & listed & CStr(peer.Count(got)) & ":" & CStr(peer.Count(Array(7, 8))) & ":" & peer.Describe()
End Function
Public Function Given(ByVal source As Object) As String
    Dim v As Variant
    v = source.Give(1): Given = TypeName(v)
    v = source.Give(2): Given = Given & ":" & TypeName(v)
    v = source.Give(3): Given = Given & ":" & TypeName(v)
    v = source.Give(4): Given = Given & ":" & TypeName(v) & CStr(v)
    v = source.Give(5): Given = Given & ":" & TypeName(v) & CStr(v)
    v = source.Give(6): Given = Given & ":" & TypeName(v) & CStr(v)
    Given = Given & ":" & CStr(source.Give(7) Is Nothing)
    v = source.Give(8): Given = Given & ":" & TypeName(v) & CStr(IsError(v))
End Function
Public Function Caught(ByVal source As Object) As String
    On Error Resume Next
    source.Fail
    Caught = CStr(Err.Number) & ":" & Err.Source & ":" & Err.Description
    Err.Clear
    Caught = Caught & "|" & CStr(source.Answer(2)) & ":" & CStr(Err.Number)
End Function
Public Function Stored(ByVal source As Object) As String
    Dim bag As Collection, slots(1 To 2) As Object, item As Variant
    Dim word As String, other As Object, v As Variant
    Set bag = New Collection
    bag.Add source
    bag.Add source
    Set slots(2) = source
    For Each item In bag
        Stored = Stored & CStr(item.Answer(1)) & ","
    Next
    Stored = Stored & CStr(slots(2).Answer(3)) & "," & CStr(bag(2) Is source) & "," & CStr(slots(1) Is Nothing)
    word = "in"
    source.Swap word, v, other
    Stored = Stored & "|" & word & ":" & TypeName(v) & CStr(v) & ":" & CStr(other Is source)
    Stored = Stored & "|" & CStr(source.Count2(, 5))
End Function
