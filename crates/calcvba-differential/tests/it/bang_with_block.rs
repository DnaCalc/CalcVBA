//! `!Name` inside `With x` is `x.DefaultMember("Name")` (MS-VBAL 5.6.14) wherever an expression
//! or a statement can start, on VM3 and the JIT, early and late bound.

use calcvba_differential::{Canon, Executor, run_modules};
use calcvba_symbol::manifest::ModuleKind::{Class, Procedural};

/// As DAO's `Recordset`: the default member only reads, and gives an object with a `Value`.
/// `Set rs!Name = x` puts an object in the place of the field.
const RS: &str = "Public Kin As Rs\n\
Private one As New Field\n\
Public Property Get Current() As Object\n    Set Current = one\nEnd Property\n\
Public Property Get Plain(ByVal key As String) As Variant\n    Plain = 1\nEnd Property\n\
Public Function Find(ByVal key As String, Optional ByVal other As String) As Object\n\
    If other = \"\" Then Set Find = one Else Set Find = Item(other)\n\
End Function\n\
Public Function Whole() As Object\n    Set Whole = one\nEnd Function\n\
Private names As New Collection, slots(3) As Long\n\
Public Property Get Item(ByVal key As String) As Object\n\
Attribute Item.VB_UserMemId = 0\n\
    Dim one As Object, f As Field\n\
    For Each one In names\n\
        If one.Key = key Then Set Item = one: Exit Property\n\
    Next\n\
    Set f = New Field: f.Key = key: names.Add f: Set Item = f\n\
End Property\n\
Public Property Set Item(ByVal key As String, ByVal value As Object)\n\
    value.Key = \"\": names.Add value: value.Key = key\n\
End Property\n\
Public Function Slot(ByVal at As Variant) As Long\n\
    slots(at) = 5: Slot = slots(at) + slots(2)\n\
End Function\n\
Public Sub Update()\n\
End Sub\n";
const FIELD: &str = "Private held As Variant\n\
Public Key As String\n\
Public Property Get Value() As Variant\n\
Attribute Value.VB_UserMemId = 0\n\
    Value = held\n\
End Property\n\
Public Property Let Value(ByVal v As Variant)\n\
    held = v\n\
End Property\n\
Public Sub Put(ByVal v As Variant)\n\
    held = v\n\
End Sub\n";
/// A default member that reads, writes and sets by key.
const BAG: &str = "Private names As New Collection, slots(3) As Long\n\
Public Property Get Item(ByVal key As String) As Variant\n\
Attribute Item.VB_UserMemId = 0\n\
    If IsObject(names(key)) Then Set Item = names(key) Else Item = names(key)\n\
End Property\n\
Public Property Let Item(ByVal key As String, ByVal value As Variant)\n\
    On Error Resume Next\n\
    names.Remove key\n\
    On Error GoTo 0\n\
    names.Add value, key\n\
End Property\n\
Public Property Set Item(ByVal key As String, ByVal value As Variant)\n\
    names.Add value, key\n\
End Property\n\
Public Function Slot(ByVal at As Variant) As Long\n\
    slots(at) = 5: Slot = slots(at) + slots(2)\n\
End Function\n\
Public Sub Update()\n\
End Sub\n";

/// A name, the lines inside `With rs`, and what `r` holds after them. A `bag:` case needs values
/// where a recordset gives `Field` objects.
const CASES: &[Case] = &[
    ("let", "!Code = 5\nr = !Code", "5"),
    ("explicit let", "Let !Code = 5\nr = !Code", "5"),
    (
        "from another field",
        "!Other = 2\n!Code = !Other + 1\nr = !Code",
        "3",
    ),
    (
        "brackets",
        "![Field With Spaces] = 5\nr = ![Field With Spaces]",
        "5",
    ),
    (
        "between members",
        ".Update\n!Code = 5\n.Update\nr = !Code",
        "5",
    ),
    ("no spaces", "!Code=5\nr=!Code", "5"),
    (
        "argument",
        "!Code = 5\nNote !Code\nNote (!Code)\nCall Note(!Code)\nr = noted",
        "555",
    ),
    (
        "second argument",
        "!A = 5\n!B = 6\nNote2 !A, !B\nNote2 1, !B\nr = noted",
        "5616",
    ),
    (
        "function argument",
        "!Code = 5\nr = CStr(!Code) & Len(!Code & \"ab\")",
        "53",
    ),
    (
        "debug print",
        "!Code = 5\nDebug.Print !Code\nDebug.Print !Code; !Code, !Code\nr = !Code",
        "5",
    ),
    ("outside name", "rs!Code = 5\nr = rs!Code & !Code", "55"),
    (
        "after a colon",
        "r = 1: !Code = 5: !Other = 6: r = !Code & !Other",
        "56",
    ),
    ("line number", "10 !Code = 5\n20 r = !Code", "5"),
    ("line number colon", "10: !Code = 5\nr = !Code", "5"),
    ("label", "here: !Code = 5\nr = !Code", "5"),
    ("label alone", "GoTo here\nhere:\n!Code = 5\nr = !Code", "5"),
    ("then", "If True Then !Code = 5\nr = !Code", "5"),
    (
        "then else",
        "If False Then !Code = 4 Else !Code = 5\nr = !Code",
        "5",
    ),
    (
        "then colon",
        "If True Then !Code = 5: !Other = 6 Else !Code = 1\nr = !Code & !Other",
        "56",
    ),
    (
        "block if",
        "!Code = 1\nIf !Code = 1 Then\n!Code = 5\nElseIf !Code = 2 Then\n!Code = 6\nElse\n!Code = 7\nEnd If\nr = !Code",
        "5",
    ),
    (
        "block else",
        "If False Then\nElse: !Code = 5\nEnd If\nr = !Code",
        "5",
    ),
    (
        "case",
        "Select Case 2\nCase 1: !Code = 4\nCase 2: !Code = 5\nCase Else: !Code = 6\nEnd Select\nr = !Code",
        "5",
    ),
    (
        "case else",
        "Select Case 3\nCase 2: !Code = 5\nCase Else: !Code = 6\nEnd Select\nr = !Code",
        "6",
    ),
    (
        "select on",
        "!Code = 2\nSelect Case !Code\nCase !Code: r = 5\nEnd Select",
        "5",
    ),
    (
        "vba words",
        "!Date = 1\n!Name = 2\n!Open = 3\n!Close = 4\n!Print = 5\n!Type = 6\n!End = 7\n!If = 8\n!Next = 9\nr = !Date & !Name & !Open & !Close & !Print & !Type & !End & !If & !Next",
        "123456789",
    ),
    (
        "more words",
        "!Get = 1\n!Put = 2\n!Set = 3\n!Let = 4\n!Then = 5\n!Else = 6\n!To = 7\n!String = 8\n!Loop = 9\nr = !Get & !Put & !Set & !Let & !Then & !Else & !To & !String & !Loop",
        "123456789",
    ),
    (
        "words in lines",
        "If True Then !Else = 5 Else !Then = 6\nr = !Else: !Case = 1: r = r & !Case",
        "51",
    ),
    (
        "words outside",
        "rs!Date = 1: rs!Name = 2: rs!Open = 3\nr = rs!Date & rs!Name & rs!Open",
        "123",
    ),
    (
        "suffix character",
        "Dim x!, y As Single\nx! = 1\ny = x! + 1!\n!Code = x!\nr = y & !Code & x!",
        "211",
    ),
    (
        "suffix then bang",
        "Dim x!\nx! = 1\nx = x! + 2\n!Code = x\nr = !Code",
        "3",
    ),
    (
        "bag: loop bounds",
        "!A = 1\n!B = 3\nFor i = !A To !B Step !A\nr = r & i\nNext\nDo While !A < 3: !A = !A + 1: Loop\nr = r & !A",
        "1233",
    ),
    (
        "operators",
        "!A = 2\n!B = 3\nr = !A * !B & -!A & (!A < !B) & (Not !A = !B)",
        "6-2TrueTrue",
    ),
    ("continued value", "!Code = _\n5\nr = _\n!Code", "5"),
    ("continued target", "!Code _\n= 5\nr = !Code", "5"),
    (
        "comment",
        "!Code = 5 ' a note\n!Other = 6 'x!y\nr = !Code & !Other",
        "56",
    ),
    (
        "nested with",
        "!Code = 1\nDim q As New Bag\nWith q\n!Code = 2\nr = !Code\nEnd With\nr = r & !Code",
        "21",
    ),
    (
        "nested on a field",
        "Set !Inner = New Field\nWith !Inner\n.Value = 5\nr = .Value\nEnd With",
        "5",
    ),
    (
        "set",
        "Dim o As New Field\no.Value = 5\nSet !Code = o\nr = !Code.Value",
        "5",
    ),
    (
        "set from",
        "Set !Code = New Field\n!Code.Value = 5\nDim o As Object\nSet o = !Code\nr = o.Value",
        "5",
    ),
    (
        "member of a field",
        "Set !Code = New Field\n!Code.Value = 5\nr = !Code.Value & !Code.Value",
        "55",
    ),
    (
        "array element",
        "Dim a(2)\n!Code = 5\na(1) = !Code\n!Code = a(1) + 1\nr = a(1) & !Code & a(!Code - 5)",
        "565",
    ),
    (
        "bag: bang after bang",
        "Set !A = New Bag\n!A!B = 5\nr = !A!B\nrs!A!B = 6\nr = r & rs!A!B",
        "56",
    ),
    (
        "bag: index after bang",
        "Set !A = New Bag\n!A(\"B\") = 5\nr = !A(\"B\") & !A!B",
        "55",
    ),
    ("type character", "!Code$ = 5\nr = !Code$ & !Code", "55"),
    (
        "is and like",
        "Set !A = New Field\nr = (!A Is Nothing)\n!B = \"abc\"\nr = r & (!B Like \"a*\")",
        "FalseTrue",
    ),
    (
        "named argument",
        "!Code = 5\nNote value:=!Code\nr = noted",
        "5",
    ),
    (
        "no space after a word",
        "If True Then!Code = 5 Else!Code = 6\nr = !Code",
        "5",
    ),
    (
        "suffixes among names",
        "Dim x!, y!\nx! = 1: y! = 2\nIf x! = 1 Then r = x!*2 & y!\nNote2 x!, y!\nr = r & noted",
        "2212",
    ),
    ("if not", "!No = False\nIf Not !No Then r = 5", "5"),
    (
        "if and",
        "!Yes = True: !No = False\nIf Not !No And !Yes Then r = 5",
        "5",
    ),
    (
        "do until",
        "!Yes = False\nDo Until !Yes: !Yes = True: r = r & 6: Loop\nDo: r = r & 7: Loop Until !Yes",
        "67",
    ),
    (
        "method call",
        "Set !F = New Field\n!F.Put 5\nCall !F.Put(!F.Value + 1)\nr = !F.Value",
        "6",
    ),
    (
        "bag: for each",
        "Dim c As New Collection, one As Variant\nc.Add 5: c.Add 6\nSet !All = c\nFor Each one In !All\nr = r & one\nNext",
        "56",
    ),
    (
        "if",
        "!Yes = True\nIf !Yes Then r = 5\nIf !Yes Then\nr = r & 6\nEnd If",
        "56",
    ),
    (
        "while",
        "!Yes = True\nWhile !Yes: !Yes = False: r = r & 6: Wend",
        "6",
    ),
    (
        "index read",
        "!N = 2\nDim a(3) As Long\na(2) = 5\nr = a(!N)",
        "5",
    ),
    (
        "index write",
        "!N = 2\nDim a(3) As Long\na(!N) = 5\nr = a(2)",
        "5",
    ),
    (
        "index of a variant array",
        "!N = 1\nDim v As Variant\nv = Array(4, 5)\nr = v(!N)\nv(!N) = 6\nr = r & v(1)",
        "56",
    ),
    (
        "index of two dimensions",
        "!N = 1\nDim a(2, 3) As Long\na(!N, 2) = 5\na(2, !N) = 6\nr = a(1, 2) & a(!N + 1, !N)",
        "56",
    ),
    (
        "index of a record array",
        "!N = 1\nDim p(2) As Pair\np(!N).X = 5\nr = p(1).X & p(!N).X",
        "55",
    ),
    (
        "index by reference",
        "!N = 1\nDim a(2) As Long\nAddOne a(!N)\nr = a(1)",
        "1",
    ),
    (
        "index of a private class array",
        "!N = 1\nr = .Slot(rs!N)",
        "5",
    ),
    (
        "redim",
        "!N = 2\nDim a() As Long\nReDim a(!N)\nr = UBound(a)",
        "2",
    ),
    (
        "exit and goto",
        "!Code = 5\nIf !Code = 5 Then GoTo out\n!Code = 6\nout: r = !Code",
        "5",
    ),
    (
        "select ranges",
        "!Lo = 1: !Hi = 5: !X = 3\nSelect Case !X\nCase !Lo To !Hi: r = 1\nEnd Select\nSelect Case !X\nCase Is > !Lo: r = r & 2\nEnd Select",
        "12",
    ),
    (
        "unicode name",
        "!Größe = 5\n!Élan = 6\nr = !Größe & !Élan & rs!Élan",
        "566",
    ),
];

type Case = (&'static str, &'static str, &'static str);

/// One program with a procedure for each case; `result` holds a line for each answer.
fn main_module(class: &str, dim: &str, cases: &[&Case]) -> String {
    let mut source = String::from(
        "Private Type Pair\n    X As Long\nEnd Type\n\
Public result As String, noted As String\n\
Sub AddOne(ByRef n As Long)\n    n = n + 1\nEnd Sub\n\
Sub Note(ByVal value As Variant)\n    noted = noted & CStr(value)\nEnd Sub\n\
Sub Note2(ByVal a As Variant, ByVal b As Variant)\n    noted = noted & CStr(a) & CStr(b)\nEnd Sub\n",
    );
    for (i, (_, body, _)) in cases.iter().enumerate() {
        source += &format!(
            "Function Case{i}() As String\n    Dim r As Variant, i As Variant\n    Dim rs As {dim}\n\
    Set rs = New {class}: noted = \"\"\n    With rs\n{body}\n    End With\n    Case{i} = r\nEnd Function\n"
        );
    }
    source += "Sub Main()\n    result = \"<\"\n    On Error Resume Next\n";
    for i in 0..cases.len() {
        source += &format!(
            "    Err.Clear: answer = \"\": answer = Case{i}()\n\
    If Err.Number <> 0 Then answer = \"error \" & Err.Number & \" \" & Err.Description\n\
    result = result & answer & vbLf\n"
        );
    }
    source + "End Sub\n"
}

fn run(executor: Executor, main: &str) -> Result<Vec<String>, String> {
    let modules = [
        ("Main", Procedural, main),
        ("Rs", Class, RS),
        ("Bag", Class, BAG),
        ("Field", Class, FIELD),
    ];
    let outcome = run_modules(executor, &modules, "VBAProject");
    if let Some(why) = outcome.unsupported {
        return Err(format!("declined: {why:?}"));
    }
    let values = outcome.result.map_err(|e| format!("failed: {e}"))?;
    values
        .iter()
        .find_map(|value| match value {
            Canon::Str(s) => s.strip_prefix('<'),
            _ => None,
        })
        .map(|s| s.split_terminator('\n').map(str::to_owned).collect())
        .ok_or_else(|| format!("no result in {values:?}"))
}

/// The differences in `cases`. A program that does not run is halved, to name the case at fault.
fn differences(executor: Executor, class: &str, dim: &str, cases: &[&Case]) -> Vec<String> {
    match run(executor, &main_module(class, dim, cases)) {
        Ok(answers) => {
            assert_eq!(answers.len(), cases.len(), "{answers:?}");
            cases
                .iter()
                .zip(answers)
                .filter(|((_, _, want), got)| got != want)
                .map(|((name, _, want), got)| format!("{name}: want {want}, got {got}"))
                .collect()
        }
        Err(why) if cases.len() == 1 => vec![format!("{}: {why}", cases[0].0)],
        Err(_) => {
            let (left, right) = cases.split_at(cases.len() / 2);
            let mut found = differences(executor, class, dim, left);
            found.extend(differences(executor, class, dim, right));
            found
        }
    }
}

/// Every case for one receiver; all the differences come out together.
fn check(executor: Executor, class: &str, dim: &str) {
    let cases: Vec<&Case> = CASES
        .iter()
        .filter(|(name, ..)| class == "Bag" || !name.starts_with("bag: "))
        .collect();
    let wrong = differences(executor, class, dim, &cases);
    assert!(
        wrong.is_empty(),
        "{executor:?} {class} As {dim}:\n{}",
        wrong.join("\n")
    );
}

macro_rules! receivers {
    ($($name:ident: $executor:ident $class:literal $dim:literal;)*) => {
        $(#[test] fn $name() { check(Executor::$executor, $class, $dim); })*
    };
}
receivers! {
    vm3_early_bag: Vm3 "Bag" "Bag";
    vm3_late_bag: Vm3 "Bag" "Object";
    vm3_variant_bag: Vm3 "Bag" "Variant";
    vm3_early_recordset: Vm3 "Rs" "Rs";
    jit_late_bag: Jit "Bag" "Object";
    jit_early_recordset: Jit "Rs" "Rs";
}

/// Answers of Excel 16.0.20625 (2026-12-22, dc-z07hc) for objects where a value is wanted. `rs` gives
/// read-only `Field` objects; the inspections are IsNull, IsEmpty, IsNumeric and IsDate.
const MEASURED: &[Case] = &[
    ("late bang", "!Code = 5\nr = rs!Code.Value", "5"),
    ("late index", "rs(\"Code\") = 5\nr = rs!Code.Value", "5"),
    ("late named", ".Item(\"Code\") = 5\nr = rs!Code.Value", "5"),
    (
        "held in a field",
        "Set .Kin = New Rs\n.Kin(\"Code\") = 5: .Kin.Item(\"Other\") = 6: .Kin!Third = 7\n\
r = .Kin!Code.Value & .Kin!Other.Value & .Kin!Third.Value",
        "567",
    ),
    (
        "late, twice",
        "!Code = 5: ![Two Words] = !Code.Value + 1: !Code = \"a\"\nr = !Code.Value & ![Two Words].Value",
        "a6",
    ),
    (
        "null",
        "!X = Null\nr = IsNull(!X) & IsEmpty(!X) & IsNumeric(!X) & IsDate(!X)",
        "TrueFalseFalseFalse",
    ),
    (
        "empty",
        "!X = Empty\nr = IsNull(!X) & IsEmpty(!X) & IsNumeric(!X) & IsDate(!X)",
        "FalseTrueTrueFalse",
    ),
    (
        "number",
        "!X = 5\nr = IsNull(!X) & IsEmpty(!X) & IsNumeric(!X) & IsDate(!X)",
        "FalseFalseTrueFalse",
    ),
    (
        "date",
        "!X = #1/2/2026#\nr = IsNull(!X) & IsEmpty(!X) & IsNumeric(!X) & IsDate(!X)",
        "FalseFalseFalseTrue",
    ),
    ("iif", "!X = True\nr = IIf(!X, \"yes\", \"no\")", "yes"),
    ("choose", "!X = 2\nr = Choose(!X, \"one\", \"two\")", "two"),
    (
        "switch",
        "!X = True\nr = Switch(!X, \"yes\", True, \"no\")",
        "yes",
    ),
    (
        "for step",
        "!S = 1\nFor i = 1 To 3 Step !S\nr = r & i & \";\": n = n + 1: If n > 5 Then Exit For\nNext",
        "1;2;3;",
    ),
];

#[test]
fn an_object_gives_its_value_as_in_excel() {
    let cases: Vec<&Case> = MEASURED.iter().collect();
    for executor in [Executor::Vm3, Executor::Jit] {
        for dim in ["Rs", "Object", "Variant"] {
            assert_eq!(
                differences(executor, "Rs", dim, &cases),
                Vec::<String>::new(),
                "{executor:?} As {dim}"
            );
        }
    }
}

/// Late writes through members that only read, and what else reads an object's value. Answers of
/// Excel 16.0.20625 (2026-12-22, dc-z07hc, second round).
const MEASURED_LATE: &[Case] = &[
    ("property", ".Current = 5\nr = .Current.Value", "5"),
    (
        "function with an index",
        ".Find(\"k\") = 5\nr = .Current.Value",
        "5",
    ),
    (
        "function with a named index",
        ".Find(other:=\"b\", key:=\"a\") = 5\nr = !b.Value & .Current.Value",
        "5",
    ),
    (
        "function without arguments",
        ".Whole = 5",
        "error 450 Wrong number of arguments or invalid property assignment",
    ),
    (
        "a getter's number",
        ".Plain(\"k\") = 5",
        "error 451 Property let procedure not defined and property get procedure did not return an object",
    ),
    (
        "Set through a getter",
        "Set .Plain(\"k\") = New Field",
        "error 450 Wrong number of arguments or invalid property assignment",
    ),
    (
        "no such member",
        ".Missing(\"k\") = 5",
        "error 438 Object doesn't support this property or method",
    ),
    (
        "object",
        "!X = 7: .Current = !X\nr = TypeName(.Current.Value) & .Current.Value",
        "Integer7",
    ),
    (
        "error value",
        "!X = CVErr(2042)\nr = IsError(!X) & IsNull(!X)",
        "TrueFalse",
    ),
    (
        "text",
        "!X = \"12\"\nr = IsNumeric(!X) & IsDate(!X)",
        "TrueFalse",
    ),
    ("type", "!X = 5\nr = VarType(!X) & TypeName(!X)", "2Field"),
    (
        "for bounds",
        "!A = 1: !B = 3\nFor i = !A To !B\nr = r & i & \";\"\nNext\nr = r & TypeName(i)",
        "1;2;3;Integer",
    ),
    (
        "nothing",
        "r = IsNull(.Kin) & IsEmpty(.Kin) & IsNumeric(.Kin) & IsDate(.Kin) & IsError(.Kin)",
        "FalseFalseFalseFalseFalse",
    ),
    (
        "nothing as a condition",
        "r = IIf(.Kin, 1, 2)",
        "error 91 Object variable or With block variable not set",
    ),
];

#[test]
fn a_late_write_goes_through_what_a_member_returns_as_in_excel() {
    let cases: Vec<&Case> = MEASURED_LATE.iter().collect();
    for executor in [Executor::Vm3, Executor::Jit] {
        for dim in ["Object", "Variant"] {
            assert_eq!(
                differences(executor, "Rs", dim, &cases),
                Vec::<String>::new(),
                "{executor:?} As {dim}"
            );
        }
    }
}

/// `TypeName` and `IsObject` still see the object, and the results of `IIf` are handed on.
#[test]
fn an_object_that_is_asked_about_or_handed_on_stays_an_object() {
    const CASE: Case = (
        "object",
        "!X = 5\nSet i = IIf(True, rs!X, Nothing)\n\
r = TypeName(rs!X) & IsObject(rs!X) & TypeName(i) & IsNull(rs) & IsEmpty(rs) & IsNull(New Collection)",
        "FieldTrueFieldFalseFalseFalse",
    );
    for executor in [Executor::Vm3, Executor::Jit] {
        for dim in ["Rs", "Object"] {
            assert_eq!(
                differences(executor, "Rs", dim, &[&CASE]),
                Vec::<String>::new(),
                "{executor:?} As {dim}"
            );
        }
    }
}
