//! A run in slices (`calcvba_hal::wait::slices`) parks between two instructions, so that the host
//! can look for a person who wants to stop it.

use calcvba_hal::wait;
use calcvba_host::{Backend, Error, Module, OwnedSession, ProcedureKind};
use calcvba_host_api::CallProgress;
use calcvba_symbol::manifest as sym;

const SLICE: u64 = 7;

fn load(source: &str) -> OwnedSession {
    Module::load("Main", source)
        .unwrap()
        .into_session(Backend::Interpreter)
        .unwrap()
}

/// The result of `name`, and how many times it parked. It is interrupted at the parks `at`.
fn run(session: &OwnedSession, name: &str, unparked: u64, at: &[u32]) -> (Result<i32, Error>, u32) {
    let bound = session.bind("Main", name, ProcedureKind::Function).unwrap();
    let mut parks = 0;
    let _slices = wait::slices(SLICE, unparked);
    let mut progress = session.call_bound_waiting(&bound, &[], SLICE);
    loop {
        match progress {
            Ok(CallProgress::Returned(value)) => return (Ok(value.as_i32().unwrap()), parks),
            Ok(CallProgress::Waiting) => {
                assert!(wait::take_sliced());
                parks += 1;
                assert!(parks < 100_000, "the run never ends");
                if at.contains(&parks) {
                    wait::interrupt();
                }
                progress = session.resume_waiting();
            }
            Err(error) => return (Err(error), parks),
        }
    }
}

#[test]
fn a_run_in_slices_has_the_result_of_a_whole_one() {
    let source = r#"
Private Total As Long
Private Function Twice(ByVal N As Long) As Long
    Dim J As Integer
    For J = 1 To 3
        Twice = Twice + N
    Next
    If N Mod 2 = 0 Then Twice = Twice - N Else GoTo Odd
    Exit Function
Odd:
    Twice = Twice - N
End Function
Public Function Work() As Long
    Dim I As Long, D As Double, Item As Variant, Kept As New Collection
    For I = 100 To 1 Step -1
        Total = Total + Twice(I)
        Kept.Add I
    Next
    For D = 0 To 5 Step 0.25
        Total = Total + 1
    Next
    For Each Item In Kept
        Total = Total + Item
    Next
    On Error Resume Next
    I = 0
    Do While I < 50
        I = I + 1
        Total = Total + 1 \ (I Mod 2)
    Loop
    Work = Total
    Total = 0
End Function
"#;
    let session = load(source);
    let bound = session
        .bind("Main", "Work", ProcedureKind::Function)
        .unwrap();
    let whole = session.call_bound(&bound, &[], 100_000).unwrap();
    let (value, parks) = run(&session, "Work", 0, &[]);
    assert_eq!(value.unwrap(), whole.as_i32().unwrap());
    assert!(parks > 100, "{parks}");
}

#[test]
fn a_method_in_slices_goes_on_with_the_statement_that_called_it() {
    let source = r#"
Private Calls As Long
Private Function Deep(ByVal Level As Long) As Long
    Dim I As Long
    Calls = Calls + 1
    For I = 1 To 10: Next
    If Level > 0 Then Deep = Deep(Level - 1) + 1
End Function
Public Function Work() As Long
    Dim I As Long
    For I = 1 To 5
        Work = Work + Deep(4)
    Next
    Work = Work * 100 + Calls
End Function
"#;
    let (value, parks) = run(&load(source), "Work", 0, &[]);
    assert_eq!(value.unwrap(), 2025);
    assert!(parks > 20, "{parks}");
}

#[test]
fn an_interrupt_is_error_18_at_a_statement() {
    let source = r#"
Public Function Caught() As Long
    Dim I As Long, Odd As Long, Even As Long
    On Error GoTo Stopped
    For I = 1 To 1000
        Odd = Odd + 1
        Even = Even + 1
    Next
    Caught = Caught * 10000 + Odd + Even
    Exit Function
Stopped:
    If Err.Number = 18 Then Caught = Caught + 1
    Resume
End Function
Public Function Uncaught() As Long
    Do
        Uncaught = Uncaught + 1
    Loop
End Function
Public Function Empty_() As Long
    Do: Loop
End Function
"#;
    let session = load(source);
    // `Resume` makes the statement that was stopped again, and no other.
    assert_eq!(
        run(&session, "Caught", 0, &[3, 20, 61]).0.unwrap(),
        3 * 10_000 + 2000
    );
    for name in ["Uncaught", "Empty_"] {
        let (result, parks) = run(&session, name, 0, &[5]);
        assert!(
            matches!(result, Err(Error::Runtime { number: 18, .. })),
            "{name}: {result:?}"
        );
        // The slice of the interrupt is used up, so a handler may start with a park.
        assert!((5..=6).contains(&parks), "{parks}");
    }
}

#[test]
fn a_run_given_up_between_two_slices_runs_nothing_more() {
    let source = r#"
Private Count As Long
Public Function Endless() As Long
    Do
        Count = Count + 1
    Loop
End Function
Public Function Counted() As Long
    Counted = Count
End Function
"#;
    let session = load(source);
    let bound = session
        .bind("Main", "Endless", ProcedureKind::Function)
        .unwrap();
    let count = || {
        let bound = session
            .bind("Main", "Counted", ProcedureKind::Function)
            .unwrap();
        session.call_bound(&bound, &[], 100).unwrap().as_i32()
    };
    {
        let _slices = wait::slices(SLICE, 0);
        assert!(matches!(
            session.call_bound_waiting(&bound, &[], SLICE),
            Ok(CallProgress::Waiting)
        ));
        session.cancel_waiting();
    }
    let counted = count();
    assert!(counted.is_some_and(|count| count > 0));
    assert_eq!(count(), counted);
    // Without slices the budget still ends a run.
    assert!(matches!(
        session.call_bound_waiting(&bound, &[], SLICE),
        Err(Error::BudgetExceeded)
    ));
}

/// `Class_Terminate` cannot park. It goes on, for as many steps as the host allows for that.
#[test]
fn code_that_cannot_park_goes_on() {
    let main = r#"
Public Total As Long
Public Function Work() As Long
    Dim I As Long, Made As Thing
    Total = 0
    For I = 1 To 5
        Set Made = New Thing
        Set Made = Nothing
    Next
    Work = Total
End Function
"#;
    let class = r#"
Private Sub Class_Terminate()
    Dim I As Long
    For I = 1 To 100
        Total = Total + 1
    Next
End Sub
"#;
    let manifest = sym::SymbolProjectManifest {
        project_name: "VBAProject".into(),
        project_kind: sym::ProjectKind::Library,
        modules: [
            ("Main", sym::ModuleKind::Procedural, main),
            ("Thing", sym::ModuleKind::Class, class),
        ]
        .into_iter()
        .map(|(name, kind, source)| sym::ModuleUnit {
            module_name: name.into(),
            module_kind: kind,
            attributes: sym::ModuleAttributes::named(name),
            source: source.into(),
        })
        .collect(),
        references: vec![],
        reference_projects: vec![],
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    let session = Module::load_project(&manifest, &calcvba_symbol::CatalogTypeLibResolver)
        .unwrap()
        .into_session(Backend::Interpreter)
        .unwrap();
    let (value, parks) = run(&session, "Work", 10_000, &[]);
    assert_eq!(value.unwrap(), 500);
    assert!(parks > 0);
}
