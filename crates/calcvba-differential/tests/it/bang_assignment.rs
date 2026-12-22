//! `recv!key` as an assignment target is `recv.DefaultMember("key")` (MS-VBAL 5.6.14), on VM3
//! and the JIT, for a project class early and late bound.

use calcvba_differential::{Canon, Executor, run_modules};
use calcvba_symbol::manifest::ModuleKind::{Class, Procedural};

/// A default member that reads, writes and sets by key.
const BAG: &str = "Private names As New Collection\n\
Public Log As String\n\
Public Property Get Item(ByVal key As String) As Variant\n\
Attribute Item.VB_UserMemId = 0\n\
    If IsObject(names(key)) Then Set Item = names(key) Else Item = names(key)\n\
End Property\n\
Public Property Let Item(ByVal key As String, ByVal value As Variant)\n\
    names.Add value, key: Log = Log & \"let \" & key & \";\"\n\
End Property\n\
Public Property Set Item(ByVal key As String, ByVal value As Variant)\n\
    names.Add value, key: Log = Log & \"set \" & key & \";\"\n\
End Property\n";
/// A default member that only reads, as DAO's `Recordset`: `rs!Name = 1` writes the field.
const FIELDS: &str = "Private one As New Field\n\
Public Property Get Item(ByVal key As String) As Object\n\
Attribute Item.VB_UserMemId = 0\n\
    Set Item = one\n\
End Property\n";
const FIELD: &str = "Private held As Variant\n\
Public Property Get Value() As Variant\n\
Attribute Value.VB_UserMemId = 0\n\
    Value = held\n\
End Property\n\
Public Property Let Value(ByVal v As Variant)\n\
    held = v\n\
End Property\n";

const MAIN: &str = "Public result As String, noted As String\n\
Sub Note(ByVal value As Variant)\n\
    noted = noted & value\n\
End Sub\n\
Function Early() As String\n\
    Dim b As New Bag\n\
    b!One = 1\n\
    b![two words] = \"x\"\n\
    Set b!Three = New Collection\n\
    b!Three.Add 5\n\
    With b\n\
        !Four = !One + 3\n\
        Note !Four\n\
        If !Four = 4 Then !Five = 5: !Three.Add 6\n\
    End With\n\
    Early = b!One & b(\"two words\") & b!Three(2) & b!Four & b!Five & noted & \" \" & b.Log\n\
End Function\n\
Function Late() As String\n\
    Dim o As Object, v As Variant\n\
    Set o = New Bag: Set v = o\n\
    o!One = 1\n\
    v!Two = 2\n\
    Set o!Three = New Bag\n\
    o!Three!Inner = 3\n\
    o!Three(\"Next\") = 4\n\
    Late = o!One & o!Two & o!Three!Inner & v!Three!Next & \" \" & o.Log\n\
End Function\n\
Function ReadOnlyDefault() As String\n\
    Dim f As New Fields\n\
    f!Name = \"written\"\n\
    ReadOnlyDefault = f!Name\n\
End Function\n\
Sub Main()\n\
    result = Early() & \"|\" & Late() & \"|\" & ReadOnlyDefault()\n\
End Sub\n";

const WANT: &str = "1x6454 let One;let two words;set Three;let Four;let Five;|\
                    1234 let One;let Two;set Three;|written";

#[test]
fn an_assignment_through_a_bang_writes_the_default_member() {
    for executor in [Executor::Vm3, Executor::Jit] {
        let modules = [
            ("Main", Procedural, MAIN),
            ("Bag", Class, BAG),
            ("Fields", Class, FIELDS),
            ("Field", Class, FIELD),
        ];
        let outcome = run_modules(executor, &modules, "VBAProject");
        assert!(
            outcome.unsupported.is_none(),
            "{executor:?} declined: {:?}",
            outcome.unsupported
        );
        let values = outcome
            .result
            .unwrap_or_else(|e| panic!("{executor:?} failed: {e}"));
        assert!(
            values.contains(&Canon::Str(WANT.into())),
            "{executor:?}: {values:?}"
        );
    }
}
