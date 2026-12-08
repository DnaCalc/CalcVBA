//! Requests a client can get wrong (stale offsets, bad manifests) answer with
//! an error or nothing, and leave the workspace as it was.

use crate::common;

use calcvba_language_service::{ModuleKind, TextRange, Workspace, WorkspaceError};
use common::*;

const ACCENTED: &str = "Sub Main()\r
    Debug.Print \"café\"\r
    ' é in a comment\r
    Dim s As String\r
    s = \"é\"\r
End Sub\r
";

/// Every byte offset that falls inside a multi-byte character of `text`.
fn inside_characters(text: &str) -> Vec<u32> {
    (0..text.len())
        .filter(|i| !text.is_char_boundary(*i))
        .map(|i| i as u32)
        .collect()
}

// cvr1 finding 5: an offset inside a character panicked edits and completion.
#[test]
fn an_edit_inside_a_character_is_an_invalid_range_and_changes_nothing() {
    let (mut ws, project) = workspace(&[("Module1", ACCENTED)]);
    let m1 = module_id(&ws, project, "Module1");
    let inside = inside_characters(ACCENTED);
    assert!(!inside.is_empty());
    let before = ws.snapshot();
    for offset in inside {
        let error = ws
            .edit_module_text(m1, TextRange::new(offset, offset), "x", 7)
            .unwrap_err();
        assert!(
            matches!(error, WorkspaceError::InvalidRange { .. }),
            "{error:?}"
        );
        let error = ws
            .current_solution()
            .with_text_change(m1, TextRange::new(0, offset), "", 7)
            .err()
            .expect("an invalid range");
        assert!(
            matches!(error, WorkspaceError::InvalidRange { .. }),
            "{error:?}"
        );
    }
    // A range past the end, or reversed, is invalid too.
    let len = ACCENTED.len() as u32;
    for range in [TextRange::new(len + 1, len + 1), TextRange::new(5, 3)] {
        let error = ws.edit_module_text(m1, range, "x", 7).unwrap_err();
        assert!(
            matches!(error, WorkspaceError::InvalidRange { .. }),
            "{error:?}"
        );
    }
    assert_eq!(ws.snapshot(), before);
    assert_eq!(ws.module_text(m1), Some(ACCENTED));
    assert_eq!(ws.module_version(m1), Some(0));
}

#[test]
fn queries_at_an_offset_inside_a_character_answer_without_panicking() {
    let (ws, project) = workspace(&[("Module1", ACCENTED)]);
    let m1 = module_id(&ws, project, "Module1");
    for offset in inside_characters(ACCENTED) {
        assert!(
            ws.completions(m1, offset).is_empty(),
            "completions {offset}"
        );
        let _ = ws.symbol_at(m1, offset);
        let _ = ws.definition(m1, offset);
        let _ = ws.references(m1, offset, true);
        let _ = ws.hover(m1, offset);
        let _ = ws.prepare_rename(m1, offset);
        let _ = ws.rename(m1, offset, "Other");
        let _ = ws.classify(m1, Some(TextRange::new(offset, offset + 1)));
        let _ = ws.classify(m1, Some(TextRange::new(0, offset)));
    }
    // Offsets past the end of the text.
    let past = ACCENTED.len() as u32 + 10;
    assert!(ws.completions(m1, past).is_empty());
    assert!(ws.symbol_at(m1, past).is_none());
    let _ = ws.classify(m1, Some(TextRange::new(past, past + 5)));
}

// cvr1 finding 9: a project whose manifest fails stayed half open.
#[test]
fn a_project_that_fails_to_open_leaves_the_workspace_unchanged() {
    let mut ws = Workspace::new();
    let before = ws.snapshot();
    let duplicated = project(
        "VBAProject",
        vec![
            module("Module1", ModuleKind::Procedural, "Sub A()\r\nEnd Sub\r\n"),
            module("module1", ModuleKind::Procedural, "Sub B()\r\nEnd Sub\r\n"),
        ],
        &[],
    );
    let error = ws.add_project(duplicated).unwrap_err();
    assert_eq!(error, WorkspaceError::DuplicateModule("module1".into()));
    assert!(ws.projects().is_empty());
    assert!(ws.project_by_name("VBAProject").is_none());
    assert_eq!(ws.snapshot(), before);

    let base = ws.current_solution();
    let duplicated = project(
        "VBAProject",
        vec![
            module("Module1", ModuleKind::Procedural, ""),
            module("MODULE1", ModuleKind::Class, ""),
        ],
        &[],
    );
    assert!(base.with_project(duplicated).is_err());

    // The corrected manifest opens.
    let fixed = project(
        "VBAProject",
        vec![
            module("Module1", ModuleKind::Procedural, "Sub A()\r\nEnd Sub\r\n"),
            module("Module2", ModuleKind::Procedural, "Sub B()\r\nEnd Sub\r\n"),
        ],
        &[],
    );
    let id = ws.add_project(fixed).unwrap();
    assert_eq!(ws.projects(), vec![id]);
    assert_eq!(ws.modules(id).len(), 2);
    assert!(ws.diagnostics(id).is_empty());
}
