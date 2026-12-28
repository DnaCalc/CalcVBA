//! An object in brackets as an argument is its value: `Worksheets((cell))` is the sheet that the cell names, and
//! `TypeName((Range("A1")))` is `Double` (Excel 16.0.20729, 28 December 2026), on VM3 and the JIT.

use calcvba_differential::{Canon, Executor, run_modules};
use calcvba_symbol::manifest::ModuleKind::{Class, Procedural};

const FIELD: &str = "Private held As Variant\n\
Public Property Get Value() As Variant\n\
Attribute Value.VB_UserMemId = 0\n\
    Value = held\n\
End Property\n\
Public Property Let Value(ByVal v As Variant)\n\
    held = v\n\
End Property\n";

const MAIN: &str = "Public result As String\n\
Function Kind(ByVal v As Variant) As String\n\
    Kind = TypeName(v)\n\
End Function\n\
Function KindByRef(v As Variant) As String\n\
    KindByRef = TypeName(v)\n\
End Function\n\
Sub Main()\n\
    Dim f As New Field, all As New Collection, o As Object, late As Object\n\
    f.Value = \"two\": Set o = f: Set late = all\n\
    all.Add 1, \"one\": all.Add 2, \"two\"\n\
    On Error Resume Next\n\
    result = TypeName((f)) & \" \" & TypeName((o)) & \" \" & Kind((f)) & \" \" & KindByRef((f))\n\
    result = result & \" \" & all((f)) & all((o)) & Err.Number: Err.Clear\n\
    result = result & \" \" & late((f)) & late.Item((o)) & Err.Number: Err.Clear\n\
    all.Add (f): result = result & \" \" & TypeName(all(3)) & \" \" & TypeName(f) & \" \" & Kind(f) & Err.Number: Err.Clear\n\
    Kind (all): result = result & \" \" & Err.Number\n\
End Sub\n";

#[test]
fn an_object_in_brackets_is_its_default_value() {
    for executor in [Executor::Vm3, Executor::Jit] {
        let modules = [("Main", Procedural, MAIN), ("Field", Class, FIELD)];
        let outcome = run_modules(executor, &modules, "VBAProject");
        assert!(
            outcome.unsupported.is_none(),
            "{executor:?} declined: {:?}",
            outcome.unsupported
        );
        let values = outcome
            .result
            .unwrap_or_else(|e| panic!("{executor:?} failed: {e}"));
        let want = "String String String String 220 220 String Field Field0 450";
        assert!(
            values.contains(&Canon::Str(want.into())),
            "{executor:?}: {values:?}"
        );
    }
}
