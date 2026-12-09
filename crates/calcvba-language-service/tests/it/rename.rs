use crate::common;

use calcvba_language_service::{ModuleId, ModuleKind, ProjectId, RenameError, TextEdit, Workspace};
use common::*;

const MODULE1: &str = "Option Explicit\r
Public Const Limit As Long = 10\r
\r
Public Function Twice(ByVal x As Long) As Long\r
    Twice = x * 2\r
End Function\r
\r
Sub Main()\r
    Dim total As Long\r
    Dim p As Long\r
    Dim c As New Counter\r
    total = Twice(Limit) + Twice(x:=p)\r
    p = total\r
    c.Value = c.Value + total\r
    Debug.Print MsgBox(\"x\")\r
End Sub\r
";

const MODULE2: &str = "Public Sub Helper()\r
    Dim total As Long\r
    total = Module1.Twice(2)\r
End Sub\r
";

const COUNTER: &str = "Option Explicit\r
Private n As Long\r
Public Property Get Value() As Long\r
    Value = n\r
End Property\r
Public Property Let Value(ByVal v As Long)\r
    n = v\r
End Property\r
";

fn fixture() -> (Workspace, ProjectId, ModuleId, ModuleId, ModuleId) {
    let mut ws = Workspace::new();
    let project = ws
        .add_project(project(
            "VBAProject",
            vec![
                module("Module1", ModuleKind::Procedural, MODULE1),
                module("Module2", ModuleKind::Procedural, MODULE2),
                module("Counter", ModuleKind::Class, COUNTER),
            ],
            &[],
        ))
        .unwrap();
    assert_eq!(ws.diagnostics(project), vec![], "the fixture compiles");
    let m1 = module_id(&ws, project, "Module1");
    let m2 = module_id(&ws, project, "Module2");
    let counter = module_id(&ws, project, "Counter");
    (ws, project, m1, m2, counter)
}

/// Apply `edits` to the workspace, as an editor would.
fn apply(ws: &mut Workspace, edits: &[TextEdit]) {
    let mut modules: Vec<ModuleId> = edits.iter().map(|e| e.module).collect();
    modules.dedup();
    for module in modules {
        let mut text = ws.module_text(module).unwrap().to_string();
        let mut mine: Vec<&TextEdit> = edits.iter().filter(|e| e.module == module).collect();
        mine.sort_by_key(|e| std::cmp::Reverse(e.range.start));
        for e in mine {
            text.replace_range(e.range.start as usize..e.range.end as usize, &e.new_text);
        }
        ws.set_module_text(module, &text, 1).unwrap();
    }
}

#[test]
fn renaming_a_local_touches_only_its_procedure() {
    let (mut ws, project, m1, m2, _) = fixture();
    let edits = ws
        .rename(m1, find(MODULE1, "total", 0).start, "sum")
        .unwrap();
    assert_eq!(edits.len(), 4, "{edits:#?}");
    assert!(edits.iter().all(|e| e.module == m1 && e.new_text == "sum"));
    apply(&mut ws, &edits);
    assert!(ws.module_text(m1).unwrap().contains("Dim sum As Long"));
    assert_eq!(ws.module_text(m2).unwrap(), MODULE2);
    assert_eq!(ws.diagnostics(project), vec![]);
}

#[test]
fn renaming_a_function_reaches_qualified_calls_and_its_result_assignment() {
    let (mut ws, project, m1, m2, _) = fixture();
    let edits = ws
        .rename(m2, find(MODULE2, "Twice", 0).start, "Doubled")
        .unwrap();
    let per_module = |m| edits.iter().filter(|e| e.module == m).count();
    assert_eq!(per_module(m1), 4, "{edits:#?}");
    assert_eq!(per_module(m2), 1);
    apply(&mut ws, &edits);
    assert!(ws.module_text(m1).unwrap().contains("    Doubled = x * 2"));
    assert!(ws.module_text(m2).unwrap().contains("Module1.Doubled(2)"));
    assert_eq!(ws.diagnostics(project), vec![]);
}

#[test]
fn renaming_a_property_renames_every_accessor() {
    let (mut ws, project, m1, _, counter) = fixture();
    let edits = ws
        .rename(counter, find(COUNTER, "Value", 1).start, "Amount")
        .unwrap();
    assert_eq!(edits.iter().filter(|e| e.module == counter).count(), 3);
    assert_eq!(edits.iter().filter(|e| e.module == m1).count(), 2);
    apply(&mut ws, &edits);
    assert_eq!(ws.diagnostics(project), vec![]);
}

#[test]
fn renaming_a_parameter_renames_named_arguments() {
    let (mut ws, project, m1, _, _) = fixture();
    let edits = ws
        .rename(m1, find(MODULE1, "x As Long", 0).start, "n")
        .unwrap();
    assert_eq!(edits.len(), 3, "{edits:#?}");
    apply(&mut ws, &edits);
    assert!(ws.module_text(m1).unwrap().contains("Twice(n:=p)"));
    assert_eq!(ws.diagnostics(project), vec![]);
}

#[test]
fn a_rename_that_collides_or_captures_is_refused() {
    let (ws, _, m1, _, _) = fixture();
    // Another local of the same procedure.
    assert!(matches!(
        ws.rename(m1, find(MODULE1, "total", 0).start, "p"),
        Err(RenameError::Conflict(_))
    ));
    // Main's local `total` would hide the renamed constant.
    assert!(matches!(
        ws.rename(m1, find(MODULE1, "Limit", 0).start, "total"),
        Err(RenameError::Conflict(_))
    ));
}

#[test]
fn invalid_names_and_library_members_are_refused() {
    let (ws, _, m1, _, _) = fixture();
    assert!(matches!(
        ws.rename(m1, find(MODULE1, "total", 0).start, "1st"),
        Err(RenameError::InvalidName(_))
    ));
    // A keyword does not parse as a name.
    assert!(matches!(
        ws.rename(m1, find(MODULE1, "total", 0).start, "If"),
        Err(RenameError::InvalidName(_))
    ));
    assert_eq!(
        ws.rename(m1, find(MODULE1, "MsgBox", 0).start, "Box"),
        Err(RenameError::NotRenamable)
    );
    assert_eq!(
        ws.prepare_rename(m1, find(MODULE1, "Counter", 0).start),
        Err(RenameError::NotRenamable)
    );
    let place = ws
        .prepare_rename(m1, find(MODULE1, "total", 1).start + 2)
        .unwrap();
    assert_eq!(place.range, find(MODULE1, "total", 1));
}

/// A member's `Attribute Name.VB_...` line is one of its rename sites at
/// CRLF, LF and CR alike: in a CR-only module only the first line was read
/// (cvr1 12:19 finding 10's family).
#[test]
fn an_attribute_line_is_renamed_at_any_line_break() {
    for eol in ["\r\n", "\n", "\r"] {
        let source = [
            "Option Explicit",
            "Public Function Area(ByVal w As Double) As Double",
            "Attribute Area.VB_Description = \"The area\"",
            "    Area = w * w",
            "End Function",
            "",
        ]
        .join(eol);
        let mut ws = Workspace::new();
        let project = ws
            .add_project(project(
                "VBAProject",
                vec![module("Module1", ModuleKind::Procedural, &source)],
                &[],
            ))
            .unwrap();
        let m = module_id(&ws, project, "Module1");
        let edits = ws
            .rename(m, find(&source, "Area", 0).start, "Size")
            .unwrap();
        let mut text = source.clone();
        let mut sorted: Vec<&TextEdit> = edits.iter().collect();
        sorted.sort_by_key(|e| std::cmp::Reverse(e.range.start));
        for e in sorted {
            text.replace_range(e.range.start as usize..e.range.end as usize, &e.new_text);
        }
        assert_eq!(text, source.replace("Area", "Size"), "{eol:?}");
    }
}
