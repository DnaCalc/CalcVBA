use crate::common;

use calcvba_language_service::OutlineKind;
use common::*;

const SOURCE: &str = "Option Explicit\r\n\
Private Const K As Long = 3, J = 4\r\n\
Public total As Long, other\r\n\
Private Type Pair\r\n    a As Long\r\n    b As String\r\nEnd Type\r\n\
Public Enum Colour\r\n    Red = 1\r\n    Green\r\nEnd Enum\r\n\
Public Event Changed(ByVal v As Long)\r\n\
Private Declare PtrSafe Function GetTickCount Lib \"kernel32\" () As Long\r\n\
Public Function Twice(ByVal x As Long, _\r\n        Optional y As Long = 2) As Long\r\n    Twice = x * y\r\nEnd Function\r\n\
Property Get Value() As Long\r\nEnd Property\r\n\
Property Let Value(v As Long)\r\nEnd Property\r\n\
Sub Main()\r\n#If False Then\r\nEnd Sub\r\nSub Hidden()\r\n#End If\r\nEnd Sub\r\n";

#[test]
fn the_outline_lists_module_declarations_in_order() {
    let (ws, project) = workspace(&[("Module1", SOURCE)]);
    let module = module_id(&ws, project, "Module1");
    let outline = ws.outline(module);
    let summary: Vec<(&str, OutlineKind)> =
        outline.iter().map(|i| (i.name.as_str(), i.kind)).collect();
    assert_eq!(
        summary,
        vec![
            ("K", OutlineKind::Const),
            ("J", OutlineKind::Const),
            ("total", OutlineKind::Variable),
            ("other", OutlineKind::Variable),
            ("Pair", OutlineKind::Type),
            ("Colour", OutlineKind::Enum),
            ("Changed", OutlineKind::Event),
            ("GetTickCount", OutlineKind::Declare),
            ("Twice", OutlineKind::Function),
            ("Value", OutlineKind::PropertyGet),
            ("Value", OutlineKind::PropertyLet),
            ("Main", OutlineKind::Sub),
        ]
    );
    let pair: Vec<&str> = outline[4]
        .children
        .iter()
        .map(|c| c.name.as_str())
        .collect();
    assert_eq!(pair, ["a", "b"]);
    let colour: Vec<&str> = outline[5]
        .children
        .iter()
        .map(|c| c.name.as_str())
        .collect();
    assert_eq!(colour, ["Red", "Green"]);
}

#[test]
fn outline_ranges_cover_the_declaration_and_select_its_name() {
    let (ws, project) = workspace(&[("Module1", SOURCE)]);
    let module = module_id(&ws, project, "Module1");
    let outline = ws.outline(module);
    let twice = outline.iter().find(|i| i.name == "Twice").unwrap();
    assert_eq!(text_of(&ws, module, twice.selection_range), "Twice");
    let text = text_of(&ws, module, twice.range);
    assert!(text.starts_with("Public Function Twice("), "{text}");
    assert!(text.ends_with("End Function"), "{text}");
    assert_eq!(
        twice.detail,
        "Public Function Twice(ByVal x As Long, Optional y As Long = 2) As Long"
    );
    let total = outline.iter().find(|i| i.name == "total").unwrap();
    assert_eq!(text_of(&ws, module, total.range), "total As Long");
}
