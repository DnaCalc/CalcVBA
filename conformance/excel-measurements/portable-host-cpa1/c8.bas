Option Explicit
Private s As String
Private zz As Variant
Private Const D As String = "C:\Scratch\"
Private Function Esc(ByVal t As String) As String
    Dim i As Long, c As Long, r As String
    For i = 1 To Len(t)
        c = AscW(Mid$(t, i, 1)) And &HFFFF&
        If c < 32 Or c > 126 Then r = r & "{" & c & "}" Else r = r & Mid$(t, i, 1)
    Next
    Esc = r
End Function
Private Function Sh(ByVal v As Variant) As String
    Dim i As Long, r As String
    If IsObject(v) Then
        Sh = "object " & TypeName(v)
    ElseIf IsNull(v) Then
        Sh = "Null"
    ElseIf IsEmpty(v) Then
        Sh = "Empty"
    ElseIf IsArray(v) Then
        r = TypeName(v) & "(" & LBound(v) & " To " & UBound(v) & ")"
        For i = LBound(v) To UBound(v)
            If i - LBound(v) < 40 Then r = r & " " & CStr(v(i))
        Next
        Sh = r
    Else
        Sh = TypeName(v) & ":" & Esc(CStr(v))
    End If
End Function
Private Sub L(ByVal label As String, Optional ByVal v As Variant)
    Dim n As Long, src As String, t As String
    n = Err.Number: src = Err.Source: t = Err.Description
    If n <> 0 Then
        s = s & label & " -> E" & n & ":" & src & ":" & Esc(t) & vbLf
    ElseIf IsMissing(v) Then
        s = s & label & " -> ok" & vbLf
    Else
        s = s & label & " -> " & Sh(v) & vbLf
    End If
    Err.Clear
End Sub
Private Function Lst(ParamArray a() As Variant) As Object
    Dim i As Long
    Set Lst = CreateObject("System.Collections.ArrayList")
    For i = 0 To UBound(a): Lst.Add a(i): Next
End Function
Private Function J(ByVal o As Object) As String
    Dim v As Variant, r As String
    For Each v In o: r = r & CStr(v) & ";": Next
    J = r
End Function
Public Function Run() As String
    Dim o As Object, k As Object, v As Variant, b() As Byte, vb As Variant, c As Collection, a As Variant, i As Variant
    On Error Resume Next
    s = "== a. ArrayList" & vbLf
    Set o = Lst("pear", "Apple", "fig", "apple"): L "a0 made"
    zz = Empty: zz = o.IndexOf("fig"): L "a1 IndexOf(fig)", zz
    zz = Empty: zz = o.IndexOf("fig", 0): L "a1 IndexOf(fig, 0)", zz
    zz = Empty: zz = o.IndexOf_2("fig", 0): L "a1 IndexOf_2(fig, 0)", zz
    zz = Empty: zz = o.IndexOf_3("fig", 0, 2): L "a1 IndexOf_3(fig, 0, 2)", zz
    o.Sort: L "a2 Sort": zz = Empty: zz = J(o): L "  order", zz
    o.Reverse: L "a3 Reverse": zz = Empty: zz = J(o): L "  order", zz
    o.Reverse_2 0, 2: L "a3 Reverse_2 0, 2": zz = Empty: zz = J(o): L "  order", zz
    zz = Empty: zz = o(99): L "a4 l(99)", zz
    zz = Empty: zz = o.Item(99): L "a4 l.Item(99)", zz
    zz = Empty: zz = o(-1): L "a4 l(-1)", zz
    o(99) = 1: L "a4 l(99) = 1"
    o.RemoveAt 99: L "a4 RemoveAt 99"
    o.Insert 99, "x": L "a4 Insert 99"
    o.RemoveRange 3, 9: L "a5 RemoveRange 3, 9"
    o.Add: L "a6 Add with no argument"
    o.Add 1, 2: L "a6 Add with two arguments"
    o.NoSuch: L "a6 NoSuch"
    Set k = Lst(1, "a"): k.Sort: L "a7 Sort of 1 and a"
    Set k = Lst(1, 1&): k.Sort: L "a7 Sort of 1 and 1&"
    Set k = Lst(2, 1.5): k.Sort: L "a7 Sort of 2 and 1.5"
    Set k = Lst(1&): zz = Empty: zz = k.Contains(1): L "a8 Contains(1), 1& added", zz
    zz = Empty: zz = k.Contains(1&): L "a8 Contains(1&), 1& added", zz
    Set k = CreateObject("System.Collections.ArrayList")
    For Each i In Array(CCur(1), CDec(1), CByte(1), 1.5!, True, #1/2/2003#, Null, Empty)
        k.Clear: k.Add i: L "a9 Add " & TypeName(i)
        zz = Empty: zz = VarType(k(0)) & " " & TypeName(k(0)): L "  VarType(l(0))", zz
    Next
    k.Clear: k.Add Nothing: L "a9 Add Nothing": zz = Empty: zz = TypeName(k(0)): L "  TypeName(l(0))", zz
    k.Clear: a = Array(1, 2, 3): k.AddRange a: L "a10 AddRange a VBA array": zz = Empty: zz = k.Count: L "  Count", zz
    Set c = New Collection: c.Add 1: k.Clear: k.AddRange c: L "a10 AddRange a Collection": zz = Empty: zz = k.Count: L "  Count", zz
    Set o = Lst("b", "a")
    zz = Empty: zz = TypeName(o.ToArray): L "a11 TypeName(ToArray)", zz
    zz = Empty: zz = o.ToArray: L "a11 ToArray", zz
    zz = Empty: zz = LBound(o.ToArray) & "," & UBound(o.ToArray): L "a11 LBound,UBound(ToArray)", zz
    zz = Empty: zz = Join(o.ToArray, "|"): L "a11 Join(ToArray)", zz
    zz = Empty: zz = TypeName(o.Clone): L "a11 TypeName(Clone)", zz
    zz = Empty: zz = J(o.Clone): L "a11 Clone", zz
    zz = Empty: zz = o.ToString: L "a11 ToString", zz
    zz = Empty: zz = TypeName(o.GetRange(0, 1)): L "a11 TypeName(GetRange(0,1))", zz
    zz = Empty: zz = J(o.GetRange(0, 1)): L "a11 GetRange(0,1)", zz
    zz = Empty: zz = o.Capacity: L "a11 Capacity", zz
    zz = Empty: zz = o.Count: L "a11 Count", zz
    zz = Empty: zz = TypeName(o): L "a11 TypeName(l)", zz
    zz = Empty: zz = o.BinarySearch("a"): L "a11 BinarySearch", zz
    zz = Empty: zz = o.Remove("b"): L "a11 Remove(b)", zz
    zz = Empty: zz = J(o): L "  order", zz
    s = s & "== b. StringBuilder" & vbLf
    Set o = CreateObject("System.Text.StringBuilder"): L "b0 made"
    o.Append "x": L "b1 Append x": zz = Empty: zz = o.ToString: L "  ToString", zz
    o.Append_3 "x": L "b1 Append_3 x": zz = Empty: zz = o.ToString: L "  ToString", zz
    o.Append_2 "x": L "b1 Append_2 x": zz = Empty: zz = o.ToString: L "  ToString", zz
    o.AppendLine: L "b2 AppendLine": zz = Empty: zz = o.ToString: L "  ToString", zz
    o.AppendLine_2 "x": L "b2 AppendLine_2 x": zz = Empty: zz = o.ToString: L "  ToString", zz
    o.AppendLine "x": L "b2 AppendLine x": zz = Empty: zz = o.ToString: L "  ToString", zz
    o.Length = 0: L "b3 Length = 0": o.Append_3 "abc"
    o.Insert 0, "x": L "b3 Insert 0, x": zz = Empty: zz = o.ToString: L "  ToString", zz
    o.Insert_2 0, "x": L "b3 Insert_2 0, x": zz = Empty: zz = o.ToString: L "  ToString", zz
    o.Insert 0, "x", 2: L "b3 Insert 0, x, 2": zz = Empty: zz = o.ToString: L "  ToString", zz
    o.Length = 0: o.Append_3 "abcdef": Err.Clear
    o.Replace "", "x": L "b4 Replace empty, x"
    o.Replace "b", "ZZ": L "b4 Replace b, ZZ": zz = Empty: zz = o.ToString: L "  ToString", zz
    o.Remove 99, 1: L "b4 Remove 99, 1"
    o.Remove 0, 1: L "b4 Remove 0, 1": zz = Empty: zz = o.ToString: L "  ToString", zz
    o.Length = 3: L "b5 Length = 3": zz = Empty: zz = o.ToString & "|" & o.Length: L "  ToString|Length", zz
    zz = Empty: zz = o.Chars(0): L "b6 Chars(0)", zz
    zz = Empty: zz = o.ToString_2(0, 1): L "b6 ToString_2(0, 1)", zz
    zz = Empty: zz = "" & o: L "b6 concatenated", zz
    zz = Empty: zz = o.Capacity & "|" & o.MaxCapacity: L "b6 Capacity|MaxCapacity", zz
    s = s & "== c. UTF8Encoding" & vbLf
    Set o = CreateObject("System.Text.UTF8Encoding"): L "c0 made"
    zz = Empty: zz = o.GetBytes_4("a" & ChrW(233)): L "c1 GetBytes_4(a+E9)", zz
    b = o.GetBytes_4("a" & ChrW(233)): L "c1 Byte() = GetBytes_4": vb = b
    zz = Empty: zz = o.GetBytes("a"): L "c1 GetBytes(a)", zz
    zz = Empty: zz = o.GetByteCount_2("a" & ChrW(233)): L "c2 GetByteCount_2", zz
    zz = Empty: zz = o.GetByteCount("a" & ChrW(233)): L "c2 GetByteCount", zz
    zz = Empty: zz = o.GetString(b): L "c3 GetString(Byte())", zz
    zz = Empty: zz = o.GetString((b)): L "c3 GetString((Byte()))", zz
    zz = Empty: zz = o.GetString(vb): L "c3 GetString(Variant)", zz
    zz = Empty: zz = o.GetString(b, 0, 1): L "c3 GetString(b, 0, 1)", zz
    zz = Empty: zz = o.GetString_2(b, 0, 1): L "c3 GetString_2(b, 0, 1)", zz
    zz = Empty: zz = o.GetString_2((b)): L "c3 GetString_2((b))", zz
    b = o.GetBytes_4(""): L "c4 GetBytes_4(empty)": zz = Empty: zz = LBound(b) & "," & UBound(b): L "  LBound,UBound", zz
    s = s & "== d. hashes" & vbLf
    b = o.GetBytes_4("abc"): vb = b
    Set k = CreateObject("System.Security.Cryptography.MD5CryptoServiceProvider"): L "d0 MD5 made"
    zz = Empty: zz = k.Hash: L "d1 Hash before any", zz
    zz = Empty: zz = k.ComputeHash_2(b): L "d2 ComputeHash_2(b)", zz
    zz = Empty: zz = k.ComputeHash_2((b)): L "d2 ComputeHash_2((b))", zz
    zz = Empty: zz = k.ComputeHash_2(vb): L "d2 ComputeHash_2(Variant)", zz
    zz = Empty: zz = k.ComputeHash_2((vb)): L "d2 ComputeHash_2((Variant))", zz
    zz = Empty: zz = k.ComputeHash(b): L "d3 ComputeHash(b)", zz
    zz = Empty: zz = k.ComputeHash((b)): L "d3 ComputeHash((b))", zz
    zz = Empty: zz = k.ComputeHash_2("abc"): L "d4 ComputeHash_2(text)", zz
    zz = Empty: zz = k.ComputeHash_3((b), 0, 2): L "d4 ComputeHash_3((b), 0, 2)", zz
    zz = Empty: zz = k.Hash: L "d5 Hash", zz
    zz = Empty: zz = k.HashSize: L "d5 HashSize", zz
    k.Clear: L "d6 Clear"
    zz = Empty: zz = k.ComputeHash_2((b)): L "d6 ComputeHash_2 after Clear", zz
    For Each i In Array("System.Security.Cryptography.HMACSHA256", "System.Security.Cryptography.SHA256Managed", "System.Security.Cryptography.SHA1Managed", "System.Security.Cryptography.SHA1CryptoServiceProvider", "System.Security.Cryptography.SHA512Managed")
        Set k = Nothing: Set k = CreateObject(i): L "d7 " & i
        If InStr(i, "HMAC") > 0 Then k.Key = b: L "  Key = Byte()"
        If InStr(i, "HMAC") > 0 Then k.Key = (b): L "  Key = (Byte())"
        zz = Empty: zz = k.ComputeHash_2((b)): L "  ComputeHash_2((b))", zz
    Next
    Run = s
End Function
