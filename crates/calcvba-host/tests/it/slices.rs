//! A run in slices (`calcvba_hal::wait::slices`) parks between two instructions, so that the host
//! can look for a person who wants to stop it.

use calcvba_hal::wait;
use calcvba_host::{Backend, Error, Module, OwnedSession, ProcedureKind};
use calcvba_host_api::CallProgress;
use calcvba_symbol::manifest as sym;

const SLICE: u64 = 7;

fn load(source: &str, backend: Backend) -> OwnedSession {
    Module::load("Main", source)
        .unwrap()
        .into_session(backend)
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

fn a_run_in_slices_has_the_result_of_a_whole_one(backend: Backend) {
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
    let session = load(source, backend);
    let bound = session
        .bind("Main", "Work", ProcedureKind::Function)
        .unwrap();
    let whole = session.call_bound(&bound, &[], 100_000).unwrap();
    let (value, parks) = run(&session, "Work", 0, &[]);
    assert_eq!(value.unwrap(), whole.as_i32().unwrap());
    assert!(parks > 100, "{parks}");
}

fn a_method_in_slices_goes_on_with_the_statement_that_called_it(backend: Backend) {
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
    let (value, parks) = run(&load(source, backend), "Work", 0, &[]);
    assert_eq!(value.unwrap(), 2025);
    assert!(parks > 20, "{parks}");
}

fn an_interrupt_is_error_18_at_a_statement(backend: Backend) {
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
    let session = load(source, backend);
    // `Resume` makes the statement that was stopped again, and no other. The JIT parks some times
    // before the first statement: it starts with more steps than one slice has here.
    assert_eq!(
        run(&session, "Caught", 0, &[30, 60, 120]).0.unwrap(),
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

/// Numeric procedures, which the JIT runs without a frame: at every depth.
fn a_recursion_in_slices_is_the_same_and_can_be_stopped(backend: Backend) {
    let source = r#"
Private Calls As Long
Private Function Larger(ByVal A As Double, ByVal B As Double) As Double
    If A > B Then Larger = A Else Larger = B
End Function
Private Function Fib(ByVal N As Long) As Double
    Calls = Calls + 1
    If N < 2 Then
        Fib = N
    Else
        Fib = Fib(N - 1) + Fib(N - 2)
        Fib = Larger(Fib, N - 100)
    End If
End Function
Private Function Wave(ByVal N As Long) As Double
    Dim I As Long, A As Double, B As Double, C As Double
    A = 1
    For I = 1 To N
        B = A * 0.5 + I
        C = B - A
        A = C * 0.25 + 1
    Next
    Wave = A + B + C
End Function
Public Function Work() As Long
    Calls = 0
    Work = Fib(12) * 10000 + Calls
End Function
Public Function Waves() As Long
    Waves = Wave(300) * 1000
End Function
Public Function Count() As Long
    Count = Calls
End Function
Public Function Stopped() As Long
    On Error Resume Next
    Stopped = Fib(12)
    Stopped = Err.Number
End Function
"#;
    let session = load(source, backend);
    let whole = |name: &str| {
        let bound = session.bind("Main", name, ProcedureKind::Function).unwrap();
        let value = session.call_bound(&bound, &[], 1_000_000).unwrap();
        value.as_i32().unwrap()
    };
    assert_eq!(whole("Work"), 144 * 10_000 + 465);
    for name in ["Work", "Waves"] {
        let (value, parks) = run(&session, name, 0, &[]);
        assert_eq!(value.unwrap(), whole(name));
        assert!(parks > 100, "{parks}");
    }
    assert_eq!(run(&session, "Stopped", 0, &[50]).0.unwrap(), 18);
    for name in ["Work", "Waves"] {
        let (result, _) = run(&session, name, 0, &[50]);
        assert!(
            matches!(result, Err(Error::Runtime { number: 18, .. })),
            "{name}: {result:?}"
        );
    }
    // One that is given up while it is parked runs nothing more.
    let bound = session
        .bind("Main", "Work", ProcedureKind::Function)
        .unwrap();
    let _slices = wait::slices(SLICE, 0);
    let mut progress = session.call_bound_waiting(&bound, &[], SLICE);
    for _ in 0..20 {
        assert!(matches!(progress, Ok(CallProgress::Waiting)));
        progress = session.resume_waiting();
    }
    session.cancel_waiting();
    assert!((1..100).contains(&whole("Count")), "{}", whole("Count"));
}

fn a_run_given_up_between_two_slices_runs_nothing_more(backend: Backend) {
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
    let session = load(source, backend);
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
        let mut progress = session.call_bound_waiting(&bound, &[], SLICE);
        for _ in 0..30 {
            assert!(matches!(progress, Ok(CallProgress::Waiting)));
            progress = session.resume_waiting();
        }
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
fn code_that_cannot_park_goes_on(backend: Backend) {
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
        .into_session(backend)
        .unwrap();
    let (value, parks) = run(&session, "Work", 10_000, &[]);
    assert_eq!(value.unwrap(), 500);
    assert!(parks > 0);
}

on_each_engine! {
    a_run_in_slices_has_the_result_of_a_whole_one
    a_method_in_slices_goes_on_with_the_statement_that_called_it
    an_interrupt_is_error_18_at_a_statement
    a_recursion_in_slices_is_the_same_and_can_be_stopped
    a_run_given_up_between_two_slices_runs_nothing_more
    code_that_cannot_park_goes_on
}
