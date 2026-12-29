//! What is known after an object of a referenced library: members, parameters and
//! declarations. Excel's types come from the description shipped with the engine, so neither
//! Excel nor the registry is used.

use crate::common;

use std::sync::Arc;

use calcvba_language_service::{ModuleId, ModuleKind, Workspace};
use calcvba_symbol::manifest::ProjectReference;
use calcvba_symbol::provider::EmbeddedTypeLibResolver;
use common::*;

/// A project with a reference to Excel, the module `Probe` and two classes.
fn excel(source: &str) -> (Workspace, ModuleId) {
    let shelf = "Public Property Get Item(ByVal i As Long) As Counter\r\nEnd Property\r\n\
                 Attribute Item.VB_UserMemId = 0\r\nPublic Sub Clear()\r\nEnd Sub\r\n";
    let counter = "Public Sub Bump()\r\nEnd Sub\r\n";
    let mut manifest = project(
        "VBAProject",
        vec![
            module("Probe", ModuleKind::Procedural, source),
            module("Shelf", ModuleKind::Class, shelf),
            module("Counter", ModuleKind::Class, counter),
        ],
        &[],
    );
    manifest.references.push(ProjectReference::TypeLibrary {
        name: "Excel".into(),
        guid: Some("{00020813-0000-0000-C000-000000000046}".into()),
        version_major: Some(1),
        version_minor: Some(9),
        lcid: Some(0),
        import_lib: None,
    });
    let mut ws = Workspace::with_type_libraries(Arc::new(EmbeddedTypeLibResolver));
    let project = ws.add_project(manifest).unwrap();
    let probe = module_id(&ws, project, "Probe");
    (ws, probe)
}

const FUNCTIONS: &str = "Function Shelves() As Shelf\r\nEnd Function\r\n\
                         Function ShelfAt(ByVal i As Long) As Shelf\r\nEnd Function\r\n\
                         Function Found(ByVal text As String) As Range\r\nEnd Function\r\n";

/// The names offered at the end of `body`, the last lines typed into a procedure.
fn names_after(body: &str) -> Vec<String> {
    let start = format!("{FUNCTIONS}Sub Main()\r\n{body}");
    let end = "End With\r\n".repeat(body.matches("With ").count());
    let (ws, probe) = excel(&format!("{start}\r\n{end}End Sub\r\n"));
    ws.completions(probe, start.len() as u32)
        .into_iter()
        .map(|item| item.label)
        .collect()
}

/// Checks each text's list for a name it has and one it does not have.
fn check(cases: &[(&str, &str, &str)]) {
    for (body, offered, other) in cases {
        let names = names_after(body);
        assert!(names.iter().any(|n| n == offered), "{body}: {names:?}");
        assert!(!names.iter().any(|n| n == other), "{body}: {names:?}");
    }
}

#[test]
fn members_after_a_name_of_the_application_object() {
    check(&[
        ("Application.", "Workbooks", "Offset"),
        ("Range(\"A1\").", "Offset", "Workbooks"),
        ("Range(\"A1\").Of", "Offset", "Workbooks"),
        ("ActiveWorkbook.", "SaveAs", "Workbooks"),
        ("x = 1 + ActiveCell.Font.", "Bold", "Offset"),
        ("Excel.Application.", "Workbooks", "Offset"),
        ("Excel.Range(\"A1\").", "Offset", "Workbooks"),
        ("Range(\"A1\").Offset(1, 0).", "Offset", "Workbooks"),
        ("Application.ActiveWorkbook.", "SaveAs", "Workbooks"),
    ]);
}

#[test]
fn members_in_a_with_block_of_the_application_object() {
    check(&[
        ("With Range(\"A1\")\r\n.", "Offset", "Workbooks"),
        ("With Range(\"A1\")\r\n.Font.", "Bold", "Offset"),
        (
            "With Application\r\nWith .ActiveWorkbook\r\n.",
            "SaveAs",
            "Workbooks",
        ),
    ]);
}

#[test]
fn an_index_gives_what_the_default_member_does() {
    check(&[
        ("Workbooks.", "Open", "SaveAs"),
        ("Workbooks(1).", "SaveAs", "Open"),
        ("Application.Workbooks(1).", "SaveAs", "Open"),
        ("With Workbooks(1)\r\n.", "SaveAs", "Open"),
        ("Range(\"A1\").Areas(1).", "Offset", "Workbooks"),
        // Excel declares a range's cell as Variant, but it is a Range.
        ("Cells(1, 1).", "Offset", "Workbooks"),
        ("Range(\"A1:B2\")(1, 1).", "Offset", "Workbooks"),
        ("ActiveWorkbook.Worksheets.", "Count", "Offset"),
    ]);
    // A sheet can be a worksheet or a chart: Excel declares it as Object.
    for body in ["ActiveWorkbook.Worksheets(1).", "Worksheets(1)."] {
        assert_eq!(names_after(body), [""; 0], "{body}");
    }
}

#[test]
fn an_index_after_the_project_s_own_objects() {
    check(&[
        ("Dim s As Shelf\r\ns.", "Clear", "Bump"),
        ("Dim s As Shelf\r\ns(1).", "Bump", "Clear"),
        ("Shelves.", "Clear", "Bump"),
        ("Shelves().", "Clear", "Bump"),
        ("Shelves(1).", "Bump", "Clear"),
        ("ShelfAt(1).", "Clear", "Bump"),
        ("ShelfAt(1)(2).", "Bump", "Clear"),
        ("Found(\"a\").", "Offset", "Workbooks"),
    ]);
}

/// A referenced project's functions reach the resolver as its published members, without a
/// symbol of their own.
#[test]
fn members_after_a_function_of_a_referenced_project() {
    let mut widget = module(
        "Widget",
        ModuleKind::Class,
        "Public Sub Spin()\r\nEnd Sub\r\n",
    );
    widget.attributes.vb_exposed = true;
    let made = "Public Function Made() As Widget\r\nEnd Function\r\n\
                Public Function MadeAt(ByVal i As Long) As Widget\r\nEnd Function\r\n";
    for typed in [
        "Made().",
        "Made.",
        "MadeAt(1).",
        "Lib.MadeAt(1).",
        "Lib.Util.Made().",
    ] {
        let mut ws = Workspace::with_type_libraries(Arc::new(EmbeddedTypeLibResolver));
        ws.add_project(project(
            "Lib",
            vec![module("Util", ModuleKind::Procedural, made), widget.clone()],
            &[],
        ))
        .unwrap();
        let start = format!("Sub Main()\r\n{typed}");
        let text = format!("{start}\r\nEnd Sub\r\n");
        let app = ws
            .add_project(project(
                "App",
                vec![module("Main", ModuleKind::Procedural, &text)],
                &["Lib"],
            ))
            .unwrap();
        let main = module_id(&ws, app, "Main");
        let names: Vec<String> = ws
            .completions(main, start.len() as u32)
            .into_iter()
            .map(|item| item.label)
            .collect();
        assert_eq!(names, ["Spin"], "{typed}");
    }
}

#[test]
fn a_declaration_comes_before_the_application_object() {
    check(&[("Dim Range As Counter\r\nRange.", "Bump", "Offset")]);
}

#[test]
fn parameters_of_the_application_object_s_members() {
    for (typed, label) in [
        ("Set r = Range(", "Range(Cell1, [Cell2])"),
        ("Set r = Excel.Range(", "Range(Cell1, [Cell2])"),
        (
            "Set r = Range(\"A1\").Offset(",
            "Offset([RowOffset], [ColumnOffset])",
        ),
    ] {
        let start = format!("Sub Main()\r\n{typed}");
        let (ws, probe) = excel(&format!("{start}\r\nEnd Sub\r\n"));
        let help = ws
            .signature_help(probe, start.len() as u32)
            .unwrap_or_else(|| panic!("{typed}: no help"));
        assert_eq!(help.label, label, "{typed}");
        assert_eq!(help.active_parameter, Some(0), "{typed}");
    }
}

#[test]
fn hover_shows_the_declaration_of_the_application_object_s_members() {
    let range = "Property Get Range(Cell1 As Variant, Optional Cell2 As Variant) As Range";
    let text = "Sub Main()\r\n    Range(\"A1\").Font.Bold = True\r\n    \
                Debug.Print Excel.Range(\"A1\").Row, Application.Name\r\nEnd Sub\r\n";
    let (ws, probe) = excel(text);
    for (needle, n, expected) in [
        ("Range", 0, range),
        ("Range", 1, range),
        ("Font", 0, "Property Get Font() As Font"),
        ("Row", 0, "Property Get Row() As Long"),
        (
            "Application",
            0,
            "Property Get Application() As Application",
        ),
        ("Name", 0, "Property Get Name() As String"),
    ] {
        let at = find(text, needle, n);
        let hover = ws
            .hover(probe, at.start)
            .unwrap_or_else(|| panic!("{needle} {n}: no hover"));
        assert_eq!((hover.range, &*hover.text), (at, expected), "{needle} {n}");
        // A library has no source to go to.
        assert_eq!(ws.definition(probe, at.start), None, "{needle} {n}");
    }
    // The type `Range` is not the member `Range`.
    let text = "Sub Main()\r\n    Dim r As Range\r\nEnd Sub\r\n";
    let (ws, probe) = excel(text);
    let hover = ws.hover(probe, find(text, "Range", 0).start);
    assert_ne!(hover.map(|h| h.text).as_deref(), Some(range));
}
