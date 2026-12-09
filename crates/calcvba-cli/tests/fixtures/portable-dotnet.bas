Option Explicit

Private Function HexOf(ByVal bytes As Variant) As String
    Dim i As Long
    For i = LBound(bytes) To UBound(bytes)
        HexOf = HexOf & LCase$(Right$("0" & Hex$(bytes(i)), 2))
    Next i
End Function

Private Function HashOf(ByVal class As String, ByVal text As String, Optional ByVal key As String) As String
    Dim encoding As Object, hash As Object, bytes() As Byte
    Set encoding = CreateObject("System.Text.UTF8Encoding")
    Set hash = CreateObject("System.Security.Cryptography." & class)
    If Len(key) > 0 Then hash.Key = encoding.GetBytes_4(key)
    bytes = encoding.GetBytes_4(text)
    HashOf = HexOf(hash.ComputeHash_2((bytes)))
End Function

Private Sub Hashes()
    Const Data As String = "what do ya want for nothing?"
    Debug.Print HashOf("MD5CryptoServiceProvider", "abc")
    Debug.Print HashOf("SHA1Managed", "abc")
    Debug.Print HashOf("SHA256Managed", "abc")
    Debug.Print HashOf("SHA512Managed", "abc")
    Debug.Print HashOf("HMACMD5", Data, "Jefe")
    Debug.Print HashOf("HMACSHA1", Data, "Jefe")
    Debug.Print HashOf("HMACSHA256", Data, "Jefe")
    Dim sha As Object, part() As Byte
    Set sha = CreateObject("System.Security.Cryptography.SHA384Managed")
    part = CreateObject("System.Text.ASCIIEncoding").GetBytes_4("xabcx")
    Debug.Print TypeName(sha) & "|" & sha.HashSize & "|" & HexOf(sha.ComputeHash_3(part, 1, 3))
End Sub

Private Sub Text()
    Dim bytes() As Byte, encoding As Object, sb As Object
    Set encoding = CreateObject("System.Text.UTF8Encoding")
    bytes = encoding.GetBytes_4("caf" & ChrW$(233))
    Debug.Print HexOf(bytes) & "|" & (encoding.GetString(bytes) = "caf" & ChrW$(233)) & "|" & _
        encoding.GetByteCount_2("caf" & ChrW$(233)) & "|" & UBound(encoding.GetBytes_4(""))
    Debug.Print HexOf(CreateObject("System.Text.UnicodeEncoding").GetBytes_4("a")) & "|" & _
        HexOf(CreateObject("System.Text.ASCIIEncoding").GetBytes_4("a" & ChrW$(233)))
    Set sb = CreateObject("System.Text.StringBuilder")
    sb.Append_3 "one"
    sb.Append_3(" two").Append_3 "!" & vbCrLf
    sb.Insert_2 0, ">"
    sb.Replace "one", "1"
    Debug.Print Replace(sb.ToString, vbCrLf, "\") & "|" & sb.Length & "|" & TypeName(sb)
    sb.Length = 2
    Debug.Print sb.ToString & "|" & sb.ToString_2(1, 1)
End Sub

Private Function Joined(ByVal list As Object) As String
    Dim item As Variant
    For Each item In list
        Joined = Joined & item & ","
    Next item
End Function

Private Sub Lists()
    Dim list As Object, other As Object, values As Variant
    Set list = CreateObject("System.Collections.ArrayList")
    Debug.Print list.Add("pear") & list.Add("Apple") & list.Add("fig") & list.Add("apple") & "|" & list.Count
    list.Sort
    Debug.Print Joined(list)
    list.Reverse
    Debug.Print Joined(list) & "|" & list(0) & "|" & list.item(3)
    list(1) = "kiwi"
    list.Insert 1, "plum"
    list.Remove "nothing"
    list.Remove "pear"
    list.RemoveAt 0
    Debug.Print Joined(list) & "|" & list.Contains("kiwi") & list.Contains("KIWI") & "|" & list.IndexOf("kiwi", 0)
    Set other = list.Clone
    list.Clear
    values = other.ToArray
    Debug.Print list.Count & "|" & LBound(values) & ":" & UBound(values) & "|" & values(0) & "|" & TypeName(values)
    list.Add 3: list.Add 1: list.Add 2
    list.AddRange list
    list.Sort
    list.RemoveRange 1, 2
    Debug.Print Joined(list) & "|" & list.IndexOf(3, 0) & list.IndexOf(3&, 0)
    list.Add other
    Debug.Print TypeName(list(list.Count - 1)) & "|" & (list(list.Count - 1) Is other)
    On Error Resume Next
    list.Sort
    Debug.Print Err.Number & "|" & Err.Source & "|" & Err.Description
    Err.Clear
    Debug.Print list(99)
    Debug.Print Err.Number & "|" & Err.Source & "|" & Replace(Err.Description, vbCrLf, "\")
End Sub

Public Sub Main()
    Hashes
    Text
    Lists
End Sub
