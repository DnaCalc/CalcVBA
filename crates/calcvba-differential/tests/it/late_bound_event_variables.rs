//! A `Public WithEvents` variable is a member of its object for a late-bound caller too, as the
//! controls of a form are for a macro that holds the form As Object.

use calcvba_differential::{Canon, Executor, run_modules};
use calcvba_symbol::manifest::ModuleKind::{Class, Procedural};

const BOX: &str = "\
Public Event Change()
Private mText As String
Public Property Get Text() As String
Attribute Text.VB_UserMemId = 0
    Text = mText
End Property
Public Property Let Text(ByVal Value As String)
    mText = Value
    RaiseEvent Change
End Property
";

const FORM: &str = "\
Public Heard As Long
Public WithEvents Amount As Box
Private WithEvents Hidden As Box
Public Sub Build()
    Set Amount = New Box
    Set Hidden = New Box
End Sub
Private Sub Amount_Change()
    Heard = Heard + 1
End Sub
";

/// `Main.Result` after `body`, on both engines.
fn check(body: &str, expected: &str) {
    let main = format!(
        "Public Result As Variant\n\
         Private Function Number(ByVal Form As Object, ByVal Name As String) As Long\n\
         Dim Other As Object\nOn Error Resume Next\nSet Other = CallByName(Form, Name, VbGet)\nNumber = Err.Number\nEnd Function\n\
         Sub Main()\nDim Form As Object\nSet Form = New Picker\n{body}\nEnd Sub\n"
    );
    let modules = [
        ("Main", Procedural, main.as_str()),
        ("Box", Class, BOX),
        ("Picker", Class, FORM),
    ];
    for engine in [Executor::Vm3, Executor::Jit] {
        let outcome = run_modules(engine, &modules, "VBAProject");
        assert!(
            outcome.unsupported.is_none(),
            "{engine:?}: {:?}",
            outcome.unsupported
        );
        let values = outcome
            .result
            .unwrap_or_else(|error| panic!("{engine:?}: {error}"));
        assert!(
            values.contains(&Canon::Str(expected.to_owned())),
            "{engine:?}: {values:?} without {expected:?}"
        );
    }
}

#[test]
fn a_late_bound_caller_reads_and_writes_through_it() {
    check(
        "Form.Build\nForm.Amount.Text = \"seven\"\nForm.Amount = Form.Amount.Text & \"teen\"\n\
         With Form\nResult = .Amount.Text & CallByName(Form, \"amount\", VbGet).Text & .Heard\nEnd With",
        "seventeenseventeen2",
    );
}

#[test]
fn it_is_nothing_until_it_is_set_and_hears_what_it_is_set_to() {
    check(
        "Dim Other As New Box\nResult = (Form.Amount Is Nothing) & \" \"\nSet Form.Amount = Other\n\
         Other.Text = \"a\"\nResult = Result & (Form.Amount Is Other) & Form.Heard\n\
         Set Form.Amount = Nothing\nOther.Text = \"b\"\nResult = Result & (Form.Amount Is Nothing) & Form.Heard",
        "True True1True1",
    );
}

#[test]
fn a_private_one_stays_out_of_reach() {
    check(
        "Form.Build\nResult = Number(Form, \"Hidden\") & \" \" & Number(Form, \"Amount\")",
        "438 0",
    );
}
