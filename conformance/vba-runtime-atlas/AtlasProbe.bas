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
    Dim i As Long, s As String, parts() As String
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
            If LenB(s) > 131072 Then
                ' Longer than 65,536 units (Space and String near the Long edges): its byte count.
                Cell = "longbstr:" & HexWord(LenB(s))
                Exit Function
            End If
            If LenB(s) = 0 Then
                Cell = "bstr:"
                Exit Function
            End If
            If LenB(s) Mod 2 = 1 Then
                ' An odd byte count (ChrB, LeftB, MidB): every byte.
                ReDim parts(1 To LenB(s))
                For i = 1 To LenB(s)
                    parts(i) = Right$(HexWord(AscB(MidB$(s, i, 1))), 2)
                Next
                Cell = "bytes:" & Join(parts, "")
                Exit Function
            End If
            ReDim parts(1 To Len(s))
            For i = 1 To Len(s)
                parts(i) = Right$(HexWord(AscW(Mid$(s, i, 1))), 4)
            Next
            Cell = "bstr:" & Join(parts, "")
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
        Case "1 Randomize": Rnd -1: Randomize a(1): Apply = Rnd
        Case "2 ^": Apply = a(1) ^ a(2)
        Case "2 *": Apply = a(1) * a(2)
        Case "2 /": Apply = a(1) / a(2)
        Case "2 \": Apply = a(1) \ a(2)
        Case "2 Mod": Apply = a(1) Mod a(2)
        Case "2 +": Apply = a(1) + a(2)
        Case "2 -": Apply = a(1) - a(2)
        Case "1 Not": Apply = Not a(1)
        Case "2 And": Apply = a(1) And a(2)
        Case "2 Or": Apply = a(1) Or a(2)
        Case "2 Xor": Apply = a(1) Xor a(2)
        Case "2 Eqv": Apply = a(1) Eqv a(2)
        Case "2 Imp": Apply = a(1) Imp a(2)
        Case "1 CLngPtr": Apply = CLngPtr(a(1))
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
        Case "1 IsArray": ApplyConversion = IsArray(a(1))
        Case "1 IsEmpty": ApplyConversion = IsEmpty(a(1))
        Case "1 IsError": ApplyConversion = IsError(a(1))
        Case "1 IsNull": ApplyConversion = IsNull(a(1))
        Case "1 IsObject": ApplyConversion = IsObject(a(1))
        Case "1 IsMissing": ApplyConversion = IsMissing(a(1))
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
        Case "1 Error": ApplyConversion = Error(a(1))
        Case "1 Error$": ApplyConversion = Error$(a(1))
        Case "4 Switch": ApplyConversion = Switch(a(1), a(2), a(3), a(4))
        Case Else: ApplyConversion = ApplyText(fn, a, n)
    End Select
End Function

' An array as text: "<LBound>,<UBound>" then each element after ChrW$(1).
Private Function ArrayText(v As Variant) As String
    Dim i As Long, s As String
    s = LBound(v) & "," & UBound(v)
    For i = LBound(v) To UBound(v)
        s = s & ChrW$(1) & v(i)
    Next
    ArrayText = s
End Function

' Text functions, Like and the Mid/LSet/RSet statements (dc-759hh.5). This module compares in
' binary; AtlasText (Option Compare Text) answers the text-mode Like and comparisons.
Private Function ApplyText(ByVal fn As String, a() As Variant, ByVal n As Long) As Variant
    Dim s As String
    Select Case n & " " & fn
        Case "1 Len": ApplyText = Len(a(1))
        Case "1 LenB": ApplyText = LenB(a(1))
        Case "2 Left": ApplyText = Left(a(1), a(2))
        Case "2 Left$": ApplyText = Left$(a(1), a(2))
        Case "2 LeftB": ApplyText = LeftB(a(1), a(2))
        Case "2 Right": ApplyText = Right(a(1), a(2))
        Case "2 RightB": ApplyText = RightB(a(1), a(2))
        Case "2 Mid": ApplyText = Mid(a(1), a(2))
        Case "3 Mid": ApplyText = Mid(a(1), a(2), a(3))
        Case "3 Mid$": ApplyText = Mid$(a(1), a(2), a(3))
        Case "3 MidB": ApplyText = MidB(a(1), a(2), a(3))
        Case "2 InStr": ApplyText = InStr(a(1), a(2))
        Case "3 InStr": ApplyText = InStr(a(1), a(2), a(3))
        Case "4 InStr": ApplyText = InStr(a(1), a(2), a(3), a(4))
        Case "3 InStrB": ApplyText = InStrB(a(1), a(2), a(3))
        Case "2 InStrRev": ApplyText = InStrRev(a(1), a(2))
        Case "3 InStrRev": ApplyText = InStrRev(a(1), a(2), a(3))
        Case "4 InStrRev": ApplyText = InStrRev(a(1), a(2), a(3), a(4))
        Case "3 Replace": ApplyText = Replace(a(1), a(2), a(3))
        Case "6 Replace": ApplyText = Replace(a(1), a(2), a(3), a(4), a(5), a(6))
        Case "2 StrComp": ApplyText = StrComp(a(1), a(2))
        Case "3 StrComp": ApplyText = StrComp(a(1), a(2), a(3))
        Case "1 LCase": ApplyText = LCase(a(1))
        Case "1 UCase": ApplyText = UCase(a(1))
        Case "2 StrConv": ApplyText = StrConv(a(1), a(2))
        Case "3 StrConv": ApplyText = StrConv(a(1), a(2), a(3))
        Case "1 Asc": ApplyText = Asc(a(1))
        Case "1 AscB": ApplyText = AscB(a(1))
        Case "1 AscW": ApplyText = AscW(a(1))
        Case "1 Chr": ApplyText = Chr(a(1))
        Case "1 ChrB": ApplyText = ChrB(a(1))
        Case "1 ChrW": ApplyText = ChrW(a(1))
        Case "1 Trim": ApplyText = Trim(a(1))
        Case "1 LTrim": ApplyText = LTrim(a(1))
        Case "1 RTrim": ApplyText = RTrim(a(1))
        Case "1 Space": ApplyText = Space(a(1))
        Case "2 String": ApplyText = String(a(1), a(2))
        Case "1 StrReverse": ApplyText = StrReverse(a(1))
        Case "1 LCase$": ApplyText = LCase$(a(1))
        Case "1 UCase$": ApplyText = UCase$(a(1))
        Case "1 Trim$": ApplyText = Trim$(a(1))
        Case "1 LTrim$": ApplyText = LTrim$(a(1))
        Case "1 RTrim$": ApplyText = RTrim$(a(1))
        Case "1 Hex$": ApplyText = Hex$(a(1))
        Case "1 Oct$": ApplyText = Oct$(a(1))
        Case "1 Chr$": ApplyText = Chr$(a(1))
        Case "1 ChrW$": ApplyText = ChrW$(a(1))
        Case "1 ChrB$": ApplyText = ChrB$(a(1))
        Case "1 Space$": ApplyText = Space$(a(1))
        Case "2 Right$": ApplyText = Right$(a(1), a(2))
        Case "2 LeftB$": ApplyText = LeftB$(a(1), a(2))
        Case "2 RightB$": ApplyText = RightB$(a(1), a(2))
        Case "2 String$": ApplyText = String$(a(1), a(2))
        Case "3 MidB$": ApplyText = MidB$(a(1), a(2), a(3))
        Case "2 Split": ApplyText = ArrayText(Split(a(1), a(2)))
        Case "4 Split": ApplyText = ArrayText(Split(a(1), a(2), a(3), a(4)))
        Case "4 Filter": ApplyText = ArrayText(Filter(Split(a(1), ","), a(2), a(3), a(4)))
        Case "3 Join": ApplyText = Join(Array(a(1), a(2)), a(3))
        Case "2 Like": ApplyText = (a(1) Like a(2))
        Case "2 LikeText": ApplyText = AtlasText.LikeText(a(1), a(2))
        Case "2 =Text": ApplyText = AtlasText.EqualText(a(1), a(2))
        Case "2 <Text": ApplyText = AtlasText.LessText(a(1), a(2))
        Case "2 InStrText": ApplyText = AtlasText.InStrText(a(1), a(2))
        Case "4 MidSet"
            s = a(1)
            Mid(s, a(2), a(3)) = a(4)
            ApplyText = s
        Case "3 MidSet"
            s = a(1)
            Mid(s, a(2)) = a(3)
            ApplyText = s
        Case "2 LSet"
            s = a(1)
            LSet s = a(2)
            ApplyText = s
        Case "2 RSet"
            s = a(1)
            RSet s = a(2)
            ApplyText = s
        Case Else: ApplyText = ApplyDate(fn, a, n)
    End Select
End Function

' Date and time functions (dc-759hh.6). Date arithmetic is "+" and "-" over date cells.
Private Function ApplyDate(ByVal fn As String, a() As Variant, ByVal n As Long) As Variant
    Select Case n & " " & fn
        Case "3 DateSerial": ApplyDate = DateSerial(a(1), a(2), a(3))
        Case "3 TimeSerial": ApplyDate = TimeSerial(a(1), a(2), a(3))
        Case "3 DateAdd": ApplyDate = DateAdd(a(1), a(2), a(3))
        Case "3 DateDiff": ApplyDate = DateDiff(a(1), a(2), a(3))
        Case "5 DateDiff": ApplyDate = DateDiff(a(1), a(2), a(3), a(4), a(5))
        Case "2 DatePart": ApplyDate = DatePart(a(1), a(2))
        Case "4 DatePart": ApplyDate = DatePart(a(1), a(2), a(3), a(4))
        Case "1 Weekday": ApplyDate = Weekday(a(1))
        Case "2 Weekday": ApplyDate = Weekday(a(1), a(2))
        Case "1 Year": ApplyDate = Year(a(1))
        Case "1 Month": ApplyDate = Month(a(1))
        Case "1 Day": ApplyDate = Day(a(1))
        Case "1 Hour": ApplyDate = Hour(a(1))
        Case "1 Minute": ApplyDate = Minute(a(1))
        Case "1 Second": ApplyDate = Second(a(1))
        Case "1 DateValue": ApplyDate = DateValue(a(1))
        Case "1 TimeValue": ApplyDate = TimeValue(a(1))
        Case "1 MonthName": ApplyDate = MonthName(a(1))
        Case "2 MonthName": ApplyDate = MonthName(a(1), a(2))
        Case "1 WeekdayName": ApplyDate = WeekdayName(a(1))
        Case "3 WeekdayName": ApplyDate = WeekdayName(a(1), a(2), a(3))
        Case Else: ApplyDate = ApplyLet(fn, a, n)
    End Select
End Function

' Let to a typed variable (dc-759hh.4): the value the variable holds after "t = a(1)".
Private Function ApplyLet(ByVal fn As String, a() As Variant, ByVal n As Long) As Variant
    Dim y As Byte, i As Integer, l As Long, f As Single, d As Double, c As Currency
    Dim t As Date, b As Boolean, s As String
#If Win64 Then
    Dim q As LongLong
#End If
    Select Case n & " " & fn
        Case "1 LetByte": y = a(1): ApplyLet = y
        Case "1 LetInteger": i = a(1): ApplyLet = i
        Case "1 LetLong": l = a(1): ApplyLet = l
#If Win64 Then
        Case "1 LetLongLong": q = a(1): ApplyLet = q
#End If
        Case "1 LetSingle": f = a(1): ApplyLet = f
        Case "1 LetDouble": d = a(1): ApplyLet = d
        Case "1 LetCurrency": c = a(1): ApplyLet = c
        Case "1 LetDate": t = a(1): ApplyLet = t
        Case "1 LetBoolean": b = a(1): ApplyLet = b
        Case "1 LetString": s = a(1): ApplyLet = s
        Case Else
            If InStr(1, fn, ":", vbBinaryCompare) > 0 Then
                ApplyLet = ApplyTyped(fn, a, n)
            Else
                ApplyLet = ApplyFinancial(fn, a, n)
            End If
    End Select
End Function

' Typed operands (dc-759hh.4): both operands Let into typed variables first, then the operator
' on the typed variables. The function is "<op>:<types>" (S String, D Double, L Long, I Integer,
' C Currency, Y Byte, F Single, T Date, B Boolean), e.g. "-:SD" is s1 - d2 with s1 As String.
Private Function ApplyTyped(ByVal fn As String, a() As Variant, ByVal n As Long) As Variant
    Dim s1 As String, s2 As String, d1 As Double, d2 As Double, l1 As Long, l2 As Long
    Dim i1 As Integer, i2 As Integer, c1 As Currency, c2 As Currency, y1 As Byte, y2 As Byte
    Dim f1 As Single, f2 As Single, t1 As Date, t2 As Date, b1 As Boolean, b2 As Boolean
    If n = 1 Then
        ApplyTyped = ApplyTypedFn(fn, a)
        Exit Function
    End If
    If n <> 2 Then Err.Raise 1002, "AtlasProbe", "no call for " & n & " " & fn
    Select Case fn
        Case "+:SD": s1 = a(1): d2 = a(2): ApplyTyped = s1 + d2
        Case "-:SD": s1 = a(1): d2 = a(2): ApplyTyped = s1 - d2
        Case "*:SD": s1 = a(1): d2 = a(2): ApplyTyped = s1 * d2
        Case "/:SD": s1 = a(1): d2 = a(2): ApplyTyped = s1 / d2
        Case "\:SD": s1 = a(1): d2 = a(2): ApplyTyped = s1 \ d2
        Case "Mod:SD": s1 = a(1): d2 = a(2): ApplyTyped = s1 Mod d2
        Case "^:SD": s1 = a(1): d2 = a(2): ApplyTyped = s1 ^ d2
        Case "&:SD": s1 = a(1): d2 = a(2): ApplyTyped = s1 & d2
        Case "=:SD": s1 = a(1): d2 = a(2): ApplyTyped = (s1 = d2)
        Case "<:SD": s1 = a(1): d2 = a(2): ApplyTyped = (s1 < d2)
        Case "+:SL": s1 = a(1): l2 = a(2): ApplyTyped = s1 + l2
        Case "-:SL": s1 = a(1): l2 = a(2): ApplyTyped = s1 - l2
        Case "*:SL": s1 = a(1): l2 = a(2): ApplyTyped = s1 * l2
        Case "/:SL": s1 = a(1): l2 = a(2): ApplyTyped = s1 / l2
        Case "\:SL": s1 = a(1): l2 = a(2): ApplyTyped = s1 \ l2
        Case "Mod:SL": s1 = a(1): l2 = a(2): ApplyTyped = s1 Mod l2
        Case "^:SL": s1 = a(1): l2 = a(2): ApplyTyped = s1 ^ l2
        Case "&:SL": s1 = a(1): l2 = a(2): ApplyTyped = s1 & l2
        Case "=:SL": s1 = a(1): l2 = a(2): ApplyTyped = (s1 = l2)
        Case "<:SL": s1 = a(1): l2 = a(2): ApplyTyped = (s1 < l2)
        Case "+:SI": s1 = a(1): i2 = a(2): ApplyTyped = s1 + i2
        Case "-:SI": s1 = a(1): i2 = a(2): ApplyTyped = s1 - i2
        Case "*:SI": s1 = a(1): i2 = a(2): ApplyTyped = s1 * i2
        Case "/:SI": s1 = a(1): i2 = a(2): ApplyTyped = s1 / i2
        Case "\:SI": s1 = a(1): i2 = a(2): ApplyTyped = s1 \ i2
        Case "Mod:SI": s1 = a(1): i2 = a(2): ApplyTyped = s1 Mod i2
        Case "^:SI": s1 = a(1): i2 = a(2): ApplyTyped = s1 ^ i2
        Case "&:SI": s1 = a(1): i2 = a(2): ApplyTyped = s1 & i2
        Case "=:SI": s1 = a(1): i2 = a(2): ApplyTyped = (s1 = i2)
        Case "<:SI": s1 = a(1): i2 = a(2): ApplyTyped = (s1 < i2)
        Case "+:SC": s1 = a(1): c2 = a(2): ApplyTyped = s1 + c2
        Case "-:SC": s1 = a(1): c2 = a(2): ApplyTyped = s1 - c2
        Case "*:SC": s1 = a(1): c2 = a(2): ApplyTyped = s1 * c2
        Case "/:SC": s1 = a(1): c2 = a(2): ApplyTyped = s1 / c2
        Case "\:SC": s1 = a(1): c2 = a(2): ApplyTyped = s1 \ c2
        Case "Mod:SC": s1 = a(1): c2 = a(2): ApplyTyped = s1 Mod c2
        Case "^:SC": s1 = a(1): c2 = a(2): ApplyTyped = s1 ^ c2
        Case "&:SC": s1 = a(1): c2 = a(2): ApplyTyped = s1 & c2
        Case "=:SC": s1 = a(1): c2 = a(2): ApplyTyped = (s1 = c2)
        Case "<:SC": s1 = a(1): c2 = a(2): ApplyTyped = (s1 < c2)
        Case "+:SY": s1 = a(1): y2 = a(2): ApplyTyped = s1 + y2
        Case "-:SY": s1 = a(1): y2 = a(2): ApplyTyped = s1 - y2
        Case "*:SY": s1 = a(1): y2 = a(2): ApplyTyped = s1 * y2
        Case "/:SY": s1 = a(1): y2 = a(2): ApplyTyped = s1 / y2
        Case "\:SY": s1 = a(1): y2 = a(2): ApplyTyped = s1 \ y2
        Case "Mod:SY": s1 = a(1): y2 = a(2): ApplyTyped = s1 Mod y2
        Case "^:SY": s1 = a(1): y2 = a(2): ApplyTyped = s1 ^ y2
        Case "&:SY": s1 = a(1): y2 = a(2): ApplyTyped = s1 & y2
        Case "=:SY": s1 = a(1): y2 = a(2): ApplyTyped = (s1 = y2)
        Case "<:SY": s1 = a(1): y2 = a(2): ApplyTyped = (s1 < y2)
        Case "+:SF": s1 = a(1): f2 = a(2): ApplyTyped = s1 + f2
        Case "-:SF": s1 = a(1): f2 = a(2): ApplyTyped = s1 - f2
        Case "*:SF": s1 = a(1): f2 = a(2): ApplyTyped = s1 * f2
        Case "/:SF": s1 = a(1): f2 = a(2): ApplyTyped = s1 / f2
        Case "\:SF": s1 = a(1): f2 = a(2): ApplyTyped = s1 \ f2
        Case "Mod:SF": s1 = a(1): f2 = a(2): ApplyTyped = s1 Mod f2
        Case "^:SF": s1 = a(1): f2 = a(2): ApplyTyped = s1 ^ f2
        Case "&:SF": s1 = a(1): f2 = a(2): ApplyTyped = s1 & f2
        Case "=:SF": s1 = a(1): f2 = a(2): ApplyTyped = (s1 = f2)
        Case "<:SF": s1 = a(1): f2 = a(2): ApplyTyped = (s1 < f2)
        Case "+:ST": s1 = a(1): t2 = a(2): ApplyTyped = s1 + t2
        Case "-:ST": s1 = a(1): t2 = a(2): ApplyTyped = s1 - t2
        Case "*:ST": s1 = a(1): t2 = a(2): ApplyTyped = s1 * t2
        Case "/:ST": s1 = a(1): t2 = a(2): ApplyTyped = s1 / t2
        Case "\:ST": s1 = a(1): t2 = a(2): ApplyTyped = s1 \ t2
        Case "Mod:ST": s1 = a(1): t2 = a(2): ApplyTyped = s1 Mod t2
        Case "^:ST": s1 = a(1): t2 = a(2): ApplyTyped = s1 ^ t2
        Case "&:ST": s1 = a(1): t2 = a(2): ApplyTyped = s1 & t2
        Case "=:ST": s1 = a(1): t2 = a(2): ApplyTyped = (s1 = t2)
        Case "<:ST": s1 = a(1): t2 = a(2): ApplyTyped = (s1 < t2)
        Case "+:SB": s1 = a(1): b2 = a(2): ApplyTyped = s1 + b2
        Case "-:SB": s1 = a(1): b2 = a(2): ApplyTyped = s1 - b2
        Case "*:SB": s1 = a(1): b2 = a(2): ApplyTyped = s1 * b2
        Case "/:SB": s1 = a(1): b2 = a(2): ApplyTyped = s1 / b2
        Case "\:SB": s1 = a(1): b2 = a(2): ApplyTyped = s1 \ b2
        Case "Mod:SB": s1 = a(1): b2 = a(2): ApplyTyped = s1 Mod b2
        Case "^:SB": s1 = a(1): b2 = a(2): ApplyTyped = s1 ^ b2
        Case "&:SB": s1 = a(1): b2 = a(2): ApplyTyped = s1 & b2
        Case "=:SB": s1 = a(1): b2 = a(2): ApplyTyped = (s1 = b2)
        Case "<:SB": s1 = a(1): b2 = a(2): ApplyTyped = (s1 < b2)
        Case "+:DS": d1 = a(1): s2 = a(2): ApplyTyped = d1 + s2
        Case "-:DS": d1 = a(1): s2 = a(2): ApplyTyped = d1 - s2
        Case "*:DS": d1 = a(1): s2 = a(2): ApplyTyped = d1 * s2
        Case "/:DS": d1 = a(1): s2 = a(2): ApplyTyped = d1 / s2
        Case "\:DS": d1 = a(1): s2 = a(2): ApplyTyped = d1 \ s2
        Case "Mod:DS": d1 = a(1): s2 = a(2): ApplyTyped = d1 Mod s2
        Case "^:DS": d1 = a(1): s2 = a(2): ApplyTyped = d1 ^ s2
        Case "&:DS": d1 = a(1): s2 = a(2): ApplyTyped = d1 & s2
        Case "=:DS": d1 = a(1): s2 = a(2): ApplyTyped = (d1 = s2)
        Case "<:DS": d1 = a(1): s2 = a(2): ApplyTyped = (d1 < s2)
        Case "+:LS": l1 = a(1): s2 = a(2): ApplyTyped = l1 + s2
        Case "-:LS": l1 = a(1): s2 = a(2): ApplyTyped = l1 - s2
        Case "*:LS": l1 = a(1): s2 = a(2): ApplyTyped = l1 * s2
        Case "/:LS": l1 = a(1): s2 = a(2): ApplyTyped = l1 / s2
        Case "\:LS": l1 = a(1): s2 = a(2): ApplyTyped = l1 \ s2
        Case "Mod:LS": l1 = a(1): s2 = a(2): ApplyTyped = l1 Mod s2
        Case "^:LS": l1 = a(1): s2 = a(2): ApplyTyped = l1 ^ s2
        Case "&:LS": l1 = a(1): s2 = a(2): ApplyTyped = l1 & s2
        Case "=:LS": l1 = a(1): s2 = a(2): ApplyTyped = (l1 = s2)
        Case "<:LS": l1 = a(1): s2 = a(2): ApplyTyped = (l1 < s2)
        Case "+:IS": i1 = a(1): s2 = a(2): ApplyTyped = i1 + s2
        Case "-:IS": i1 = a(1): s2 = a(2): ApplyTyped = i1 - s2
        Case "*:IS": i1 = a(1): s2 = a(2): ApplyTyped = i1 * s2
        Case "/:IS": i1 = a(1): s2 = a(2): ApplyTyped = i1 / s2
        Case "\:IS": i1 = a(1): s2 = a(2): ApplyTyped = i1 \ s2
        Case "Mod:IS": i1 = a(1): s2 = a(2): ApplyTyped = i1 Mod s2
        Case "^:IS": i1 = a(1): s2 = a(2): ApplyTyped = i1 ^ s2
        Case "&:IS": i1 = a(1): s2 = a(2): ApplyTyped = i1 & s2
        Case "=:IS": i1 = a(1): s2 = a(2): ApplyTyped = (i1 = s2)
        Case "<:IS": i1 = a(1): s2 = a(2): ApplyTyped = (i1 < s2)
        Case "+:CS": c1 = a(1): s2 = a(2): ApplyTyped = c1 + s2
        Case "-:CS": c1 = a(1): s2 = a(2): ApplyTyped = c1 - s2
        Case "*:CS": c1 = a(1): s2 = a(2): ApplyTyped = c1 * s2
        Case "/:CS": c1 = a(1): s2 = a(2): ApplyTyped = c1 / s2
        Case "\:CS": c1 = a(1): s2 = a(2): ApplyTyped = c1 \ s2
        Case "Mod:CS": c1 = a(1): s2 = a(2): ApplyTyped = c1 Mod s2
        Case "^:CS": c1 = a(1): s2 = a(2): ApplyTyped = c1 ^ s2
        Case "&:CS": c1 = a(1): s2 = a(2): ApplyTyped = c1 & s2
        Case "=:CS": c1 = a(1): s2 = a(2): ApplyTyped = (c1 = s2)
        Case "<:CS": c1 = a(1): s2 = a(2): ApplyTyped = (c1 < s2)
        Case "+:YS": y1 = a(1): s2 = a(2): ApplyTyped = y1 + s2
        Case "-:YS": y1 = a(1): s2 = a(2): ApplyTyped = y1 - s2
        Case "*:YS": y1 = a(1): s2 = a(2): ApplyTyped = y1 * s2
        Case "/:YS": y1 = a(1): s2 = a(2): ApplyTyped = y1 / s2
        Case "\:YS": y1 = a(1): s2 = a(2): ApplyTyped = y1 \ s2
        Case "Mod:YS": y1 = a(1): s2 = a(2): ApplyTyped = y1 Mod s2
        Case "^:YS": y1 = a(1): s2 = a(2): ApplyTyped = y1 ^ s2
        Case "&:YS": y1 = a(1): s2 = a(2): ApplyTyped = y1 & s2
        Case "=:YS": y1 = a(1): s2 = a(2): ApplyTyped = (y1 = s2)
        Case "<:YS": y1 = a(1): s2 = a(2): ApplyTyped = (y1 < s2)
        Case "+:FS": f1 = a(1): s2 = a(2): ApplyTyped = f1 + s2
        Case "-:FS": f1 = a(1): s2 = a(2): ApplyTyped = f1 - s2
        Case "*:FS": f1 = a(1): s2 = a(2): ApplyTyped = f1 * s2
        Case "/:FS": f1 = a(1): s2 = a(2): ApplyTyped = f1 / s2
        Case "\:FS": f1 = a(1): s2 = a(2): ApplyTyped = f1 \ s2
        Case "Mod:FS": f1 = a(1): s2 = a(2): ApplyTyped = f1 Mod s2
        Case "^:FS": f1 = a(1): s2 = a(2): ApplyTyped = f1 ^ s2
        Case "&:FS": f1 = a(1): s2 = a(2): ApplyTyped = f1 & s2
        Case "=:FS": f1 = a(1): s2 = a(2): ApplyTyped = (f1 = s2)
        Case "<:FS": f1 = a(1): s2 = a(2): ApplyTyped = (f1 < s2)
        Case "+:TS": t1 = a(1): s2 = a(2): ApplyTyped = t1 + s2
        Case "-:TS": t1 = a(1): s2 = a(2): ApplyTyped = t1 - s2
        Case "*:TS": t1 = a(1): s2 = a(2): ApplyTyped = t1 * s2
        Case "/:TS": t1 = a(1): s2 = a(2): ApplyTyped = t1 / s2
        Case "\:TS": t1 = a(1): s2 = a(2): ApplyTyped = t1 \ s2
        Case "Mod:TS": t1 = a(1): s2 = a(2): ApplyTyped = t1 Mod s2
        Case "^:TS": t1 = a(1): s2 = a(2): ApplyTyped = t1 ^ s2
        Case "&:TS": t1 = a(1): s2 = a(2): ApplyTyped = t1 & s2
        Case "=:TS": t1 = a(1): s2 = a(2): ApplyTyped = (t1 = s2)
        Case "<:TS": t1 = a(1): s2 = a(2): ApplyTyped = (t1 < s2)
        Case "+:BS": b1 = a(1): s2 = a(2): ApplyTyped = b1 + s2
        Case "-:BS": b1 = a(1): s2 = a(2): ApplyTyped = b1 - s2
        Case "*:BS": b1 = a(1): s2 = a(2): ApplyTyped = b1 * s2
        Case "/:BS": b1 = a(1): s2 = a(2): ApplyTyped = b1 / s2
        Case "\:BS": b1 = a(1): s2 = a(2): ApplyTyped = b1 \ s2
        Case "Mod:BS": b1 = a(1): s2 = a(2): ApplyTyped = b1 Mod s2
        Case "^:BS": b1 = a(1): s2 = a(2): ApplyTyped = b1 ^ s2
        Case "&:BS": b1 = a(1): s2 = a(2): ApplyTyped = b1 & s2
        Case "=:BS": b1 = a(1): s2 = a(2): ApplyTyped = (b1 = s2)
        Case "<:BS": b1 = a(1): s2 = a(2): ApplyTyped = (b1 < s2)
        Case "+:SS": s1 = a(1): s2 = a(2): ApplyTyped = s1 + s2
        Case "-:SS": s1 = a(1): s2 = a(2): ApplyTyped = s1 - s2
        Case "*:SS": s1 = a(1): s2 = a(2): ApplyTyped = s1 * s2
        Case "/:SS": s1 = a(1): s2 = a(2): ApplyTyped = s1 / s2
        Case "\:SS": s1 = a(1): s2 = a(2): ApplyTyped = s1 \ s2
        Case "Mod:SS": s1 = a(1): s2 = a(2): ApplyTyped = s1 Mod s2
        Case "^:SS": s1 = a(1): s2 = a(2): ApplyTyped = s1 ^ s2
        Case "&:SS": s1 = a(1): s2 = a(2): ApplyTyped = s1 & s2
        Case "=:SS": s1 = a(1): s2 = a(2): ApplyTyped = (s1 = s2)
        Case "<:SS": s1 = a(1): s2 = a(2): ApplyTyped = (s1 < s2)
        Case "+:DD": d1 = a(1): d2 = a(2): ApplyTyped = d1 + d2
        Case "-:DD": d1 = a(1): d2 = a(2): ApplyTyped = d1 - d2
        Case "*:DD": d1 = a(1): d2 = a(2): ApplyTyped = d1 * d2
        Case "/:DD": d1 = a(1): d2 = a(2): ApplyTyped = d1 / d2
        Case "\:DD": d1 = a(1): d2 = a(2): ApplyTyped = d1 \ d2
        Case "Mod:DD": d1 = a(1): d2 = a(2): ApplyTyped = d1 Mod d2
        Case "^:DD": d1 = a(1): d2 = a(2): ApplyTyped = d1 ^ d2
        Case "&:DD": d1 = a(1): d2 = a(2): ApplyTyped = d1 & d2
        Case "=:DD": d1 = a(1): d2 = a(2): ApplyTyped = (d1 = d2)
        Case "<:DD": d1 = a(1): d2 = a(2): ApplyTyped = (d1 < d2)
        Case "+:LL": l1 = a(1): l2 = a(2): ApplyTyped = l1 + l2
        Case "-:LL": l1 = a(1): l2 = a(2): ApplyTyped = l1 - l2
        Case "*:LL": l1 = a(1): l2 = a(2): ApplyTyped = l1 * l2
        Case "/:LL": l1 = a(1): l2 = a(2): ApplyTyped = l1 / l2
        Case "\:LL": l1 = a(1): l2 = a(2): ApplyTyped = l1 \ l2
        Case "Mod:LL": l1 = a(1): l2 = a(2): ApplyTyped = l1 Mod l2
        Case "^:LL": l1 = a(1): l2 = a(2): ApplyTyped = l1 ^ l2
        Case "&:LL": l1 = a(1): l2 = a(2): ApplyTyped = l1 & l2
        Case "=:LL": l1 = a(1): l2 = a(2): ApplyTyped = (l1 = l2)
        Case "<:LL": l1 = a(1): l2 = a(2): ApplyTyped = (l1 < l2)
        Case "+:II": i1 = a(1): i2 = a(2): ApplyTyped = i1 + i2
        Case "-:II": i1 = a(1): i2 = a(2): ApplyTyped = i1 - i2
        Case "*:II": i1 = a(1): i2 = a(2): ApplyTyped = i1 * i2
        Case "/:II": i1 = a(1): i2 = a(2): ApplyTyped = i1 / i2
        Case "\:II": i1 = a(1): i2 = a(2): ApplyTyped = i1 \ i2
        Case "Mod:II": i1 = a(1): i2 = a(2): ApplyTyped = i1 Mod i2
        Case "^:II": i1 = a(1): i2 = a(2): ApplyTyped = i1 ^ i2
        Case "&:II": i1 = a(1): i2 = a(2): ApplyTyped = i1 & i2
        Case "=:II": i1 = a(1): i2 = a(2): ApplyTyped = (i1 = i2)
        Case "<:II": i1 = a(1): i2 = a(2): ApplyTyped = (i1 < i2)
        Case "+:CC": c1 = a(1): c2 = a(2): ApplyTyped = c1 + c2
        Case "-:CC": c1 = a(1): c2 = a(2): ApplyTyped = c1 - c2
        Case "*:CC": c1 = a(1): c2 = a(2): ApplyTyped = c1 * c2
        Case "/:CC": c1 = a(1): c2 = a(2): ApplyTyped = c1 / c2
        Case "\:CC": c1 = a(1): c2 = a(2): ApplyTyped = c1 \ c2
        Case "Mod:CC": c1 = a(1): c2 = a(2): ApplyTyped = c1 Mod c2
        Case "^:CC": c1 = a(1): c2 = a(2): ApplyTyped = c1 ^ c2
        Case "&:CC": c1 = a(1): c2 = a(2): ApplyTyped = c1 & c2
        Case "=:CC": c1 = a(1): c2 = a(2): ApplyTyped = (c1 = c2)
        Case "<:CC": c1 = a(1): c2 = a(2): ApplyTyped = (c1 < c2)
        Case "+:YY": y1 = a(1): y2 = a(2): ApplyTyped = y1 + y2
        Case "-:YY": y1 = a(1): y2 = a(2): ApplyTyped = y1 - y2
        Case "*:YY": y1 = a(1): y2 = a(2): ApplyTyped = y1 * y2
        Case "/:YY": y1 = a(1): y2 = a(2): ApplyTyped = y1 / y2
        Case "\:YY": y1 = a(1): y2 = a(2): ApplyTyped = y1 \ y2
        Case "Mod:YY": y1 = a(1): y2 = a(2): ApplyTyped = y1 Mod y2
        Case "^:YY": y1 = a(1): y2 = a(2): ApplyTyped = y1 ^ y2
        Case "&:YY": y1 = a(1): y2 = a(2): ApplyTyped = y1 & y2
        Case "=:YY": y1 = a(1): y2 = a(2): ApplyTyped = (y1 = y2)
        Case "<:YY": y1 = a(1): y2 = a(2): ApplyTyped = (y1 < y2)
        Case "+:FF": f1 = a(1): f2 = a(2): ApplyTyped = f1 + f2
        Case "-:FF": f1 = a(1): f2 = a(2): ApplyTyped = f1 - f2
        Case "*:FF": f1 = a(1): f2 = a(2): ApplyTyped = f1 * f2
        Case "/:FF": f1 = a(1): f2 = a(2): ApplyTyped = f1 / f2
        Case "\:FF": f1 = a(1): f2 = a(2): ApplyTyped = f1 \ f2
        Case "Mod:FF": f1 = a(1): f2 = a(2): ApplyTyped = f1 Mod f2
        Case "^:FF": f1 = a(1): f2 = a(2): ApplyTyped = f1 ^ f2
        Case "&:FF": f1 = a(1): f2 = a(2): ApplyTyped = f1 & f2
        Case "=:FF": f1 = a(1): f2 = a(2): ApplyTyped = (f1 = f2)
        Case "<:FF": f1 = a(1): f2 = a(2): ApplyTyped = (f1 < f2)
        Case "+:TT": t1 = a(1): t2 = a(2): ApplyTyped = t1 + t2
        Case "-:TT": t1 = a(1): t2 = a(2): ApplyTyped = t1 - t2
        Case "*:TT": t1 = a(1): t2 = a(2): ApplyTyped = t1 * t2
        Case "/:TT": t1 = a(1): t2 = a(2): ApplyTyped = t1 / t2
        Case "\:TT": t1 = a(1): t2 = a(2): ApplyTyped = t1 \ t2
        Case "Mod:TT": t1 = a(1): t2 = a(2): ApplyTyped = t1 Mod t2
        Case "^:TT": t1 = a(1): t2 = a(2): ApplyTyped = t1 ^ t2
        Case "&:TT": t1 = a(1): t2 = a(2): ApplyTyped = t1 & t2
        Case "=:TT": t1 = a(1): t2 = a(2): ApplyTyped = (t1 = t2)
        Case "<:TT": t1 = a(1): t2 = a(2): ApplyTyped = (t1 < t2)
        Case "+:BB": b1 = a(1): b2 = a(2): ApplyTyped = b1 + b2
        Case "-:BB": b1 = a(1): b2 = a(2): ApplyTyped = b1 - b2
        Case "*:BB": b1 = a(1): b2 = a(2): ApplyTyped = b1 * b2
        Case "/:BB": b1 = a(1): b2 = a(2): ApplyTyped = b1 / b2
        Case "\:BB": b1 = a(1): b2 = a(2): ApplyTyped = b1 \ b2
        Case "Mod:BB": b1 = a(1): b2 = a(2): ApplyTyped = b1 Mod b2
        Case "^:BB": b1 = a(1): b2 = a(2): ApplyTyped = b1 ^ b2
        Case "&:BB": b1 = a(1): b2 = a(2): ApplyTyped = b1 & b2
        Case "=:BB": b1 = a(1): b2 = a(2): ApplyTyped = (b1 = b2)
        Case "<:BB": b1 = a(1): b2 = a(2): ApplyTyped = (b1 < b2)
        Case "Like:SS": s1 = a(1): s2 = a(2): ApplyTyped = (s1 Like s2)
        Case "InStr:SS": s1 = a(1): s2 = a(2): ApplyTyped = InStr(s1, s2)
        Case "InStrRev:SS": s1 = a(1): s2 = a(2): ApplyTyped = InStrRev(s1, s2)
        Case "StrComp:SS": s1 = a(1): s2 = a(2): ApplyTyped = StrComp(s1, s2)
        Case "Left:SL": s1 = a(1): l2 = a(2): ApplyTyped = Left(s1, l2)
        Case "Right:SL": s1 = a(1): l2 = a(2): ApplyTyped = Right(s1, l2)
        Case "Mid:SL": s1 = a(1): l2 = a(2): ApplyTyped = Mid(s1, l2)
        Case "LeftB:SL": s1 = a(1): l2 = a(2): ApplyTyped = LeftB(s1, l2)
        Case "String:LS": l1 = a(1): s2 = a(2): ApplyTyped = String(l1, s2)
        Case Else: ApplyTyped = ApplyTypedMore(fn, a)
    End Select
End Function

' More typed operands (dc-759hh.4), kept out of ApplyTyped to keep each procedure small: logical
' operators ("And:SD" is s1 And d2) and arithmetic Let back into the first typed variable ("+=:LL"
' is l1 = l1 + l2, answering l1).
Private Function ApplyTypedMore(ByVal fn As String, a() As Variant) As Variant
    Dim s1 As String, s2 As String, d1 As Double, d2 As Double, l1 As Long, l2 As Long
    Dim i1 As Integer, i2 As Integer, c1 As Currency, c2 As Currency, y1 As Byte, y2 As Byte
    Dim f1 As Single, f2 As Single, t1 As Date, t2 As Date, b1 As Boolean, b2 As Boolean
    Select Case fn
        Case "And:SD": s1 = a(1): d2 = a(2): ApplyTypedMore = s1 And d2
        Case "Or:SD": s1 = a(1): d2 = a(2): ApplyTypedMore = s1 Or d2
        Case "Xor:SD": s1 = a(1): d2 = a(2): ApplyTypedMore = s1 Xor d2
        Case "Eqv:SD": s1 = a(1): d2 = a(2): ApplyTypedMore = s1 Eqv d2
        Case "Imp:SD": s1 = a(1): d2 = a(2): ApplyTypedMore = s1 Imp d2
        Case "And:SL": s1 = a(1): l2 = a(2): ApplyTypedMore = s1 And l2
        Case "Or:SL": s1 = a(1): l2 = a(2): ApplyTypedMore = s1 Or l2
        Case "Xor:SL": s1 = a(1): l2 = a(2): ApplyTypedMore = s1 Xor l2
        Case "Eqv:SL": s1 = a(1): l2 = a(2): ApplyTypedMore = s1 Eqv l2
        Case "Imp:SL": s1 = a(1): l2 = a(2): ApplyTypedMore = s1 Imp l2
        Case "And:SI": s1 = a(1): i2 = a(2): ApplyTypedMore = s1 And i2
        Case "Or:SI": s1 = a(1): i2 = a(2): ApplyTypedMore = s1 Or i2
        Case "Xor:SI": s1 = a(1): i2 = a(2): ApplyTypedMore = s1 Xor i2
        Case "Eqv:SI": s1 = a(1): i2 = a(2): ApplyTypedMore = s1 Eqv i2
        Case "Imp:SI": s1 = a(1): i2 = a(2): ApplyTypedMore = s1 Imp i2
        Case "And:SC": s1 = a(1): c2 = a(2): ApplyTypedMore = s1 And c2
        Case "Or:SC": s1 = a(1): c2 = a(2): ApplyTypedMore = s1 Or c2
        Case "Xor:SC": s1 = a(1): c2 = a(2): ApplyTypedMore = s1 Xor c2
        Case "Eqv:SC": s1 = a(1): c2 = a(2): ApplyTypedMore = s1 Eqv c2
        Case "Imp:SC": s1 = a(1): c2 = a(2): ApplyTypedMore = s1 Imp c2
        Case "And:SY": s1 = a(1): y2 = a(2): ApplyTypedMore = s1 And y2
        Case "Or:SY": s1 = a(1): y2 = a(2): ApplyTypedMore = s1 Or y2
        Case "Xor:SY": s1 = a(1): y2 = a(2): ApplyTypedMore = s1 Xor y2
        Case "Eqv:SY": s1 = a(1): y2 = a(2): ApplyTypedMore = s1 Eqv y2
        Case "Imp:SY": s1 = a(1): y2 = a(2): ApplyTypedMore = s1 Imp y2
        Case "And:SF": s1 = a(1): f2 = a(2): ApplyTypedMore = s1 And f2
        Case "Or:SF": s1 = a(1): f2 = a(2): ApplyTypedMore = s1 Or f2
        Case "Xor:SF": s1 = a(1): f2 = a(2): ApplyTypedMore = s1 Xor f2
        Case "Eqv:SF": s1 = a(1): f2 = a(2): ApplyTypedMore = s1 Eqv f2
        Case "Imp:SF": s1 = a(1): f2 = a(2): ApplyTypedMore = s1 Imp f2
        Case "And:ST": s1 = a(1): t2 = a(2): ApplyTypedMore = s1 And t2
        Case "Or:ST": s1 = a(1): t2 = a(2): ApplyTypedMore = s1 Or t2
        Case "Xor:ST": s1 = a(1): t2 = a(2): ApplyTypedMore = s1 Xor t2
        Case "Eqv:ST": s1 = a(1): t2 = a(2): ApplyTypedMore = s1 Eqv t2
        Case "Imp:ST": s1 = a(1): t2 = a(2): ApplyTypedMore = s1 Imp t2
        Case "And:SB": s1 = a(1): b2 = a(2): ApplyTypedMore = s1 And b2
        Case "Or:SB": s1 = a(1): b2 = a(2): ApplyTypedMore = s1 Or b2
        Case "Xor:SB": s1 = a(1): b2 = a(2): ApplyTypedMore = s1 Xor b2
        Case "Eqv:SB": s1 = a(1): b2 = a(2): ApplyTypedMore = s1 Eqv b2
        Case "Imp:SB": s1 = a(1): b2 = a(2): ApplyTypedMore = s1 Imp b2
        Case "And:DS": d1 = a(1): s2 = a(2): ApplyTypedMore = d1 And s2
        Case "Or:DS": d1 = a(1): s2 = a(2): ApplyTypedMore = d1 Or s2
        Case "Xor:DS": d1 = a(1): s2 = a(2): ApplyTypedMore = d1 Xor s2
        Case "Eqv:DS": d1 = a(1): s2 = a(2): ApplyTypedMore = d1 Eqv s2
        Case "Imp:DS": d1 = a(1): s2 = a(2): ApplyTypedMore = d1 Imp s2
        Case "And:LS": l1 = a(1): s2 = a(2): ApplyTypedMore = l1 And s2
        Case "Or:LS": l1 = a(1): s2 = a(2): ApplyTypedMore = l1 Or s2
        Case "Xor:LS": l1 = a(1): s2 = a(2): ApplyTypedMore = l1 Xor s2
        Case "Eqv:LS": l1 = a(1): s2 = a(2): ApplyTypedMore = l1 Eqv s2
        Case "Imp:LS": l1 = a(1): s2 = a(2): ApplyTypedMore = l1 Imp s2
        Case "And:IS": i1 = a(1): s2 = a(2): ApplyTypedMore = i1 And s2
        Case "Or:IS": i1 = a(1): s2 = a(2): ApplyTypedMore = i1 Or s2
        Case "Xor:IS": i1 = a(1): s2 = a(2): ApplyTypedMore = i1 Xor s2
        Case "Eqv:IS": i1 = a(1): s2 = a(2): ApplyTypedMore = i1 Eqv s2
        Case "Imp:IS": i1 = a(1): s2 = a(2): ApplyTypedMore = i1 Imp s2
        Case "And:CS": c1 = a(1): s2 = a(2): ApplyTypedMore = c1 And s2
        Case "Or:CS": c1 = a(1): s2 = a(2): ApplyTypedMore = c1 Or s2
        Case "Xor:CS": c1 = a(1): s2 = a(2): ApplyTypedMore = c1 Xor s2
        Case "Eqv:CS": c1 = a(1): s2 = a(2): ApplyTypedMore = c1 Eqv s2
        Case "Imp:CS": c1 = a(1): s2 = a(2): ApplyTypedMore = c1 Imp s2
        Case "And:YS": y1 = a(1): s2 = a(2): ApplyTypedMore = y1 And s2
        Case "Or:YS": y1 = a(1): s2 = a(2): ApplyTypedMore = y1 Or s2
        Case "Xor:YS": y1 = a(1): s2 = a(2): ApplyTypedMore = y1 Xor s2
        Case "Eqv:YS": y1 = a(1): s2 = a(2): ApplyTypedMore = y1 Eqv s2
        Case "Imp:YS": y1 = a(1): s2 = a(2): ApplyTypedMore = y1 Imp s2
        Case "And:FS": f1 = a(1): s2 = a(2): ApplyTypedMore = f1 And s2
        Case "Or:FS": f1 = a(1): s2 = a(2): ApplyTypedMore = f1 Or s2
        Case "Xor:FS": f1 = a(1): s2 = a(2): ApplyTypedMore = f1 Xor s2
        Case "Eqv:FS": f1 = a(1): s2 = a(2): ApplyTypedMore = f1 Eqv s2
        Case "Imp:FS": f1 = a(1): s2 = a(2): ApplyTypedMore = f1 Imp s2
        Case "And:TS": t1 = a(1): s2 = a(2): ApplyTypedMore = t1 And s2
        Case "Or:TS": t1 = a(1): s2 = a(2): ApplyTypedMore = t1 Or s2
        Case "Xor:TS": t1 = a(1): s2 = a(2): ApplyTypedMore = t1 Xor s2
        Case "Eqv:TS": t1 = a(1): s2 = a(2): ApplyTypedMore = t1 Eqv s2
        Case "Imp:TS": t1 = a(1): s2 = a(2): ApplyTypedMore = t1 Imp s2
        Case "And:BS": b1 = a(1): s2 = a(2): ApplyTypedMore = b1 And s2
        Case "Or:BS": b1 = a(1): s2 = a(2): ApplyTypedMore = b1 Or s2
        Case "Xor:BS": b1 = a(1): s2 = a(2): ApplyTypedMore = b1 Xor s2
        Case "Eqv:BS": b1 = a(1): s2 = a(2): ApplyTypedMore = b1 Eqv s2
        Case "Imp:BS": b1 = a(1): s2 = a(2): ApplyTypedMore = b1 Imp s2
        Case "And:SS": s1 = a(1): s2 = a(2): ApplyTypedMore = s1 And s2
        Case "Or:SS": s1 = a(1): s2 = a(2): ApplyTypedMore = s1 Or s2
        Case "Xor:SS": s1 = a(1): s2 = a(2): ApplyTypedMore = s1 Xor s2
        Case "Eqv:SS": s1 = a(1): s2 = a(2): ApplyTypedMore = s1 Eqv s2
        Case "Imp:SS": s1 = a(1): s2 = a(2): ApplyTypedMore = s1 Imp s2
        Case "And:DD": d1 = a(1): d2 = a(2): ApplyTypedMore = d1 And d2
        Case "Or:DD": d1 = a(1): d2 = a(2): ApplyTypedMore = d1 Or d2
        Case "Xor:DD": d1 = a(1): d2 = a(2): ApplyTypedMore = d1 Xor d2
        Case "Eqv:DD": d1 = a(1): d2 = a(2): ApplyTypedMore = d1 Eqv d2
        Case "Imp:DD": d1 = a(1): d2 = a(2): ApplyTypedMore = d1 Imp d2
        Case "And:LL": l1 = a(1): l2 = a(2): ApplyTypedMore = l1 And l2
        Case "Or:LL": l1 = a(1): l2 = a(2): ApplyTypedMore = l1 Or l2
        Case "Xor:LL": l1 = a(1): l2 = a(2): ApplyTypedMore = l1 Xor l2
        Case "Eqv:LL": l1 = a(1): l2 = a(2): ApplyTypedMore = l1 Eqv l2
        Case "Imp:LL": l1 = a(1): l2 = a(2): ApplyTypedMore = l1 Imp l2
        Case "And:II": i1 = a(1): i2 = a(2): ApplyTypedMore = i1 And i2
        Case "Or:II": i1 = a(1): i2 = a(2): ApplyTypedMore = i1 Or i2
        Case "Xor:II": i1 = a(1): i2 = a(2): ApplyTypedMore = i1 Xor i2
        Case "Eqv:II": i1 = a(1): i2 = a(2): ApplyTypedMore = i1 Eqv i2
        Case "Imp:II": i1 = a(1): i2 = a(2): ApplyTypedMore = i1 Imp i2
        Case "And:CC": c1 = a(1): c2 = a(2): ApplyTypedMore = c1 And c2
        Case "Or:CC": c1 = a(1): c2 = a(2): ApplyTypedMore = c1 Or c2
        Case "Xor:CC": c1 = a(1): c2 = a(2): ApplyTypedMore = c1 Xor c2
        Case "Eqv:CC": c1 = a(1): c2 = a(2): ApplyTypedMore = c1 Eqv c2
        Case "Imp:CC": c1 = a(1): c2 = a(2): ApplyTypedMore = c1 Imp c2
        Case "And:YY": y1 = a(1): y2 = a(2): ApplyTypedMore = y1 And y2
        Case "Or:YY": y1 = a(1): y2 = a(2): ApplyTypedMore = y1 Or y2
        Case "Xor:YY": y1 = a(1): y2 = a(2): ApplyTypedMore = y1 Xor y2
        Case "Eqv:YY": y1 = a(1): y2 = a(2): ApplyTypedMore = y1 Eqv y2
        Case "Imp:YY": y1 = a(1): y2 = a(2): ApplyTypedMore = y1 Imp y2
        Case "And:FF": f1 = a(1): f2 = a(2): ApplyTypedMore = f1 And f2
        Case "Or:FF": f1 = a(1): f2 = a(2): ApplyTypedMore = f1 Or f2
        Case "Xor:FF": f1 = a(1): f2 = a(2): ApplyTypedMore = f1 Xor f2
        Case "Eqv:FF": f1 = a(1): f2 = a(2): ApplyTypedMore = f1 Eqv f2
        Case "Imp:FF": f1 = a(1): f2 = a(2): ApplyTypedMore = f1 Imp f2
        Case "And:TT": t1 = a(1): t2 = a(2): ApplyTypedMore = t1 And t2
        Case "Or:TT": t1 = a(1): t2 = a(2): ApplyTypedMore = t1 Or t2
        Case "Xor:TT": t1 = a(1): t2 = a(2): ApplyTypedMore = t1 Xor t2
        Case "Eqv:TT": t1 = a(1): t2 = a(2): ApplyTypedMore = t1 Eqv t2
        Case "Imp:TT": t1 = a(1): t2 = a(2): ApplyTypedMore = t1 Imp t2
        Case "And:BB": b1 = a(1): b2 = a(2): ApplyTypedMore = b1 And b2
        Case "Or:BB": b1 = a(1): b2 = a(2): ApplyTypedMore = b1 Or b2
        Case "Xor:BB": b1 = a(1): b2 = a(2): ApplyTypedMore = b1 Xor b2
        Case "Eqv:BB": b1 = a(1): b2 = a(2): ApplyTypedMore = b1 Eqv b2
        Case "Imp:BB": b1 = a(1): b2 = a(2): ApplyTypedMore = b1 Imp b2
        Case "+=:SD": s1 = a(1): d2 = a(2): s1 = s1 + d2: ApplyTypedMore = s1
        Case "-=:SD": s1 = a(1): d2 = a(2): s1 = s1 - d2: ApplyTypedMore = s1
        Case "*=:SD": s1 = a(1): d2 = a(2): s1 = s1 * d2: ApplyTypedMore = s1
        Case "\=:SD": s1 = a(1): d2 = a(2): s1 = s1 \ d2: ApplyTypedMore = s1
        Case "Mod=:SD": s1 = a(1): d2 = a(2): s1 = s1 Mod d2: ApplyTypedMore = s1
        Case "+=:SL": s1 = a(1): l2 = a(2): s1 = s1 + l2: ApplyTypedMore = s1
        Case "-=:SL": s1 = a(1): l2 = a(2): s1 = s1 - l2: ApplyTypedMore = s1
        Case "*=:SL": s1 = a(1): l2 = a(2): s1 = s1 * l2: ApplyTypedMore = s1
        Case "\=:SL": s1 = a(1): l2 = a(2): s1 = s1 \ l2: ApplyTypedMore = s1
        Case "Mod=:SL": s1 = a(1): l2 = a(2): s1 = s1 Mod l2: ApplyTypedMore = s1
        Case "+=:SI": s1 = a(1): i2 = a(2): s1 = s1 + i2: ApplyTypedMore = s1
        Case "-=:SI": s1 = a(1): i2 = a(2): s1 = s1 - i2: ApplyTypedMore = s1
        Case "*=:SI": s1 = a(1): i2 = a(2): s1 = s1 * i2: ApplyTypedMore = s1
        Case "\=:SI": s1 = a(1): i2 = a(2): s1 = s1 \ i2: ApplyTypedMore = s1
        Case "Mod=:SI": s1 = a(1): i2 = a(2): s1 = s1 Mod i2: ApplyTypedMore = s1
        Case "+=:SC": s1 = a(1): c2 = a(2): s1 = s1 + c2: ApplyTypedMore = s1
        Case "-=:SC": s1 = a(1): c2 = a(2): s1 = s1 - c2: ApplyTypedMore = s1
        Case "*=:SC": s1 = a(1): c2 = a(2): s1 = s1 * c2: ApplyTypedMore = s1
        Case "\=:SC": s1 = a(1): c2 = a(2): s1 = s1 \ c2: ApplyTypedMore = s1
        Case "Mod=:SC": s1 = a(1): c2 = a(2): s1 = s1 Mod c2: ApplyTypedMore = s1
        Case "+=:SY": s1 = a(1): y2 = a(2): s1 = s1 + y2: ApplyTypedMore = s1
        Case "-=:SY": s1 = a(1): y2 = a(2): s1 = s1 - y2: ApplyTypedMore = s1
        Case "*=:SY": s1 = a(1): y2 = a(2): s1 = s1 * y2: ApplyTypedMore = s1
        Case "\=:SY": s1 = a(1): y2 = a(2): s1 = s1 \ y2: ApplyTypedMore = s1
        Case "Mod=:SY": s1 = a(1): y2 = a(2): s1 = s1 Mod y2: ApplyTypedMore = s1
        Case "+=:SF": s1 = a(1): f2 = a(2): s1 = s1 + f2: ApplyTypedMore = s1
        Case "-=:SF": s1 = a(1): f2 = a(2): s1 = s1 - f2: ApplyTypedMore = s1
        Case "*=:SF": s1 = a(1): f2 = a(2): s1 = s1 * f2: ApplyTypedMore = s1
        Case "\=:SF": s1 = a(1): f2 = a(2): s1 = s1 \ f2: ApplyTypedMore = s1
        Case "Mod=:SF": s1 = a(1): f2 = a(2): s1 = s1 Mod f2: ApplyTypedMore = s1
        Case "+=:ST": s1 = a(1): t2 = a(2): s1 = s1 + t2: ApplyTypedMore = s1
        Case "-=:ST": s1 = a(1): t2 = a(2): s1 = s1 - t2: ApplyTypedMore = s1
        Case "*=:ST": s1 = a(1): t2 = a(2): s1 = s1 * t2: ApplyTypedMore = s1
        Case "\=:ST": s1 = a(1): t2 = a(2): s1 = s1 \ t2: ApplyTypedMore = s1
        Case "Mod=:ST": s1 = a(1): t2 = a(2): s1 = s1 Mod t2: ApplyTypedMore = s1
        Case "+=:SB": s1 = a(1): b2 = a(2): s1 = s1 + b2: ApplyTypedMore = s1
        Case "-=:SB": s1 = a(1): b2 = a(2): s1 = s1 - b2: ApplyTypedMore = s1
        Case "*=:SB": s1 = a(1): b2 = a(2): s1 = s1 * b2: ApplyTypedMore = s1
        Case "\=:SB": s1 = a(1): b2 = a(2): s1 = s1 \ b2: ApplyTypedMore = s1
        Case "Mod=:SB": s1 = a(1): b2 = a(2): s1 = s1 Mod b2: ApplyTypedMore = s1
        Case "+=:DS": d1 = a(1): s2 = a(2): d1 = d1 + s2: ApplyTypedMore = d1
        Case "-=:DS": d1 = a(1): s2 = a(2): d1 = d1 - s2: ApplyTypedMore = d1
        Case "*=:DS": d1 = a(1): s2 = a(2): d1 = d1 * s2: ApplyTypedMore = d1
        Case "\=:DS": d1 = a(1): s2 = a(2): d1 = d1 \ s2: ApplyTypedMore = d1
        Case "Mod=:DS": d1 = a(1): s2 = a(2): d1 = d1 Mod s2: ApplyTypedMore = d1
        Case "+=:LS": l1 = a(1): s2 = a(2): l1 = l1 + s2: ApplyTypedMore = l1
        Case "-=:LS": l1 = a(1): s2 = a(2): l1 = l1 - s2: ApplyTypedMore = l1
        Case "*=:LS": l1 = a(1): s2 = a(2): l1 = l1 * s2: ApplyTypedMore = l1
        Case "\=:LS": l1 = a(1): s2 = a(2): l1 = l1 \ s2: ApplyTypedMore = l1
        Case "Mod=:LS": l1 = a(1): s2 = a(2): l1 = l1 Mod s2: ApplyTypedMore = l1
        Case "+=:IS": i1 = a(1): s2 = a(2): i1 = i1 + s2: ApplyTypedMore = i1
        Case "-=:IS": i1 = a(1): s2 = a(2): i1 = i1 - s2: ApplyTypedMore = i1
        Case "*=:IS": i1 = a(1): s2 = a(2): i1 = i1 * s2: ApplyTypedMore = i1
        Case "\=:IS": i1 = a(1): s2 = a(2): i1 = i1 \ s2: ApplyTypedMore = i1
        Case "Mod=:IS": i1 = a(1): s2 = a(2): i1 = i1 Mod s2: ApplyTypedMore = i1
        Case "+=:CS": c1 = a(1): s2 = a(2): c1 = c1 + s2: ApplyTypedMore = c1
        Case "-=:CS": c1 = a(1): s2 = a(2): c1 = c1 - s2: ApplyTypedMore = c1
        Case "*=:CS": c1 = a(1): s2 = a(2): c1 = c1 * s2: ApplyTypedMore = c1
        Case "\=:CS": c1 = a(1): s2 = a(2): c1 = c1 \ s2: ApplyTypedMore = c1
        Case "Mod=:CS": c1 = a(1): s2 = a(2): c1 = c1 Mod s2: ApplyTypedMore = c1
        Case "+=:YS": y1 = a(1): s2 = a(2): y1 = y1 + s2: ApplyTypedMore = y1
        Case "-=:YS": y1 = a(1): s2 = a(2): y1 = y1 - s2: ApplyTypedMore = y1
        Case "*=:YS": y1 = a(1): s2 = a(2): y1 = y1 * s2: ApplyTypedMore = y1
        Case "\=:YS": y1 = a(1): s2 = a(2): y1 = y1 \ s2: ApplyTypedMore = y1
        Case "Mod=:YS": y1 = a(1): s2 = a(2): y1 = y1 Mod s2: ApplyTypedMore = y1
        Case "+=:FS": f1 = a(1): s2 = a(2): f1 = f1 + s2: ApplyTypedMore = f1
        Case "-=:FS": f1 = a(1): s2 = a(2): f1 = f1 - s2: ApplyTypedMore = f1
        Case "*=:FS": f1 = a(1): s2 = a(2): f1 = f1 * s2: ApplyTypedMore = f1
        Case "\=:FS": f1 = a(1): s2 = a(2): f1 = f1 \ s2: ApplyTypedMore = f1
        Case "Mod=:FS": f1 = a(1): s2 = a(2): f1 = f1 Mod s2: ApplyTypedMore = f1
        Case "+=:TS": t1 = a(1): s2 = a(2): t1 = t1 + s2: ApplyTypedMore = t1
        Case "-=:TS": t1 = a(1): s2 = a(2): t1 = t1 - s2: ApplyTypedMore = t1
        Case "*=:TS": t1 = a(1): s2 = a(2): t1 = t1 * s2: ApplyTypedMore = t1
        Case "\=:TS": t1 = a(1): s2 = a(2): t1 = t1 \ s2: ApplyTypedMore = t1
        Case "Mod=:TS": t1 = a(1): s2 = a(2): t1 = t1 Mod s2: ApplyTypedMore = t1
        Case "+=:BS": b1 = a(1): s2 = a(2): b1 = b1 + s2: ApplyTypedMore = b1
        Case "-=:BS": b1 = a(1): s2 = a(2): b1 = b1 - s2: ApplyTypedMore = b1
        Case "*=:BS": b1 = a(1): s2 = a(2): b1 = b1 * s2: ApplyTypedMore = b1
        Case "\=:BS": b1 = a(1): s2 = a(2): b1 = b1 \ s2: ApplyTypedMore = b1
        Case "Mod=:BS": b1 = a(1): s2 = a(2): b1 = b1 Mod s2: ApplyTypedMore = b1
        Case "+=:SS": s1 = a(1): s2 = a(2): s1 = s1 + s2: ApplyTypedMore = s1
        Case "-=:SS": s1 = a(1): s2 = a(2): s1 = s1 - s2: ApplyTypedMore = s1
        Case "*=:SS": s1 = a(1): s2 = a(2): s1 = s1 * s2: ApplyTypedMore = s1
        Case "\=:SS": s1 = a(1): s2 = a(2): s1 = s1 \ s2: ApplyTypedMore = s1
        Case "Mod=:SS": s1 = a(1): s2 = a(2): s1 = s1 Mod s2: ApplyTypedMore = s1
        Case "+=:DD": d1 = a(1): d2 = a(2): d1 = d1 + d2: ApplyTypedMore = d1
        Case "-=:DD": d1 = a(1): d2 = a(2): d1 = d1 - d2: ApplyTypedMore = d1
        Case "*=:DD": d1 = a(1): d2 = a(2): d1 = d1 * d2: ApplyTypedMore = d1
        Case "\=:DD": d1 = a(1): d2 = a(2): d1 = d1 \ d2: ApplyTypedMore = d1
        Case "Mod=:DD": d1 = a(1): d2 = a(2): d1 = d1 Mod d2: ApplyTypedMore = d1
        Case "+=:LL": l1 = a(1): l2 = a(2): l1 = l1 + l2: ApplyTypedMore = l1
        Case "-=:LL": l1 = a(1): l2 = a(2): l1 = l1 - l2: ApplyTypedMore = l1
        Case "*=:LL": l1 = a(1): l2 = a(2): l1 = l1 * l2: ApplyTypedMore = l1
        Case "\=:LL": l1 = a(1): l2 = a(2): l1 = l1 \ l2: ApplyTypedMore = l1
        Case "Mod=:LL": l1 = a(1): l2 = a(2): l1 = l1 Mod l2: ApplyTypedMore = l1
        Case "+=:II": i1 = a(1): i2 = a(2): i1 = i1 + i2: ApplyTypedMore = i1
        Case "-=:II": i1 = a(1): i2 = a(2): i1 = i1 - i2: ApplyTypedMore = i1
        Case "*=:II": i1 = a(1): i2 = a(2): i1 = i1 * i2: ApplyTypedMore = i1
        Case "\=:II": i1 = a(1): i2 = a(2): i1 = i1 \ i2: ApplyTypedMore = i1
        Case "Mod=:II": i1 = a(1): i2 = a(2): i1 = i1 Mod i2: ApplyTypedMore = i1
        Case "+=:CC": c1 = a(1): c2 = a(2): c1 = c1 + c2: ApplyTypedMore = c1
        Case "-=:CC": c1 = a(1): c2 = a(2): c1 = c1 - c2: ApplyTypedMore = c1
        Case "*=:CC": c1 = a(1): c2 = a(2): c1 = c1 * c2: ApplyTypedMore = c1
        Case "\=:CC": c1 = a(1): c2 = a(2): c1 = c1 \ c2: ApplyTypedMore = c1
        Case "Mod=:CC": c1 = a(1): c2 = a(2): c1 = c1 Mod c2: ApplyTypedMore = c1
        Case "+=:YY": y1 = a(1): y2 = a(2): y1 = y1 + y2: ApplyTypedMore = y1
        Case "-=:YY": y1 = a(1): y2 = a(2): y1 = y1 - y2: ApplyTypedMore = y1
        Case "*=:YY": y1 = a(1): y2 = a(2): y1 = y1 * y2: ApplyTypedMore = y1
        Case "\=:YY": y1 = a(1): y2 = a(2): y1 = y1 \ y2: ApplyTypedMore = y1
        Case "Mod=:YY": y1 = a(1): y2 = a(2): y1 = y1 Mod y2: ApplyTypedMore = y1
        Case "+=:FF": f1 = a(1): f2 = a(2): f1 = f1 + f2: ApplyTypedMore = f1
        Case "-=:FF": f1 = a(1): f2 = a(2): f1 = f1 - f2: ApplyTypedMore = f1
        Case "*=:FF": f1 = a(1): f2 = a(2): f1 = f1 * f2: ApplyTypedMore = f1
        Case "\=:FF": f1 = a(1): f2 = a(2): f1 = f1 \ f2: ApplyTypedMore = f1
        Case "Mod=:FF": f1 = a(1): f2 = a(2): f1 = f1 Mod f2: ApplyTypedMore = f1
        Case "+=:TT": t1 = a(1): t2 = a(2): t1 = t1 + t2: ApplyTypedMore = t1
        Case "-=:TT": t1 = a(1): t2 = a(2): t1 = t1 - t2: ApplyTypedMore = t1
        Case "*=:TT": t1 = a(1): t2 = a(2): t1 = t1 * t2: ApplyTypedMore = t1
        Case "\=:TT": t1 = a(1): t2 = a(2): t1 = t1 \ t2: ApplyTypedMore = t1
        Case "Mod=:TT": t1 = a(1): t2 = a(2): t1 = t1 Mod t2: ApplyTypedMore = t1
        Case "+=:BB": b1 = a(1): b2 = a(2): b1 = b1 + b2: ApplyTypedMore = b1
        Case "-=:BB": b1 = a(1): b2 = a(2): b1 = b1 - b2: ApplyTypedMore = b1
        Case "*=:BB": b1 = a(1): b2 = a(2): b1 = b1 * b2: ApplyTypedMore = b1
        Case "\=:BB": b1 = a(1): b2 = a(2): b1 = b1 \ b2: ApplyTypedMore = b1
        Case "Mod=:BB": b1 = a(1): b2 = a(2): b1 = b1 Mod b2: ApplyTypedMore = b1
        Case Else: Err.Raise 1002, "AtlasProbe", "no call for 2 " & fn
    End Select
End Function

' One-argument functions and unary operators of a typed variable (dc-759hh.4): the argument is
' Let into the typed variable first; the function is "<fn>:<type>", e.g. "CStr:D".
Private Function ApplyTypedFn(ByVal fn As String, a() As Variant) As Variant
    Dim s1 As String, d1 As Double, l1 As Long, i1 As Integer, c1 As Currency, y1 As Byte
    Dim f1 As Single, t1 As Date, b1 As Boolean
    Select Case fn
        Case "CStr:D": d1 = a(1): ApplyTypedFn = CStr(d1)
        Case "Str:D": d1 = a(1): ApplyTypedFn = Str(d1)
        Case "Format:D": d1 = a(1): ApplyTypedFn = Format(d1)
        Case "Len:D": d1 = a(1): ApplyTypedFn = Len(d1)
        Case "LenB:D": d1 = a(1): ApplyTypedFn = LenB(d1)
        Case "Hex:D": d1 = a(1): ApplyTypedFn = Hex(d1)
        Case "Oct:D": d1 = a(1): ApplyTypedFn = Oct(d1)
        Case "Abs:D": d1 = a(1): ApplyTypedFn = Abs(d1)
        Case "Int:D": d1 = a(1): ApplyTypedFn = Int(d1)
        Case "Fix:D": d1 = a(1): ApplyTypedFn = Fix(d1)
        Case "Sgn:D": d1 = a(1): ApplyTypedFn = Sgn(d1)
        Case "Round:D": d1 = a(1): ApplyTypedFn = Round(d1)
        Case "CInt:D": d1 = a(1): ApplyTypedFn = CInt(d1)
        Case "CLng:D": d1 = a(1): ApplyTypedFn = CLng(d1)
        Case "CByte:D": d1 = a(1): ApplyTypedFn = CByte(d1)
        Case "CCur:D": d1 = a(1): ApplyTypedFn = CCur(d1)
        Case "CSng:D": d1 = a(1): ApplyTypedFn = CSng(d1)
        Case "CBool:D": d1 = a(1): ApplyTypedFn = CBool(d1)
        Case "CDate:D": d1 = a(1): ApplyTypedFn = CDate(d1)
        Case "Sqr:D": d1 = a(1): ApplyTypedFn = Sqr(d1)
        Case "Exp:D": d1 = a(1): ApplyTypedFn = Exp(d1)
        Case "Log:D": d1 = a(1): ApplyTypedFn = Log(d1)
        Case "Atn:D": d1 = a(1): ApplyTypedFn = Atn(d1)
        Case "Sin:D": d1 = a(1): ApplyTypedFn = Sin(d1)
        Case "Neg:D": d1 = a(1): ApplyTypedFn = -d1
        Case "Not:D": d1 = a(1): ApplyTypedFn = Not d1
        Case "CStr:F": f1 = a(1): ApplyTypedFn = CStr(f1)
        Case "Str:F": f1 = a(1): ApplyTypedFn = Str(f1)
        Case "Format:F": f1 = a(1): ApplyTypedFn = Format(f1)
        Case "Len:F": f1 = a(1): ApplyTypedFn = Len(f1)
        Case "Abs:F": f1 = a(1): ApplyTypedFn = Abs(f1)
        Case "Int:F": f1 = a(1): ApplyTypedFn = Int(f1)
        Case "Fix:F": f1 = a(1): ApplyTypedFn = Fix(f1)
        Case "Round:F": f1 = a(1): ApplyTypedFn = Round(f1)
        Case "CDbl:F": f1 = a(1): ApplyTypedFn = CDbl(f1)
        Case "CInt:F": f1 = a(1): ApplyTypedFn = CInt(f1)
        Case "Neg:F": f1 = a(1): ApplyTypedFn = -f1
        Case "CStr:C": c1 = a(1): ApplyTypedFn = CStr(c1)
        Case "Str:C": c1 = a(1): ApplyTypedFn = Str(c1)
        Case "Format:C": c1 = a(1): ApplyTypedFn = Format(c1)
        Case "Len:C": c1 = a(1): ApplyTypedFn = Len(c1)
        Case "Abs:C": c1 = a(1): ApplyTypedFn = Abs(c1)
        Case "Int:C": c1 = a(1): ApplyTypedFn = Int(c1)
        Case "Fix:C": c1 = a(1): ApplyTypedFn = Fix(c1)
        Case "Round:C": c1 = a(1): ApplyTypedFn = Round(c1)
        Case "CDbl:C": c1 = a(1): ApplyTypedFn = CDbl(c1)
        Case "CLng:C": c1 = a(1): ApplyTypedFn = CLng(c1)
        Case "Neg:C": c1 = a(1): ApplyTypedFn = -c1
        Case "CStr:T": t1 = a(1): ApplyTypedFn = CStr(t1)
        Case "Format:T": t1 = a(1): ApplyTypedFn = Format(t1)
        Case "Len:T": t1 = a(1): ApplyTypedFn = Len(t1)
        Case "Int:T": t1 = a(1): ApplyTypedFn = Int(t1)
        Case "Fix:T": t1 = a(1): ApplyTypedFn = Fix(t1)
        Case "CDbl:T": t1 = a(1): ApplyTypedFn = CDbl(t1)
        Case "Abs:T": t1 = a(1): ApplyTypedFn = Abs(t1)
        Case "Neg:T": t1 = a(1): ApplyTypedFn = -t1
        Case "CStr:L": l1 = a(1): ApplyTypedFn = CStr(l1)
        Case "Len:L": l1 = a(1): ApplyTypedFn = Len(l1)
        Case "Abs:L": l1 = a(1): ApplyTypedFn = Abs(l1)
        Case "Hex:L": l1 = a(1): ApplyTypedFn = Hex(l1)
        Case "Neg:L": l1 = a(1): ApplyTypedFn = -l1
        Case "Not:L": l1 = a(1): ApplyTypedFn = Not l1
        Case "CDbl:L": l1 = a(1): ApplyTypedFn = CDbl(l1)
        Case "CStr:I": i1 = a(1): ApplyTypedFn = CStr(i1)
        Case "Len:I": i1 = a(1): ApplyTypedFn = Len(i1)
        Case "Abs:I": i1 = a(1): ApplyTypedFn = Abs(i1)
        Case "Hex:I": i1 = a(1): ApplyTypedFn = Hex(i1)
        Case "Neg:I": i1 = a(1): ApplyTypedFn = -i1
        Case "Not:I": i1 = a(1): ApplyTypedFn = Not i1
        Case "CDbl:I": i1 = a(1): ApplyTypedFn = CDbl(i1)
        Case "CStr:Y": y1 = a(1): ApplyTypedFn = CStr(y1)
        Case "Len:Y": y1 = a(1): ApplyTypedFn = Len(y1)
        Case "Hex:Y": y1 = a(1): ApplyTypedFn = Hex(y1)
        Case "Neg:Y": y1 = a(1): ApplyTypedFn = -y1
        Case "Not:Y": y1 = a(1): ApplyTypedFn = Not y1
        Case "CStr:B": b1 = a(1): ApplyTypedFn = CStr(b1)
        Case "Len:B": b1 = a(1): ApplyTypedFn = Len(b1)
        Case "Neg:B": b1 = a(1): ApplyTypedFn = -b1
        Case "Not:B": b1 = a(1): ApplyTypedFn = Not b1
        Case "CDbl:B": b1 = a(1): ApplyTypedFn = CDbl(b1)
        Case "Len:S": s1 = a(1): ApplyTypedFn = Len(s1)
        Case "LenB:S": s1 = a(1): ApplyTypedFn = LenB(s1)
        Case "CDbl:S": s1 = a(1): ApplyTypedFn = CDbl(s1)
        Case "Val:S": s1 = a(1): ApplyTypedFn = Val(s1)
        Case "Abs:S": s1 = a(1): ApplyTypedFn = Abs(s1)
        Case "Int:S": s1 = a(1): ApplyTypedFn = Int(s1)
        Case "Neg:S": s1 = a(1): ApplyTypedFn = -s1
        Case "Not:S": s1 = a(1): ApplyTypedFn = Not s1
        Case "If:S": s1 = a(1): If s1 Then ApplyTypedFn = True Else ApplyTypedFn = False
        Case "If:D": d1 = a(1): If d1 Then ApplyTypedFn = True Else ApplyTypedFn = False
        Case "If:F": f1 = a(1): If f1 Then ApplyTypedFn = True Else ApplyTypedFn = False
        Case "If:C": c1 = a(1): If c1 Then ApplyTypedFn = True Else ApplyTypedFn = False
        Case "If:T": t1 = a(1): If t1 Then ApplyTypedFn = True Else ApplyTypedFn = False
        Case "If:L": l1 = a(1): If l1 Then ApplyTypedFn = True Else ApplyTypedFn = False
        Case "If:I": i1 = a(1): If i1 Then ApplyTypedFn = True Else ApplyTypedFn = False
        Case "If:Y": y1 = a(1): If y1 Then ApplyTypedFn = True Else ApplyTypedFn = False
        Case "If:B": b1 = a(1): If b1 Then ApplyTypedFn = True Else ApplyTypedFn = False
        Case "CBool:S": s1 = a(1): ApplyTypedFn = CBool(s1)
        Case Else: Err.Raise 1002, "AtlasProbe", "no call for 1 " & fn
    End Select
End Function

' The Double array of a(first) .. a(n), for NPV, IRR and MIRR.
Private Function Flows(a() As Variant, ByVal first As Long, ByVal n As Long) As Double()
    Dim d() As Double, i As Long
    ReDim d(0 To n - first)
    For i = first To n
        d(i - first) = a(i)
    Next
    Flows = d
End Function

' Financial functions (dc-759hh.7). NPV takes the rate then the flows; IRR the flows; IRRGuess the
' guess then the flows; MIRR the finance and reinvest rates then the flows.
Private Function ApplyFinancial(ByVal fn As String, a() As Variant, ByVal n As Long) As Variant
    Dim d() As Double
    Select Case n & " " & fn
        Case "3 Pmt": ApplyFinancial = Pmt(a(1), a(2), a(3))
        Case "4 Pmt": ApplyFinancial = Pmt(a(1), a(2), a(3), a(4))
        Case "5 Pmt": ApplyFinancial = Pmt(a(1), a(2), a(3), a(4), a(5))
        Case "4 IPmt": ApplyFinancial = IPmt(a(1), a(2), a(3), a(4))
        Case "6 IPmt": ApplyFinancial = IPmt(a(1), a(2), a(3), a(4), a(5), a(6))
        Case "4 PPmt": ApplyFinancial = PPmt(a(1), a(2), a(3), a(4))
        Case "6 PPmt": ApplyFinancial = PPmt(a(1), a(2), a(3), a(4), a(5), a(6))
        Case "3 PV": ApplyFinancial = PV(a(1), a(2), a(3))
        Case "5 PV": ApplyFinancial = PV(a(1), a(2), a(3), a(4), a(5))
        Case "3 FV": ApplyFinancial = FV(a(1), a(2), a(3))
        Case "5 FV": ApplyFinancial = FV(a(1), a(2), a(3), a(4), a(5))
        Case "3 NPer": ApplyFinancial = NPer(a(1), a(2), a(3))
        Case "5 NPer": ApplyFinancial = NPer(a(1), a(2), a(3), a(4), a(5))
        Case "3 Rate": ApplyFinancial = Rate(a(1), a(2), a(3))
        Case "5 Rate": ApplyFinancial = Rate(a(1), a(2), a(3), a(4), a(5))
        Case "6 Rate": ApplyFinancial = Rate(a(1), a(2), a(3), a(4), a(5), a(6))
        Case "3 SLN": ApplyFinancial = SLN(a(1), a(2), a(3))
        Case "4 SYD": ApplyFinancial = SYD(a(1), a(2), a(3), a(4))
        Case "4 DDB": ApplyFinancial = DDB(a(1), a(2), a(3), a(4))
        Case "5 DDB": ApplyFinancial = DDB(a(1), a(2), a(3), a(4), a(5))
        Case Else
            Select Case fn
                Case "NPV"
                    d = Flows(a, 2, n)
                    ApplyFinancial = NPV(a(1), d)
                Case "IRR"
                    d = Flows(a, 1, n)
                    ApplyFinancial = IRR(d)
                Case "IRRGuess"
                    d = Flows(a, 2, n)
                    ApplyFinancial = IRR(d, a(1))
                Case "MIRR"
                    d = Flows(a, 3, n)
                    ApplyFinancial = MIRR(d, a(1), a(2))
                Case Else: Err.Raise 1002, "AtlasProbe", "no call for " & n & " " & fn
            End Select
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
