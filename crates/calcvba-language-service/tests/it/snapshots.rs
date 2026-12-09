use crate::common;

use std::sync::Arc;

use calcvba_language_service::{Solution, TextRange, Workspace, WorkspaceError};
use common::*;

const MODULE1: &str = "Option Explicit\r
Public Function Twice(ByVal x As Long) As Long\r
    Twice = x * 2\r
End Function\r
";

const MODULE2: &str = "Sub Main()\r
    Debug.Print Twice(2)\r
End Sub\r
";

fn assert_send_sync<T: Send + Sync>() {}

#[test]
fn solution_is_send_and_sync() {
    assert_send_sync::<Solution>();
    assert_send_sync::<Workspace>();
}

#[test]
fn a_snapshot_is_unchanged_by_later_edits() {
    let (mut ws, project) = workspace(&[("Module1", MODULE1), ("Module2", MODULE2)]);
    let m1 = module_id(&ws, project, "Module1");
    let m2 = module_id(&ws, project, "Module2");
    let before = ws.current_solution();
    let use_site = MODULE2.find("Twice").unwrap() as u32;
    assert!(before.definition(m2, use_site).is_some());
    assert!(before.diagnostics(project).is_empty());

    // Rename the function in Module1 only: the use in Module2 no longer resolves.
    let renamed = MODULE1.replace("Twice", "Double");
    ws.set_module_text(m1, &renamed, 2).unwrap();
    assert_ne!(ws.snapshot(), before.snapshot());
    assert!(ws.snapshot() > before.snapshot());
    assert!(!ws.diagnostics(project).is_empty());
    let after = ws.definition(m2, use_site);
    assert!(after.is_none_or(|d| d.module == m2), "{after:?}");

    // The earlier snapshot still answers from its own texts.
    assert_eq!(before.module_text(m1), Some(MODULE1));
    assert_eq!(before.module_version(m1), Some(0));
    assert!(before.diagnostics(project).is_empty());
    let def = before.definition(m2, use_site).unwrap();
    assert_eq!(def.module, m1);
}

#[test]
fn with_methods_return_new_snapshots() {
    let (ws, project) = workspace(&[("Module1", MODULE1)]);
    let m1 = module_id(&ws, project, "Module1");
    let base = ws.current_solution();
    let edited = base
        .with_text_change(m1, TextRange::new(0, 15), "", 1)
        .unwrap();
    assert_eq!(base.module_text(m1), Some(MODULE1));
    assert_eq!(edited.module_text(m1), Some(&MODULE1[15..]));
    assert_eq!(edited.module_version(m1), Some(1));
    let (added, m2) = edited
        .with_module(
            project,
            "Module2",
            calcvba_language_service::ModuleKind::Procedural,
            MODULE2,
        )
        .unwrap();
    assert_eq!(added.modules(project), vec![m1, m2]);
    assert_eq!(edited.modules(project), vec![m1]);
    let removed = added.without_module(m1).unwrap();
    assert_eq!(removed.modules(project), vec![m2]);
    assert!(removed.module_text(m1).is_none());
    assert!(added.module_text(m1).is_some());
}

#[test]
fn unchanged_modules_share_their_parse() {
    let (mut ws, project) = workspace(&[("Module1", MODULE1), ("Module2", MODULE2)]);
    let m1 = module_id(&ws, project, "Module1");
    let m2 = module_id(&ws, project, "Module2");
    let before = ws.current_solution();
    let parse1 = before.module_parse(m1).unwrap();
    let parse2 = before.module_parse(m2).unwrap();
    ws.set_module_text(m2, &MODULE2.replace("2)", "3)"), 1)
        .unwrap();
    assert!(Arc::ptr_eq(&parse1, &ws.module_parse(m1).unwrap()));
    assert!(!Arc::ptr_eq(&parse2, &ws.module_parse(m2).unwrap()));
}

#[test]
fn snapshots_share_their_semantic_model_until_the_project_changes() {
    let (mut ws, project) = workspace(&[("Module1", MODULE1), ("Module2", MODULE2)]);
    let m1 = module_id(&ws, project, "Module1");
    let before = ws.current_solution();
    let model = before.semantic_model(project);
    assert!(Arc::ptr_eq(&model, &ws.semantic_model(project)));
    assert!(model.errors.is_empty());

    ws.set_module_text(m1, &MODULE1.replace("Twice", "Double"), 1)
        .unwrap();
    let after = ws.semantic_model(project);
    assert!(!Arc::ptr_eq(&model, &after));
    assert!(!after.errors.is_empty());
    assert!(Arc::ptr_eq(&model, &before.semantic_model(project)));
    assert!(model.errors.is_empty());
}

#[test]
fn try_apply_refuses_a_change_made_against_an_old_snapshot() {
    let (mut ws, project) = workspace(&[("Module1", MODULE1)]);
    let m1 = module_id(&ws, project, "Module1");
    let base = ws.current_solution();
    let mine = base.with_module_text(m1, "' mine\r\n", 1).unwrap();
    let theirs = base.with_module_text(m1, "' theirs\r\n", 1).unwrap();
    let applied = ws.try_apply(base.snapshot(), theirs).unwrap();
    assert_eq!(ws.snapshot(), applied);
    let error = ws.try_apply(base.snapshot(), mine).unwrap_err();
    assert!(matches!(error, WorkspaceError::StaleSnapshot { .. }));
    assert_eq!(ws.module_text(m1), Some("' theirs\r\n"));
}

#[test]
fn snapshots_answer_on_other_threads() {
    let (ws, project) = workspace(&[("Module1", MODULE1), ("Module2", MODULE2)]);
    let m2 = module_id(&ws, project, "Module2");
    let solution = ws.current_solution();
    let use_site = MODULE2.find("Twice").unwrap() as u32;
    let expected = solution.hover(m2, use_site);
    let handles: Vec<_> = (0..4)
        .map(|_| {
            let solution = solution.clone();
            std::thread::spawn(move || solution.hover(m2, use_site))
        })
        .collect();
    for handle in handles {
        assert_eq!(handle.join().unwrap(), expected);
    }
    assert!(expected.is_some());
}
