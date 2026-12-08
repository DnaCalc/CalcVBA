//! The semantic model's symbol links: every bound name refers to a symbol
//! with a stable key, symbol-at-position and find-references answer from the
//! binding, and each expression carries the type the binder gave it.

use calcvba_bind::{SemanticModel, SemanticSymbolKind, SymbolKey, analyze_program};
use calcvba_symbol::manifest::{
    ModuleAttributes, ModuleKind, ModuleUnit, ProjectKind, SymbolProjectManifest,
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

const MODULE2: &str = "Public Function Helper(x As Long) As Long\r\n\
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
        .symbol_at(module, offset)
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
        model.expression_type("Module1", start, start + "n * factor".len() as u32),
        Some(&VarTypeRef::Builtin(BuiltinType::Double))
    );
    let start = at("Module1", "Total + c.Value", 0);
    assert_eq!(
        model.expression_type("Module1", start, start + "Total + c.Value".len() as u32),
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
