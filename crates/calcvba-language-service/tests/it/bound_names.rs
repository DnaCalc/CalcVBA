//! Navigation, references, hover and rename answer from what the compiler
//! binds each name to (cvr1 review findings 1, 2, 3 and 14).

use crate::common;

use calcvba_language_service::{Location, ModuleKind, TextEdit, Workspace};
use common::*;

const NODE: &str = "Option Explicit\r
Public Child As Node\r
Public Name As String\r
";

const NESTED_WITH: &str = "Option Explicit\r
Sub Main()\r
    Dim root As New Node\r
    Dim s As String\r
    With root\r
        With .Child\r
            s = .Name\r
        End With\r
    End With\r
End Sub\r
";

// Finding 1: the inner With resolved its receiver against itself.
#[test]
fn names_inside_a_nested_with_resolve_through_the_outer_receiver() {
    let mut ws = Workspace::new();
    let project = ws
        .add_project(project(
            "VBAProject",
            vec![
                module("Module1", ModuleKind::Procedural, NESTED_WITH),
                module("Node", ModuleKind::Class, NODE),
            ],
            &[],
        ))
        .unwrap();
    assert_eq!(ws.diagnostics(project), vec![]);
    let m1 = module_id(&ws, project, "Module1");
    let node = module_id(&ws, project, "Node");
    let name_use = find(NESTED_WITH, "Name", 0).start;
    let hover = ws.hover(m1, name_use).expect("hover on .Name");
    assert_eq!(text_of(&ws, m1, hover.range), "Name");
    assert_eq!(
        ws.definition(m1, name_use),
        Some(Location {
            module: node,
            range: find(NODE, "Name", 0),
        })
    );
    let child_use = find(NESTED_WITH, "Child", 0).start;
    assert_eq!(
        ws.definition(m1, child_use),
        Some(Location {
            module: node,
            range: find(NODE, "Child", 0),
        })
    );
    let labels: Vec<_> = ws
        .completions(m1, name_use)
        .into_iter()
        .map(|i| i.label)
        .collect();
    assert!(labels.contains(&"Name".to_string()), "{labels:?}");
    assert!(labels.contains(&"Child".to_string()), "{labels:?}");
}

const COUNTED: &str = "Sub Main()\r
    Dim i As Long\r
    For i = 1 To 3\r
        Debug.Print i\r
    Next i\r
End Sub\r
";

// Finding 2: the counter of a counted For was not a use of its variable.
#[test]
fn a_for_counter_is_a_use_of_its_variable() {
    let (ws, project) = workspace(&[("Module1", COUNTED)]);
    assert_eq!(ws.diagnostics(project), vec![]);
    let m1 = module_id(&ws, project, "Module1");
    let declared = find(COUNTED, "i As", 0).start;
    let references = ws.references(m1, declared, false);
    let expected: Vec<_> = [
        find(COUNTED, "i = 1", 0).start,
        find(COUNTED, "i\r\n    Next", 0).start,
        find(COUNTED, "i\r\nEnd", 0).start,
    ]
    .into_iter()
    .map(|start| Location {
        module: m1,
        range: calcvba_language_service::TextRange::new(start, start + 1),
    })
    .collect();
    assert_eq!(references, expected);
    let counter = find(COUNTED, "i = 1", 0).start;
    assert_eq!(
        ws.definition(m1, counter).map(|l| l.range),
        Some(find(COUNTED, "i As", 0).start..find(COUNTED, "i As", 0).start + 1)
            .map(|r| calcvba_language_service::TextRange::new(r.start, r.end))
    );
    let edits = ws.rename(m1, declared, "k").unwrap();
    let renamed = applied(&ws, &edits, m1);
    assert_eq!(
        renamed,
        "Sub Main()\r
    Dim k As Long\r
    For k = 1 To 3\r
        Debug.Print k\r
    Next k\r
End Sub\r
"
    );
}

const LIB_UTIL: &str = "Public Function F() As Long\r
    F = 1\r
End Function\r
";

const APP_UTIL: &str = "Public Function F() As Long\r
    F = 2\r
End Function\r
";

const APP_MAIN: &str = "Sub Main()\r
    Debug.Print Lib.Util.F()\r
    Debug.Print Util.F()\r
End Sub\r
";

// Finding 3: a qualified chain lost its project and found App's Util.
#[test]
fn a_project_qualified_name_finds_that_project_s_module() {
    let mut ws = Workspace::new();
    let lib = ws
        .add_project(project(
            "Lib",
            vec![module("Util", ModuleKind::Procedural, LIB_UTIL)],
            &[],
        ))
        .unwrap();
    let app = ws
        .add_project(project(
            "App",
            vec![
                module("Util", ModuleKind::Procedural, APP_UTIL),
                module("Main", ModuleKind::Procedural, APP_MAIN),
            ],
            &["Lib"],
        ))
        .unwrap();
    assert_eq!(ws.diagnostics(app), vec![]);
    let lib_util = module_id(&ws, lib, "Util");
    let app_util = module_id(&ws, app, "Util");
    let main = module_id(&ws, app, "Main");
    let name_f = |text: &str| {
        let start = find(text, "F()", 0).start;
        calcvba_language_service::TextRange::new(start, start + 1)
    };
    let lib_f = Location {
        module: lib_util,
        range: name_f(LIB_UTIL),
    };
    let app_f = Location {
        module: app_util,
        range: name_f(APP_UTIL),
    };
    let qualified_call = Location {
        module: main,
        range: find(APP_MAIN, "F()", 0),
    };
    let plain_call = Location {
        module: main,
        range: find(APP_MAIN, "F()", 1),
    };
    let qualified_call = Location {
        range: calcvba_language_service::TextRange::new(
            qualified_call.range.start,
            qualified_call.range.start + 1,
        ),
        ..qualified_call
    };
    let plain_call = Location {
        range: calcvba_language_service::TextRange::new(
            plain_call.range.start,
            plain_call.range.start + 1,
        ),
        ..plain_call
    };
    assert_eq!(ws.definition(main, qualified_call.range.start), Some(lib_f));
    assert_eq!(ws.definition(main, plain_call.range.start), Some(app_f));
    let util_in_chain = find(APP_MAIN, "Util", 0).start;
    assert_eq!(
        ws.definition(main, util_in_chain).map(|l| l.module),
        Some(lib_util)
    );
    // References of Lib's F: its result assignment and the qualified call.
    let lib_refs = ws.references(lib_util, lib_f.range.start, false);
    assert!(lib_refs.contains(&qualified_call), "{lib_refs:?}");
    assert!(!lib_refs.contains(&plain_call), "{lib_refs:?}");
    let app_refs = ws.references(app_util, app_f.range.start, false);
    assert!(app_refs.contains(&plain_call), "{app_refs:?}");
    assert!(!app_refs.contains(&qualified_call), "{app_refs:?}");
}

const LIBRARY_MEMBERS: &str = "Option Explicit\r
Sub Main()\r
    Dim c As New Collection\r
    Dim d As Object\r
    Set d = CreateObject(\"Scripting.Dictionary\")\r
    c.Add 1\r
    c.Add 2\r
    d.Add \"k\", 1\r
End Sub\r
";

// Finding 14: references grouped unrelated members by folded name.
#[test]
fn references_of_a_library_member_keep_to_that_member() {
    let (ws, project) = workspace(&[("Module1", LIBRARY_MEMBERS)]);
    assert_eq!(ws.diagnostics(project), vec![]);
    let m1 = module_id(&ws, project, "Module1");
    let collection_add = find(LIBRARY_MEMBERS, "Add 1", 0).start;
    let refs: Vec<_> = ws
        .references(m1, collection_add, false)
        .into_iter()
        .map(|l| l.range.start)
        .collect();
    assert_eq!(
        refs,
        vec![
            find(LIBRARY_MEMBERS, "Add 1", 0).start,
            find(LIBRARY_MEMBERS, "Add 2", 0).start,
        ]
    );
}

// Finding 14: a symbol's id does not move with its declaration.
#[test]
fn a_symbol_id_survives_an_edit_above_its_declaration() {
    let (mut ws, project) = workspace(&[("Module1", COUNTED)]);
    let m1 = module_id(&ws, project, "Module1");
    let (_, before) = ws.symbol_at(m1, find(COUNTED, "i As", 0).start).unwrap();
    ws.edit_module_text(
        m1,
        calcvba_language_service::TextRange::new(0, 0),
        "' a comment\r\n",
        1,
    )
    .unwrap();
    let edited = format!("' a comment\r\n{COUNTED}");
    let (_, after) = ws.symbol_at(m1, find(&edited, "i As", 0).start).unwrap();
    assert_eq!(after.id, before.id);
    let by_id = ws.symbol_by_id(&before.id).unwrap();
    assert_eq!(
        by_id.declaration.map(|d| d.range),
        Some(find(&edited, "i As", 0))
            .map(|r| calcvba_language_service::TextRange::new(r.start, r.start + 1))
    );
    let refs = ws.symbol_references(&by_id, false);
    assert_eq!(refs.len(), 3, "{refs:?}");
}

// A one-letter implicit variable is named by its own token, not the white
// space before it (found through the service; bnd1 fixed it in ad2f9510a).
#[test]
fn a_one_letter_name_names_its_symbol() {
    const TEXT: &str = "Sub Main()\r\n    t = 1\r\n    t = t + 1\r\nEnd Sub\r\n";
    let (ws, project) = workspace(&[("Module1", TEXT)]);
    let m1 = module_id(&ws, project, "Module1");
    let (range, symbol) = ws.symbol_at(m1, find(TEXT, "t + 1", 0).start).unwrap();
    assert_eq!(symbol.name, "t");
    assert_eq!(text_of(&ws, m1, range), "t");
    assert_eq!(ws.symbol_references(&symbol, true).len(), 3);
}

/// `module`'s text with `edits` applied.
fn applied(
    ws: &Workspace,
    edits: &[TextEdit],
    module: calcvba_language_service::ModuleId,
) -> String {
    let mut text = ws.module_text(module).unwrap().to_string();
    let mut mine: Vec<&TextEdit> = edits.iter().filter(|e| e.module == module).collect();
    mine.sort_by_key(|e| std::cmp::Reverse(e.range.start));
    for e in mine {
        text.replace_range(e.range.start as usize..e.range.end as usize, &e.new_text);
    }
    text
}
