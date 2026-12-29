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
fn a_duplicate_declaration_does_not_hide_other_bound_names() {
    let source = "Attribute VB_Name = \"ExportedProbe\"\n\
                  Option Explicit\n\
                  Private count As Long\n\
                  Private count As Long\n\
                  Public Sub Report()\n\
                  End Sub\n\
                  Public Sub CallReport()\n    \
                      Report\n\
                  End Sub\n";
    let (ws, project) = workspace(&[("Probe", source)]);
    let module = module_id(&ws, project, "Probe");
    let diagnostics = ws.compile_diagnostics(project);
    assert_eq!(
        diagnostics[0].diagnostic.code.as_str(),
        "SYM-E-DUPLICATE-SYMBOL"
    );
    assert_eq!(diagnostics[0].module, Some(module));
    let declaration = at(module, source, "Report", 0);
    let call = at(module, source, "Report\n", 0);
    assert_eq!(ws.definition(module, call.range.start), Some(declaration));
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

/// A descriptor-backed library (types only): hover on an early-bound
/// variable's members shows each member's declaration from the descriptor.
mod descriptor_hover {
    use super::*;
    use calcvba_com::{
        OptionalParamDefault, TypeLibMemberInvokeKind as Kind, TypeLibMemberMetadata,
        TypeLibMetadataBlob, TypeLibParamType as Ty, TypeLibResolveRequest,
        TypeLibResolvedIdentity, TypeLibWireType,
    };
    use calcvba_symbol::TypeLibResolver;
    use calcvba_symbol::manifest::ProjectReference;
    use std::sync::Arc;

    struct Widgets;

    fn member(
        name: &str,
        token: i32,
        invoke_kind: Kind,
        parameters: &[(&str, Ty, bool)],
        return_type: Option<TypeLibWireType>,
    ) -> TypeLibMemberMetadata {
        TypeLibMemberMetadata {
            name: name.into(),
            token,
            vtable_slot: None,
            requires_argument: parameters.iter().any(|p| !p.2),
            invoke_kind,
            parameter_names: parameters.iter().map(|p| p.0.to_string()).collect(),
            parameter_optional: parameters.iter().map(|p| p.2).collect(),
            parameter_optional_defaults: Vec::<OptionalParamDefault>::new(),
            is_default_member: false,
            parameter_wire_types: Vec::new(),
            parameter_iids: Vec::new(),
            parameter_types: parameters.iter().map(|p| p.1).collect(),
            return_type: return_type.as_ref().map(|wire| match wire {
                TypeLibWireType::Automation(ty) => *ty,
                _ => Ty::Object,
            }),
            return_wire_type: return_type,
            callconv_is_stdcall: false,
            is_dual: false,
            interface_iid: None,
            source_typekind: None,
            vtable_slot_bound: None,
        }
    }

    impl TypeLibResolver for Widgets {
        fn resolve(&self, request: &TypeLibResolveRequest) -> Option<TypeLibMetadataBlob> {
            if !request.reference_name.eq_ignore_ascii_case("Widgets") {
                return None;
            }
            let long = Some(TypeLibWireType::Automation(Ty::Long));
            let text = Some(TypeLibWireType::Automation(Ty::String));
            let members = vec![
                member("Count", 1, Kind::PropertyGet, &[], long),
                member("Caption", 2, Kind::PropertyGet, &[], text.clone()),
                member(
                    "Caption",
                    2,
                    Kind::PropertyPut,
                    &[("RHS", Ty::String, false)],
                    None,
                ),
                member(
                    "Move",
                    3,
                    Kind::Method,
                    &[("Left", Ty::Single, false), ("Top", Ty::Variant, true)],
                    None,
                ),
                member(
                    "Find",
                    4,
                    Kind::Method,
                    &[("Name", Ty::String, false)],
                    Some(TypeLibWireType::InterfacePointer {
                        name: "Widget".into(),
                    }),
                ),
            ];
            Some(TypeLibMetadataBlob {
                constants: Default::default(),
                identity: TypeLibResolvedIdentity {
                    reference_name: request.reference_name.clone(),
                    requested_coclass: request.requested_coclass.clone(),
                    importlib: "descriptor".into(),
                    libid: request.libid_hint.clone(),
                    major_version: 1,
                    minor_version: 0,
                    lcid: None,
                    cache_key: "descriptor-hover-widgets".into(),
                },
                activation_prog_id: Some("Widgets.Widget".into()),
                member_name_to_token: members.iter().map(|m| (m.name.clone(), m.token)).collect(),
                members,
                events: Vec::new(),
                coclass_names: vec!["Widget".into()],
                enum_type_names: Vec::new(),
                coclass_prog_ids: vec![("Widget".into(), "Widgets.Widget".into())],
                app_objects: Vec::new(),
                extensible: false,
            })
        }
    }

    #[test]
    fn hover_on_a_type_library_member_shows_its_descriptor_declaration() {
        let text = "Sub Main(w As Widgets.Widget)\r
    Debug.Print w.Count, w.Find(\"a\").Caption\r
    w.Caption = \"b\"\r
    w.Move 1\r
End Sub\r
";
        let mut manifest = project(
            "VBAProject",
            vec![module("Module1", ModuleKind::Procedural, text)],
            &[],
        );
        manifest.references.push(ProjectReference::TypeLibrary {
            name: "Widgets".into(),
            guid: Some("{1967BEAC-A012-4000-8000-000000000003}".into()),
            version_major: Some(1),
            version_minor: Some(0),
            lcid: Some(0),
            import_lib: None,
        });
        let mut ws = Workspace::with_type_libraries(Arc::new(Widgets));
        let project = ws.add_project(manifest).unwrap();
        let m1 = module_id(&ws, project, "Module1");
        for (needle, n, expected) in [
            ("Count", 0, "Property Get Count() As Long"),
            ("Find", 0, "Function Find(Name As String) As Widget"),
            ("Caption", 0, "Property Get Caption() As String"),
            ("Caption", 1, "Property Let Caption(RHS As String)"),
            (
                "Move",
                0,
                "Sub Move(Left As Single, Optional Top As Variant)",
            ),
        ] {
            let at = find(text, needle, n);
            let hover = ws
                .hover(m1, at.start)
                .unwrap_or_else(|| panic!("{needle} {n}: no hover"));
            assert_eq!(hover.range, at, "{needle} {n}");
            assert_eq!(hover.text, expected, "{needle} {n}");
        }
        // A member's returned interface is a receiver too.
        let caret = find(text, "Caption", 0).start;
        let labels: Vec<String> = ws
            .completions(m1, caret)
            .into_iter()
            .map(|item| item.label)
            .collect();
        for name in ["Caption", "Count", "Find", "Move"] {
            assert!(labels.iter().any(|l| l == name), "{name}: {labels:?}");
        }
    }
}

/// A library's name before one of its names is the library, for hover and as a symbol.
#[test]
fn the_name_of_a_library_is_described_as_the_library() {
    let text = "Sub Main()\r\n    Dim s As String\r\n    s = VBA.Trim(s)\r\nEnd Sub\r\n";
    let mut ws = Workspace::new();
    let project = ws
        .add_project(project(
            "VBAProject",
            vec![module("Module1", ModuleKind::Procedural, text)],
            &[],
        ))
        .unwrap();
    let m1 = module_id(&ws, project, "Module1");
    let at = find(text, "VBA", 0);
    let hover = ws.hover(m1, at.start).expect("hover");
    assert_eq!(
        (hover.kind, &*hover.text),
        (NameKind::Library, "Library VBA")
    );
    let (range, symbol) = ws.symbol_at(m1, at.start).expect("symbol");
    assert_eq!((range, &*symbol.id), (at, "library:vba"));
    assert_eq!(symbol.container, None);
    assert_eq!(
        ws.symbol_by_id("library:vba").expect("by id").id,
        "library:vba"
    );
    assert_eq!(ws.symbol_references(&symbol, true).len(), 1);
    assert!(ws.rename_plan(m1, at.start, "Other").is_err());
}
