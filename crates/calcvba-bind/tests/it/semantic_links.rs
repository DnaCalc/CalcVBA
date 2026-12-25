//! The semantic model's symbol links: every bound name refers to a symbol
//! with a stable key, symbol-at-position and find-references answer from the
//! binding, and each expression carries the type the binder gave it.

use calcvba_bind::{SemanticModel, SemanticSymbolKind, SymbolKey, analyze_program};
use calcvba_symbol::manifest::{
    ModuleAttributes, ModuleKind, ModuleUnit, ProjectKind, ProjectReference, SymbolProjectManifest,
};
use calcvba_symbol::model::SymbolKind;
use calcvba_symbol::portability::Mode;
use calcvba_symbol::provider::TypeLibResolver;
use calcvba_symbol::signature::{BuiltinType, VarTypeRef};

struct NullTypeLibs;
impl TypeLibResolver for NullTypeLibs {
    fn resolve(
        &self,
        _request: &calcvba_com::TypeLibResolveRequest,
    ) -> Option<calcvba_com::TypeLibMetadataBlob> {
        None
    }

    fn dictionary_source(&self) -> calcvba_symbol::DictionarySource {
        calcvba_symbol::DictionarySource::Engine
    }
}

#[test]
fn default_dispatches_keep_library_members_and_untyped_sites() {
    use calcvba_bundle::ProjectMemberKind::{Method, PropertyGet, PropertyLet};

    let source = r#"Sub Main()
    Dim c As Collection
    Dim d As Scripting.Dictionary
    Dim o As Object
    Dim items(2) As Long
    Dim n As Long
    n = c(1)
    n = d("key")
    n = o(1)
    o(2) = n
    n = items(1)
End Sub
"#;
    let manifest = SymbolProjectManifest {
        project_name: "VBAProject".into(),
        project_kind: ProjectKind::Source,
        modules: vec![module("Mod1", ModuleKind::Procedural, source)],
        references: vec![ProjectReference::TypeLibrary {
            name: "Scripting".into(),
            guid: Some("420B2830-E718-11CF-893D-00A0C9054228".into()),
            version_major: None,
            version_minor: None,
            lcid: None,
            import_lib: None,
        }],
        reference_projects: Vec::new(),
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    let model = analyze_program(&manifest, &NullTypeLibs, Mode::Native);
    assert!(model.errors.is_empty(), "{:?}", model.errors);
    let calls: Vec<_> = model
        .default_dispatches
        .iter()
        .map(|call| {
            let span = call.location.span;
            (
                &source[span.start as usize..span.end as usize],
                call.kind,
                call.member.as_ref().map(SymbolKey::as_str),
            )
        })
        .collect();
    assert_eq!(
        calls,
        [
            ("c", Method, Some("vba.collection.item")),
            ("d", PropertyGet, Some("scripting.dictionary.item")),
            ("o", PropertyGet, None),
            ("o", PropertyLet, None),
        ]
    );
}

#[cfg(not(target_os = "windows"))]
#[test]
fn stdole_font_and_picture_members_bind_without_a_registered_typelib() {
    use calcvba_bundle::ProjectMemberKind::{PropertyGet, PropertyLet};
    use calcvba_symbol::CatalogTypeLibResolver;

    let source = r#"Option Explicit
Public Function Probe(ByVal fnt As StdFont, ByVal pic As stdole.StdPicture, _
                      ByVal font_dispatch As stdole.IFontDisp) As Currency
    Dim state As stdole.OLE_TRISTATE
    state = stdole.OLE_TRISTATE.Gray
    fnt.Name = "Arial"
    pic.hPal = 0
    If font_dispatch.Bold Then
        Probe = fnt.Size + pic.Height + state
    End If
End Function
"#;
    let manifest = SymbolProjectManifest {
        project_name: "VBAProject".into(),
        project_kind: ProjectKind::Source,
        modules: vec![module("Mod1", ModuleKind::Procedural, source)],
        references: vec![ProjectReference::TypeLibrary {
            name: "stdole".into(),
            guid: Some("00020430-0000-0000-C000-000000000046".into()),
            version_major: Some(2),
            version_minor: Some(0),
            lcid: Some(0),
            import_lib: None,
        }],
        reference_projects: Vec::new(),
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    let model = analyze_program(&manifest, &CatalogTypeLibResolver, Mode::Native);
    assert!(model.errors.is_empty(), "{:?}", model.errors);
    let calls: Vec<_> = model
        .com_calls
        .iter()
        .map(|call| (call.member_name.as_str(), call.dispid, call.kind))
        .collect();
    assert_eq!(
        calls,
        [
            ("Name", 0, PropertyLet),
            ("hPal", 2, PropertyLet),
            ("Bold", 3, PropertyGet),
            ("Size", 2, PropertyGet),
            ("Height", 5, PropertyGet),
        ]
    );
    let size = "fnt.Size";
    let start = source.find(size).unwrap();
    assert_eq!(
        model.expression_type(
            "VBAProject",
            "Mod1",
            start as u32,
            (start + size.len()) as u32
        ),
        Some(&VarTypeRef::Builtin(BuiltinType::Currency)),
    );
}

const MODULE1: &str = "Option Explicit\r\n\
Public Total As Long\r\n\
Private Const Rate As Double = 0.5\r\n\
\r\n\
Public Function Scale(ByVal n As Long) As Double\r\n\
    Dim factor As Double\r\n\
    factor = Rate\r\n\
    Scale = n * factor\r\n\
End Function\r\n\
\r\n\
Sub Main()\r\n\
    Dim c As Class1\r\n\
    Set c = New Class1\r\n\
    c.Value = 3\r\n\
    Total = Total + c.Value\r\n\
    Debug.Print Scale(Total), Module2.Helper(1), Left$(\"abc\", 1)\r\n\
    Dim p As Point\r\n\
    Dim k As Color\r\n\
    p.X = 1\r\n\
    k = Color.Red\r\n\
    k = Green + p.X\r\n\
    GoTo Done\r\n\
Done:\r\n\
End Sub\r\n";

const MODULE2: &str = "Private class1 As Class1\r\n\
Public Function Helper(x As Long) As Long\r\n\
    y = x + 1\r\n\
    Helper = y\r\n\
End Function\r\n";

const MODULE3: &str = "Public Type Point\r\n\
    X As Long\r\n\
    Y As Long\r\n\
End Type\r\n\
Public Enum Color\r\n\
    Red = 1\r\n\
    Green = 2\r\n\
End Enum\r\n";

const CLASS1: &str = "Private m As Long\r\n\
Public Property Get Value() As Long\r\n\
    Value = m\r\n\
End Property\r\n\
Public Property Let Value(ByVal v As Long)\r\n\
    m = v\r\n\
End Property\r\n";

fn module(name: &str, kind: ModuleKind, source: &str) -> ModuleUnit {
    ModuleUnit {
        module_name: name.into(),
        module_kind: kind,
        attributes: ModuleAttributes::named(name),
        source: source.into(),
    }
}

fn analyze() -> SemanticModel {
    let manifest = SymbolProjectManifest {
        project_name: "VBAProject".into(),
        project_kind: ProjectKind::Source,
        modules: vec![
            module("Module1", ModuleKind::Procedural, MODULE1),
            module("Module2", ModuleKind::Procedural, MODULE2),
            module("Module3", ModuleKind::Procedural, MODULE3),
            module("Class1", ModuleKind::Class, CLASS1),
        ],
        references: Vec::new(),
        reference_projects: Vec::new(),
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    let model = analyze_program(&manifest, &NullTypeLibs, Mode::Native);
    assert!(model.errors.is_empty(), "{:?}", model.errors);
    model
}

fn source(module: &str) -> &'static str {
    match module {
        "Module1" => MODULE1,
        "Module2" => MODULE2,
        "Module3" => MODULE3,
        "Class1" => CLASS1,
        other => panic!("no module {other}"),
    }
}

/// The offset of the `n`th (0-based) occurrence of `needle` in `module`.
fn at(module: &str, needle: &str, n: usize) -> u32 {
    source(module)
        .match_indices(needle)
        .nth(n)
        .unwrap_or_else(|| panic!("{needle} #{n} in {module}"))
        .0 as u32
}

fn key_at(model: &SemanticModel, module: &str, needle: &str, n: usize) -> String {
    let offset = at(module, needle, n) + 1;
    model
        .symbol_at("VBAProject", module, offset)
        .unwrap_or_else(|| panic!("no symbol at {needle} #{n} in {module}: {model:#?}"))
        .key
        .to_string()
}

/// Each reference as (module, text).
fn uses(model: &SemanticModel, key: &str) -> Vec<(String, String)> {
    model
        .references_to(&key_of(model, key))
        .map(|r| {
            let text = &source(&r.location.module)
                [r.location.span.start as usize..r.location.span.end as usize];
            (r.location.module.clone(), text.to_string())
        })
        .collect()
}

fn key_of(model: &SemanticModel, key: &str) -> SymbolKey {
    model
        .symbols
        .iter()
        .find(|s| s.key.as_str() == key)
        .unwrap_or_else(|| panic!("no symbol {key}"))
        .key
        .clone()
}

#[test]
fn a_module_variable_links_every_use_to_its_declaration() {
    let model = analyze();
    let key = key_at(&model, "Module1", "Total", 1);
    assert_eq!(key, "vbaproject.module1.total");
    assert_eq!(key_at(&model, "Module1", "Total", 2), key);
    assert_eq!(key_at(&model, "Module1", "Total", 3), key);
    // The declaration itself answers too.
    assert_eq!(key_at(&model, "Module1", "Total", 0), key);
    let symbol = model.symbol(&key_of(&model, &key)).expect("symbol");
    assert_eq!(symbol.name, "Total");
    let declaration = symbol.declaration.as_ref().expect("declared");
    assert_eq!(declaration.module, "Module1");
    assert_eq!(declaration.span.start, at("Module1", "Total", 0));
    assert_eq!(
        symbol.ty,
        Some(VarTypeRef::Builtin(BuiltinType::Long)),
        "{symbol:?}"
    );
    assert_eq!(uses(&model, &key).len(), 3);
}

#[test]
fn locals_constants_and_parameters_link_within_their_procedure() {
    let model = analyze();
    assert_eq!(
        key_at(&model, "Module1", "factor", 1),
        "vbaproject.module1.scale.factor"
    );
    assert_eq!(
        key_at(&model, "Module1", "Rate", 1),
        "vbaproject.module1.rate"
    );
    assert_eq!(
        key_at(&model, "Module1", "n *", 0),
        "vbaproject.module1.scale.n"
    );
    assert_eq!(
        uses(&model, "vbaproject.module1.scale.factor"),
        [
            ("Module1".to_string(), "factor".to_string()),
            ("Module1".to_string(), "factor".to_string())
        ]
    );
}

#[test]
fn a_type_annotation_links_to_the_class_when_a_variable_has_the_same_name() {
    let model = analyze();
    assert_eq!(
        key_at(&model, "Module2", "class1", 0),
        "vbaproject.module2.class1"
    );
    assert_eq!(key_at(&model, "Module2", "Class1", 0), "vbaproject.class1");
}

#[test]
fn a_function_name_inside_it_and_its_calls_link_to_the_function() {
    let model = analyze();
    let key = "vbaproject.module1.scale";
    assert_eq!(key_at(&model, "Module1", "Scale", 1), key);
    assert_eq!(key_at(&model, "Module1", "Scale", 2), key);
    let symbol = model.symbol(&key_of(&model, key)).expect("symbol");
    assert_eq!(
        symbol.kind,
        SemanticSymbolKind::Declared(SymbolKind::Function)
    );
    assert_eq!(symbol.ty, Some(VarTypeRef::Builtin(BuiltinType::Double)));
    assert_eq!(uses(&model, key).len(), 2);
}

#[test]
fn a_property_links_its_accessors_uses_and_a_class_field_links_across_accessors() {
    let model = analyze();
    assert_eq!(
        key_at(&model, "Module1", "Value", 0),
        "vbaproject.class1.value"
    );
    assert_eq!(
        key_at(&model, "Module1", "Value", 1),
        "vbaproject.class1.value"
    );
    assert_eq!(key_at(&model, "Class1", "m\r\n", 0), "vbaproject.class1.m");
    assert_eq!(key_at(&model, "Class1", "m = v", 0), "vbaproject.class1.m");
    assert_eq!(uses(&model, "vbaproject.class1.m").len(), 2);
    assert_eq!(
        key_at(&model, "Class1", "v\r\n", 0),
        "vbaproject.class1.value let.v"
    );
    // A property's name inside its Get is the property's result.
    assert_eq!(
        key_at(&model, "Class1", "Value = m", 0),
        "vbaproject.class1.value"
    );
}

#[test]
fn a_module_qualified_call_links_the_module_and_the_member() {
    let model = analyze();
    assert_eq!(
        key_at(&model, "Module1", "Module2", 0),
        "vbaproject.module2"
    );
    assert_eq!(
        key_at(&model, "Module1", "Helper", 0),
        "vbaproject.module2.helper"
    );
}

#[test]
fn an_implicit_variable_is_declared_by_its_first_use() {
    let model = analyze();
    let key = "vbaproject.module2.helper.y";
    assert_eq!(key_at(&model, "Module2", "y", 0), key);
    let symbol = model.symbol(&key_of(&model, key)).expect("symbol");
    assert_eq!(symbol.kind, SemanticSymbolKind::ImplicitVariable);
    assert_eq!(
        symbol.declaration.as_ref().map(|d| d.span.start),
        Some(at("Module2", "y", 0))
    );
    assert_eq!(uses(&model, key).len(), 2);
}

#[test]
fn a_label_links_its_branches_to_its_definition() {
    let model = analyze();
    let key = "vbaproject.module1.main.done:";
    assert_eq!(key_at(&model, "Module1", "Done", 0), key);
    assert_eq!(key_at(&model, "Module1", "Done:", 0), key);
    let symbol = model.symbol(&key_of(&model, key)).expect("symbol");
    assert_eq!(symbol.kind, SemanticSymbolKind::Label);
    assert_eq!(
        symbol.declaration.as_ref().map(|d| d.span.start),
        Some(at("Module1", "Done:", 0))
    );
    assert_eq!(uses(&model, key).len(), 1);
}

#[test]
fn class_names_in_declarations_and_new_link_to_the_class() {
    let model = analyze();
    assert_eq!(key_at(&model, "Module1", "Class1", 0), "vbaproject.class1");
    assert_eq!(key_at(&model, "Module1", "Class1", 1), "vbaproject.class1");
}

#[test]
fn library_members_link_by_library_name() {
    let model = analyze();
    assert_eq!(key_at(&model, "Module1", "Left$", 0), "vba.strings.left$");
    assert_eq!(key_at(&model, "Module1", "Debug", 0), "vba.debug");
}

#[test]
fn expressions_carry_their_bound_types() {
    let model = analyze();
    let start = at("Module1", "n * factor", 0);
    assert_eq!(
        model.expression_type(
            "VBAProject",
            "Module1",
            start,
            start + "n * factor".len() as u32
        ),
        Some(&VarTypeRef::Builtin(BuiltinType::Double))
    );
    let start = at("Module1", "Total + c.Value", 0);
    assert_eq!(
        model.expression_type(
            "VBAProject",
            "Module1",
            start,
            start + "Total + c.Value".len() as u32
        ),
        Some(&VarTypeRef::Builtin(BuiltinType::Long))
    );
}

#[test]
fn types_enums_and_their_members_link_to_their_declarations() {
    let model = analyze();
    assert_eq!(
        key_at(&model, "Module1", "Point", 0),
        "vbaproject.module3.point"
    );
    assert_eq!(
        key_at(&model, "Module1", "Color", 0),
        "vbaproject.module3.color"
    );
    assert_eq!(
        key_at(&model, "Module1", "Color", 1),
        "vbaproject.module3.color"
    );
    assert_eq!(
        key_at(&model, "Module1", "Red", 0),
        "vbaproject.module3.red"
    );
    assert_eq!(
        key_at(&model, "Module1", "Green", 0),
        "vbaproject.module3.green"
    );
    let field = "vbaproject.module3.point.x";
    assert_eq!(key_at(&model, "Module1", "X", 0), field);
    assert_eq!(key_at(&model, "Module1", "X", 1), field);
    assert_eq!(key_at(&model, "Module3", "X", 0), field);
    let symbol = model.symbol(&key_of(&model, field)).expect("field");
    assert_eq!(symbol.kind, SemanticSymbolKind::UdtField);
    assert_eq!(symbol.ty, Some(VarTypeRef::Builtin(BuiltinType::Long)));
    assert_eq!(
        symbol
            .declaration
            .as_ref()
            .map(|d| (d.module.as_str(), d.span.start)),
        Some(("Module3", at("Module3", "X", 0)))
    );
    assert_eq!(uses(&model, field).len(), 2);
}

const APP_UTIL: &str = "Public Function F() As Long\r\n\
    F = 1\r\n\
End Function\r\n";

const APP_MAIN: &str = "Sub Main()\r\n\
    Dim r As Long\r\n\
    r = Util.F + Lib.Util.F\r\n\
    Dim root As Node\r\n\
    Set root = New Node\r\n\
    With root\r\n\
        With .Child\r\n\
            .Name = \"x\"\r\n\
        End With\r\n\
    End With\r\n\
End Sub\r\n";

const APP_NODE: &str = "Public Child As Node\r\n\
Public Name As String\r\n";

const LIB_UTIL: &str = "Public Function F() As Long\r\n\
    F = 2\r\n\
End Function\r\n";

fn analyze_two_projects() -> SemanticModel {
    let manifest = SymbolProjectManifest {
        project_name: "App".into(),
        project_kind: ProjectKind::Source,
        modules: vec![
            module("Util", ModuleKind::Procedural, APP_UTIL),
            module("Main", ModuleKind::Procedural, APP_MAIN),
            module("Node", ModuleKind::Class, APP_NODE),
        ],
        references: vec![calcvba_symbol::manifest::ProjectReference::Project {
            referenced_project_name: "Lib".into(),
        }],
        reference_projects: vec![calcvba_symbol::manifest::ReferencedProjectManifest {
            project_name: "Lib".into(),
            project_kind: ProjectKind::Library,
            modules: vec![module("Util", ModuleKind::Procedural, LIB_UTIL)],
            conditional_constants: Default::default(),
            conditional_compilation_target: None,
        }],
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    let model = analyze_program(&manifest, &NullTypeLibs, Mode::Native);
    assert!(model.errors.is_empty(), "{:?}", model.errors);
    model
}

#[test]
fn a_location_names_its_project_so_same_named_modules_stay_apart() {
    let model = analyze_two_projects();
    let f = APP_UTIL.find("F()").unwrap() as u32 + 1;
    let app_f = model.symbol_at("App", "Util", f).expect("App's F");
    assert_eq!(app_f.key.as_str(), "app.util.f");
    let lib_f = model.symbol_at("Lib", "Util", f).expect("Lib's F");
    assert_eq!(lib_f.key.as_str(), "lib.util.f");
    let declaration = lib_f.declaration.as_ref().expect("declared");
    assert_eq!(
        (declaration.project.as_str(), declaration.module.as_str()),
        ("Lib", "Util")
    );
    let uses: Vec<(String, String, String)> = model
        .references_to(&lib_f.key)
        .map(|r| {
            let source = if r.location.project == "Lib" {
                LIB_UTIL
            } else {
                APP_MAIN
            };
            (
                r.location.project.clone(),
                r.location.module.clone(),
                source[r.location.span.start as usize..r.location.span.end as usize].to_string(),
            )
        })
        .collect();
    // A referenced project's bodies bind in its own analysis, not in App's.
    assert_eq!(
        uses,
        [("App".to_string(), "Main".to_string(), "F".to_string())]
    );
    let qualified = APP_MAIN.find("Lib.Util.F").unwrap() as u32;
    let at = |delta: u32| {
        model
            .symbol_at("App", "Main", qualified + delta)
            .map(|s| s.key.to_string())
    };
    assert_eq!(at(1).as_deref(), Some("lib"));
    assert_eq!(at(5).as_deref(), Some("lib.util"));
    assert_eq!(at(9).as_deref(), Some("lib.util.f"));
    let plain = APP_MAIN.find("Util.F").unwrap() as u32;
    assert_eq!(
        model
            .symbol_at("App", "Main", plain + 5)
            .map(|s| s.key.as_str()),
        Some("app.util.f")
    );
}

const LIB_STATE: &str = "Public libCount As Long\r\n";

const APP_STATE_USER: &str = "Option Explicit\r\n\
Sub Use()\r\n\
    libCount = 1\r\n\
    State.libCount = State.libCount + 2\r\n\
    Lib.State.libCount = 3\r\n\
End Sub\r\n";

#[test]
fn a_referenced_projects_public_variable_links_in_every_form() {
    // dc-jz14k.15: unqualified, module- and project-qualified uses of a referenced project's
    // Public module variable bind (no errors) and link to its declaration in that project.
    let manifest = SymbolProjectManifest {
        project_name: "App".into(),
        project_kind: ProjectKind::Source,
        modules: vec![module("User", ModuleKind::Procedural, APP_STATE_USER)],
        references: vec![calcvba_symbol::manifest::ProjectReference::Project {
            referenced_project_name: "Lib".into(),
        }],
        reference_projects: vec![calcvba_symbol::manifest::ReferencedProjectManifest {
            project_name: "Lib".into(),
            project_kind: ProjectKind::Library,
            modules: vec![module("State", ModuleKind::Procedural, LIB_STATE)],
            conditional_constants: Default::default(),
            conditional_compilation_target: None,
        }],
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    let model = analyze_program(&manifest, &NullTypeLibs, Mode::Native);
    assert!(model.errors.is_empty(), "{:?}", model.errors);
    let starts: Vec<u32> = APP_STATE_USER
        .match_indices("libCount")
        .map(|(i, _)| i as u32)
        .collect();
    assert_eq!(starts.len(), 4);
    for start in &starts {
        let symbol = model
            .symbol_at("App", "User", start + 1)
            .unwrap_or_else(|| panic!("no symbol at {start}"));
        assert_eq!(symbol.key.as_str(), "lib.state.libcount");
        let declaration = symbol.declaration.as_ref().expect("declared");
        assert_eq!(
            (declaration.project.as_str(), declaration.module.as_str()),
            ("Lib", "State")
        );
        assert_eq!(symbol.ty, Some(VarTypeRef::Builtin(BuiltinType::Long)));
    }
    let key = model
        .symbol_at("App", "User", starts[0] + 1)
        .expect("libCount")
        .key
        .clone();
    assert_eq!(
        model
            .references_to(&key)
            .filter(|r| r.location.project == "App")
            .count(),
        4
    );
}

#[test]
fn members_of_nested_with_blocks_link_to_the_class_members() {
    let model = analyze_two_projects();
    let key = |needle: &str| {
        let offset = APP_MAIN.find(needle).unwrap() as u32 + 1;
        model
            .symbol_at("App", "Main", offset)
            .map(|s| s.key.to_string())
    };
    assert_eq!(key("root\r\n").as_deref(), Some("app.main.main.root"));
    assert_eq!(key(".Child").as_deref(), Some("app.node.child"));
    assert_eq!(key(".Name").as_deref(), Some("app.node.name"));
}

const CALC: &str = "Private Declare PtrSafe Function Beeper Lib \"kernel32\" Alias \"Beep\" (ByVal freq As Long, ByVal dur As Long) As Long\r\n\
Public Function Twice(ByVal x As Long) As Long\r\n\
    Twice = x * 2\r\n\
End Function\r\n\
Sub Main()\r\n\
    Dim total As Long\r\n\
    total = Twice(x:=3)\r\n\
    Call Twice(x:=4)\r\n\
    total = Beeper(freq:=1, dur:=2)\r\n\
    MsgBox Prompt:=\"hi\"\r\n\
End Sub\r\n";

#[test]
fn the_name_of_a_named_argument_links_to_the_parameter() {
    let manifest = SymbolProjectManifest {
        project_name: "VBAProject".into(),
        project_kind: ProjectKind::Source,
        modules: vec![module("Calc", ModuleKind::Procedural, CALC)],
        references: Vec::new(),
        reference_projects: Vec::new(),
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    let model = analyze_program(&manifest, &NullTypeLibs, Mode::Native);
    assert!(model.errors.is_empty(), "{:?}", model.errors);
    let key = |module: &str, source: &str, needle: &str, n: usize| {
        let offset = source.match_indices(needle).nth(n).expect(needle).0 as u32;
        model
            .symbol_at("VBAProject", module, offset)
            .map(|s| s.key.to_string())
    };
    let x = Some("vbaproject.calc.twice.x".to_string());
    assert_eq!(key("Calc", CALC, "x:=", 0), x);
    assert_eq!(key("Calc", CALC, "x:=", 1), x);
    assert_eq!(key("Calc", CALC, "x As", 0), x);
    let uses: Vec<u32> = model
        .references_to(&key_of(&model, "vbaproject.calc.twice.x"))
        .map(|r| r.location.span.start)
        .collect();
    assert_eq!(
        uses,
        [
            CALC.find("x * 2").unwrap() as u32,
            CALC.find("x:=3").unwrap() as u32,
            CALC.find("x:=4").unwrap() as u32,
        ]
    );
    assert_eq!(
        key("Calc", CALC, "freq:=", 0).as_deref(),
        Some("vbaproject.calc.beeper.freq")
    );
    assert_eq!(
        key("Calc", CALC, "dur:=", 0).as_deref(),
        Some("vbaproject.calc.beeper.dur")
    );
    let msgbox = key("Calc", CALC, "MsgBox", 0).expect("MsgBox");
    let prompt = model
        .symbol_at("VBAProject", "Calc", CALC.find("Prompt").unwrap() as u32)
        .expect("Prompt");
    assert_eq!(prompt.key.to_string(), format!("{msgbox}.prompt"));
    assert_eq!(prompt.kind, SemanticSymbolKind::External);
    assert_eq!(prompt.name, "Prompt");
}

#[test]
fn a_one_letter_name_is_the_symbols_name() {
    let source = "Sub Main()\r\n    t = 1\r\n    tt = t\r\n    GoTo a\r\na:\r\nEnd Sub\r\n";
    let manifest = SymbolProjectManifest {
        project_name: "VBAProject".into(),
        project_kind: ProjectKind::Source,
        modules: vec![module("Module1", ModuleKind::Procedural, source)],
        references: Vec::new(),
        reference_projects: Vec::new(),
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    let model = analyze_program(&manifest, &NullTypeLibs, Mode::Native);
    assert!(model.errors.is_empty(), "{:?}", model.errors);
    let name_at = |needle: &str| {
        let offset = source.find(needle).unwrap() as u32;
        model
            .symbol_at("VBAProject", "Module1", offset)
            .map(|s| s.name.clone())
    };
    assert_eq!(name_at("t = 1").as_deref(), Some("t"));
    assert_eq!(name_at("tt =").as_deref(), Some("tt"));
    assert_eq!(name_at("a\r\n").as_deref(), Some("a"));
}

/// The member of an `Object` is found when the line runs: its name is a late-bound symbol
/// wherever it is written, also as the target of a property put.
#[test]
fn a_late_bound_member_name_is_a_symbol_as_a_call_a_value_and_a_put_target() {
    let source = "Sub Main(ByVal o As Object)\r\n    Dim n As Long\r\n    o.Run n\r\n    \
                  n = o.Size\r\n    o.Title = \"x\"\r\n    Set o.Owner = o\r\nEnd Sub\r\n";
    let manifest = SymbolProjectManifest {
        project_name: "VBAProject".into(),
        project_kind: ProjectKind::Source,
        modules: vec![module("Module1", ModuleKind::Procedural, source)],
        references: Vec::new(),
        reference_projects: Vec::new(),
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    let model = analyze_program(&manifest, &NullTypeLibs, Mode::Native);
    assert!(model.errors.is_empty(), "{:?}", model.errors);
    for name in ["Run", "Size", "Title", "Owner"] {
        let offset = source.find(name).unwrap() as u32;
        let symbol = model
            .symbol_at("VBAProject", "Module1", offset)
            .unwrap_or_else(|| panic!("no symbol at {name}"));
        assert_eq!(
            (symbol.name.as_str(), symbol.kind),
            (name, SemanticSymbolKind::LateBound)
        );
    }
}

/// Another environment built from the same manifest gives a symbol, or a
/// resolved name, the key the analysis gives it.
#[test]
fn keys_from_an_environment_match_the_analysis() {
    let model = analyze();
    let manifest = SymbolProjectManifest {
        project_name: "VBAProject".into(),
        project_kind: ProjectKind::Source,
        modules: vec![
            module("Module1", ModuleKind::Procedural, MODULE1),
            module("Module2", ModuleKind::Procedural, MODULE2),
            module("Module3", ModuleKind::Procedural, MODULE3),
            module("Class1", ModuleKind::Class, CLASS1),
        ],
        references: Vec::new(),
        reference_projects: Vec::new(),
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    let env = calcvba_symbol::build_resolution_environment(&manifest, &NullTypeLibs)
        .expect("environment");
    let total = env
        .symbols
        .symbols()
        .iter()
        .find(|s| {
            s.provenance.module_name.as_deref() == Some("Module1")
                && env
                    .symbols
                    .name(s.name)
                    .is_some_and(|n| n.folded == "total")
        })
        .expect("Total");
    let key = SymbolKey::of_symbol(&env, total.id);
    assert_eq!(key.as_str(), "vbaproject.module1.total");
    assert!(model.symbol(&key).is_some());
    let helper = env
        .resolve_qualified(&["Module2", "Helper"])
        .expect("Module2.Helper");
    let key = SymbolKey::of_binding(&env, &helper, "Helper").expect("a key");
    assert_eq!(key.as_str(), "vbaproject.module2.helper");
    assert!(model.symbol(&key).is_some());
    let left = env.resolve_qualified(&["VBA", "Left$"]).expect("VBA.Left$");
    let key = SymbolKey::of_binding(&env, &left, "Left$").expect("a key");
    assert_eq!(key.as_str(), key_at(&model, "Module1", "Left$", 0));
    // A field of a user-defined type, by the type's name and the field's as
    // written.
    let key = SymbolKey::of_udt_field(&env, "point", "X");
    assert_eq!(key.as_str(), "vbaproject.module3.point.x");
    assert!(model.symbol(&key).is_some());
}

const EXCEL: &str = "{00020813-0000-0000-C000-000000000046}";
const SCRIPTING: &str = "{420B2830-E718-11CF-893D-00A0C9054228}";

fn library(name: &str, guid: Option<&str>) -> ProjectReference {
    ProjectReference::TypeLibrary {
        name: name.into(),
        guid: guid.map(str::to_string),
        version_major: Some(1),
        version_minor: None,
        lcid: None,
        import_lib: None,
    }
}

/// The key and kind at the `n`th `needle` of `source`, the one module of a
/// project named `project` with `references`.
fn qualifier_at(
    typelibs: &dyn TypeLibResolver,
    project: &str,
    references: Vec<ProjectReference>,
    source: &str,
    (needle, n): (&str, usize),
) -> Option<(String, SemanticSymbolKind)> {
    let manifest = SymbolProjectManifest {
        project_name: project.into(),
        project_kind: ProjectKind::Source,
        modules: vec![module("Module1", ModuleKind::Procedural, source)],
        references,
        reference_projects: Vec::new(),
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    let model = analyze_program(&manifest, typelibs, Mode::Native);
    assert!(model.errors.is_empty(), "{:?}", model.errors);
    let offset = source.match_indices(needle).nth(n).expect(needle).0 as u32;
    model
        .symbol_at(project, "Module1", offset)
        .map(|s| (s.key.to_string(), s.kind))
}

const EXCEL_NAMES: &str = "Sub Main()\r\n    Dim r As Excel.Range\r\n    Dim n As Long\r\n    \
                           n = Excel.xlUp\r\n    n = Excel.XlDirection.xlDown\r\nEnd Sub\r\n";

fn library_names_a_type_and_constants(typelibs: &dyn TypeLibResolver) {
    let excel = Some(("excel".to_string(), SemanticSymbolKind::Library));
    for (n, place) in ["the type", "the constant", "the enum's constant"]
        .iter()
        .enumerate()
    {
        assert_eq!(
            qualifier_at(
                typelibs,
                "VBAProject",
                vec![library("Excel", Some(EXCEL))],
                EXCEL_NAMES,
                ("Excel.", n)
            ),
            excel,
            "{place}"
        );
    }
}

/// `Excel` in `Excel.Range` and `Excel.xlUp` is the referenced library, from
/// the catalogue CalcVBA ships.
#[test]
fn a_library_name_before_a_type_or_a_constant_is_the_library() {
    library_names_a_type_and_constants(&calcvba_symbol::provider::EmbeddedTypeLibResolver);
}

/// The same from the library registered on this machine, where Excel is
/// installed; elsewhere the resolver answers from the catalogue.
#[test]
fn a_registered_library_name_is_the_library_too() {
    library_names_a_type_and_constants(&calcvba_symbol::provider::CatalogTypeLibResolver);
}

/// A library whose objects CalcVBA has itself is still a library by name.
#[test]
fn scripting_before_its_dictionary_is_the_library() {
    let source = "Sub Main()\r\n    Dim d As Scripting.Dictionary\r\n    \
                  Set d = New Scripting.Dictionary\r\nEnd Sub\r\n";
    for n in 0..2 {
        assert_eq!(
            qualifier_at(
                &NullTypeLibs,
                "VBAProject",
                vec![library("Scripting", Some(SCRIPTING))],
                source,
                ("Scripting", n)
            ),
            Some(("scripting".to_string(), SemanticSymbolKind::Library))
        );
    }
}

/// `VBA` qualifies the names of VBA's own library.
#[test]
fn vba_before_its_own_function_is_the_library() {
    let source = "Sub Main()\r\n    Dim s As String\r\n    s = VBA.Trim(s)\r\nEnd Sub\r\n";
    assert_eq!(
        qualifier_at(&NullTypeLibs, "VBAProject", Vec::new(), source, ("VBA", 0)),
        Some(("vba".to_string(), SemanticSymbolKind::Library))
    );
}

/// A variable named like the library is the variable, and a project named
/// like it is the project.
#[test]
fn a_variable_or_a_project_shadows_the_library_name() {
    let source = "Sub Main()\r\n    Dim Excel As Collection\r\n    Dim n As Long\r\n    \
                  n = Excel.Count\r\nEnd Sub\r\n";
    let references = || vec![library("Excel", Some(EXCEL))];
    let typelibs = &calcvba_symbol::provider::EmbeddedTypeLibResolver;
    assert_eq!(
        qualifier_at(typelibs, "VBAProject", references(), source, ("Excel", 1)),
        Some((
            "vbaproject.module1.main.excel".to_string(),
            SemanticSymbolKind::Declared(SymbolKind::Local)
        ))
    );
    let source = "Sub Main()\r\n    Excel.Module1.Other\r\nEnd Sub\r\n\
                  Sub Other()\r\nEnd Sub\r\n";
    assert_eq!(
        qualifier_at(typelibs, "Excel", references(), source, ("Excel", 0)),
        Some(("excel".to_string(), SemanticSymbolKind::Project))
    );
}
