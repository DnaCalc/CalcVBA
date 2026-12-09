//! Office-file workspaces: the VBA project inside an `.xlsm`, read and
//! written back through calcvba-office (never opened in Office).

use crate::common;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use calcvba_com::{TypeLibMetadataBlob, TypeLibResolveRequest};
use calcvba_skills::Sessions;
use calcvba_symbol::TypeLibResolver;
use common::*;
use serde_json::{Value, json};

/// A scratch copy of one of calcvba-office's test workbooks.
fn workbook(name: &str, test: &str) -> PathBuf {
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../crates/calcvba-office/tests/formats")
        .join(name);
    let dir = scratch(test);
    let copy = dir.join(name);
    std::fs::copy(source, &copy).unwrap();
    copy
}

fn module_file(book: &Path, module: &str) -> String {
    book.join(module).to_string_lossy().to_string()
}

#[test]
fn an_xlsm_lists_its_modules_and_the_libraries_it_cannot_load() {
    struct NoTypeLibraries;

    impl TypeLibResolver for NoTypeLibraries {
        fn resolve(&self, _: &TypeLibResolveRequest) -> Option<TypeLibMetadataBlob> {
            None
        }
    }

    let book = workbook("FormsWorkbook.xlsm", "office-info");
    let mut sessions = Sessions::with_type_libraries(Arc::new(NoTypeLibraries));
    let info = ok(run(&mut sessions, &book, "workspace.info", json!({})));
    assert_eq!(info["kind"], "office_file");
    let project = &info["projects"][0];
    let modules: Vec<(String, String)> = project["modules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| {
            (
                m["name"].as_str().unwrap().to_string(),
                file_name(&m["file"]),
            )
        })
        .collect();
    assert_eq!(
        modules,
        [
            ("ThisWorkbook".to_string(), "ThisWorkbook.cls".to_string()),
            ("Sheet1".to_string(), "Sheet1.cls".to_string()),
            ("Api".to_string(), "Api.bas".to_string()),
            ("ExampleForm".to_string(), "ExampleForm.frm".to_string()),
        ]
    );
    let unavailable = project["unavailable_libraries"].as_array().unwrap();
    assert!(unavailable.contains(&json!("Excel")), "{project:#}");
    // `ThisWorkbook.Worksheets(1)` binds in Excel; here Excel's library is missing.
    let diagnostics = ok(run(
        &mut sessions,
        &book,
        "diag.get_diagnostics",
        json!({"all": true}),
    ));
    let first = &diagnostics["diagnostics"][0];
    assert_eq!(first["line_text"], "Set ws = ThisWorkbook.Worksheets(1)");
    assert_eq!(first["possible_library_name"], true);
    assert!(diagnostics["library_note"].is_string());
}

#[test]
fn names_in_an_xlsm_navigate_by_paths_inside_it() {
    let book = workbook("FormsWorkbook.xlsm", "office-nav");
    let mut sessions = Sessions::default();
    let api = module_file(&book, "Api.bas");
    let references = ok(run(
        &mut sessions,
        &book,
        "nav.find_references",
        json!({"file_path": api, "line": 3, "column": 24}),
    ));
    assert_eq!(references["symbol"], "Api.RunProbe.text");
    assert_eq!(references["total"], 7, "{references:#}");
    assert_eq!(file_name(&references["references"][0]["file"]), "Api.bas");
    let window = ok(run(
        &mut sessions,
        &book,
        "ctx.read_window",
        json!({"file_path": api, "start_line": 13, "end_line": 13}),
    ));
    assert_eq!(window["text"], "13:     RunProbe = \"ok\"");
    // A rename preview shows each edited line once, with its columns.
    let preview = ok(run(
        &mut sessions,
        &book,
        "edit.rename_symbol",
        json!({"symbol": "Api.RunProbe.text", "new_name": "joined"}),
    ));
    assert_eq!(preview["edit_count"], 8);
    let line6 = &preview["changes"][0]["edits"][1];
    assert_eq!(line6["line"], 6);
    assert_eq!(line6["columns"], json!([23, 30]));
    assert_eq!(line6["after"], "If i > 1 Then joined = joined & \",\"");
    // A module's path inside the file names the file as a workspace too.
    let outline = ok(run(
        &mut sessions,
        Path::new(&api),
        "ctx.outline",
        json!({"module": "Api"}),
    ));
    assert_eq!(
        outline["modules"][0]["members"][0]["symbol"],
        "Api.RunProbe"
    );
}

#[test]
fn an_edit_is_written_back_into_the_xlsm_with_the_attributes_kept() {
    let book = workbook("FormsWorkbook.xlsm", "office-edit");
    let before = std::fs::read(&book).unwrap();
    let form = module_file(&book, "ExampleForm.frm");
    let mut sessions = Sessions::default();
    let data = ok(run(
        &mut sessions,
        &book,
        "edit.transaction",
        json!({"operations": [{"kind": "replace_text", "file_path": form, "old_text": "Answer = 42", "new_text": "Answer = 43"}], "apply": true}),
    ));
    assert_eq!(data["applied"], true);
    assert_eq!(data["new_errors"], json!([]));
    assert_ne!(std::fs::read(&book).unwrap(), before);
    // A fresh process reads the change back from the file.
    let mut fresh = Sessions::default();
    let source = ok(run(
        &mut fresh,
        &book,
        "ctx.read_window",
        json!({"file_path": form, "start_line": 1, "end_line": 12}),
    ));
    let text = source["text"].as_str().unwrap();
    assert!(text.contains("10:  Answer = 43"), "{text}");
    assert!(
        text.contains("5: Attribute VB_PredeclaredId = True"),
        "{text}"
    );
    assert!(text.contains("2: Attribute VB_Base = "), "{text}");
}

#[test]
fn an_attribute_line_in_an_xlsm_stays_as_it_is() {
    let book = workbook("FormsWorkbook.xlsm", "office-attribute");
    let before = std::fs::read(&book).unwrap();
    let form = module_file(&book, "ExampleForm.frm");
    let mut sessions = Sessions::default();
    let refused: Value = run(
        &mut sessions,
        &book,
        "edit.transaction",
        json!({"operations": [{"kind": "replace_text", "file_path": form, "old_text": "VB_PredeclaredId = True", "new_text": "VB_PredeclaredId = False"}], "apply": true}),
    );
    assert_eq!(error_code(&refused), "not_editable");
    assert_eq!(std::fs::read(&book).unwrap(), before);
}

#[test]
fn an_edit_does_not_overwrite_a_workbook_save_it_did_not_read() {
    let book = workbook("FormsWorkbook.xlsm", "office-unseen-save");
    let form = module_file(&book, "ExampleForm.frm");
    let mut sessions = Sessions::default();
    ok(run(
        &mut sessions,
        &book,
        "ctx.read_window",
        json!({"file_path": form, "start_line": 1, "end_line": 12}),
    ));
    // Excel saves the workbook (a sheet, not the VBA project) while the
    // tool's edit is under way: same length, same modification time.
    let mut saved = std::fs::read(&book).unwrap();
    let modified = std::fs::metadata(&book).unwrap().modified().unwrap();
    let last = saved.len() - 1;
    saved[last] ^= 1;
    std::fs::write(&book, &saved).unwrap();
    let file = std::fs::File::options().write(true).open(&book).unwrap();
    file.set_modified(modified).unwrap();
    let edit = run(
        &mut sessions,
        &book,
        "edit.transaction",
        json!({"operations": [{"kind": "replace_text", "file_path": form, "old_text": "Answer = 42", "new_text": "Answer = 43"}], "apply": true}),
    );
    assert_eq!(error_code(&edit), "hash_mismatch", "{edit:#}");
    assert_eq!(std::fs::read(&book).unwrap(), saved);
}
