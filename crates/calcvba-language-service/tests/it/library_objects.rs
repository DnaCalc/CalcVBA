//! What is known after an object of a referenced library: members, parameters and
//! declarations. Excel's types come from the description shipped with the engine, so neither
//! Excel nor the registry is used.

use crate::common;

use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use calcvba_com::library_names::embedded_library_names;
use calcvba_com::{TypeLibMetadataBlob, TypeLibResolveRequest};
use calcvba_language_service::libraries::{Libraries, Library, LibraryState, library_references};
use calcvba_language_service::{
    CompletionItem, ModuleId, ModuleKind, NameKind, SharedTypeLibResolver, Workspace,
};
use calcvba_symbol::TypeLibResolver;
use calcvba_symbol::manifest::ProjectReference;
use calcvba_symbol::provider::EmbeddedTypeLibResolver;
use common::*;

/// A project with a reference to Excel, the module `Probe` and two classes.
fn excel(source: &str) -> (Workspace, ModuleId) {
    excel_read_by(source, Arc::new(EmbeddedTypeLibResolver))
}

fn excel_read_by(source: &str, typelibs: SharedTypeLibResolver) -> (Workspace, ModuleId) {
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
    let mut ws = Workspace::with_type_libraries(typelibs);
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

/// Libraries read from the descriptions shipped with the engine, each after `wait`.
fn shipped_libraries(wait: impl Fn() + Send + Sync + 'static) -> Libraries {
    Libraries::with_reader(move |request| {
        wait();
        Ok(Library {
            names: embedded_library_names(request).ok_or("no description")?,
            path: None,
            platforms: Vec::new(),
        })
    })
}

/// Waits until each library `probe`'s project references has been read.
fn read_all(ws: &Workspace, probe: ModuleId, libraries: &Libraries) {
    let project = ws.module_project(probe).unwrap();
    for reference in library_references(&ws.compiler_manifest(project)) {
        for _ in 0..2_000 {
            if !matches!(libraries.get(&reference), LibraryState::Pending) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            matches!(libraries.get(&reference), LibraryState::Ready(_)),
            "{}",
            reference.name
        );
    }
}

fn labels(items: &[CompletionItem]) -> Vec<&str> {
    items.iter().map(|item| item.label.as_str()).collect()
}

#[test]
fn the_application_object_s_names_come_after_the_project_s() {
    let text = "Sub Main()\r\n    Range(\"A1\").Select\r\nEnd Sub\r\n";
    let (ws, probe) = excel(text);
    let libraries = shipped_libraries(|| ());
    read_all(&ws, probe, &libraries);
    let caret = find(text, "Range", 0).start;
    let own = ws.completions(probe, caret);
    let all = ws.completions_with_libraries(probe, caret, &libraries);
    assert_eq!(all[..own.len()], own);
    let added = &all[own.len()..];
    let names = labels(added);
    for name in [
        "Application",
        "Range",
        "ActiveWorkbook",
        "Cells",
        "Union",
        "Excel",
        "VBA",
    ] {
        assert!(names.contains(&name), "{name}: {names:?}");
    }
    // Hidden in Excel's library, or not a name without a receiver.
    for name in [
        "ActiveDialog",
        "Assistant",
        "_Evaluate",
        "_Run2",
        "Quit",
        "Offset",
    ] {
        assert!(!names.contains(&name), "{name}: {names:?}");
    }
    let mut sorted = names.clone();
    sorted.sort_by_key(|name| name.to_ascii_lowercase());
    sorted.dedup();
    assert_eq!(names, sorted);
    // The item is the symbol that navigation finds.
    let range = added.iter().find(|item| item.label == "Range").unwrap();
    let (_, symbol) = ws.symbol_at(probe, caret).unwrap();
    assert_eq!(range.symbol_id.as_deref(), Some(symbol.id.as_str()));
    // After a dot or `As` only what belongs there.
    let text = "Sub Main()\r\n    Dim c As Counter\r\n    c.\r\nEnd Sub\r\n";
    let (ws, probe) = excel(text);
    for after in ["c.", "As "] {
        let caret = find(text, after, 0);
        let caret = caret.start + after.len() as u32;
        assert_eq!(
            ws.completions_with_libraries(probe, caret, &libraries),
            ws.completions(probe, caret),
            "{after}"
        );
    }
}

#[test]
fn the_project_s_own_names_win_over_a_library_s() {
    let text = "Function Cells() As Long\r\nEnd Function\r\n\
                Sub Main()\r\n    Dim Range As Counter, Excel As Long\r\n    \r\nEnd Sub\r\n";
    let (ws, probe) = excel(text);
    let libraries = shipped_libraries(|| ());
    read_all(&ws, probe, &libraries);
    let caret = find(text, "    \r\n", 0).start + 4;
    let items = ws.completions_with_libraries(probe, caret, &libraries);
    for (name, kind) in [
        ("Cells", NameKind::Function),
        ("Range", NameKind::Variable),
        ("Excel", NameKind::Variable),
        ("Rows", NameKind::LibraryFunction),
    ] {
        let kinds: Vec<NameKind> = items
            .iter()
            .filter(|item| item.label.eq_ignore_ascii_case(name))
            .map(|item| item.kind)
            .collect();
        assert_eq!(kinds, [kind], "{name}");
    }
}

#[test]
fn completion_does_not_wait_for_a_library() {
    let text = "Sub Main()\r\n    \r\nEnd Sub\r\n";
    let (ws, probe) = excel(text);
    let (go, wait) = channel::<()>();
    let wait = Mutex::new(wait);
    let libraries = shipped_libraries(move || wait.lock().unwrap().recv().unwrap());
    let caret = find(text, "    \r\n", 0).start + 4;
    let early = ws.completions_with_libraries(probe, caret, &libraries);
    let early = labels(&early);
    assert!(early.contains(&"Excel"), "{early:?}");
    assert!(!early.contains(&"Range"), "{early:?}");
    go.send(()).unwrap();
    read_all(&ws, probe, &libraries);
    let later = ws.completions_with_libraries(probe, caret, &libraries);
    assert!(labels(&later).contains(&"Range"));
}

/// Excel, whose application object cannot be read.
struct NoApplication;

impl TypeLibResolver for NoApplication {
    fn resolve(&self, request: &TypeLibResolveRequest) -> Option<TypeLibMetadataBlob> {
        let library = EmbeddedTypeLibResolver.resolve(&TypeLibResolveRequest {
            requested_coclass: None,
            ..request.clone()
        })?;
        let unread = library
            .app_objects
            .iter()
            .any(|object| request.requested_coclass.as_ref() == Some(&object.coclass));
        (!unread).then(|| EmbeddedTypeLibResolver.resolve(request))?
    }
}

/// The names are not those of the first time for as long as the service runs.
#[test]
fn a_library_that_changes_has_its_names_offered_anew() {
    let text = "Sub Main()\r\n    \r\nEnd Sub\r\n";
    let caret = find(text, "    \r\n", 0).start + 4;
    let libraries = shipped_libraries(|| ());
    let offered = |typelibs: SharedTypeLibResolver| {
        let (ws, probe) = excel_read_by(text, typelibs);
        read_all(&ws, probe, &libraries);
        let items = ws.completions_with_libraries(probe, caret, &libraries);
        labels(&items).contains(&"Range")
    };
    assert!(!offered(Arc::new(NoApplication)));
    assert!(offered(Arc::new(EmbeddedTypeLibResolver)));
}
