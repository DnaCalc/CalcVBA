Option Explicit
Private kept As New mscorlib.ArrayList

Sub Main()
    Dim list As ArrayList, hash As New MD5CryptoServiceProvider, text As mscorlib.UTF8Encoding
    Dim bytes() As Byte, digest As Variant, report As String
    Set list = New ArrayList
    list.Add "c": list.Add "a": list.Add "b"
    list.Sort
    list(2) = "z"
    kept.Add list
    report = list.Count & "|" & list(0) & list(2) & "|" & (kept(0) Is list)
    report = report & "|" & (TypeOf list Is ArrayList) & "|" & (TypeOf hash Is ArrayList)
    On Error Resume Next
    Set list = hash
    report = report & "|" & Err.Number: Err.Clear
    list.Nonsense
    report = report & "|" & Err.Number: Err.Clear
    Set text = New UTF8Encoding
    bytes = text.GetBytes_4("abc")
    digest = hash.ComputeHash_2((bytes))
    report = report & "|" & UBound(digest) + 1
    Err.Clear
    Unserved
    report = report & "|" & Err.Number
    Debug.Print report
End Sub

Private Sub Unserved()
    Dim table As New mscorlib.Hashtable
    table.Add 1, 2
End Sub
