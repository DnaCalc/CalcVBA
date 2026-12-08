use crate::common;

use calcvba_language_service::{ModuleKind, NameKind, Workspace};
use calcvba_symbol::manifest::ProjectReference;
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
    Dim col As New Collection\r
    Set c = New Counter\r
    total = Twice(Limit)\r
    With c\r
        .Bump total\r
    End With\r
    '@\r
End Sub\r
";

const MODULE2: &str = "Public Sub Helper()\r
End Sub\r
Private Sub Hidden()\r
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

/// The labels offered when `typed` is written in Main (in place of the `'@`
/// line) and the caret is at its end.
fn labels_after(typed: &str) -> Vec<String> {
    labels_at(MODULE1.replace("'@", typed), typed.len())
}

fn labels_at(text: String, typed_len: usize) -> Vec<String> {
    let mut ws = Workspace::new();
    let project = ws
        .add_project(project(
            "VBAProject",
            vec![
                module("Module1", ModuleKind::Procedural, &text),
                module("Module2", ModuleKind::Procedural, MODULE2),
                module("Counter", ModuleKind::Class, COUNTER),
            ],
            &[],
        ))
        .unwrap();
    let m1 = module_id(&ws, project, "Module1");
    let line = text.find("End Sub\r\n").unwrap();
    let caret = text[..line].rfind("    ").unwrap() + 4 + typed_len;
    ws.completions(m1, caret as u32)
        .into_iter()
        .map(|item| item.label)
        .collect()
}

fn has(labels: &[String], name: &str) -> bool {
    labels.iter().any(|l| l == name)
}

#[test]
fn scope_lists_locals_module_names_and_library() {
    let labels = labels_after("");
    for name in [
        "total", "p", "c", "col", "Limit", "Twice", "Main", "Pair", "Colour", "Red", "Module2",
        "Counter", "Helper", "MsgBox", "Debug", "Err",
    ] {
        assert!(has(&labels, name), "{name} missing: {labels:?}");
    }
    // Another procedure's parameter, a class's private field and another
    // module's private procedure are not visible here.
    for name in ["x", "n", "by", "Hidden"] {
        assert!(!has(&labels, name), "{name} offered: {labels:?}");
    }
}

#[test]
fn scope_is_sorted_case_insensitively_and_unique() {
    let labels = labels_after("");
    let mut sorted = labels.clone();
    sorted.sort_by_key(|l| l.to_ascii_lowercase());
    sorted.dedup_by_key(|l| l.to_ascii_lowercase());
    assert_eq!(labels, sorted);
}

#[test]
fn members_of_a_class_instance_while_the_line_does_not_parse() {
    let labels = labels_after("c.");
    assert_eq!(labels, ["Bump", "Value"]);
}

#[test]
fn members_with_a_prefix_typed() {
    // The caret after a partial name still lists the receiver's members; the
    // editor filters by the prefix.
    let labels = labels_after("c.Bu");
    assert_eq!(labels, ["Bump", "Value"]);
}

#[test]
fn fields_of_a_user_defined_type() {
    assert_eq!(labels_after("p."), ["a", "b"]);
}

#[test]
fn members_of_an_enum() {
    assert_eq!(labels_after("Colour."), ["Green", "Red"]);
}

#[test]
fn public_members_of_another_module() {
    assert_eq!(labels_after("Module2."), ["Helper"]);
}

#[test]
fn members_of_vba_library_objects() {
    assert_eq!(labels_after("col."), ["Add", "Count", "Item", "Remove"]);
    let err = labels_after("Err.");
    for name in [
        "Clear",
        "Description",
        "HelpContext",
        "HelpFile",
        "LastDllError",
        "Number",
        "Raise",
        "Source",
    ] {
        assert!(has(&err, name), "{name} missing: {err:?}");
    }
    assert_eq!(labels_after("Debug."), ["Assert", "Print"]);
}

#[test]
fn members_inside_a_with_block() {
    let text = MODULE1.to_string();
    let mut ws = Workspace::new();
    let project = ws
        .add_project(project(
            "VBAProject",
            vec![
                module("Module1", ModuleKind::Procedural, &text),
                module("Counter", ModuleKind::Class, COUNTER),
            ],
            &[],
        ))
        .unwrap();
    let m1 = module_id(&ws, project, "Module1");
    let caret = text.find(".Bump").unwrap() + 1;
    let labels: Vec<String> = ws
        .completions(m1, caret as u32)
        .into_iter()
        .map(|i| i.label)
        .collect();
    assert_eq!(labels, ["Bump", "Value"]);
}

#[test]
fn types_after_as() {
    let labels = labels_after("Dim q As ");
    for name in [
        "Long",
        "String",
        "Variant",
        "Pair",
        "Colour",
        "Counter",
        "Collection",
    ] {
        assert!(has(&labels, name), "{name} missing: {labels:?}");
    }
    for name in ["Twice", "total", "Limit", "Main"] {
        assert!(!has(&labels, name), "{name} offered: {labels:?}");
    }
}

#[test]
fn nothing_in_a_string_or_a_comment() {
    assert!(labels_after("Debug.Print \"c.").is_empty());
    assert!(labels_after("' c.").is_empty());
    assert!(labels_after("total = 1 ' c.").is_empty());
}

#[test]
fn kinds_follow_the_declaration() {
    let mut ws = Workspace::new();
    let text = MODULE1.replace("'@", "");
    let project = ws
        .add_project(project(
            "VBAProject",
            vec![
                module("Module1", ModuleKind::Procedural, &text),
                module("Counter", ModuleKind::Class, COUNTER),
            ],
            &[],
        ))
        .unwrap();
    let m1 = module_id(&ws, project, "Module1");
    let caret = text.find("total = Twice").unwrap() as u32;
    let items = ws.completions(m1, caret);
    let kind = |name: &str| items.iter().find(|i| i.label == name).map(|i| i.kind);
    assert_eq!(kind("total"), Some(NameKind::Variable));
    assert_eq!(kind("Limit"), Some(NameKind::Const));
    assert_eq!(kind("Twice"), Some(NameKind::Function));
    assert_eq!(kind("Main"), Some(NameKind::Sub));
    assert_eq!(kind("Pair"), Some(NameKind::Type));
    assert_eq!(kind("Colour"), Some(NameKind::Enum));
    assert_eq!(kind("Red"), Some(NameKind::EnumMember));
    assert_eq!(kind("Counter"), Some(NameKind::Class));
    assert_eq!(kind("MsgBox"), Some(NameKind::LibraryFunction));
}

#[test]
fn members_of_a_referenced_type_library_interface() {
    let text = "Sub Main()\r\n    Dim o As TestDispatch\r\n    o.\r\nEnd Sub\r\n";
    let mut manifest = project(
        "VBAProject",
        vec![module("Module1", ModuleKind::Procedural, text)],
        &[],
    );
    manifest.references.push(ProjectReference::TypeLibrary {
        name: "TestDispatch".into(),
        guid: None,
        version_major: Some(1),
        version_minor: Some(0),
        lcid: Some(0),
        import_lib: Some("calcvba_testdispatch.tlb".into()),
    });
    let mut ws = Workspace::new();
    let project = ws.add_project(manifest).unwrap();
    let m1 = module_id(&ws, project, "Module1");
    let caret = (text.find("o.").unwrap() + 2) as u32;
    let items = ws.completions(m1, caret);
    let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
    for name in ["Count", "Exists", "Ping", "Lookup", "SetValue", "Value"] {
        assert!(labels.contains(&name), "{name} missing: {labels:?}");
    }
    assert!(
        items
            .iter()
            .all(|i| matches!(i.kind, NameKind::LibraryFunction | NameKind::Property)),
        "{items:?}"
    );
}
