//! Projects of one name open side by side (protocol 1.10): clients that tell
//! them apart by `project_id`, and clients that know names alone.

use std::path::{Path, PathBuf};

use calcvba_service::{Client, Server};
use serde_json::{Value, json};

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "calcvba-service-same-names-{}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

fn code(factor: u32) -> String {
    format!(
        "Attribute VB_Name = \"Module1\"\r\nOption Explicit\r\n\
         Public Function Total() As Long\r\n    Total = {factor}\r\nEnd Function\r\n\
         Public Sub Main()\r\n    Debug.Print Total()\r\nEnd Sub\r\n"
    )
}

/// `<folder>/Book.basproj`, a project `name` with one Module1 and `items`.
fn book(folder: &Path, name: &str, text: &str, items: &str) -> PathBuf {
    std::fs::create_dir_all(folder).unwrap();
    std::fs::write(folder.join("Module1.bas"), text).unwrap();
    let path = folder.join("Book.basproj");
    std::fs::write(
        &path,
        format!(
            "<Project><PropertyGroup><ProjectName>{name}</ProjectName>\
             <OutputType>Library</OutputType></PropertyGroup>\
             <ItemGroup>{items}<Module Include=\"Module1.bas\"/></ItemGroup></Project>"
        ),
    )
    .unwrap();
    path
}

/// Clients of one service, as connections of a listening one are.
struct Service {
    server: Server,
    clients: Vec<Client>,
}

const NEW: usize = 0;
const OLD: usize = 1;

impl Service {
    /// A client that asks for `same_project_names` and one that does not.
    fn started() -> Service {
        let mut service = Service {
            server: Server::new(),
            clients: vec![Client::default(), Client::default()],
        };
        let events = json!(["diagnostics", "module_text"]);
        let said = service.ok(
            NEW,
            "initialize",
            json!({"events": events, "same_project_names": true}),
        );
        assert_eq!(
            said["capabilities"],
            json!(["class_headers", "same_project_names"])
        );
        service.ok(
            OLD,
            "initialize",
            json!({"protocol": "1.9", "events": events}),
        );
        service
    }

    fn call(&mut self, client: usize, command: &str, args: Value) -> Value {
        let request = json!({"id": 1, "command": command, "args": args});
        self.server.swap_client(&mut self.clients[client]);
        let reply = self.server.handle(&request.to_string());
        self.server.swap_client(&mut self.clients[client]);
        serde_json::from_str(&reply.line).unwrap()
    }

    fn ok(&mut self, client: usize, command: &str, args: Value) -> Value {
        let response = self.call(client, command, args);
        assert_eq!(response["ok"], json!(true), "{command}: {response}");
        response["data"].clone()
    }

    fn error(&mut self, client: usize, command: &str, args: Value) -> Value {
        let response = self.call(client, command, args);
        assert_eq!(response["ok"], json!(false), "{command}: {response}");
        response["errors"][0].clone()
    }

    /// Open `path` and give its project's id.
    fn open(&mut self, client: usize, path: &Path) -> String {
        let data = self.ok(client, "workspace.open", json!({"path": path}));
        let project = data["projects"].as_array().unwrap().last().unwrap();
        assert_eq!(
            project["path"],
            json!(path.canonicalize().unwrap()),
            "{project}"
        );
        for module in project["modules"].as_array().unwrap() {
            assert_eq!(module["project_id"], project["project_id"]);
        }
        project["project_id"].as_str().unwrap().to_string()
    }

    /// The client's events of one kind: their data.
    fn events(&mut self, client: usize, kind: &str) -> Vec<Value> {
        self.server.swap_client(&mut self.clients[client]);
        let lines = self.server.events();
        self.server.swap_client(&mut self.clients[client]);
        lines
            .iter()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|event| event["event"] == kind)
            .map(|event| event["data"].clone())
            .collect()
    }

    fn text(&mut self, id: &str) -> String {
        let args = json!({"project_id": id, "module": "Module1"});
        self.ok(NEW, "module.text", args)["text"]
            .as_str()
            .unwrap()
            .to_string()
    }
}

/// The project ids of `items`, each once.
fn ids(items: &Value) -> Vec<String> {
    let mut out: Vec<String> = items
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["project_id"].as_str().unwrap().to_string())
        .collect();
    out.sort();
    out.dedup();
    out
}

fn two_books(name: &str) -> (Service, String, String) {
    let dir = scratch(name);
    let mut service = Service::started();
    let first = service.open(NEW, &book(&dir.join("A"), "VBAProject", &code(1), ""));
    let second = service.open(NEW, &book(&dir.join("B"), "VBAProject", &code(2), ""));
    assert_ne!(first, second);
    (service, first, second)
}

const TOTAL: &str = "function:vbaproject.module1.total";

#[test]
fn each_project_of_a_name_is_read_edited_and_run_by_its_id() {
    let (mut service, first, second) = two_books("by-id");
    for (id, factor) in [(&first, 1), (&second, 2)] {
        assert_eq!(service.text(id), code(factor));
        // The id wins over a project the names give.
        let place = json!({"project": "Other", "project_id": id, "module": "VBAProject.Module1",
            "position": {"line": 7, "column": 17}});
        let at = service.ok(NEW, "symbol.at", place);
        assert_eq!(at["symbol"]["symbol_id"], json!(TOTAL));
        assert_eq!(at["symbol"]["project_id"], json!(id));
        let args = json!({"project_id": id, "symbol_id": TOTAL});
        let defined = service.ok(NEW, "symbol.definition", args.clone());
        assert_eq!(
            defined["symbol"]["declaration"]["project_id"],
            json!(id),
            "{defined}"
        );
        let used = service.ok(NEW, "symbol.references", args);
        assert_eq!(used["references"].as_array().unwrap().len(), 3, "{used}");
        assert_eq!(ids(&used["references"]), [id.as_str()]);
        let found = service.ok(
            NEW,
            "symbol.find",
            json!({"project_id": id, "name": "total"}),
        );
        assert_eq!(ids(&found["symbols"]), [id.as_str()], "{found}");
        let searched = service.ok(
            NEW,
            "symbol.search",
            json!({"project_id": id, "text": "total", "scope": "project"}),
        );
        assert_eq!(ids(&searched["matches"]), [id.as_str()], "{searched}");
        let compiled = service.ok(NEW, "compile", json!({"project_id": id}));
        assert_eq!(compiled["ok"], json!(true), "{compiled}");
        let ran = service.ok(
            NEW,
            "run",
            json!({"project_id": id, "module": "Module1", "procedure": "Total"}),
        );
        assert_eq!(ran["result"]["text"], json!(factor.to_string()), "{ran}");
    }
    let all = service.ok(NEW, "symbol.find", json!({"name": "total"}));
    assert_eq!(ids(&all["symbols"]).len(), 2, "{all}");
}

#[test]
fn a_rename_and_an_edit_leave_the_other_projects_text_as_it_is() {
    let (mut service, first, second) = two_books("rename");
    let renamed = service.ok(
        NEW,
        "edit.rename",
        json!({"project_id": second, "symbol_id": TOTAL, "new_name": "Sum", "apply": true}),
    );
    assert_eq!(ids(&renamed["changes"]), [second.as_str()], "{renamed}");
    assert_eq!(service.text(&second), code(2).replace("Total", "Sum"));
    assert_eq!(service.text(&first), code(1));

    // An error in one is the diagnostics of that one.
    service.events(NEW, "diagnostics");
    let broken = code(1).replace("= 1", "= Missing");
    service.ok(
        NEW,
        "module.set_text",
        json!({"project_id": first, "module": "Module1", "text": broken}),
    );
    let events = service.events(NEW, "diagnostics");
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["project_id"], json!(first));
    assert_eq!(ids(&events[0]["diagnostics"]), [first.as_str()]);
    let clean = service.ok(NEW, "diagnostics", json!({"project_id": second}));
    assert_eq!(clean["diagnostics"], json!([]));

    // Closed, its diagnostics go, and its id means nothing any more.
    service.ok(NEW, "workspace.close", json!({"project_id": first}));
    let events = service.events(NEW, "diagnostics");
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["project_id"], json!(first));
    assert_eq!(events[0]["diagnostics"], json!([]));
    let gone = service.error(NEW, "compile", json!({"project_id": first}));
    assert_eq!(gone["code"], json!("project_not_found"), "{gone}");
    let gone = service.error(
        NEW,
        "module.text",
        json!({"project_id": first, "module": "Module1"}),
    );
    assert_eq!(gone["code"], json!("project_not_found"), "{gone}");
    // The name is one project's again.
    let left = service.ok(NEW, "module.text", json!({"module": "VBAProject.Module1"}));
    assert_eq!(left["text"], json!(code(2).replace("Total", "Sum")));
}

#[test]
fn a_name_of_several_projects_is_an_error_that_lists_them() {
    let (mut service, first, second) = two_books("ambiguous");
    for (command, args) in [
        ("compile", json!({"project": "vbaproject"})),
        ("workspace.close", json!({"project": "VBAProject"})),
        (
            "module.text",
            json!({"project": "VBAProject", "module": "Module1"}),
        ),
        ("module.text", json!({"module": "VBAProject.Module1"})),
        ("module.text", json!({"module": "Module1"})),
        ("symbol.references", json!({"symbol_id": TOTAL})),
        (
            "edit.rename",
            json!({"symbol_id": TOTAL, "new_name": "Sum", "apply": true}),
        ),
    ] {
        let error = service.error(NEW, command, args.clone());
        assert_eq!(
            error["code"],
            json!("ambiguous_project"),
            "{command} {args}: {error}"
        );
        let listed = &error["details"]["projects"];
        assert_eq!(ids(listed), [first.clone(), second.clone()], "{error}");
        for project in listed.as_array().unwrap() {
            assert!(
                project["path"].as_str().unwrap().ends_with("Book.basproj"),
                "{error}"
            );
        }
    }
    let wrong = service.error(NEW, "compile", json!({"project_id": 1}));
    assert_eq!(wrong["code"], json!("invalid_args"));
}

#[test]
fn a_client_that_knows_names_alone_keeps_to_its_own_project() {
    let dir = scratch("old-client");
    let (a, b, c) = (
        book(&dir.join("A"), "VBAProject", &code(1), ""),
        book(&dir.join("B"), "VBAProject", &code(2), ""),
        book(&dir.join("C"), "VBAProject", &code(3), ""),
    );
    let mut service = Service::started();
    let theirs = service.open(OLD, &a);
    let ours = service.open(NEW, &b);

    // As before the ids: a second project of a name is refused.
    let refused = service.error(OLD, "workspace.open", json!({"path": c}));
    assert_eq!(refused["code"], json!("duplicate_project"), "{refused}");

    // Its names mean its own project.
    let text = service.ok(OLD, "module.text", json!({"module": "Module1"}));
    assert_eq!(text["text"], json!(code(1)));
    let used = service.ok(OLD, "symbol.references", json!({"symbol_id": TOTAL}));
    assert_eq!(ids(&used["references"]), [theirs.as_str()]);
    let text = service.ok(
        NEW,
        "module.text",
        json!({"project": "VBAProject", "module": "Module1"}),
    );
    assert_eq!(text["text"], json!(code(2)));

    // And it hears of its own alone.
    let events = service.events(OLD, "diagnostics");
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["project_id"], json!(theirs));
    let broken = code(2).replace("= 2", "= Missing");
    service.ok(
        NEW,
        "module.set_text",
        json!({"module": "Module1", "text": broken}),
    );
    assert_eq!(
        service.events(OLD, "diagnostics"),
        Vec::<Value>::new(),
        "the other project's error"
    );
    assert_eq!(service.events(OLD, "module_text"), Vec::<Value>::new());

    // The other client gone, the old one has the only project of the name.
    service.ok(NEW, "workspace.close", json!({"project_id": ours}));
    assert_eq!(service.events(OLD, "diagnostics"), Vec::<Value>::new());
    let compiled = service.ok(OLD, "compile", json!({"project": "VBAProject"}));
    assert_eq!(compiled["ok"], json!(true));
}

#[test]
fn a_project_that_references_one_of_two_uses_that_one() {
    let dir = scratch("reference");
    let one = book(&dir.join("One"), "Lib", &code(1), "");
    let two = book(&dir.join("Two"), "Lib", &code(2), "");
    let caller = "Attribute VB_Name = \"Module1\"\r\nPublic Function Asked() As Long\r\n    Asked = Lib.Module1.Total()\r\nEnd Function\r\n";
    let app = book(
        &dir.join("App"),
        "App",
        caller,
        r#"<ProjectReference Include="../Two/Book.basproj"/>"#,
    );
    let mut service = Service::started();
    let one = service.open(NEW, &one);
    let app = service.open(NEW, &app);
    let two = service.open(NEW, &two);
    let ran = service.ok(
        NEW,
        "run",
        json!({"project_id": app, "module": "Module1", "procedure": "Asked"}),
    );
    assert_eq!(ran["result"]["text"], json!("2"), "{ran}");

    let id = "function:lib.module1.total";
    let mut users = [app.clone(), two.clone()];
    users.sort();
    // The id is read as the project beside it means it: App's Lib is Two.
    for beside in [&app, &two] {
        let used = service.ok(
            NEW,
            "symbol.references",
            json!({"project_id": beside, "symbol_id": id}),
        );
        assert_eq!(used["symbol"]["project_id"], json!(two));
        assert_eq!(ids(&used["references"]), users, "{used}");
    }
    let used = service.ok(
        NEW,
        "symbol.references",
        json!({"project_id": one, "symbol_id": id}),
    );
    assert_eq!(ids(&used["references"]), [one.as_str()], "{used}");

    // A project cannot reference both.
    let both = service.error(
        NEW,
        "project.set_references",
        json!({"project_id": app, "references": [
            {"kind": "project", "include": "../One/Book.basproj"},
            {"kind": "project", "include": "../Two/Book.basproj"}]}),
    );
    assert_eq!(both["code"], json!("duplicate_project"), "{both}");
}

#[test]
fn a_workbook_opens_beside_the_project_exported_from_it() {
    let dir = scratch("workbook");
    let workbook = dir.join("Budget.xlsm");
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../calcvba-office/tests/fixtures/mixed/workbook.xlsm"),
        &workbook,
    )
    .unwrap();
    let mut service = Service::started();
    let opened = service.ok(NEW, "workspace.open", json!({"path": workbook}));
    let inside = &opened["projects"][0];
    let name = inside["name"].as_str().unwrap();
    let project = book(&dir.join("Export"), name, &code(1), "");
    let refused = service.error(OLD, "workspace.open", json!({"path": project}));
    assert_eq!(refused["code"], json!("duplicate_project"), "{refused}");
    let exported = service.open(NEW, &project);
    assert_ne!(json!(exported), inside["project_id"]);
    let status = service.ok(NEW, "workspace.status", json!({}));
    let paths: Vec<&str> = status["projects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths.len(), 2);
    assert!(paths[0].ends_with("Budget.xlsm"), "{paths:?}");
    assert!(paths[1].ends_with("Book.basproj"), "{paths:?}");
}

// vbacli knows no ids and does not ask for equal names: its workspace is a
// project file, open here or not, and its names are that project's.
#[test]
fn vbacli_works_on_the_project_of_its_workspace() {
    let dir = scratch("vbacli");
    let a = book(&dir.join("A"), "VBAProject", &code(1), "");
    let b = book(&dir.join("B"), "VBAProject", &code(2), "");
    let mut service = Service::started();
    let first = service.open(NEW, &a);
    let second = service.open(NEW, &b);
    let renamed = service.ok(
        OLD,
        "skills.call",
        json!({"command_id": "edit.rename_symbol", "input": {"workspace_path": b,
            "symbol": "VBAProject.Module1.Total", "new_name": "Sum", "apply": true}}),
    );
    assert_eq!(renamed["ok"], json!(true), "{renamed}");
    let summed = code(2).replace("Total", "Sum");
    assert_eq!(service.text(&second), summed);

    // A project of the name that is not open here is only vbacli's.
    let c = book(&dir.join("C"), "VBAProject", &code(3), "");
    let third = service.ok(
        OLD,
        "skills.call",
        json!({"command_id": "edit.rename_symbol", "input": {"workspace_path": c,
            "symbol": "VBAProject.Module1.Total", "new_name": "Third", "apply": true}}),
    );
    assert_eq!(third["ok"], json!(true), "{third}");
    assert_eq!(service.text(&second), summed);
    assert_eq!(service.text(&first), code(1));
    let read = |path: &Path| std::fs::read_to_string(path.with_file_name("Module1.bas")).unwrap();
    assert_eq!(read(&b), summed);
    assert_eq!(read(&c), code(3).replace("Total", "Third"));
    assert_eq!(read(&a), code(1));

    // By file name too: the other project's Module1.bas is not meant.
    let found = service.ok(
        OLD,
        "skills.call",
        json!({"command_id": "edit.rename_symbol", "input": {"workspace_path": a,
            "file_path": "Module1.bas", "line": 7, "column": 17, "new_name": "All", "apply": true}}),
    );
    assert_eq!(found["ok"], json!(true), "{found}");
    assert_eq!(service.text(&first), code(1).replace("Total", "All"));
    assert_eq!(service.text(&second), summed);
}

/// A workbook whose project `name` has Module1 with `code`, and references the workbook
/// `references` (project name, file name) beside it.
fn workbook(file: &Path, name: &str, code: &str, references: Option<(&str, &str)>) {
    use calcvba_office::{ModuleKind, OfficeFile, Reference, ReferenceKind};
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../calcvba-office/tests/fixtures/collection/workbook.xlsm");
    let mut office = OfficeFile::open(fixture).unwrap();
    office
        .project
        .modules
        .retain(|module| module.kind == ModuleKind::Document);
    office.project.references = references
        .into_iter()
        .map(|(name, file)| Reference {
            name: name.into(),
            kind: ReferenceKind::Project {
                absolute: format!(r"*\CC:\original\{file}"),
                relative: format!(r"*\C\{file}"),
                major: 1,
                minor: 0,
            },
        })
        .collect();
    office.project.properties.name = name.into();
    office
        .project
        .put_module("Module1", ModuleKind::Standard, code)
        .unwrap();
    std::fs::write(file, office.to_bytes().unwrap()).unwrap();
}

// A (VBAProject) references B (Lib), which references C (VBAProject).
#[test]
fn a_client_opens_a_workbook_whatever_another_has_open() {
    let dir = scratch("workbook-chain");
    let [a, b, c] = ["A.xlsm", "B.xlsm", "C.xlsm"].map(|file| dir.join(file));
    let function = |name: &str, value: &str| {
        format!("Public Function {name}() As Long\r\n    {name} = {value}\r\nEnd Function\r\n")
    };
    workbook(
        &a,
        "VBAProject",
        &function("Top", "Lib.Module1.Middle()"),
        Some(("Lib", "B.xlsm")),
    );
    workbook(
        &b,
        "Lib",
        &function("Middle", "Deepest()"),
        Some(("VBAProject", "C.xlsm")),
    );
    workbook(&c, "VBAProject", &function("Deepest", "7"), None);
    for (theirs, ours) in [(&a, &c), (&b, &a), (&c, &a)] {
        let mut service = Service::started();
        service.clients.push(Client::default());
        let other = service.clients.len() - 1;
        service.ok(other, "initialize", json!({"same_project_names": true}));
        service.open(other, theirs);
        service.open(NEW, ours);
        service.open(other, &b);
        let deepest = service.open(NEW, &c);
        let lib = service.open(NEW, &b);
        let compiled = service.ok(NEW, "compile", json!({"project_id": lib}));
        assert_eq!(compiled["ok"], json!(true), "{compiled}");
        let used = service.ok(
            NEW,
            "symbol.references",
            json!({"project_id": deepest, "symbol_id": "function:vbaproject.module1.deepest"}),
        );
        let mut users = [deepest, lib];
        users.sort();
        assert_eq!(ids(&used["references"]), users, "{used}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_project_made_in_memory_keeps_its_reference_when_another_client_opens_one() {
    let mut service = Service::started();
    service.clients.push(Client::default());
    let other = service.clients.len() - 1;
    service.ok(other, "initialize", json!({"same_project_names": true}));
    let lib = |factor| {
        json!({"project": {"name": "Lib",
            "modules": [{"name": "Module1", "kind": "standard", "text": code(factor)}]}})
    };
    service.ok(NEW, "workspace.open_inline", lib(1));
    let app = service.ok(
        NEW,
        "workspace.open_inline",
        json!({"project": {"name": "App", "references": ["Lib"],
            "modules": [{"name": "Uses", "kind": "standard",
                "text": "Option Explicit\r\nPublic Function Asked() As Long\r\n    Asked = Lib.Module1.Total()\r\nEnd Function\r\n"}]}}),
    );
    let app = app["projects"][0]["project_id"].clone();
    service.ok(other, "workspace.open_inline", lib(2));
    let found = service.ok(NEW, "diagnostics", json!({"project_id": app}));
    assert_eq!(found["diagnostics"], json!([]), "{found}");
    let ran = service.ok(
        NEW,
        "run",
        json!({"project_id": app, "module": "Uses", "procedure": "Asked"}),
    );
    assert_eq!(ran["result"]["text"], json!("1"), "{ran}");
}

// App references Mid and One's Lib. Two's Lib for Mid would be App's second.
#[test]
fn references_refused_for_another_open_project_name_it_and_its_file() {
    let dir = scratch("referrer");
    let reference = |file: &str| format!("<ProjectReference Include=\"{file}\"/>");
    book(&dir.join("One"), "Lib", &code(1), "");
    book(&dir.join("Two"), "Lib", &code(2), "");
    let mid = book(&dir.join("Mid"), "Mid", &code(3), "");
    let app = book(
        &dir.join("App"),
        "App",
        &code(4),
        &format!(
            "{}{}",
            reference("../Mid/Book.basproj"),
            reference("../One/Book.basproj")
        ),
    );
    let mut service = Service::started();
    service.clients.push(Client::default());
    let other = service.clients.len() - 1;
    service.ok(other, "initialize", json!({"same_project_names": true}));
    service.open(other, &app);
    let mid = service.open(NEW, &mid);
    let set = json!({"project_id": mid,
        "references": [{"kind": "project", "include": "../Two/Book.basproj"}]});
    let refused = service.error(NEW, "project.set_references", set.clone());
    assert_eq!(refused["code"], json!("duplicate_project"), "{refused}");
    let message = refused["message"].as_str().unwrap();
    let file = app.canonicalize().unwrap().display().to_string();
    for part in ["`Mid`", "`App`", "`Lib`", &file] {
        assert!(message.contains(part), "{part}: {message}");
    }
    // Nothing was opened or changed, and without App it is no conflict.
    let status = service.ok(NEW, "workspace.status", json!({}));
    assert_eq!(status["projects"].as_array().unwrap().len(), 3, "{status}");
    service.ok(other, "workspace.close", json!({"project": "App"}));
    service.ok(NEW, "project.set_references", set);
    std::fs::remove_dir_all(dir).unwrap();
}
