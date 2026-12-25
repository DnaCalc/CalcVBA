use crate::common;

use calcvba_language_service::{Classification, NameKind};
use common::*;

const MODULE1: &str = "Option Explicit\r
Const Limit As Long = 10 ' the most\r
#If False Then\r
Dim never As Long\r
#End If\r
Function Twice(ByVal x As Long) As Long\r
    Dim s As String\r
    s = \"two\" & #1/2/2000#\r
    Twice = x * 2 + Limit\r
    Debug.Print MsgBox(s)\r
End Function\r
";

fn classes(text: &str) -> Vec<(String, &'static str)> {
    let (ws, project) = workspace(&[("Module1", text)]);
    let m1 = module_id(&ws, project, "Module1");
    ws.classify(m1, None)
        .into_iter()
        .map(|s| (text_of(&ws, m1, s.range), s.class.as_str()))
        .collect()
}

fn class_of(classes: &[(String, &'static str)], text: &str) -> Vec<&'static str> {
    classes
        .iter()
        .filter(|(t, _)| t == text)
        .map(|(_, c)| *c)
        .collect()
}

#[test]
fn lexical_classes() {
    let classes = classes(MODULE1);
    assert_eq!(class_of(&classes, "Option"), ["keyword"]);
    assert_eq!(class_of(&classes, "' the most"), ["comment"]);
    assert_eq!(class_of(&classes, "\"two\""), ["string"]);
    assert_eq!(class_of(&classes, "#1/2/2000#"), ["date"]);
    assert_eq!(class_of(&classes, "10"), ["number"]);
    assert_eq!(class_of(&classes, "&"), ["operator"]);
    assert_eq!(class_of(&classes, "("), ["punctuation"; 2]);
}

#[test]
fn directives_and_inactive_lines() {
    let classes = classes(MODULE1);
    assert_eq!(class_of(&classes, "#If False Then"), ["preprocessor"]);
    assert_eq!(class_of(&classes, "#End If"), ["preprocessor"]);
    assert_eq!(class_of(&classes, "Dim never As Long"), ["inactive"]);
    // Spans stay in text order.
    let (ws, project) = workspace(&[("Module1", MODULE1)]);
    let m1 = module_id(&ws, project, "Module1");
    let spans = ws.classify(m1, None);
    assert!(
        spans
            .windows(2)
            .all(|w| w[0].range.start <= w[1].range.start)
    );
}

#[test]
fn names_by_what_they_resolve_to() {
    let classes = classes(MODULE1);
    assert_eq!(class_of(&classes, "Limit"), ["const", "const"]);
    assert_eq!(class_of(&classes, "Twice"), ["function", "function"]);
    assert_eq!(class_of(&classes, "x"), ["parameter", "parameter"]);
    assert_eq!(class_of(&classes, "s"), ["variable"; 3]);
    assert_eq!(class_of(&classes, "MsgBox"), ["library_function"]);
}

#[test]
fn names_keep_their_class_beside_a_rejected_declaration() {
    let bad = format!("Private WithEvents c As Collection\r\n{MODULE1}");
    let other = "Public Sub Fine(ByVal n As Long)\r\n    n = n + 1\r\nEnd Sub\r\n";
    let (ws, project) = workspace(&[("Module1", &bad), ("Module2", other)]);
    let classes = |name: &str| -> Vec<(String, &'static str)> {
        let module = module_id(&ws, project, name);
        ws.classify(module, None)
            .into_iter()
            .map(|s| (text_of(&ws, module, s.range), s.class.as_str()))
            .collect()
    };
    let first = classes("Module1");
    assert_eq!(class_of(&first, "Limit"), ["const", "const"]);
    assert_eq!(class_of(&first, "x"), ["parameter", "parameter"]);
    assert_eq!(class_of(&first, "MsgBox"), ["library_function"]);
    let second = classes("Module2");
    assert_eq!(class_of(&second, "Fine"), ["sub"]);
    assert_eq!(class_of(&second, "n"), ["parameter"; 3]);
}

#[test]
fn a_range_limits_the_spans() {
    let (ws, project) = workspace(&[("Module1", MODULE1)]);
    let m1 = module_id(&ws, project, "Module1");
    let line = find(MODULE1, "    Twice = x * 2 + Limit", 0);
    let spans = ws.classify(m1, Some(line));
    let texts: Vec<String> = spans.iter().map(|s| text_of(&ws, m1, s.range)).collect();
    assert_eq!(texts, ["Twice", "=", "x", "*", "2", "+", "Limit"]);
    assert_eq!(spans[0].class, Classification::Name(NameKind::Function));
}
