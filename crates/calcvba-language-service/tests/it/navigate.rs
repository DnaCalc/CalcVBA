use crate::common;

use calcvba_language_service::{Location, ModuleId, ModuleKind, NameKind, ProjectId, Workspace};
use common::*;

const MODULE1: &str = "Option Explicit\r
Public Const Limit As Long = 10\r
Public Type Pair\r
    a As Long\r
    b As String\r
End Type\r
Public Enum Colour\r
    Red = 1\r
    Green\r
End Enum\r
\r
Public Function Twice(ByVal x As Long) As Long\r
    Twice = x * 2\r
End Function\r
\r
Sub Main()\r
    Dim total As Long\r
    Dim p As Pair\r
    Dim c As Counter\r
    Set c = New Counter\r
    total = Twice(Limit)\r
    p.a = total\r
    c.Bump 3\r
    c.Value = c.Value + Colour.Green\r
    With c\r
        .Bump total\r
    End With\r
    Module2.Helper\r
    GoTo done\r
done:\r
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
Public Sub Bump(ByVal by As Long)\r
    n = n + by\r
End Sub\r
Public Property Get Value() As Long\r
    Value = n\r
End Property\r
Public Property Let Value(ByVal v As Long)\r
    n = v\r
End Property\r
";

struct Fixture {
    ws: Workspace,
    project: ProjectId,
    m1: ModuleId,
    m2: ModuleId,
    counter: ModuleId,
}

fn fixture() -> Fixture {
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
    let m1 = module_id(&ws, project, "Module1");
    let m2 = module_id(&ws, project, "Module2");
    let counter = module_id(&ws, project, "Counter");
    assert_eq!(ws.diagnostics(project), vec![], "the fixture compiles");
    Fixture {
        ws,
        project,
        m1,
        m2,
        counter,
    }
}

fn at(module: ModuleId, text: &str, needle: &str, n: usize) -> Location {
    Location {
        module,
        range: find(text, needle, n),
    }
}

/// The definition of the `n`th `needle` in `text` (caret at its start).
fn definition(
    f: &Fixture,
    module: ModuleId,
    text: &str,
    needle: &str,
    n: usize,
) -> Option<Location> {
    f.ws.definition(module, find(text, needle, n).start)
}

#[test]
fn definitions_of_module_level_names() {
    let f = fixture();
    assert_eq!(
        definition(&f, f.m1, MODULE1, "Twice(Limit)", 0),
        Some(at(f.m1, MODULE1, "Twice", 0))
    );
    assert_eq!(
        definition(&f, f.m1, MODULE1, "Limit)", 0),
        Some(at(f.m1, MODULE1, "Limit", 0))
    );
    // The function name assigned inside the function is the function.
    assert_eq!(
        definition(&f, f.m1, MODULE1, "Twice = x", 0),
        Some(at(f.m1, MODULE1, "Twice", 0))
    );
}

#[test]
fn a_local_shadows_a_same_named_local_elsewhere() {
    let f = fixture();
    assert_eq!(
        definition(&f, f.m1, MODULE1, "total = Twice", 0),
        Some(at(f.m1, MODULE1, "total", 0))
    );
    assert_eq!(
        definition(&f, f.m2, MODULE2, "total = Module1", 0),
        Some(at(f.m2, MODULE2, "total", 0))
    );
}

#[test]
fn member_definitions_follow_the_receiver_type() {
    let f = fixture();
    assert_eq!(
        definition(&f, f.m1, MODULE1, "a = total", 0),
        Some(at(f.m1, MODULE1, "a As Long", 0).with_len(1))
    );
    assert_eq!(
        definition(&f, f.m1, MODULE1, "Bump 3", 0),
        Some(at(f.counter, COUNTER, "Bump", 0))
    );
    assert_eq!(
        definition(&f, f.m1, MODULE1, "Value = c", 0),
        Some(at(f.counter, COUNTER, "Value", 0))
    );
    assert_eq!(
        definition(&f, f.m1, MODULE1, "Green", 0),
        Some(at(f.m1, MODULE1, "Green", 0))
    );
    assert_eq!(
        definition(&f, f.m1, MODULE1, "Bump total", 0),
        Some(at(f.counter, COUNTER, "Bump", 0)),
        "a member of the With object"
    );
    assert_eq!(
        definition(&f, f.m2, MODULE2, "Twice(2)", 0),
        Some(at(f.m1, MODULE1, "Twice", 0))
    );
    assert_eq!(
        definition(&f, f.m1, MODULE1, "Helper", 0),
        Some(at(f.m2, MODULE2, "Helper", 0))
    );
}

#[test]
fn modules_types_and_labels() {
    let f = fixture();
    assert_eq!(
        definition(&f, f.m1, MODULE1, "Counter", 0),
        Some(Location {
            module: f.counter,
            range: calcvba_language_service::TextRange::new(0, 0)
        })
    );
    assert_eq!(
        definition(&f, f.m1, MODULE1, "Module2", 0),
        Some(Location {
            module: f.m2,
            range: calcvba_language_service::TextRange::new(0, 0)
        })
    );
    assert_eq!(
        definition(&f, f.m1, MODULE1, "Pair", 1),
        Some(at(f.m1, MODULE1, "Pair", 0))
    );
    assert_eq!(
        definition(&f, f.m1, MODULE1, "done", 0),
        Some(at(f.m1, MODULE1, "done", 1))
    );
}

#[test]
fn library_names_have_no_source_definition() {
    let f = fixture();
    assert_eq!(definition(&f, f.m1, MODULE1, "MsgBox", 0), None);
    let hover = f.ws.hover(f.m1, find(MODULE1, "MsgBox", 0).start).unwrap();
    assert_eq!(hover.kind, NameKind::LibraryFunction);
}

#[test]
fn references_cross_modules_and_include_the_return_assignment() {
    let f = fixture();
    let refs = f.ws.references(f.m1, find(MODULE1, "Twice", 0).start, true);
    assert_eq!(
        refs,
        vec![
            at(f.m1, MODULE1, "Twice", 0),
            at(f.m1, MODULE1, "Twice", 1),
            at(f.m1, MODULE1, "Twice", 2),
            at(f.m2, MODULE2, "Twice", 0),
        ]
    );
    let without =
        f.ws.references(f.m1, find(MODULE1, "Twice", 0).start, false);
    assert_eq!(without.len(), 3);
}

#[test]
fn references_of_a_local_stay_in_its_procedure() {
    let f = fixture();
    let refs =
        f.ws.references(f.m1, find(MODULE1, "total", 1).start, false);
    assert_eq!(
        refs,
        vec![
            at(f.m1, MODULE1, "total", 1),
            at(f.m1, MODULE1, "total", 2),
            at(f.m1, MODULE1, "total", 3),
        ]
    );
}

#[test]
fn references_of_a_property_cover_its_accessors_and_uses() {
    let f = fixture();
    let refs =
        f.ws.references(f.counter, find(COUNTER, "Value", 0).start, true);
    assert_eq!(
        refs,
        vec![
            at(f.m1, MODULE1, "Value", 0),
            at(f.m1, MODULE1, "Value", 1),
            at(f.counter, COUNTER, "Value", 0),
            at(f.counter, COUNTER, "Value", 1),
            at(f.counter, COUNTER, "Value", 2),
        ]
    );
}

#[test]
fn hover_shows_the_declaration_as_written() {
    let f = fixture();
    let hover =
        f.ws.hover(f.m1, find(MODULE1, "total = Twice", 0).start)
            .unwrap();
    assert_eq!(hover.kind, NameKind::Variable);
    assert_eq!(hover.text, "Dim total As Long");
    let hover =
        f.ws.hover(f.m1, find(MODULE1, "Twice(Limit)", 0).start)
            .unwrap();
    assert_eq!(hover.kind, NameKind::Function);
    assert_eq!(hover.text, "Public Function Twice(ByVal x As Long) As Long");
    let hover = f.ws.hover(f.m1, find(MODULE1, "Limit)", 0).start).unwrap();
    assert_eq!(hover.kind, NameKind::Const);
    assert_eq!(hover.text, "Public Const Limit As Long = 10");
    let hover = f.ws.hover(f.m1, find(MODULE1, "Counter", 0).start).unwrap();
    assert_eq!(hover.kind, NameKind::Class);
    assert_eq!(hover.text, "Class Counter");
    let _ = f.project;
}

trait WithLen {
    fn with_len(self, len: u32) -> Self;
}

impl WithLen for Location {
    fn with_len(mut self, len: u32) -> Self {
        self.range.end = self.range.start + len;
        self
    }
}
