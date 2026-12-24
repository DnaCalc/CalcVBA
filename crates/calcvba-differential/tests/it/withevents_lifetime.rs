//! A connected WithEvents variable holds its source, not the object it belongs to: that object
//! ends with its last reference, wherever that one was, and its connections with it.

use calcvba_differential::{Canon, Executor, run_modules};
use calcvba_symbol::manifest::ModuleKind::{Class, Procedural};

const SOURCE: &str = "\
Public Event Rang(ByVal Count As Long)
Public Sub Ring(ByVal Count As Long)
    RaiseEvent Rang(Count)
End Sub
Private Sub Class_Terminate()
    Main.Log = Main.Log & \"source ends;\"
End Sub
";

const LISTENER: &str = "\
Public Name As String
Private WithEvents mBell As Bell
Public Sub Connect(ByVal Source As Bell)
    Set mBell = Source
End Sub
Private Sub mBell_Rang(ByVal Count As Long)
    Main.Log = Main.Log & Name & Count & \";\"
End Sub
";

const TERMINATE: &str = "\
Private Sub Class_Terminate()
    Main.Log = Main.Log & Name & \" ends \" & (mBell Is Nothing) & \";\"
End Sub
";

const HOLDER: &str = "\
Public Inner As Listener
Private Sub Class_Terminate()
    Main.Log = Main.Log & \"holder ends;\"
End Sub
";

/// `Main.Log` after `body`, on both engines; nothing may stay alive.
fn check(body: &str, listener: &str, expected: &str) {
    let main = format!(
        "Public Result As Variant\nPublic Log As String\nPublic Kept As Holder\nPublic Shared As Bell\n\
         Private Function Made(ByVal Name As String, ByVal Source As Bell) As Listener\n\
         Set Made = New Listener\nMade.Name = Name\nMade.Connect Source\nEnd Function\n\
         Sub Main()\n{body}\nResult = Log\nEnd Sub\n"
    );
    let modules = [
        ("Main", Procedural, main.as_str()),
        ("Bell", Class, SOURCE),
        ("Listener", Class, listener),
        ("Holder", Class, HOLDER),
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
        let balance = outcome.handle_balance;
        assert!(
            balance.is_none_or(|balance| balance.is_zero()),
            "{engine:?}: {balance:?}"
        );
    }
}

const IN_AN_OBJECT: &str = "\
Dim Source As New Bell, Outer As New Holder
Set Outer.Inner = Made(\"a\", Source)
Source.Ring 1
Set Outer = Nothing
Log = Log & \"gone;\"
Source.Ring 2
Set Source = Nothing";

#[test]
fn a_listener_ends_with_the_object_that_held_it() {
    let listener = format!("{LISTENER}{TERMINATE}");
    let expected = "a1;holder ends;a ends False;gone;source ends;";
    check(IN_AN_OBJECT, &listener, expected);
}

#[test]
fn a_listener_without_class_terminate_ends_too() {
    check(IN_AN_OBJECT, LISTENER, "a1;holder ends;gone;source ends;");
}

#[test]
fn listeners_end_with_their_collection() {
    let body = "\
Dim Source As New Bell, All As New Collection
All.Add Made(\"a\", Source)
All.Add Made(\"b\", Source)
Source.Ring 1
All.Remove 1
Source.Ring 2
Set All = Nothing
Source.Ring 3
Set Source = Nothing";
    let listener = format!("{LISTENER}{TERMINATE}");
    check(
        body,
        &listener,
        "a1;b1;a ends False;b2;b ends False;source ends;",
    );
    check(body, LISTENER, "a1;b1;b2;source ends;");
}

#[test]
fn a_source_that_only_a_listener_holds_ends_after_it() {
    let body = "\
Dim All(1 To 2) As Listener
Set All(1) = Made(\"a\", New Bell)
Set All(2) = Made(\"b\", New Bell)
Erase All
Log = Log & \"gone;\"";
    check(body, LISTENER, "source ends;source ends;gone;");
}

#[test]
fn a_listener_may_end_while_it_handles_the_event() {
    let listener = LISTENER.replace(
        "(ByVal Count As Long)\n    Main",
        "(ByVal Count As Long)\n    Set Main.Kept = Nothing\n    Main",
    );
    assert_ne!(listener, LISTENER);
    let body = "\
Dim Source As New Bell
Set Kept = New Holder
Set Kept.Inner = Made(\"a\", Source)
Source.Ring 1
Source.Ring 2
Set Source = Nothing";
    let expected = "holder ends;a1;a ends False;source ends;";
    check(body, &format!("{listener}{TERMINATE}"), expected);
}

#[test]
fn a_listener_that_fails_to_start_leaves_no_connection() {
    let listener = "\
Public Name As String
Private WithEvents mBell As Bell
Public Sub Connect(ByVal Source As Bell)
End Sub
Private Sub Class_Initialize()
    Set mBell = Main.Shared
    Err.Raise 5
End Sub
Private Sub mBell_Rang(ByVal Count As Long)
    Main.Log = Main.Log & \"wrong;\"
End Sub
";
    let body = "\
Dim One As Listener
Set Shared = New Bell
On Error Resume Next
Set One = New Listener
Log = Log & Err.Number & \";\"
Shared.Ring 1
Set Shared = Nothing";
    check(body, listener, "5;source ends;");
}
