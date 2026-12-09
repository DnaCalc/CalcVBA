//! Signature help: the procedure being called at the caret and which of its
//! parameters the caret is in.

use crate::common;

use calcvba_language_service::{ModuleKind, SignatureHelp, Workspace};
use common::*;

const LIBRARY: &str = "Option Explicit\r
Public Function Twice(ByVal x As Long) As Long\r
    Twice = x * 2\r
End Function\r
Public Function Add(ByVal a As Long, Optional ByVal b As Long = 1) As Long\r
    Add = a + b\r
End Function\r
Public Sub Greet(ByVal who As String, ByVal times As Integer)\r
End Sub\r
";

const COUNTER: &str = "Option Explicit\r
Public Sub Bump(ByVal by As Long, Optional ByVal times As Long = 1)\r
End Sub\r
";

/// Signature help at the end of `line`, typed into `Main` (the line does not
/// parse on its own).
fn help_after(line: &str) -> Option<SignatureHelp> {
    let main = format!(
        "Option Explicit\r\nSub Main()\r\n    Dim x As Long\r\n    Dim c As New Counter\r\n    {line}\r\nEnd Sub\r\n"
    );
    let mut ws = Workspace::new();
    let project = ws
        .add_project(project(
            "VBAProject",
            vec![
                module("Library", ModuleKind::Procedural, LIBRARY),
                module("Main", ModuleKind::Procedural, &main),
                module("Counter", ModuleKind::Class, COUNTER),
            ],
            &[],
        ))
        .unwrap();
    let m = module_id(&ws, project, "Main");
    let caret = main.find(line).unwrap() + line.len();
    ws.signature_help(m, caret as u32)
}

fn parameters(help: &SignatureHelp) -> Vec<(&str, &str, bool)> {
    help.parameters
        .iter()
        .map(|p| (p.name.as_str(), p.label.as_str(), p.optional))
        .collect()
}

/// Signature help reads the logical line before the caret, whichever line
/// breaks the module uses: in a CR-only module it read the module from its
/// start, comments and continued lines included (cvr1 12:19 finding 10's family).
#[test]
fn the_logical_line_before_the_caret_at_any_line_break() {
    for eol in ["\r\n", "\n", "\r"] {
        let main = [
            "Option Explicit",
            "Sub Main()",
            "    Dim x As Long",
            "    ' Greet(",
            "    x = Add(1, _",
            "        2 + Twice(",
        ]
        .join(eol);
        let mut ws = Workspace::new();
        let project = ws
            .add_project(project(
                "VBAProject",
                vec![
                    module("Library", ModuleKind::Procedural, LIBRARY),
                    module("Main", ModuleKind::Procedural, &main),
                ],
                &[],
            ))
            .unwrap();
        let m = module_id(&ws, project, "Main");
        let help = ws.signature_help(m, main.len() as u32);
        let help = help.unwrap_or_else(|| panic!("{eol:?}: no help"));
        assert_eq!(
            help.label, "Public Function Twice(ByVal x As Long) As Long",
            "{eol:?}"
        );
        assert_eq!(help.active_parameter, Some(0), "{eol:?}");
    }
}

#[test]
fn a_source_function_shows_its_declaration_and_the_current_parameter() {
    let help = help_after("x = Twice(").unwrap();
    assert_eq!(help.label, "Public Function Twice(ByVal x As Long) As Long");
    assert_eq!(parameters(&help), [("x", "ByVal x As Long", false)]);
    assert_eq!(help.active_parameter, Some(0));

    let help = help_after("x = Add(1, ").unwrap();
    assert_eq!(
        parameters(&help),
        [
            ("a", "ByVal a As Long", false),
            ("b", "Optional ByVal b As Long = 1", true)
        ]
    );
    assert_eq!(help.active_parameter, Some(1));
}

#[test]
fn a_named_argument_selects_its_parameter() {
    let help = help_after("x = Add(b:=").unwrap();
    assert_eq!(help.active_parameter, Some(1));
    let help = help_after("x = Add(b:=2, a:=").unwrap();
    assert_eq!(help.active_parameter, Some(0));
}

#[test]
fn statement_calls_nested_calls_and_members() {
    let help = help_after("Greet \"a\", ").unwrap();
    assert_eq!(
        help.label,
        "Public Sub Greet(ByVal who As String, ByVal times As Integer)"
    );
    assert_eq!(help.active_parameter, Some(1));

    // The innermost call the caret is in.
    let help = help_after("x = Twice(Add(1, ").unwrap();
    assert!(help.label.contains("Function Add("), "{}", help.label);
    assert_eq!(help.active_parameter, Some(1));
    let help = help_after("x = Add(Twice(2), ").unwrap();
    assert!(help.label.contains("Function Add("), "{}", help.label);
    assert_eq!(help.active_parameter, Some(1));
    // A parenthesised expression is not a call.
    let help = help_after("x = Add((1 + ").unwrap();
    assert!(help.label.contains("Function Add("), "{}", help.label);
    assert_eq!(help.active_parameter, Some(0));

    let help = help_after("c.Bump 1, ").unwrap();
    assert_eq!(
        help.label,
        "Public Sub Bump(ByVal by As Long, Optional ByVal times As Long = 1)"
    );
    assert_eq!(help.active_parameter, Some(1));
    let help = help_after("Library.Twice(").unwrap();
    assert!(help.label.contains("Function Twice("), "{}", help.label);
}

#[test]
fn a_vba_library_function_shows_its_parameters() {
    let help = help_after("MsgBox \"hi\", ").unwrap();
    assert_eq!(
        help.label,
        "MsgBox(Prompt, [Buttons], [Title], [HelpFile], [Context])"
    );
    assert_eq!(
        parameters(&help).iter().map(|p| p.0).collect::<Vec<_>>(),
        ["Prompt", "Buttons", "Title", "HelpFile", "Context"]
    );
    assert!(!help.parameters[0].optional);
    assert!(help.parameters[1].optional);
    assert_eq!(help.active_parameter, Some(1));
}

#[test]
fn nothing_outside_a_call() {
    assert_eq!(help_after("x = 1 + "), None);
    assert_eq!(help_after("MsgBox \"a, ("), None);
    assert_eq!(help_after("' Twice("), None);
    assert_eq!(help_after("x = Nope("), None);
}
