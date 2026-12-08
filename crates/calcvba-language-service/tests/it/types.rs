//! The type of the expression at a position, and the members of a type.

use crate::common;

use calcvba_language_service::{ModuleKind, NameKind, ProjectId, Workspace};
use common::*;

const MODULE1: &str = "Option Explicit\r
Public Type Pair\r
    a As Long\r
    b As String\r
End Type\r
Public Enum Colour\r
    Red = 1\r
    Green\r
End Enum\r
Public Function Twice(ByVal x As Long) As Long\r
    Twice = x * 2\r
End Function\r
Sub Main()\r
    Dim p As Pair\r
    Dim c As New Counter\r
    Dim items As New Collection\r
    p.a = Twice(2)\r
    c.Bump p.a\r
    items.Add c\r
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
";

fn fixture() -> (Workspace, ProjectId) {
    let mut ws = Workspace::new();
    let project = ws
        .add_project(project(
            "VBAProject",
            vec![
                module("Module1", ModuleKind::Procedural, MODULE1),
                module("Counter", ModuleKind::Class, COUNTER),
            ],
            &[],
        ))
        .unwrap();
    assert_eq!(ws.diagnostics(project), vec![]);
    (ws, project)
}

#[test]
fn the_type_at_a_position_is_the_innermost_typed_expression() {
    let (ws, project) = fixture();
    let m1 = module_id(&ws, project, "Module1");
    let type_at = |needle: &str, n: usize| {
        let info = ws.type_at(m1, find(MODULE1, needle, n).start).unwrap();
        (text_of(&ws, m1, info.range), info.type_name)
    };
    assert_eq!(type_at("c.Bump", 0), ("c".into(), "Counter".into()));
    assert_eq!(type_at("Twice(2)", 0), ("Twice(2)".into(), "Long".into()));
    assert_eq!(type_at("p.a = ", 0), ("p".into(), "Pair".into()));
    assert_eq!(type_at("a = Twice", 0), ("a".into(), "Long".into()));
    assert_eq!(
        type_at("items.Add", 0),
        ("items".into(), "Collection".into())
    );
    // A declaration's name has its declared type.
    assert_eq!(type_at("p As Pair", 0), ("p".into(), "Pair".into()));
    assert!(ws.type_at(m1, find(MODULE1, "Option", 0).start).is_none());
}

#[test]
fn the_members_of_classes_types_enums_and_library_objects() {
    let (ws, project) = fixture();
    let members = |type_name: &str| -> Vec<(String, NameKind)> {
        ws.type_members(project, type_name)
            .unwrap_or_else(|| panic!("no type {type_name}"))
            .into_iter()
            .map(|i| (i.label, i.kind))
            .collect()
    };
    assert_eq!(
        members("Counter"),
        [
            ("Bump".to_string(), NameKind::Sub),
            ("Value".to_string(), NameKind::Property)
        ]
    );
    assert_eq!(
        members("pair"),
        [
            ("a".to_string(), NameKind::Field),
            ("b".to_string(), NameKind::Field)
        ]
    );
    assert_eq!(
        members("Colour"),
        [
            ("Green".to_string(), NameKind::EnumMember),
            ("Red".to_string(), NameKind::EnumMember)
        ]
    );
    let collection: Vec<String> = members("Collection").into_iter().map(|m| m.0).collect();
    for expected in ["Add", "Count", "Item", "Remove"] {
        assert!(collection.contains(&expected.to_string()), "{collection:?}");
    }
    assert_eq!(ws.type_members(project, "Long"), Some(Vec::new()));
    assert_eq!(ws.type_members(project, "NoSuchType"), None);
}
