//! Projects opened from files with `workspace.open`: where each project
//! came from, the module documents (the files' own text) and the projects a
//! project references.

use std::path::{Path, PathBuf};

use calcvba_service::Server;
use serde_json::{Value, json};

/// An empty scratch folder unique to this test process and `name`.
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "calcvba-service-projects-{}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

fn write(dir: &Path, name: &str, text: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, text).unwrap();
    path
}

/// A `.basproj` named `project` with `items` (`<Module Include=.../>` ...).
fn basproj(project: &str, items: &str) -> String {
    format!(
        "<Project><PropertyGroup><ProjectName>{project}</ProjectName>\
         <OutputType>Library</OutputType></PropertyGroup><ItemGroup>{items}</ItemGroup></Project>"
    )
}

struct Session {
    server: Server,
    next: u64,
}

impl Session {
    fn started() -> Self {
        let mut session = Self {
            server: Server::new(),
            next: 0,
        };
        session.ok("initialize", json!({}));
        session
    }

    fn call(&mut self, command: &str, args: Value) -> Value {
        self.next += 1;
        let request = json!({"id": self.next, "command": command, "args": args});
        serde_json::from_str(&self.server.handle(&request.to_string()).line).unwrap()
    }

    fn ok(&mut self, command: &str, args: Value) -> Value {
        let response = self.call(command, args);
        assert_eq!(response["ok"], json!(true), "{command}: {response}");
        response["data"].clone()
    }

    fn error(&mut self, command: &str, args: Value) -> Value {
        let response = self.call(command, args);
        assert_eq!(response["ok"], json!(false), "{command}: {response}");
        response["errors"][0].clone()
    }

    fn open(&mut self, path: &Path) -> Value {
        self.ok("workspace.open", json!({"path": path.to_string_lossy()}))
    }
}

/// 1-based line and UTF-16 column of the first `needle` in `text`.
fn at(text: &str, needle: &str) -> Value {
    let offset = text.find(needle).unwrap_or_else(|| panic!("no `{needle}`"));
    let before = &text[..offset];
    let line = before.matches('\n').count() + 1;
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    let column = text[line_start..offset].encode_utf16().count() + 1;
    json!({"line": line, "column": column})
}

// cvr1 finding 5: a second project file whose project has an open project's
// name is refused, and the workspace keeps the first; the same file opened
// again (however its path is spelled) is the project already open.
#[test]
fn a_different_project_file_with_an_open_projects_name_is_refused() {
    let dir = scratch("same-name");
    let first = write(
        &dir,
        "A/Book.basproj",
        &basproj("VBAProject", r#"<Module Include="Module1.bas"/>"#),
    );
    write(
        &dir,
        "A/Module1.bas",
        "Attribute VB_Name = \"Module1\"\r\nPublic Function FromA() As Long\r\nEnd Function\r\n",
    );
    let second = write(
        &dir,
        "B/Book.basproj",
        &basproj("VBAProject", r#"<Module Include="Module1.bas"/>"#),
    );
    write(
        &dir,
        "B/Module1.bas",
        "Attribute VB_Name = \"Module1\"\r\nPublic Function FromB() As Long\r\nEnd Function\r\n",
    );
    let mut session = Session::started();
    let opened = session.open(&first);
    assert_eq!(opened["projects"][0]["name"], json!("VBAProject"));
    let before = session.call("ping", json!({}))["snapshot"].clone();

    let error = session.error("workspace.open", json!({"path": second.to_string_lossy()}));
    assert_eq!(error["code"], json!("duplicate_project"), "{error}");
    let message = error["message"].as_str().unwrap();
    assert!(
        message.contains("VBAProject") && message.contains("Book.basproj"),
        "{message}"
    );
    assert_eq!(session.call("ping", json!({}))["snapshot"], before);
    let text = session.ok("module.text", json!({"module": "Module1"}));
    assert!(text["text"].as_str().unwrap().contains("FromA"), "{text}");

    // The same file again, by another spelling of its path: the open project.
    let again = dir.join("B/../A/Book.basproj");
    let reopened = session.open(&again);
    assert_eq!(reopened["projects"], opened["projects"]);
    assert_eq!(session.call("ping", json!({}))["snapshot"], before);
    let status = session.ok("workspace.status", json!({}));
    assert_eq!(status["projects"].as_array().unwrap().len(), 1);
}

const COUNTER_CLS: &str = "VERSION 1.0 CLASS\r
BEGIN\r
  MultiUse = -1  'True\r
END\r
Attribute VB_Name = \"Counter\"\r
Attribute VB_GlobalNameSpace = False\r
Attribute VB_Creatable = False\r
Attribute VB_PredeclaredId = False\r
Attribute VB_Exposed = False\r
Option Explicit\r
Private n As Long\r
Public Sub Bump()\r
    n = n + 1\r
End Sub\r
Public Property Get Count() As Long\r
    Count = n\r
End Property\r
";

const USES_COUNTER_BAS: &str = "Attribute VB_Name = \"Module1\"\r
Option Explicit\r
Public Function Counted() As Long\r
    Dim c As New Counter\r
    c.Bump\r
    c.Bump\r
    Counted = c.Count\r
End Function\r
";

/// A project of `Counter.cls` (with its export header) and `Module1.bas`.
fn counter_project(name: &str) -> PathBuf {
    let dir = scratch(name);
    write(&dir, "Counter.cls", COUNTER_CLS);
    write(&dir, "Module1.bas", USES_COUNTER_BAS);
    write(
        &dir,
        "Counter.basproj",
        &basproj(
            "Counting",
            r#"<Module Include="Module1.bas"/><ClassModule Include="Counter.cls"/>"#,
        ),
    )
}

// cvr1 finding 3: an opened class's document is its file, export header
// included, and every range is a range of that file, before an editor ever
// sends the text.
#[test]
fn a_class_file_is_its_own_document_with_file_coordinates() {
    let project = counter_project("class-document");
    let mut session = Session::started();
    session.open(&project);
    let text = session.ok("module.text", json!({"module": "Counter"}));
    assert_eq!(text["text"], json!(COUNTER_CLS));

    // The tree spells the file.
    let tree = session.ok("syntax.tree", json!({"module": "Counter", "trivia": true}));
    fn spell(node: &Value, out: &mut String) {
        if let Some(text) = node.get("text").and_then(Value::as_str) {
            out.push_str(text);
        }
        for child in node["children"].as_array().into_iter().flatten() {
            spell(child, out);
        }
    }
    let mut spelled = String::new();
    spell(&tree["root"], &mut spelled);
    assert_eq!(spelled, COUNTER_CLS);

    // Outline, symbols and references are at file lines.
    let outline = session.ok("outline", json!({"module": "Counter"}));
    let bump = outline["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["name"] == json!("Bump"))
        .unwrap();
    assert_eq!(
        bump["selection_range"]["start"]["line"],
        at(COUNTER_CLS, "Bump()")["line"]
    );
    let position = at(COUNTER_CLS, "n = n + 1");
    let symbol = session.ok(
        "symbol.at",
        json!({"module": "Counter", "position": position}),
    );
    assert_eq!(symbol["symbol"]["name"], json!("n"));
    assert_eq!(symbol["range"]["start"]["line"], position["line"]);
    assert_eq!(
        symbol["symbol"]["declaration"]["range"]["start"]["line"],
        at(COUNTER_CLS, "n As Long")["line"]
    );

    // A rename's edits are file ranges.
    let renamed = session.ok(
        "edit.rename",
        json!({"module": "Counter", "position": position, "new_name": "total"}),
    );
    let lines: Vec<&Value> = renamed["changes"][0]["edits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|edit| &edit["range"]["start"]["line"])
        .collect();
    assert_eq!(lines, [&json!(11), &json!(13), &json!(13), &json!(16)]);

    // A compile error is at its file line, and the header is not compiled.
    assert_eq!(
        session.ok("diagnostics", json!({})),
        json!({"diagnostics": []})
    );
    let broken = COUNTER_CLS.replace("Count = n", "Count = m");
    session.ok(
        "module.set_text",
        json!({"module": "Counter", "text": broken}),
    );
    let compiled = session.ok("compile", json!({}));
    assert_eq!(compiled["ok"], json!(false));
    assert_eq!(compiled["diagnostics"][0]["module"], json!("Counter"));
    assert_eq!(
        compiled["diagnostics"][0]["range"]["start"],
        json!({"line": 16, "column": 13, "offset": at_offset(&broken, "m\r\n")}),
    );

    // The project runs from its documents.
    session.ok(
        "module.set_text",
        json!({"module": "Counter", "text": COUNTER_CLS}),
    );
    let ran = session.ok("run", json!({"module": "Module1", "procedure": "Counted"}));
    assert_eq!(ran["result"]["text"], json!("2"), "{ran}");
}

fn at_offset(text: &str, needle: &str) -> usize {
    text[..text.find(needle).unwrap()].encode_utf16().count()
}

const FORM_FRM: &str = "VERSION 5.00\r
Begin {C62A69F0-16DC-11CE-9E98-00AA00574A4F} Picker \r
   Caption         =   \"Picker\"\r
   ClientHeight    =   3015\r
   ClientWidth     =   4560\r
   StartUpPosition =   1  'CenterOwner\r
End\r
Attribute VB_Name = \"Picker\"\r
Attribute VB_GlobalNameSpace = False\r
Attribute VB_Creatable = False\r
Attribute VB_PredeclaredId = True\r
Attribute VB_Exposed = False\r
Option Explicit\r
Private picked As Long\r
Public Sub Pick(ByVal value As Long)\r
    picked = value\r
End Sub\r
";

// cvr1 finding 3: a form's document is its `.frm` file, designer block
// included.
#[test]
fn a_form_file_is_its_own_document_with_file_coordinates() {
    let dir = scratch("form-document");
    write(&dir, "Picker.frm", FORM_FRM);
    let project = write(
        &dir,
        "Forms.basproj",
        &basproj("Forms", r#"<FormModule Include="Picker.frm"/>"#),
    );
    let mut session = Session::started();
    session.open(&project);
    let text = session.ok("module.text", json!({"module": "Picker"}));
    assert_eq!(text["text"], json!(FORM_FRM));
    let position = at(FORM_FRM, "picked = value");
    let symbol = session.ok(
        "symbol.at",
        json!({"module": "Picker", "position": position}),
    );
    assert_eq!(symbol["symbol"]["name"], json!("picked"));
    assert_eq!(
        symbol["symbol"]["declaration"]["range"]["start"]["line"],
        at(FORM_FRM, "picked As Long")["line"]
    );
    let outline = session.ok("outline", json!({"module": "Picker"}));
    let pick = outline["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["name"] == json!("Pick"))
        .unwrap();
    assert_eq!(pick["selection_range"]["start"]["line"], json!(15));
}

const LIB_CODE: &str = "Attribute VB_Name = \"LibCode\"\r
Option Explicit\r
Public Function Twice(ByVal x As Long) As Long\r
    Twice = x * 2\r
End Function\r
";

const APP_CODE: &str = "Attribute VB_Name = \"AppCode\"\r
Option Explicit\r
Public Function UseLib() As Long\r
    UseLib = Twice(21)\r
End Function\r
";

/// `App/App.basproj` referencing `Lib/Lib.basproj`; the path of `App`.
fn app_and_lib(name: &str) -> PathBuf {
    let dir = scratch(name);
    write(&dir, "Lib/LibCode.bas", LIB_CODE);
    write(
        &dir,
        "Lib/Lib.basproj",
        &basproj("Lib", r#"<Module Include="LibCode.bas"/>"#),
    );
    write(&dir, "App/AppCode.bas", APP_CODE);
    write(
        &dir,
        "App/App.basproj",
        &basproj(
            "App",
            r#"<ProjectReference Include="../Lib/Lib.basproj"/><Module Include="AppCode.bas"/>"#,
        ),
    )
}

fn error_count(diagnostics: &Value) -> usize {
    diagnostics["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["severity"] == json!("error"))
        .count()
}

// cvr1 finding 12: a referenced project the workspace opened is the one
// its referrers bind against; closed, the reference finds nothing (the
// loader's copy of the file's text does not come back), and opened again
// it is found again.
#[test]
fn closing_a_referenced_project_leaves_the_reference_unresolved() {
    let app = app_and_lib("close-dependency");
    let mut session = Session::started();
    let opened = session.open(&app);
    let names: Vec<&Value> = opened["projects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| &p["name"])
        .collect();
    assert_eq!(names, [&json!("Lib"), &json!("App")]);
    assert_eq!(
        error_count(&session.ok("diagnostics", json!({"project": "App"}))),
        0
    );
    let ran = session.ok("run", json!({"module": "AppCode", "procedure": "UseLib"}));
    assert_eq!(ran["result"]["text"], json!("42"), "{ran}");

    // The open dependency's current text is what the referrer binds.
    let without_twice = LIB_CODE.replace("Twice", "Twice2");
    session.ok(
        "module.set_text",
        json!({"module": "LibCode", "text": without_twice}),
    );
    assert_eq!(
        error_count(&session.ok("diagnostics", json!({"project": "App"}))),
        1
    );

    // Closed, the dependency is not found: not its edited text, nor the
    // text its file had when the referrer was opened.
    session.ok("workspace.close", json!({"project": "Lib"}));
    let diagnostics = session.ok("diagnostics", json!({"project": "App"}));
    assert_eq!(error_count(&diagnostics), 1, "{diagnostics}");
    let twice = at(APP_CODE, "Twice(21)");
    let error = session.error("symbol.at", json!({"module": "AppCode", "position": twice}));
    assert_eq!(error["code"], json!("symbol_not_found"), "{error}");
    let compiled = session.ok("compile", json!({"project": "App"}));
    assert_eq!(compiled["ok"], json!(false), "{compiled}");
    let error = session.error("run", json!({"module": "AppCode", "procedure": "UseLib"}));
    assert_eq!(error["code"], json!("compile_failed"), "{error}");

    // Opened again, it is found again, from its file.
    session.open(&app.parent().unwrap().join("../Lib/Lib.basproj"));
    assert_eq!(
        error_count(&session.ok("diagnostics", json!({"project": "App"}))),
        0
    );
    let symbol = session.ok("symbol.at", json!({"module": "AppCode", "position": twice}));
    assert_eq!(symbol["symbol"]["declaration"]["project"], json!("Lib"));
}

// cvr1 0249 finding 4: a reference read from a project file is to that
// file. With it closed, another file whose project has the same name and
// the same function is not bound or run in its place; the reference is
// found again when its own file is opened again.
#[test]
fn a_closed_reference_does_not_rebind_to_another_file_with_its_name() {
    let app = app_and_lib("close-dependency-rebind");
    let dir = app.parent().unwrap().parent().unwrap().to_path_buf();
    let other_code = LIB_CODE.replace("Twice = x * 2", "Twice = x * 3");
    write(&dir, "Other/LibCode.bas", &other_code);
    let other = write(
        &dir,
        "Other/Lib.basproj",
        &basproj("Lib", r#"<Module Include="LibCode.bas"/>"#),
    );
    let mut session = Session::started();
    session.open(&app);
    let ran = session.ok("run", json!({"module": "AppCode", "procedure": "UseLib"}));
    assert_eq!(ran["result"]["text"], json!("42"), "{ran}");

    session.ok("workspace.close", json!({"project": "Lib"}));
    session.open(&other);
    let diagnostics = session.ok("diagnostics", json!({"project": "App"}));
    assert_eq!(error_count(&diagnostics), 1, "{diagnostics}");
    let twice = at(APP_CODE, "Twice(21)");
    let error = session.error("symbol.at", json!({"module": "AppCode", "position": twice}));
    assert_eq!(error["code"], json!("symbol_not_found"), "{error}");
    let compiled = session.ok("compile", json!({"project": "App"}));
    assert_eq!(compiled["ok"], json!(false), "{compiled}");
    let error = session.error("run", json!({"module": "AppCode", "procedure": "UseLib"}));
    assert_eq!(error["code"], json!("compile_failed"), "{error}");

    // The reference's own file again.
    session.ok("workspace.close", json!({"project": "Lib"}));
    session.open(&dir.join("Lib/Lib.basproj"));
    assert_eq!(
        error_count(&session.ok("diagnostics", json!({"project": "App"}))),
        0
    );
    let ran = session.ok("run", json!({"module": "AppCode", "procedure": "UseLib"}));
    assert_eq!(ran["result"]["text"], json!("42"), "{ran}");
}

// cvr1 finding 11: `compile` compiles what `run` compiles, the project and
// every project it references, and reports an error in a referenced
// project at its own project and module. `diagnostics` stays per project.
#[test]
fn compile_compiles_the_referenced_projects_the_host_runs() {
    let app = app_and_lib("compile-closure");
    let mut session = Session::started();
    session.open(&app);
    assert_eq!(
        session.ok("compile", json!({"project": "App"})),
        json!({"ok": true, "diagnostics": []})
    );
    let undeclared = LIB_CODE.replace("Twice = x * 2", "y = x * 2\r\n    Twice = y");
    session.ok(
        "module.set_text",
        json!({"module": "LibCode", "text": undeclared}),
    );
    let error = session.error("run", json!({"module": "AppCode", "procedure": "UseLib"}));
    assert_eq!(error["code"], json!("compile_failed"), "{error}");

    let compiled = session.ok("compile", json!({"project": "App"}));
    assert_eq!(compiled["ok"], json!(false), "{compiled}");
    let first = &compiled["diagnostics"][0];
    assert_eq!(first["project"], json!("Lib"), "{compiled}");
    assert_eq!(first["module"], json!("LibCode"));
    assert_eq!(
        first["range"]["start"]["line"],
        at(&undeclared, "y = x")["line"]
    );
    assert_eq!(
        session.ok("compile", json!({"project": "Lib"}))["diagnostics"],
        compiled["diagnostics"]
    );

    // The editor's diagnostics are each project's own: none in App, both
    // uses of `y` in Lib.
    assert_eq!(
        error_count(&session.ok("diagnostics", json!({"project": "App"}))),
        0
    );
    assert_eq!(
        error_count(&session.ok("diagnostics", json!({"project": "Lib"}))),
        2
    );
}

// cvr1 0249 findings 2 and 8: an IDE saves through the service, under the
// write lock vbacli's edits take, and only over the file it read: a file
// changed on disk since is not overwritten (`hash_mismatch`) unless the
// save names the bytes it is replacing.
#[test]
fn module_save_writes_the_text_under_the_edit_lock_and_only_over_what_was_read() {
    let app = app_and_lib("module-save");
    let lib_code = app.parent().unwrap().join("../Lib/LibCode.bas");
    let mut session = Session::started();
    session.open(&app);
    let edited = LIB_CODE.replace("Twice = x * 2", "Twice = x + x");
    session.ok(
        "module.set_text",
        json!({"module": "LibCode", "text": edited}),
    );
    let saved = session.ok("module.save", json!({"module": "LibCode"}));
    assert_eq!(std::fs::read_to_string(&lib_code).unwrap(), edited);
    assert_eq!(saved["module"], json!("LibCode"), "{saved}");
    assert_eq!(saved["project"], json!("Lib"), "{saved}");
    let sha = saved["sha256"].as_str().unwrap().to_string();
    assert_eq!(sha.len(), 64, "{saved}");

    // Another program writes the file; the next save is refused.
    let theirs = LIB_CODE.replace("Twice = x * 2", "Twice = 2 * x");
    std::fs::write(&lib_code, &theirs).unwrap();
    let again = edited.replace("x + x", "x + x + 0");
    session.ok(
        "module.set_text",
        json!({"module": "LibCode", "text": again}),
    );
    let error = session.error("module.save", json!({"module": "LibCode"}));
    assert_eq!(error["code"], json!("hash_mismatch"), "{error}");
    assert_eq!(std::fs::read_to_string(&lib_code).unwrap(), theirs);
    // Saved over the bytes the IDE names (after it showed the user).
    let theirs_sha = error["details"]["actual"].clone();
    session.ok(
        "module.save",
        json!({"module": "LibCode", "expected_sha256": theirs_sha}),
    );
    assert_eq!(std::fs::read_to_string(&lib_code).unwrap(), again);

    // A module with no file of its own is not saved.
    session.ok(
        "workspace.open_inline",
        json!({"project": {"name": "Inline", "modules": [{"name": "M", "kind": "standard", "text": "Sub Main()\r\nEnd Sub\r\n"}]}}),
    );
    let error = session.error("module.save", json!({"module": "M"}));
    assert_eq!(error["code"], json!("not_editable"), "{error}");
}

#[test]
fn an_added_module_uses_its_path_and_checked_saves() {
    let app = app_and_lib("module-add-path");
    let path = app.parent().unwrap().join("Inserted.bas");
    let original = "Attribute VB_Name = \"Inserted\"\r\nOption Explicit\r\n";
    let mut session = Session::started();
    session.open(&app);
    let added = session.ok(
        "module.add",
        json!({"project": "App", "name": "Inserted", "path": path, "text": original}),
    );
    assert_eq!(added["file"], json!(path));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);

    let edited = format!("{original}Sub A()\r\nEnd Sub\r\n");
    session.ok(
        "module.set_text",
        json!({"module": "App.Inserted", "text": edited}),
    );
    session.ok("module.save", json!({"module": "App.Inserted"}));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), edited);

    std::fs::write(&path, "' another writer").unwrap();
    let conflict = session.error("module.save", json!({"module": "App.Inserted"}));
    assert_eq!(conflict["code"], "hash_mismatch");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "' another writer");
}

#[test]
fn an_added_existing_module_keeps_the_disk_bytes_as_its_save_baseline() {
    let app = app_and_lib("module-add-existing");
    let path = app.parent().unwrap().join("Inserted.bas");
    std::fs::write(&path, "Option Explicit\r\n").unwrap();
    let mut session = Session::started();
    session.open(&app);
    let edited = "Option Explicit\r\nSub Added()\r\nEnd Sub\r\n";
    session.ok(
        "module.add",
        json!({"project": "App", "name": "Inserted", "path": "Inserted.bas", "text": edited}),
    );
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "Option Explicit\r\n"
    );
    session.ok("module.save", json!({"module": "App.Inserted"}));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), edited);

    let duplicate = app.parent().unwrap().join("Duplicate.bas");
    let error = session.error(
        "module.add",
        json!({"project": "App", "name": "Inserted", "path": duplicate, "text": edited}),
    );
    assert_eq!(error["code"], "duplicate_module");
    assert!(!duplicate.exists());
}

#[test]
fn module_rename_preserves_the_document_and_survives_saving_and_reopening() {
    let project = counter_project("rename-module");
    let path = project.with_file_name("Counter.cls");
    let mut session = Session::started();
    session.open(&project);
    let ws = session.server.workspace();
    let project_id = ws.project_by_name("Counting").unwrap();
    let id = ws.module_by_name(project_id, "Counter").unwrap();
    let before = ws.current_solution();

    let duplicate = session.error(
        "module.rename",
        json!({"module": "Counter", "new_name": "module1"}),
    );
    assert_eq!(duplicate["code"], "duplicate_module");
    let invalid = session.error(
        "module.rename",
        json!({"module": "Counter", "new_name": "Double"}),
    );
    assert_eq!(invalid["details"]["reason"], "invalid_name");
    assert_eq!(session.server.workspace().snapshot(), before.snapshot());

    let renamed = session.ok(
        "module.rename",
        json!({"module": "Counter", "new_name": "Tally"}),
    );
    assert_eq!(renamed["name"], "Tally");
    assert_eq!(renamed["file"], json!(path));
    assert_eq!(renamed["version"], 1);
    let ws = session.server.workspace();
    assert_eq!(ws.module_by_name(project_id, "Tally"), Some(id));
    assert_eq!(ws.module_by_name(project_id, "Counter"), None);
    assert_eq!(before.module_name(id), Some("Counter"));
    let expected = COUNTER_CLS.replace("VB_Name = \"Counter\"", "VB_Name = \"Tally\"");
    assert_eq!(ws.module_text(id), Some(expected.as_str()));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), COUNTER_CLS);
    session.ok("module.save", json!({"module": "Tally"}));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);

    let mut reopened = Session::started();
    reopened.open(&project);
    assert_eq!(
        reopened.ok("module.text", json!({"module": "Tally"}))["text"],
        expected
    );
}

#[test]
fn a_linked_module_rename_updates_both_names_with_one_snapshot() {
    let app = root_and_lib_sharing_tools("rename-linked");
    let mut session = Session::started();
    session.open(&app);
    let different = format!("{SHARED_TOOLS}' Unshared changes\r\n");
    session.ok(
        "module.set_text",
        json!({"module": "Lib.Tools", "text": different}),
    );
    let before = session.server.workspace().snapshot();
    let error = session.error(
        "module.rename",
        json!({"module": "Root.Tools", "new_name": "ServiceTools"}),
    );
    assert_eq!(error["code"], "conflicting_edits");
    assert_eq!(session.server.workspace().snapshot(), before);
    session.ok(
        "module.set_text",
        json!({"module": "Lib.Tools", "text": SHARED_TOOLS}),
    );

    let result = session.ok(
        "module.rename",
        json!({"module": "Root.Tools", "new_name": "ServiceTools"}),
    );
    assert_eq!(result["linked"][0]["project"], "Lib");
    assert_eq!(result["linked"][0]["name"], "ServiceTools");
    let first = session.ok("module.text", json!({"module": "Root.ServiceTools"}));
    let second = session.ok("module.text", json!({"module": "Lib.ServiceTools"}));
    assert_eq!(first, second);
    assert_eq!(
        first["text"],
        SHARED_TOOLS.replace("VB_Name = \"Tools\"", "VB_Name = \"ServiceTools\"")
    );
    session.ok("module.save", json!({"module": "Lib.ServiceTools"}));
}

const SHARED_TOOLS: &str = "Attribute VB_Name = \"Tools\"\r
Option Explicit\r
\r
Public Function Total() As Long\r
    Total = Base() + Increment()\r
End Function\r
\r
#If LIB_BUILD Then\r
Public Const Flavor As String = \"lib\"\r
#Else\r
Public Const Flavor As String = \"root\"\r
#End If\r
";

/// DNA Kode's `TestData/VBA-Shared`: `Root` references `Lib`, both include
/// `Common/Tools.bas`, and each has a `Module1` with its own `Base` (Lib's
/// also has `Increment`). Returns the path of `Root`.
fn root_and_lib_sharing_tools(name: &str) -> PathBuf {
    let dir = scratch(name);
    write(&dir, "Common/Tools.bas", SHARED_TOOLS);
    write(
        &dir,
        "Lib/Module1.bas",
        "Attribute VB_Name = \"Module1\"\r\nOption Explicit\r\n\r\nPublic Function Base() As Long\r\n    Base = 10\r\nEnd Function\r\n\r\nPublic Function Increment() As Long\r\n    Increment = 1\r\nEnd Function\r\n",
    );
    write(
        &dir,
        "Lib/Lib.basproj",
        "<Project><PropertyGroup><ProjectName>Lib</ProjectName><OutputType>Library</OutputType>\
         <DefineConstants>LIB_BUILD=1</DefineConstants></PropertyGroup><ItemGroup>\
         <Module Include=\"Module1.bas\"/><Module Include=\"../Common/Tools.bas\"/></ItemGroup></Project>",
    );
    write(
        &dir,
        "Root/Module1.bas",
        "Attribute VB_Name = \"Module1\"\r\nOption Explicit\r\n\r\nPublic Function Base() As Long\r\n    Base = 20\r\nEnd Function\r\n\r\nPublic Sub Main()\r\n    Debug.Print Total()\r\nEnd Sub\r\n",
    );
    write(
        &dir,
        "Root/Root.basproj",
        "<Project><PropertyGroup><ProjectName>Root</ProjectName><OutputType>Library</OutputType>\
         </PropertyGroup><ItemGroup><ProjectReference Include=\"../Lib/Lib.basproj\"/>\
         <Module Include=\"Module1.bas\"/><Module Include=\"../Common/Tools.bas\"/></ItemGroup></Project>",
    )
}

// dk4, cvr1 06:00 finding 6 and 12:19 finding 7: an editor's text for a file
// two projects include is the text of both modules, in one snapshot. With
// `linked: true`, `module.set_text` and `module.change` give every open
// module read from the module's file the text the command leaves, so no
// snapshot has the file's new text in one project and its old text in the
// other.
#[test]
fn a_linked_write_gives_every_module_of_the_file_its_text_in_one_snapshot() {
    let root = root_and_lib_sharing_tools("linked-write");
    let mut session = Session::started();
    session.open(&root);
    let before = session.call("ping", json!({}))["snapshot"]
        .as_u64()
        .unwrap();

    let edited = SHARED_TOOLS.replace("Total = Base()", "Total = 2 * Base()");
    let response = session.call(
        "module.set_text",
        json!({"project": "Root", "module": "Tools", "text": edited, "version": 7, "linked": true}),
    );
    assert_eq!(response["ok"], json!(true), "{response}");
    let made = response["snapshot"].as_u64().unwrap();
    assert!(made > before, "{response}");
    let linked = &response["data"]["linked"];
    assert_eq!(linked.as_array().map(Vec::len), Some(1), "{response}");
    assert_eq!(linked[0]["project"], json!("Lib"), "{response}");
    assert_eq!(linked[0]["name"], json!("Tools"), "{response}");
    assert_eq!(linked[0]["version"], json!(7), "{response}");
    for project in ["Root", "Lib"] {
        let text = session.call(
            "module.text",
            json!({"project": project, "module": "Tools"}),
        );
        assert_eq!(text["snapshot"].as_u64(), Some(made), "{text}");
        assert_eq!(text["data"]["text"], json!(edited), "{project}: {text}");
        assert_eq!(text["data"]["version"], json!(7), "{project}: {text}");
    }

    // A change made through Lib's module is Root's text too, in the snapshot
    // the change made.
    let response = session.call(
        "module.change",
        json!({"project": "Lib", "module": "Tools", "version": 8, "linked": true,
            "changes": [{"range": {"start": at(&edited, "2 * "), "end": at(&edited, "Base() +")}, "text": "3 * "}]}),
    );
    assert_eq!(response["ok"], json!(true), "{response}");
    let made = response["snapshot"].as_u64().unwrap();
    assert_eq!(
        response["data"]["linked"][0]["project"],
        json!("Root"),
        "{response}"
    );
    let changed = SHARED_TOOLS.replace("Total = Base()", "Total = 3 * Base()");
    for project in ["Root", "Lib"] {
        let text = session.call(
            "module.text",
            json!({"project": project, "module": "Tools"}),
        );
        assert_eq!(text["snapshot"].as_u64(), Some(made), "{text}");
        assert_eq!(text["data"]["text"], json!(changed), "{project}: {text}");
        assert_eq!(text["data"]["version"], json!(8), "{project}: {text}");
    }

    // Without `linked` a write is the one module's, as before.
    session.ok(
        "module.set_text",
        json!({"project": "Root", "module": "Tools", "text": SHARED_TOOLS}),
    );
    let lib = session.ok("module.text", json!({"project": "Lib", "module": "Tools"}));
    assert_eq!(lib["text"], json!(changed), "{lib}");
}

// cvr1 15:29 finding 7: pretty listing changes a file two projects include
// in every module it is, the lines listed and, for a name they declare, its
// uses in another such file; before, only in the project of the module
// named, so each listing left the file with a text in each project.
#[test]
fn a_listing_in_a_file_two_projects_include_lists_every_module_of_it() {
    let dir = scratch("linked-listing");
    let rates =
        "Attribute VB_Name = \"Rates\"\r\nOption Explicit\r\nPublic Const rate As Long = 3\r\n";
    let uses = "Attribute VB_Name = \"Uses\"\r\nOption Explicit\r\nPublic Function Twice() As Long\r\n    Twice = 2 * rate\r\nEnd Function\r\n";
    write(&dir, "Common/Rates.bas", rates);
    write(&dir, "Common/Uses.bas", uses);
    let items = r#"<Module Include="../Common/Rates.bas"/><Module Include="../Common/Uses.bas"/>"#;
    let root = write(&dir, "Root/Root.basproj", &basproj("Root", items));
    let lib = write(&dir, "Lib/Lib.basproj", &basproj("Lib", items));
    let mut session = Session::started();
    session.open(&root);
    session.open(&lib);
    let texts = |session: &mut Session, module: &str| -> [Value; 2] {
        ["Root", "Lib"].map(|project| {
            session.ok("module.text", json!({"project": project, "module": module}))["text"].clone()
        })
    };

    // The text an editor gives, listed: `Rate` is the name's new spelling.
    let given = rates.replace("Const rate As Long", "const Rate as long");
    let listed = given.replace("const Rate as long", "Const Rate As Long");
    let recased = uses.replace("2 * rate", "2 * Rate");
    let response = session.ok(
        "module.set_text",
        json!({"project": "Root", "module": "Rates", "text": given, "linked": true, "pretty_list": true}),
    );
    assert_eq!(texts(&mut session, "Rates"), [json!(listed), json!(listed)]);
    assert_eq!(
        texts(&mut session, "Uses"),
        [json!(recased), json!(recased)]
    );
    // Each module the listing changed is a change of its own, as a rename's.
    for module in ["Rates", "Uses"] {
        let root_edits = rename_edits(&response["changes"], "Root", module);
        assert!(!root_edits.is_empty(), "{module}: {response}");
        assert_eq!(
            rename_edits(&response["changes"], "Lib", module),
            root_edits,
            "{module}: {response}"
        );
    }

    // The same for the lines of `edit.pretty_list`, as the caret leaves one.
    session.ok(
        "module.set_text",
        json!({"project": "Lib", "module": "Rates", "text": rates, "linked": true}),
    );
    let line = listed.replace("Const Rate As Long = 3", "const Rate as long=4");
    session.ok(
        "module.set_text",
        json!({"project": "Lib", "module": "Rates", "text": line, "linked": true}),
    );
    session.ok(
        "edit.pretty_list",
        json!({"project": "Lib", "module": "Rates", "apply": true,
            "range": {"start": at(&line, "Public const"), "end": at(&line, "as long=4")}}),
    );
    let listed = listed.replace("= 3", "= 4");
    assert_eq!(texts(&mut session, "Rates"), [json!(listed), json!(listed)]);

    // A module of the file with text of its own is not listed.
    let own = listed.replace("= 4", "= 5");
    session.ok(
        "module.set_text",
        json!({"project": "Lib", "module": "Rates", "text": own}),
    );
    let line = listed.replace("Const Rate As Long = 4", "const Rate as long = 6");
    session.ok(
        "module.set_text",
        json!({"project": "Root", "module": "Rates", "text": line, "pretty_list": true}),
    );
    let listed = listed.replace("= 4", "= 6");
    assert_eq!(texts(&mut session, "Rates"), [json!(listed), json!(own)]);
}

/// The ranges a rename's `changes` give for `project`.`module`, as
/// `(start offset, end offset, new_text)`.
fn rename_edits(changes: &Value, project: &str, module: &str) -> Vec<(u64, u64, String)> {
    let mut out: Vec<(u64, u64, String)> = changes
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["project"] == json!(project) && c["module"] == json!(module))
        .flat_map(|c| c["edits"].as_array().unwrap().iter())
        .map(|e| {
            (
                e["range"]["start"]["offset"].as_u64().unwrap(),
                e["range"]["end"]["offset"].as_u64().unwrap(),
                e["new_text"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    out.sort();
    out
}

// cvr1 12:19 finding 1: a rename is planned for every project that includes
// a file. Its edits to the file are made in each module the file is, and the
// rename is checked there: in Root, `Base()` in Tools.bas is Root's own
// Module1.Base, in Lib it is Lib's. Renaming Root's from Tools would make
// Lib's copy call a name Lib does not have, and renaming Lib's would make
// Root's copy call Lib's renamed function: both are refused. `Increment`,
// Lib's in both, renames in both copies alike.
#[test]
fn a_rename_in_a_file_two_projects_include_is_planned_and_checked_in_both() {
    let root = root_and_lib_sharing_tools("linked-rename");
    let mut session = Session::started();
    session.open(&root);
    let tools = SHARED_TOOLS;

    let refused = session.error(
        "edit.rename",
        json!({"project": "Root", "module": "Tools", "position": at(tools, "Base()"),
            "new_name": "RootBase", "apply": true}),
    );
    assert_eq!(refused["code"], json!("rename_refused"), "{refused}");
    assert_eq!(
        refused["details"]["reason"],
        json!("breaks_compile"),
        "{refused}"
    );
    assert_eq!(
        refused["details"]["new_errors"][0]["module"],
        json!("Tools"),
        "{refused}"
    );
    let refused = session.error(
        "edit.rename",
        json!({"project": "Lib", "module": "Tools", "position": at(tools, "Base()"),
            "new_name": "LibBase", "apply": true}),
    );
    assert_eq!(refused["code"], json!("rename_refused"), "{refused}");
    assert_eq!(refused["details"]["reason"], json!("conflict"), "{refused}");
    for project in ["Root", "Lib"] {
        let text = session.ok(
            "module.text",
            json!({"project": project, "module": "Tools"}),
        );
        assert_eq!(text["text"], json!(tools), "{project}: {text}");
    }

    let renamed = session.ok(
        "edit.rename",
        json!({"project": "Root", "module": "Tools", "position": at(tools, "Increment()"),
            "new_name": "Bump", "apply": true}),
    );
    let changes = &renamed["changes"];
    let root_edits = rename_edits(changes, "Root", "Tools");
    assert_eq!(root_edits.len(), 1, "{renamed}");
    assert_eq!(
        rename_edits(changes, "Lib", "Tools"),
        root_edits,
        "{renamed}"
    );
    let stepped = tools.replace("Increment()", "Bump()");
    for project in ["Root", "Lib"] {
        let text = session.ok(
            "module.text",
            json!({"project": project, "module": "Tools"}),
        );
        assert_eq!(text["text"], json!(stepped), "{project}: {text}");
    }
    let compiled = session.ok("compile", json!({"project": "Root"}));
    assert_eq!(compiled["ok"], json!(true), "{compiled}");
}

fn names(projects: &Value) -> Vec<String> {
    projects
        .as_array()
        .unwrap()
        .iter()
        .map(|project| project["name"].as_str().unwrap().to_string())
        .collect()
}

// 1.8: an open project takes other references in one snapshot, with every
// module's unsaved text and without its file being read again; what cannot be
// referenced leaves the workspace as it was.
#[test]
fn an_open_project_takes_other_references_and_keeps_its_unsaved_text() {
    let app = app_and_lib("set-references");
    let dir = app.parent().unwrap().parent().unwrap().to_path_buf();
    let mut session = Session::started();
    session.open(&app);
    let edited = format!("{APP_CODE}' unsaved\r\n");
    session.ok(
        "module.set_text",
        json!({"module": "AppCode", "text": edited}),
    );
    let lib_edited = format!("{LIB_CODE}' unsaved too\r\n");
    session.ok(
        "module.set_text",
        json!({"module": "LibCode", "text": lib_edited}),
    );
    let errors =
        |session: &mut Session| error_count(&session.ok("diagnostics", json!({"project": "App"})));
    let text = |session: &mut Session, module: &str| {
        session.ok("module.text", json!({"module": module}))["text"].clone()
    };
    assert_eq!(errors(&mut session), 0);

    let set = session.ok(
        "project.set_references",
        json!({"project": "App", "references": []}),
    );
    assert_eq!(names(&set["projects"]), ["App"]);
    assert_eq!(set["projects"][0]["references"], json!([]));
    assert!(errors(&mut session) > 0);
    assert_eq!(text(&mut session, "AppCode"), json!(edited));
    // Lib is no longer referenced, and open until it is closed.
    assert_eq!(text(&mut session, "LibCode"), json!(lib_edited));

    let before = session.call("ping", json!({}))["snapshot"].clone();
    write(
        &dir,
        "Circle/Circle.basproj",
        &basproj(
            "Circle",
            r#"<ProjectReference Include="../App/App.basproj"/>"#,
        ),
    );
    write(&dir, "Second/Second.basproj", &basproj("Lib", ""));
    let project = |include: &str| json!([{"kind": "project", "include": include}]);
    for (references, code) in [
        (project("../Gone/Gone.basproj"), "load_failed"),
        (project("App.basproj"), "load_failed"),
        (project("../Circle/Circle.basproj"), "load_failed"),
        (project("../Second/Second.basproj"), "duplicate_project"),
        (json!([{"kind": "other", "include": "x"}]), "invalid_args"),
        (
            json!([{"kind": "type_library", "include": "x", "version_major": 70000}]),
            "invalid_args",
        ),
        (json!("Lib"), "invalid_args"),
    ] {
        let error = session.error(
            "project.set_references",
            json!({"project": "App", "references": references}),
        );
        assert_eq!(error["code"], json!(code), "{references}: {error}");
    }
    assert_eq!(session.call("ping", json!({}))["snapshot"], before);
    let status = session.ok("workspace.status", json!({}));
    assert_eq!(names(&status["projects"]).len(), 2, "{status}");

    let set = session.ok(
        "project.set_references",
        json!({"project": "App", "references": project("../Lib/Lib.basproj")}),
    );
    assert_eq!(names(&set["projects"]), ["Lib", "App"]);
    assert_eq!(errors(&mut session), 0);
    assert_eq!(text(&mut session, "AppCode"), json!(edited));
    assert_eq!(text(&mut session, "LibCode"), json!(lib_edited));

    // Lib closed, the reference opens it from its file.
    session.ok(
        "project.set_references",
        json!({"project": "App", "references": []}),
    );
    session.ok("workspace.close", json!({"project": "Lib"}));
    session.ok(
        "project.set_references",
        json!({"project": "App", "references": project("../Lib/Lib.basproj")}),
    );
    assert_eq!(text(&mut session, "LibCode"), json!(LIB_CODE));
    assert_eq!(errors(&mut session), 0);

    // Lib must not come to reference App through the open projects either.
    let error = session.error(
        "project.set_references",
        json!({"project": "Lib", "references": project("../App/App.basproj")}),
    );
    assert_eq!(error["code"], json!("load_failed"), "{error}");
}

// The order names are looked up in is a project file's, whatever order the
// references are given in, and each kind is what the loader makes of its item.
#[test]
fn set_references_are_in_a_project_files_order() {
    let app = app_and_lib("set-references-order");
    let mut session = Session::started();
    session.open(&app);
    let set = session.ok(
        "project.set_references",
        json!({"project": "App", "references": [
            {"kind": "native", "include": "user32"},
            {"kind": "type_library", "include": "Second", "import_lib": "second.tlb"},
            {"kind": "project", "include": "../Lib/Lib.basproj"},
            {"kind": "type_library", "include": "First", "guid": "{420B2830-E718-11CF-893D-00A0C9054228}",
             "version_major": 1, "version_minor": 0, "lcid": 0},
            {"kind": "host", "include": "Excel.Application"},
        ]}),
    );
    assert_eq!(
        set["projects"][1]["references"],
        json!(["Lib", "Excel.Application", "Second", "First", "user32"])
    );
}

#[cfg(target_os = "windows")]
#[test]
fn the_installed_type_libraries_are_listed_and_can_be_referenced() {
    let dir = scratch("available");
    let project = write(
        &dir,
        "P.basproj",
        &basproj("P", r#"<Module Include="Module1.bas"/>"#),
    );
    write(
        &dir,
        "Module1.bas",
        "Attribute VB_Name = \"Module1\"\r\nOption Explicit\r\nSub Main()\r\n    Dim d As New Dictionary\r\n    d.CompareMode = TextCompare\r\nEnd Sub\r\n",
    );
    let mut session = Session::started();
    let available = session.ok("reference.available", json!({}));
    let libraries = available["libraries"].as_array().unwrap();
    let description = |library: &Value| library["description"].as_str().unwrap().to_lowercase();
    assert!(libraries.is_sorted_by_key(description));
    for library in libraries {
        let platforms = library["platforms"].as_array().unwrap();
        assert!(!platforms.is_empty(), "{library}");
        let path = library["path"].as_str().unwrap();
        assert!(!path.is_empty() && !path.contains('%'), "{library}");
    }
    let scripting = libraries
        .iter()
        .find(|library| library["guid"] == json!("{420B2830-E718-11CF-893D-00A0C9054228}"))
        .expect("Windows has the Scripting Runtime");
    assert_eq!(
        scripting["description"],
        json!("Microsoft Scripting Runtime")
    );
    assert_eq!(scripting["version_major"], json!(1));

    session.open(&project);
    assert!(error_count(&session.ok("diagnostics", json!({}))) > 0);
    session.ok(
        "project.set_references",
        json!({"references": [{
            "kind": "type_library", "include": "Scripting", "guid": scripting["guid"],
            "version_major": scripting["version_major"], "version_minor": scripting["version_minor"],
            "lcid": scripting["lcid"],
        }]}),
    );
    assert_eq!(error_count(&session.ok("diagnostics", json!({}))), 0);
}
