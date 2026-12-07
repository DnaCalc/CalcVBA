Attribute VB_Name = "AtlasProbe"
Option Explicit
' VBA runtime atlas probe (dc-759hh.2). Our own module: Excel VBA and CalcVBA run this same file.
' A row is "id<TAB>function<TAB>args"; args are space-separated "subtype:hex" cells. The answer is
' "id<TAB>result<TAB>err": the result's subtype and stored bits, "-" when the call raised, and
' Err.Number. Bits go through LSet between user-defined types, never through printed digits.
' Subtypes: empty null i2 i4 i8 r4 r8 cy date bstr error bool ui1 (README.md, "Row format").

#If Win64 Then
Private Type TLongLong
    v As LongLong
End Type
#End If
Private Type TDouble
    v As Double
End Type
Private Type TSingle
    v As Single
End Type
Private Type TCurrency
    v As Currency
End Type
Private Type TDate
    v As Date
End Type
Private Type TWords
    lo As Long
    hi As Long
End Type
Private Type TWord
    v As Long
End Type

' ---- hex <-> words -------------------------------------------------------------------------

Private Function Digit(ByVal c As String) As Long
    Digit = InStr(1, "0123456789abcdef", LCase$(c), vbBinaryCompare) - 1
    If Digit < 0 Then Err.Raise 1001, "AtlasProbe", "bad hex digit"
End Function

' The low 32 bits of a hex string of up to 8 digits, as a signed Long.
Private Function Word32(ByVal h As String) As Long
    Dim i As Long, n As Double
    If Len(h) < 1 Or Len(h) > 8 Then Err.Raise 1001, "AtlasProbe", "bad word"
    For i = 1 To Len(h)
        n = n * 16# + Digit(Mid$(h, i, 1))
    Next
    If n >= 2147483648# Then n = n - 4294967296#
    Word32 = CLng(n)
End Function

Private Function HexWord(ByVal w As Long) As String
    HexWord = LCase$(Right$("0000000" & Hex$(w), 8))
End Function

Private Function Words(ByVal h As String) As TWords
    Dim w As TWords
    If Len(h) <> 16 Then Err.Raise 1001, "AtlasProbe", "need 16 hex digits"
    w.hi = Word32(Left$(h, 8))
    w.lo = Word32(Right$(h, 8))
    Words = w
End Function

Private Function HexWords(w As TWords) As String
    HexWords = HexWord(w.hi) & HexWord(w.lo)
End Function

' A LongLong from its words, and back (64-bit VBA only).
Private Function LongLongOf(ByVal h As String) As Variant
#If Win64 Then
    Dim w As TWords, q As TLongLong
    w = Words(h)
    LSet q = w
    LongLongOf = q.v
#Else
    Err.Raise 1001, "AtlasProbe", "i8 needs 64-bit VBA"
#End If
End Function

Private Function LongLongHex(v As Variant) As String
#If Win64 Then
    Dim w As TWords, q As TLongLong
    q.v = v
    LSet w = q
    LongLongHex = HexWords(w)
#End If
End Function

' ---- cells ---------------------------------------------------------------------------------

' The Variant a "subtype:hex" cell describes.
Private Function Value(ByVal cellText As String) As Variant
    Dim p As Long, tag As String, h As String, i As Long, s As String, n As Long
    Dim w As TWords, one As TWord, d As TDouble, f As TSingle, c As TCurrency, t As TDate
    p = InStr(1, cellText, ":", vbBinaryCompare)
    If p = 0 Then
        tag = cellText
    Else
        tag = Left$(cellText, p - 1)
        h = Mid$(cellText, p + 1)
    End If
    Select Case tag
        Case "empty": Value = Empty
        Case "null": Value = Null
        Case "i2"
            If Len(h) <> 4 Then Err.Raise 1001, "AtlasProbe", "i2 needs 4 hex digits"
            n = Word32(h)
            If n >= 32768 Then n = n - 65536
            Value = CInt(n)
        Case "i4"
            If Len(h) <> 8 Then Err.Raise 1001, "AtlasProbe", "i4 needs 8 hex digits"
            Value = Word32(h)
        Case "i8": Value = LongLongOf(h)
        Case "ui1"
            If Len(h) <> 2 Then Err.Raise 1001, "AtlasProbe", "ui1 needs 2 hex digits"
            Value = CByte(Word32(h))
        Case "bool"
            Select Case LCase$(h)
                Case "0000": Value = False
                Case "ffff": Value = True
                Case Else: Err.Raise 1001, "AtlasProbe", "bool is 0000 or ffff"
            End Select
        Case "error"
            If Len(h) <> 8 Then Err.Raise 1001, "AtlasProbe", "error needs 8 hex digits"
            Value = CVErr(Word32(h))
        Case "r4"
            If Len(h) <> 8 Then Err.Raise 1001, "AtlasProbe", "r4 needs 8 hex digits"
            one.v = Word32(h)
            LSet f = one
            Value = f.v
        Case "r8"
            w = Words(h)
            LSet d = w
            Value = d.v
        Case "cy"
            w = Words(h)
            LSet c = w
            Value = c.v
        Case "date"
            w = Words(h)
            LSet t = w
            Value = t.v
        Case "bstr"
            If Len(h) Mod 4 <> 0 Then Err.Raise 1001, "AtlasProbe", "bstr is 4 hex digits per unit"
            For i = 1 To Len(h) Step 4
                s = s & ChrW$(Word32(Mid$(h, i, 4)))
            Next
            Value = s
        Case Else
            Err.Raise 1001, "AtlasProbe", "unknown subtype " & tag
    End Select
End Function

' The "subtype:hex" cell of a result.
Private Function Cell(v As Variant) As String
    Dim w As TWords, one As TWord, d As TDouble, f As TSingle, c As TCurrency, t As TDate
    Dim i As Long, s As String, units As String
    Select Case VarType(v)
        Case vbEmpty: Cell = "empty"
        Case vbNull: Cell = "null"
        Case vbInteger: Cell = "i2:" & Right$(HexWord(CLng(v)), 4)
        Case vbLong: Cell = "i4:" & HexWord(v)
        Case 20: Cell = "i8:" & LongLongHex(v)
        Case vbByte: Cell = "ui1:" & Right$(HexWord(CLng(v)), 2)
        Case vbBoolean: Cell = "bool:" & IIf(v, "ffff", "0000")
        Case vbError: Cell = "error:" & HexWord(CLng(v))
        Case vbSingle
            f.v = v
            LSet one = f
            Cell = "r4:" & HexWord(one.v)
        Case vbDouble
            d.v = v
            LSet w = d
            Cell = "r8:" & HexWords(w)
        Case vbCurrency
            c.v = v
            LSet w = c
            Cell = "cy:" & HexWords(w)
        Case vbDate
            t.v = v
            LSet w = t
            Cell = "date:" & HexWords(w)
        Case vbString
            s = v
            For i = 1 To Len(s)
                units = units & Right$(HexWord(AscW(Mid$(s, i, 1))), 4)
            Next
            Cell = "bstr:" & units
        Case Else
            Cell = "vt" & VarType(v)
    End Select
End Function

' ---- calls ---------------------------------------------------------------------------------

' One call of `fn` on the argument Variants (each keeps its subtype; nothing is pre-coerced).
Private Function Apply(ByVal fn As String, a() As Variant, ByVal n As Long) As Variant
    Select Case n & " " & fn
        Case "1 Sin": Apply = Sin(a(1))
        Case "1 Cos": Apply = Cos(a(1))
        Case "1 Tan": Apply = Tan(a(1))
        Case "1 Atn": Apply = Atn(a(1))
        Case "1 Exp": Apply = Exp(a(1))
        Case "1 Log": Apply = Log(a(1))
        Case "1 Sqr": Apply = Sqr(a(1))
        Case "1 Abs": Apply = Abs(a(1))
        Case "1 Sgn": Apply = Sgn(a(1))
        Case "1 Int": Apply = Int(a(1))
        Case "1 Fix": Apply = Fix(a(1))
        Case "1 Round": Apply = Round(a(1))
        Case "2 Round": Apply = Round(a(1), a(2))
        Case "1 CInt": Apply = CInt(a(1))
        Case "1 CLng": Apply = CLng(a(1))
#If Win64 Then
        Case "1 CLngLng": Apply = CLngLng(a(1))
#End If
        Case "1 CSng": Apply = CSng(a(1))
        Case "1 CDbl": Apply = CDbl(a(1))
        Case "1 CCur": Apply = CCur(a(1))
        Case "1 CByte": Apply = CByte(a(1))
        Case "1 CBool": Apply = CBool(a(1))
        Case "1 CDate": Apply = CDate(a(1))
        Case "1 CStr": Apply = CStr(a(1))
        Case "1 CVar": Apply = CVar(a(1))
        ' Decimal results have no cell yet: their text shows the digits and scale CDec keeps.
        Case "1 CStr(CDec)": Apply = CStr(CDec(a(1)))
        Case "1 Hex": Apply = Hex(a(1))
        Case "1 Oct": Apply = Oct(a(1))
        Case "1 Str": Apply = Str(a(1))
        Case "1 Val": Apply = Val(a(1))
        Case "1 Neg": Apply = -a(1)
        Case "1 Rnd": Apply = Rnd(a(1))
        Case "2 ^": Apply = a(1) ^ a(2)
        Case "2 *": Apply = a(1) * a(2)
        Case "2 /": Apply = a(1) / a(2)
        Case "2 \": Apply = a(1) \ a(2)
        Case "2 Mod": Apply = a(1) Mod a(2)
        Case "2 +": Apply = a(1) + a(2)
        Case "2 -": Apply = a(1) - a(2)
        Case Else: Apply = ApplyConversion(fn, a, n)
    End Select
End Function

' Conversion and Format (dc-759hh.4): every argument is passed, so an optional one is never missing.
Private Function ApplyConversion(ByVal fn As String, a() As Variant, ByVal n As Long) As Variant
    Select Case n & " " & fn
        Case "1 Format": ApplyConversion = Format(a(1))
        Case "2 Format": ApplyConversion = Format(a(1), a(2))
        Case "3 Format": ApplyConversion = Format(a(1), a(2), a(3))
        Case "4 Format": ApplyConversion = Format(a(1), a(2), a(3), a(4))
        Case "2 Format$": ApplyConversion = Format$(a(1), a(2))
        Case "1 FormatNumber": ApplyConversion = FormatNumber(a(1))
        Case "2 FormatNumber": ApplyConversion = FormatNumber(a(1), a(2))
        Case "5 FormatNumber": ApplyConversion = FormatNumber(a(1), a(2), a(3), a(4), a(5))
        Case "1 FormatCurrency": ApplyConversion = FormatCurrency(a(1))
        Case "2 FormatCurrency": ApplyConversion = FormatCurrency(a(1), a(2))
        Case "5 FormatCurrency": ApplyConversion = FormatCurrency(a(1), a(2), a(3), a(4), a(5))
        Case "1 FormatPercent": ApplyConversion = FormatPercent(a(1))
        Case "2 FormatPercent": ApplyConversion = FormatPercent(a(1), a(2))
        Case "5 FormatPercent": ApplyConversion = FormatPercent(a(1), a(2), a(3), a(4), a(5))
        Case "1 FormatDateTime": ApplyConversion = FormatDateTime(a(1))
        Case "2 FormatDateTime": ApplyConversion = FormatDateTime(a(1), a(2))
        Case "1 Str$": ApplyConversion = Str$(a(1))
        Case "1 CVDate": ApplyConversion = CVDate(a(1))
        Case "1 CVErr": ApplyConversion = CVErr(a(1))
        Case "1 IsNumeric": ApplyConversion = IsNumeric(a(1))
        Case "1 IsDate": ApplyConversion = IsDate(a(1))
        Case "1 VarType": ApplyConversion = VarType(a(1))
        Case "1 TypeName": ApplyConversion = TypeName(a(1))
        Case "2 =": ApplyConversion = (a(1) = a(2))
        Case "2 <>": ApplyConversion = (a(1) <> a(2))
        Case "2 <": ApplyConversion = (a(1) < a(2))
        Case "2 >": ApplyConversion = (a(1) > a(2))
        Case "2 <=": ApplyConversion = (a(1) <= a(2))
        Case "2 >=": ApplyConversion = (a(1) >= a(2))
        Case "2 &": ApplyConversion = a(1) & a(2)
        Case "4 Partition": ApplyConversion = Partition(a(1), a(2), a(3), a(4))
        Case "3 RGB": ApplyConversion = RGB(a(1), a(2), a(3))
        Case "1 QBColor": ApplyConversion = QBColor(a(1))
        Case "3 IIf": ApplyConversion = IIf(a(1), a(2), a(3))
        Case "3 Choose": ApplyConversion = Choose(a(1), a(2), a(3))
        Case Else: Err.Raise 1002, "AtlasProbe", "no call for " & n & " " & fn
    End Select
End Function

' One answer line for one row line. Malformed rows and unknown calls answer "refused"; a result
' that raises when it is read back answers "unreadable" and the error number.
Public Function EvalRow(ByVal row As String) As String
    Dim f() As String, cells() As String, a() As Variant, n As Long, i As Long, r As Variant
    f = Split(row, vbTab)
    If UBound(f) < 1 Then
        EvalRow = row & vbTab & "refused" & vbTab & "row"
        Exit Function
    End If
    On Error GoTo refuse
    If UBound(f) >= 2 Then
        If Len(f(2)) > 0 Then cells = Split(f(2), " "): n = UBound(cells) + 1
    End If
    ReDim a(1 To n + 1)
    For i = 1 To n
        a(i) = Value(cells(i - 1))
    Next
    On Error GoTo raised
    r = Apply(f(1), a, n)
    On Error GoTo unreadable
    EvalRow = f(0) & vbTab & Cell(r) & vbTab & "0"
    Exit Function
unreadable:
    ' The call returned, but copying its result into a typed field raised.
    EvalRow = f(0) & vbTab & "unreadable" & vbTab & Err.Number
    Exit Function
raised:
    If Err.Number = 1002 Then
        EvalRow = f(0) & vbTab & "refused" & vbTab & Err.Number
    Else
        EvalRow = f(0) & vbTab & "-" & vbTab & Err.Number
    End If
    Exit Function
refuse:
    EvalRow = f(0) & vbTab & "refused" & vbTab & Err.Number
End Function

' Answer lines for row lines (LF or CRLF separated; blank lines and "#" lines are skipped).
Public Function RunText(ByVal rows As String) As String
    Dim lines() As String, i As Long, out() As String, n As Long, s As String
    lines = Split(Replace(rows, vbCr, ""), vbLf)
    ReDim out(0 To UBound(lines) + 1)
    For i = 0 To UBound(lines)
        s = lines(i)
        If Len(s) > 0 And Left$(s, 1) <> "#" Then
            out(n) = EvalRow(s)
            n = n + 1
        End If
    Next
    If n = 0 Then Exit Function
    ReDim Preserve out(0 To n - 1)
    RunText = Join(out, vbLf) & vbLf
End Function

Private Function ReadText(ByVal path As String) As String
    Dim f As Integer, s As String
    f = FreeFile
    Open path For Binary Access Read As #f
    s = Space$(LOF(f))
    Get #f, , s
    Close #f
    ReadText = s
End Function

' "win64" or "win32": the VBA that runs this module.
Public Function Bitness() As String
#If Win64 Then
    Bitness = "win64"
#Else
    Bitness = "win32"
#End If
End Function

' Every batch listed in `listPath` (one full ".rows" path per line) that has no ".out" file yet:
' its answers go to "<batch>.out.tmp", renamed to "<batch>.out" when complete, so a run that
' stops part-way resumes at the first unfinished batch. Returns "batches=<n> ran=<n> rows=<n>".
Public Function RunList(ByVal listPath As String) As String
    Dim batches() As String, i As Long, rows As String, outPath As String, answers As String
    Dim f As Integer, ran As Long, total As Long, listed As Long
    batches = Split(Replace(ReadText(listPath), vbCr, ""), vbLf)
    For i = 0 To UBound(batches)
        If Len(batches(i)) > 0 Then
            listed = listed + 1
            outPath = Left$(batches(i), Len(batches(i)) - Len(".rows")) & ".out"
            If Len(Dir$(outPath)) = 0 Then
                rows = ReadText(batches(i))
                answers = RunText(rows)
                f = FreeFile
                Open outPath & ".tmp" For Output As #f
                Print #f, answers;
                Close #f
                Name outPath & ".tmp" As outPath
                ran = ran + 1
                If Len(answers) > 0 Then total = total + UBound(Split(answers, vbLf))
            End If
        End If
    Next
    RunList = "batches=" & listed & " ran=" & ran & " rows=" & total
End Function
