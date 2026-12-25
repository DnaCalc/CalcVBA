use crate::common;

use calcvba_language_service::{ModuleId, ModuleKind, NameKind, ProjectId, Workspace};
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

fn fixture() -> (Workspace, ProjectId, ModuleId, ModuleId) {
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
    (ws, project, m1, m2)
}

/// The id of the symbol at the `n`th occurrence of `needle` in Module1.
fn id_at(ws: &Workspace, module: ModuleId, text: &str, needle: &str, n: usize) -> String {
    let offset = find(text, needle, n).start;
    ws.symbol_at(module, offset)
        .unwrap_or_else(|| panic!("nothing at {needle}"))
        .1
        .id
}

#[test]
fn ids_name_the_declaration_and_its_containers() {
    let (ws, _, m1, m2) = fixture();
    let cases = [
        ("total = Twice", 0, "variable:vbaproject.module1.main.total"),
        ("Twice(Limit)", 0, "function:vbaproject.module1.twice"),
        ("Limit)", 0, "const:vbaproject.module1.limit"),
        ("x * 2", 0, "parameter:vbaproject.module1.twice.x"),
        ("a = total", 0, "field:vbaproject.module1.pair.a"),
        (
            "Green\r\n    With",
            0,
            "enum_member:vbaproject.module1.green",
        ),
        ("Colour.Green", 0, "enum:vbaproject.module1.colour"),
        ("Value = c", 0, "property:vbaproject.counter.value"),
        ("Bump 3", 0, "sub:vbaproject.counter.bump"),
        ("Counter\r\n    Set", 0, "class:vbaproject.counter"),
        ("Module2.Helper", 0, "module:vbaproject.module2"),
        ("Helper\r\n    GoTo", 0, "sub:vbaproject.module2.helper"),
        ("done\r\ndone:", 0, "label:vbaproject.module1.main.done:"),
        ("MsgBox", 0, "library_function:vba.interaction.msgbox"),
        ("Pair\r\n    Dim c", 0, "type:vbaproject.module1.pair"),
    ];
    for (needle, n, id) in cases {
        assert_eq!(id_at(&ws, m1, MODULE1, needle, n), id, "at {needle:?}");
    }
    assert_eq!(
        id_at(&ws, m2, MODULE2, "total =", 0),
        "variable:vbaproject.module2.helper.total"
    );
}

#[test]
fn symbol_details() {
    let (ws, _, m1, _) = fixture();
    let (range, twice) = ws
        .symbol_at(m1, find(MODULE1, "Twice(Limit)", 0).start)
        .unwrap();
    assert_eq!(text_of(&ws, m1, range), "Twice");
    assert_eq!(twice.name, "Twice");
    assert_eq!(twice.kind, NameKind::Function);
    assert_eq!(twice.container.as_deref(), Some("VBAProject.Module1"));
    assert_eq!(twice.type_name.as_deref(), Some("Long"));
    assert_eq!(
        twice.declaration_text.as_deref(),
        Some("Public Function Twice(ByVal x As Long) As Long")
    );
    let declaration = twice.declaration.unwrap();
    assert_eq!(declaration.module, m1);
    assert_eq!(declaration.range, find(MODULE1, "Twice", 0));

    let (_, p) = ws.symbol_at(m1, find(MODULE1, "p.a", 0).start).unwrap();
    assert_eq!(p.type_name.as_deref(), Some("Pair"));
    let (_, c) = ws.symbol_at(m1, find(MODULE1, "c.Bump", 0).start).unwrap();
    assert_eq!(c.type_name.as_deref(), Some("Counter"));
    assert_eq!(c.declaration_text.as_deref(), Some("Dim c As Counter"));

    let (_, msgbox) = ws.symbol_at(m1, find(MODULE1, "MsgBox", 0).start).unwrap();
    assert_eq!(msgbox.declaration, None);
    // The library's own path, folded, as the binder keys it.
    assert_eq!(msgbox.container.as_deref(), Some("vba.interaction"));
    assert_eq!(msgbox.name, "MsgBox");
}

#[test]
fn ids_survive_edits_elsewhere() {
    let (mut ws, _, m1, _) = fixture();
    let before = id_at(&ws, m1, MODULE1, "total = Twice", 0);
    let edited = MODULE1.replace(
        "Sub Main()\r\n",
        "Sub Other()\r\nEnd Sub\r\n\r\nSub Main()\r\n",
    );
    ws.set_module_text(m1, &edited, 1).unwrap();
    assert_eq!(id_at(&ws, m1, &edited, "total = Twice", 0), before);
    let symbol = ws.symbol_by_id(&before).unwrap();
    assert_eq!(symbol.declaration.unwrap().range, find(&edited, "total", 0));
    // Ids match case-insensitively.
    assert!(ws.symbol_by_id(&before.to_uppercase()).is_some());
}

#[test]
fn declared_symbols_in_text_order() {
    let (ws, _, m1, _) = fixture();
    let ids: Vec<String> = ws.declared_symbols(m1).into_iter().map(|s| s.id).collect();
    let expected = [
        "const:vbaproject.module1.limit",
        "type:vbaproject.module1.pair",
        "field:vbaproject.module1.pair.a",
        "field:vbaproject.module1.pair.b",
        "enum:vbaproject.module1.colour",
        "enum_member:vbaproject.module1.red",
        "enum_member:vbaproject.module1.green",
        "function:vbaproject.module1.twice",
        "parameter:vbaproject.module1.twice.x",
        "sub:vbaproject.module1.main",
        "variable:vbaproject.module1.main.total",
        "variable:vbaproject.module1.main.p",
        "variable:vbaproject.module1.main.c",
        "label:vbaproject.module1.main.done:",
    ];
    assert_eq!(ids, expected);
}

#[test]
fn a_rejected_declaration_leaves_the_others_declared() {
    let text = "Private WithEvents c As Collection\r\nPrivate total As Long\r\nPublic Function Twice(ByVal n As Long) As Long\r\nEnd Function\r\n";
    let mut ws = Workspace::new();
    let project = ws
        .add_project(project(
            "Bad",
            vec![
                module("Module1", ModuleKind::Procedural, text),
                module("Module2", ModuleKind::Procedural, MODULE2),
            ],
            &[],
        ))
        .unwrap();
    let ids = |name| -> Vec<String> {
        ws.declared_symbols(module_id(&ws, project, name))
            .into_iter()
            .map(|s| s.id)
            .collect()
    };
    assert_eq!(
        ids("Module1"),
        [
            "field:bad.module1.total",
            "function:bad.module1.twice",
            "parameter:bad.module1.twice.n"
        ]
    );
    assert_eq!(
        ids("Module2"),
        [
            "sub:bad.module2.helper",
            "variable:bad.module2.helper.total"
        ]
    );
    assert_eq!(ws.find_symbols("helper").len(), 1);
    let errors = ws.declaration_errors(module_id(&ws, project, "Module1"));
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(
        errors[0].diagnostic.code.as_str(),
        "SYM-E-WITHEVENTS-ONLY-VALID-IN-OBJECT-MODULE"
    );
    assert!(
        ws.declaration_errors(module_id(&ws, project, "Module2"))
            .is_empty()
    );
}

#[test]
fn a_property_with_get_and_let_is_one_symbol() {
    let (ws, project, _, _) = fixture();
    let counter = module_id(&ws, project, "Counter");
    let ids: Vec<String> = ws
        .declared_symbols(counter)
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(
        ids.iter().filter(|id| id.starts_with("property:")).count(),
        1,
        "{ids:?}"
    );
    assert!(
        ids.contains(&"parameter:vbaproject.counter.value let.v".to_string()),
        "{ids:?}"
    );
}

#[test]
fn find_by_name_across_modules() {
    let (ws, _, _, _) = fixture();
    let ids: Vec<String> = ws.find_symbols("TOTAL").into_iter().map(|s| s.id).collect();
    assert_eq!(
        ids,
        [
            "variable:vbaproject.module1.main.total",
            "variable:vbaproject.module2.helper.total"
        ]
    );
    let modules: Vec<String> = ws
        .find_symbols("counter")
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(modules, ["class:vbaproject.counter"]);
}

#[test]
fn references_by_symbol_id() {
    let (ws, _, m1, _) = fixture();
    let twice = ws
        .symbol_by_id("function:VBAProject.Module1.Twice")
        .unwrap();
    let by_id = ws.symbol_references(&twice, true);
    let by_position = ws.references(m1, find(MODULE1, "Twice", 0).start, true);
    assert_eq!(by_id, by_position);
    assert_eq!(by_id.len(), 4, "{by_id:?}");

    let msgbox = ws
        .symbol_by_id("library_function:VBA.Interaction.MsgBox")
        .unwrap();
    let uses = ws.symbol_references(&msgbox, true);
    assert_eq!(uses.len(), 1);
    assert_eq!(text_of(&ws, uses[0].module, uses[0].range), "MsgBox");

    let module2 = ws.symbol_by_id("module:VBAProject.Module2").unwrap();
    let uses = ws.symbol_references(&module2, false);
    assert_eq!(uses.len(), 1, "{uses:?}");
}
