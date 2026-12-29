//! vbacli's commands through the service: `skills.call` in process, and
//! vbacli's router finding, starting and reusing a service process.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use calcvba_com::{
    ComDefaultValue, TypeLibConstantMetadata, TypeLibMetadataBlob, TypeLibResolveRequest,
    TypeLibResolvedIdentity,
};
use calcvba_language_service::Workspace;
use calcvba_service::Server;
use calcvba_skills::service::{Router, ServiceConfig};
use calcvba_symbol::TypeLibResolver;
use serde_json::{Value, json};

/// The sample project in `examples/skills/Orders`.
fn orders() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/skills/Orders")
        .canonicalize()
        .unwrap()
}

/// An empty scratch folder unique to this test process and `name`.
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("calcvba-skills-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

fn endpoint(dir: &Path, name: &str) -> String {
    if cfg!(windows) {
        format!(r"\\.\pipe\calcvba-test-{}-{name}", std::process::id())
    } else {
        dir.join("s.sock").to_string_lossy().to_string()
    }
}

/// A service this test starts on its own endpoint.
fn config(name: &str) -> ServiceConfig {
    let dir = scratch(name);
    ServiceConfig {
        exe: PathBuf::from(env!("CARGO_BIN_EXE_calcvba-service")),
        endpoint: endpoint(&dir, name),
        lock: dir.join("s.lock"),
        log: dir.join("s.log"),
        idle_seconds: 120,
    }
}

fn skills_call(server: &mut Server, id: u64, args: Value) -> Value {
    let request = json!({"id": id, "command": "skills.call", "args": args});
    let response: Value = serde_json::from_str(&server.handle(&request.to_string()).line).unwrap();
    assert_eq!(response["ok"], json!(true), "{response}");
    response["data"].clone()
}

fn initialized() -> Server {
    let mut server = Server::new();
    let reply = server.handle(r#"{"id": 0, "command": "initialize", "args": {}}"#);
    assert!(reply.line.contains(r#""ok":true"#), "{}", reply.line);
    server
}

#[test]
fn skills_call_runs_vbacli_commands_and_keeps_the_workspace_warm() {
    let mut server = initialized();
    let args = json!({"command_id": "workspace.info", "input": {"workspace_path": orders()}});
    let first = skills_call(&mut server, 1, args.clone());
    assert_eq!(first["ok"], json!(true), "{first}");
    assert_eq!(first["command_id"], json!("workspace.info"));
    assert_eq!(first["transport"]["mode"], json!("service"), "{first}");
    assert_eq!(first["transport"]["workspace"], json!("cold"), "{first}");
    let second = skills_call(&mut server, 2, args);
    assert_eq!(second["transport"]["workspace"], json!("warm"), "{second}");
    assert_eq!(second["data"], first["data"]);
}

#[test]
fn skills_call_uses_the_hosts_type_library_for_diagnostics_and_navigation() {
    struct HostCatalog(AtomicUsize);

    impl TypeLibResolver for HostCatalog {
        fn resolve(&self, request: &TypeLibResolveRequest) -> Option<TypeLibMetadataBlob> {
            self.0.fetch_add(1, Ordering::Relaxed);
            if !matches!(request.reference_name.as_str(), "Inventory" | "Excel") {
                return None;
            }
            Some(TypeLibMetadataBlob {
                identity: TypeLibResolvedIdentity {
                    reference_name: request.reference_name.clone(),
                    requested_coclass: None,
                    importlib: "inventory descriptor".into(),
                    libid: None,
                    major_version: 1,
                    minor_version: 0,
                    lcid: None,
                    cache_key: format!("host descriptor: {}", request.reference_name),
                },
                constants: [TypeLibConstantMetadata {
                    owner: "InventoryNumbers".into(),
                    name: "stockLimit".into(),
                    value: ComDefaultValue::Int(42),
                }]
                .into(),
                activation_prog_id: None,
                member_name_to_token: Vec::new(),
                members: Vec::new(),
                events: Vec::new(),
                coclass_names: Vec::new(),
                enum_type_names: Vec::new(),
                coclass_prog_ids: Vec::new(),
                app_objects: Vec::new(),
                extensible: false,
            })
        }
    }

    let dir = scratch("skills-host-catalog");
    let project = dir.join("Stock.basproj");
    std::fs::write(
        &project,
        r#"<Project>
  <PropertyGroup><ProjectName>Stock</ProjectName><OutputType>Library</OutputType></PropertyGroup>
  <ItemGroup><Module Include="Stock.bas"/><COMReference Include="Inventory"/></ItemGroup>
</Project>"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("Stock.bas"),
        "Attribute VB_Name = \"Stock\"\nOption Explicit\nPublic Function ReadLimit() As Long\n    ReadLimit = stockLimit\nEnd Function\n",
    )
    .unwrap();
    let catalog = Arc::new(HostCatalog(AtomicUsize::new(0)));
    let mut server = Server::with_workspace(Workspace::with_type_libraries(catalog.clone()));
    let response = server.handle(r#"{"id": 0, "command": "initialize", "args": {}}"#);
    assert!(response.line.contains(r#""ok":true"#), "{}", response.line);

    let info = skills_call(
        &mut server,
        1,
        json!({"command_id": "workspace.info", "input": {"workspace_path": project}}),
    );
    assert_eq!(info["data"]["error_count"], 0, "{info:#}");
    assert!(
        info["data"]["projects"][0]
            .get("unavailable_libraries")
            .is_none()
    );
    let diagnostics = skills_call(
        &mut server,
        2,
        json!({"command_id": "diag.get_diagnostics", "input": {"workspace_path": project, "all": true}}),
    );
    assert_eq!(diagnostics["data"]["error_count"], 0, "{diagnostics:#}");
    let resolves = catalog.0.load(Ordering::Relaxed);
    let references = skills_call(
        &mut server,
        3,
        json!({
            "command_id": "nav.find_references",
            "input": {"workspace_path": project, "symbol": "Stock.ReadLimit"},
        }),
    );
    assert_eq!(references["ok"], true, "{references:#}");
    assert_eq!(references["transport"]["workspace"], "warm");
    assert_eq!(
        catalog.0.load(Ordering::Relaxed),
        resolves,
        "navigation must reuse the semantic model built for editor diagnostics"
    );
    let symbol = skills_call(
        &mut server,
        4,
        json!({
            "command_id": "nav.find_symbol",
            "input": {"workspace_path": project, "file_path": "Stock.bas", "line": 4, "column": 18},
        }),
    );
    assert_eq!(symbol["ok"], true, "{symbol:#}");
    assert_eq!(symbol["data"]["external"], true, "{symbol:#}");
    assert_eq!(symbol["data"]["name"], "stockLimit", "{symbol:#}");

    let workbook = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../calcvba-office/tests/formats/FormsWorkbook.xlsm");
    let office_info = skills_call(
        &mut server,
        5,
        json!({"command_id": "workspace.info", "input": {"workspace_path": workbook}}),
    );
    let unavailable = office_info["data"]["projects"][0]["unavailable_libraries"]
        .as_array()
        .unwrap();
    assert!(!unavailable.contains(&json!("Excel")), "{office_info:#}");
}

#[test]
fn skills_call_reads_and_shows_paths_from_the_clients_folder() {
    let mut server = initialized();
    let examples = orders().parent().unwrap().to_path_buf();
    let read = skills_call(
        &mut server,
        1,
        json!({
            "command_id": "ctx.read_window",
            "input": {"workspace_path": "Orders", "file_path": "Orders/Pricing.bas", "line_count": 3},
            "cwd": examples,
        }),
    );
    assert_eq!(read["ok"], json!(true), "{read}");
    assert_eq!(read["data"]["file"], json!("Orders/Pricing.bas"), "{read}");
    let info = skills_call(
        &mut server,
        2,
        json!({"command_id": "workspace.info", "input": {"workspace_path": "Orders"}, "cwd": examples}),
    );
    assert_eq!(
        info["data"]["workspace"],
        json!("Orders/Orders.basproj"),
        "{info}"
    );
    assert_eq!(info["transport"]["workspace"], json!("warm"), "{info}");
    let refused = server.handle(
        &json!({"id": 3, "command": "skills.call", "args": {"command_id": "workspace.info", "cwd": "relative"}})
            .to_string(),
    );
    assert!(refused.line.contains("invalid_args"), "{}", refused.line);
}

#[test]
fn a_second_vbacli_call_reuses_the_service_the_first_started() {
    let config = config("reuse");
    let input = json!({"workspace_path": orders()});
    // Each router is one vbacli process.
    let first = Router::new(Ok(config.clone()), "cli").run("workspace.info", &input);
    assert_eq!(first["ok"], json!(true), "{first}");
    assert_eq!(first["transport"]["mode"], json!("service"), "{first}");
    assert_eq!(first["transport"]["workspace"], json!("cold"), "{first}");
    let second = Router::new(Ok(config.clone()), "cli").run("workspace.info", &input);
    assert_eq!(second["transport"]["mode"], json!("service"), "{second}");
    assert_eq!(second["transport"]["workspace"], json!("warm"), "{second}");
    assert_eq!(second["data"], first["data"]);
    // A command that needs no workspace stays in process.
    let listed = Router::new(Ok(config.clone()), "cli").run("list-commands", &json!({}));
    assert_eq!(listed["transport"]["mode"], json!("cli"), "{listed}");
    assert!(Router::new(Ok(config), "cli").stop_service());
}

#[test]
fn without_a_service_vbacli_runs_in_process_and_says_why() {
    let mut config = config("missing");
    config.exe = config.lock.with_file_name("no-such-calcvba-service");
    let input = json!({"workspace_path": orders()});
    let envelope = Router::new(Ok(config), "cli").run("workspace.info", &input);
    assert_eq!(envelope["ok"], json!(true), "{envelope}");
    assert_eq!(envelope["transport"]["mode"], json!("cli"), "{envelope}");
    assert!(
        envelope["transport"]["fallback"]
            .as_str()
            .unwrap()
            .contains("no-such-calcvba-service"),
        "{envelope}"
    );
    let off =
        Router::new(Err("CALCVBA_SERVICE is off".into()), "cli").run("workspace.info", &input);
    assert_eq!(off["ok"], json!(true), "{off}");
    assert_eq!(
        off["transport"]["fallback"],
        json!("CALCVBA_SERVICE is off"),
        "{off}"
    );
}

#[test]
fn the_mcp_calls_through_the_service_and_keeps_its_connection() {
    let config = config("mcp");
    let mut router = Router::new(Ok(config), "mcp");
    let mut call = |id: u64| {
        let request = json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {
            "name": "vba_outline", "arguments": {"module": "Order", "workspace_path": orders()}}});
        let response = calcvba_skills::mcp::handle(&mut router, &request).unwrap();
        let text = response["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string();
        serde_json::from_str::<Value>(&text).unwrap()
    };
    let first = call(1);
    assert_eq!(first["ok"], json!(true), "{first}");
    assert_eq!(first["transport"]["mode"], json!("service"), "{first}");
    assert_eq!(first["transport"]["workspace"], json!("cold"), "{first}");
    let second = call(2);
    assert_eq!(second["transport"]["workspace"], json!("warm"), "{second}");
    assert!(router.stop_service());
}

#[test]
fn a_started_service_exits_when_idle() {
    let dir = scratch("idle");
    let endpoint = endpoint(&dir, "idle");
    let mut child = Command::new(env!("CARGO_BIN_EXE_calcvba-service"))
        .args(["--listen", &endpoint, "--idle-exit", "1"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("calcvba-service --idle-exit 1 still runs");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success(), "{status}");
    if cfg!(unix) {
        assert!(!Path::new(&endpoint).exists(), "the socket is left behind");
    }
}

/// The SKILL.md flow's edits through the service: a rename, an error put in
/// and found, then fixed with the file's hash. Each call is a new router,
/// as each vbacli call is a new process.
#[test]
fn the_skill_flow_edits_through_the_service() {
    let config = config("flow");
    let dir = config.lock.parent().unwrap().join("Orders");
    std::fs::create_dir_all(&dir).unwrap();
    for entry in std::fs::read_dir(orders()).unwrap() {
        let path = entry.unwrap().path();
        std::fs::copy(&path, dir.join(path.file_name().unwrap())).unwrap();
    }
    let call = |id: &str, mut input: Value| {
        input["workspace_path"] = json!(dir);
        let envelope = Router::new(Ok(config.clone()), "cli").run(id, &input);
        assert_eq!(envelope["ok"], json!(true), "{id}: {envelope}");
        assert_eq!(
            envelope["transport"]["mode"],
            json!("service"),
            "{id}: {envelope}"
        );
        envelope["data"].clone()
    };
    let renamed = call(
        "edit.rename_symbol",
        json!({"symbol": "Pricing.LinePrice", "new_name": "LineAmount", "apply": true}),
    );
    assert_eq!(renamed["applied"], json!(true), "{renamed}");
    assert_eq!(renamed["new_errors"], json!([]), "{renamed}");
    let order = std::fs::read_to_string(dir.join("Order.cls")).unwrap();
    assert!(order.contains("LineAmount(quantity, unitPrice)"), "{order}");

    let edit = |sha: &Value, old: &str, new: &str| {
        call(
            "edit.transaction",
            json!({"operations": [{"kind": "replace_text", "file_path": "Order",
                "old_text": old, "new_text": new, "expected_sha256": sha}]}),
        )
    };
    let window = call(
        "ctx.read_window",
        json!({"file_path": "Order.cls", "start_line": 23, "end_line": 27}),
    );
    let broken = edit(&window["sha256"], "WithVat(mNet)", "WithVatt(mNet)");
    assert_eq!(
        broken["new_errors"].as_array().unwrap().len(),
        1,
        "{broken}"
    );
    let diagnostics = call("diag.get_diagnostics", json!({}));
    assert_eq!(
        diagnostics["diagnostics"][0]["line"],
        json!(25),
        "{diagnostics}"
    );
    let window = call(
        "ctx.read_window",
        json!({"file_path": "Order.cls", "start_line": 23, "end_line": 27}),
    );
    let fixed = edit(&window["sha256"], "WithVatt(mNet)", "WithVat(mNet)");
    assert_eq!(fixed["new_errors"], json!([]), "{fixed}");
    let diagnostics = call("diag.get_diagnostics", json!({}));
    assert_eq!(diagnostics["diagnostics"], json!([]), "{diagnostics}");
    assert!(Router::new(Ok(config), "cli").stop_service());
}

const SHARED_MODULE1: &str = "Attribute VB_Name = \"Module1\"\r
Option Explicit\r
Public Function Base() As Long\r
    Base = 1\r
End Function\r
";

const SHARED_MODULE2: &str = "Attribute VB_Name = \"Module2\"\r
Option Explicit\r
Private Function Helper() As Long\r
    Helper = 2\r
End Function\r
Public Function UseHelper() As Long\r
    UseHelper = Helper() + Base()\r
End Function\r
";

fn request(server: &mut Server, id: u64, command: &str, args: Value) -> Value {
    let request = json!({"id": id, "command": command, "args": args});
    let response: Value = serde_json::from_str(&server.handle(&request.to_string()).line).unwrap();
    assert_eq!(response["ok"], json!(true), "{command}: {response}");
    response
}

// cvr1 finding 24: a vbacli call on a project the service has open works on
// the service's snapshot, the IDE's unsaved text included; it writes only
// modules whose text is saved, and the service then holds what it wrote.
#[test]
fn vbacli_works_on_the_snapshot_of_a_project_the_service_has_open() {
    let dir = scratch("shared");
    std::fs::write(dir.join("Module1.bas"), SHARED_MODULE1).unwrap();
    std::fs::write(dir.join("Module2.bas"), SHARED_MODULE2).unwrap();
    let project = dir.join("Shared.basproj");
    std::fs::write(
        &project,
        "<Project><PropertyGroup><ProjectName>Shared</ProjectName><OutputType>Library</OutputType>\
         </PropertyGroup><ItemGroup><Module Include=\"Module1.bas\"/><Module Include=\"Module2.bas\"/>\
         </ItemGroup></Project>",
    )
    .unwrap();
    let mut server = initialized();
    request(&mut server, 1, "workspace.open", json!({"path": project}));
    // The IDE's unsaved edit: a new function, and an undeclared name.
    let edited = format!(
        "{SHARED_MODULE1}Public Function Added() As Long\r\n    Added = Base() + missing\r\nEnd Function\r\n"
    );
    request(
        &mut server,
        2,
        "module.set_text",
        json!({"module": "Module1", "text": edited}),
    );

    let found = skills_call(
        &mut server,
        3,
        json!({"command_id": "nav.find_symbol", "input": {"workspace_path": project, "symbol": "Module1.Added"}}),
    );
    assert_eq!(found["ok"], json!(true), "{found}");
    assert_eq!(found["transport"]["workspace"], json!("shared"), "{found}");
    let diagnostics = skills_call(
        &mut server,
        4,
        json!({"command_id": "diag.get_diagnostics", "input": {"workspace_path": project}}),
    );
    let first = &diagnostics["data"]["diagnostics"][0];
    assert_eq!(first["module"], json!("Module1"), "{diagnostics}");
    assert_eq!(first["line"], json!(7), "{diagnostics}");

    // A write to a module with unsaved changes is refused; nothing changes.
    let refused = skills_call(
        &mut server,
        5,
        json!({"command_id": "edit.rename_symbol", "input": {"workspace_path": project,
            "symbol": "Module1.Base", "new_name": "Root", "apply": true}}),
    );
    assert_eq!(refused["ok"], json!(false), "{refused}");
    assert_eq!(
        refused["errors"][0]["code"],
        json!("unsaved_changes"),
        "{refused}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("Module1.bas")).unwrap(),
        SHARED_MODULE1
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("Module2.bas")).unwrap(),
        SHARED_MODULE2
    );

    // A saved module is written, and the service holds the written text;
    // the IDE's unsaved text stays.
    let before = request(&mut server, 6, "ping", json!({}))["snapshot"].clone();
    let renamed = skills_call(
        &mut server,
        7,
        json!({"command_id": "edit.rename_symbol", "input": {"workspace_path": project,
            "symbol": "Module2.Helper", "new_name": "Assist", "apply": true}}),
    );
    assert_eq!(renamed["ok"], json!(true), "{renamed}");
    let written = std::fs::read_to_string(dir.join("Module2.bas")).unwrap();
    assert_eq!(
        written,
        SHARED_MODULE2
            .replace("Function Helper()", "Function Assist()")
            .replace("Helper = 2", "Assist = 2")
            .replace("Helper() +", "Assist() +")
    );
    let text = request(&mut server, 8, "module.text", json!({"module": "Module2"}));
    assert_eq!(text["data"]["text"], json!(written));
    assert_ne!(text["snapshot"], before);
    let text = request(&mut server, 9, "module.text", json!({"module": "Module1"}));
    assert_eq!(text["data"]["text"], json!(edited));
    let again = skills_call(
        &mut server,
        10,
        json!({"command_id": "nav.find_symbol", "input": {"workspace_path": project, "symbol": "Module2.Assist"}}),
    );
    assert_eq!(again["ok"], json!(true), "{again}");
    assert_eq!(again["transport"]["workspace"], json!("shared"), "{again}");
}

// cvr1 finding 24: a rename through vbacli renames the uses in an open
// project that references the target, as the service's rename does.
#[test]
fn a_shared_rename_also_renames_the_uses_in_projects_that_reference_the_target() {
    let dir = scratch("shared-referrer");
    std::fs::create_dir_all(dir.join("Lib")).unwrap();
    std::fs::create_dir_all(dir.join("App")).unwrap();
    let lib_code = "Attribute VB_Name = \"LibCode\"\r\nPublic Function Twice(ByVal x As Long) As Long\r\n    Twice = 2 * x\r\nEnd Function\r\n";
    let app_code =
        "Attribute VB_Name = \"AppCode\"\r\nSub Main()\r\n    Debug.Print Twice(3)\r\nEnd Sub\r\n";
    std::fs::write(dir.join("Lib/LibCode.bas"), lib_code).unwrap();
    std::fs::write(dir.join("App/AppCode.bas"), app_code).unwrap();
    let lib = dir.join("Lib/Lib.basproj");
    std::fs::write(
        &lib,
        "<Project><PropertyGroup><ProjectName>Lib</ProjectName><OutputType>Library</OutputType>\
         </PropertyGroup><ItemGroup><Module Include=\"LibCode.bas\"/></ItemGroup></Project>",
    )
    .unwrap();
    let app = dir.join("App/App.basproj");
    std::fs::write(
        &app,
        "<Project><PropertyGroup><ProjectName>App</ProjectName><OutputType>Library</OutputType>\
         </PropertyGroup><ItemGroup><ProjectReference Include=\"../Lib/Lib.basproj\"/>\
         <Module Include=\"AppCode.bas\"/></ItemGroup></Project>",
    )
    .unwrap();
    let mut server = initialized();
    request(&mut server, 1, "workspace.open", json!({"path": app}));

    let renamed = skills_call(
        &mut server,
        2,
        json!({"command_id": "edit.rename_symbol", "input": {"workspace_path": lib,
            "symbol": "LibCode.Twice", "new_name": "Double2", "apply": true}}),
    );
    assert_eq!(renamed["ok"], json!(true), "{renamed}");
    assert_eq!(
        renamed["transport"]["workspace"],
        json!("shared"),
        "{renamed}"
    );
    let app_written = app_code.replace("Twice(3)", "Double2(3)");
    assert_eq!(
        std::fs::read_to_string(dir.join("Lib/LibCode.bas")).unwrap(),
        lib_code.replace("Twice", "Double2")
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("App/AppCode.bas")).unwrap(),
        app_written
    );
    let text = request(&mut server, 3, "module.text", json!({"module": "AppCode"}));
    assert_eq!(text["data"]["text"], json!(app_written));
}

/// Two open projects, App (which references Lib) and Lib, that both include `shared/Util.bas`.
fn shared_file_projects(name: &str) -> (PathBuf, PathBuf, PathBuf) {
    let dir = scratch(name);
    for folder in ["shared", "App", "Lib"] {
        std::fs::create_dir_all(dir.join(folder)).unwrap();
    }
    let util = dir.join("shared/Util.bas");
    std::fs::write(&util, SHARED_UTIL).unwrap();
    let lib = dir.join("Lib/Lib.basproj");
    std::fs::write(
        &lib,
        "<Project><PropertyGroup><ProjectName>Lib</ProjectName><OutputType>Library</OutputType>\
         </PropertyGroup><ItemGroup><Module Include=\"../shared/Util.bas\"/></ItemGroup></Project>",
    )
    .unwrap();
    let app = dir.join("App/App.basproj");
    std::fs::write(
        &app,
        "<Project><PropertyGroup><ProjectName>App</ProjectName><OutputType>Library</OutputType>\
         </PropertyGroup><ItemGroup><ProjectReference Include=\"../Lib/Lib.basproj\"/>\
         <Module Include=\"../shared/Util.bas\"/></ItemGroup></Project>",
    )
    .unwrap();
    (app, lib, util)
}

const SHARED_UTIL: &str = "Attribute VB_Name = \"Util\"\r\nPublic Function Base() As Long\r\n    Base = 1\r\nEnd Function\r\n";

fn replace_in(module: &str, new: &str) -> Value {
    json!({"kind": "replace_text", "file_path": module, "old_text": "Base = 1", "new_text": new})
}

// cvr1 0249 finding 5: one physical file behind a module of each of two open
// projects. Different replacements for the two are refused before anything
// is written; equal ones write the file once; and the service holds the
// written text in every module that file backs, edited or not.
#[test]
fn edits_to_one_file_shared_by_two_projects_agree_or_write_nothing() {
    let (app, lib, util) = shared_file_projects("shared-file");
    let mut server = initialized();
    request(&mut server, 1, "workspace.open", json!({"path": app}));
    request(&mut server, 2, "workspace.open", json!({"path": lib}));
    let text_of = |server: &mut Server, id: u64, project: &str| {
        request(
            server,
            id,
            "module.text",
            json!({"project": project, "module": "Util"}),
        )["data"]["text"]
            .clone()
    };

    let refused = skills_call(
        &mut server,
        3,
        json!({"command_id": "edit.transaction", "input": {"workspace_path": app,
            "operations": [replace_in("App.Util", "Base = 2"), replace_in("Lib.Util", "Base = 3")]}}),
    );
    assert_eq!(refused["ok"], json!(false), "{refused}");
    assert_eq!(
        refused["errors"][0]["code"],
        json!("conflicting_edits"),
        "{refused}"
    );
    assert_eq!(std::fs::read_to_string(&util).unwrap(), SHARED_UTIL);
    assert_eq!(text_of(&mut server, 4, "App"), json!(SHARED_UTIL));
    assert_eq!(text_of(&mut server, 5, "Lib"), json!(SHARED_UTIL));

    let agreed = skills_call(
        &mut server,
        6,
        json!({"command_id": "edit.transaction", "input": {"workspace_path": app,
            "operations": [replace_in("App.Util", "Base=2"), replace_in("Lib.Util", "Base=2")]}}),
    );
    assert_eq!(agreed["ok"], json!(true), "{agreed}");
    let two = SHARED_UTIL.replace("Base = 1", "Base = 2");
    assert_eq!(std::fs::read_to_string(&util).unwrap(), two);
    assert_eq!(text_of(&mut server, 7, "App"), json!(two));
    assert_eq!(text_of(&mut server, 8, "Lib"), json!(two));

    // An edit to one of them is the other's text too.
    let one = skills_call(
        &mut server,
        9,
        json!({"command_id": "edit.transaction", "input": {"workspace_path": app,
            "operations": [{"kind": "replace_text", "file_path": "App.Util", "old_text": "Base = 2", "new_text": "Base = 4"}]}}),
    );
    assert_eq!(one["ok"], json!(true), "{one}");
    let four = SHARED_UTIL.replace("Base = 1", "Base = 4");
    assert_eq!(std::fs::read_to_string(&util).unwrap(), four);
    assert_eq!(text_of(&mut server, 10, "App"), json!(four));
    assert_eq!(text_of(&mut server, 11, "Lib"), json!(four));
    let mut modules: Vec<&str> = one["data"]["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["module"].as_str().unwrap())
        .collect();
    modules.sort();
    assert_eq!(modules, ["App.Util", "Lib.Util"], "{one}");

    // The other project's unsaved text in that file is not written over.
    request(
        &mut server,
        12,
        "module.set_text",
        json!({"project": "Lib", "module": "Util", "text": four.replace("Base = 4", "Base = 5")}),
    );
    let unsaved = skills_call(
        &mut server,
        13,
        json!({"command_id": "edit.transaction", "input": {"workspace_path": app,
            "operations": [{"kind": "replace_text", "file_path": "App.Util", "old_text": "Base = 4", "new_text": "Base = 6"}]}}),
    );
    assert_eq!(unsaved["ok"], json!(false), "{unsaved}");
    assert_eq!(
        unsaved["errors"][0]["code"],
        json!("unsaved_changes"),
        "{unsaved}"
    );
    assert_eq!(std::fs::read_to_string(&util).unwrap(), four);
}

// cvr1 0249 findings 5 and 8: an IDE's save (`module.save`) of a module
// whose file backs a module of another open project follows vbacli's rule:
// the other module takes the saved text (and the saving IDE hears of it);
// different unsaved text there refuses the save, and nothing is written.
#[test]
fn a_save_to_a_file_two_projects_share_gives_both_the_text_or_writes_nothing() {
    let (app, lib, util) = shared_file_projects("shared-save");
    let mut server = Server::new();
    let hello = r#"{"id": 0, "command": "initialize", "args": {"events": ["module_text"]}}"#;
    assert!(server.handle(hello).line.contains(r#""ok":true"#));
    request(&mut server, 1, "workspace.open", json!({"path": app}));
    request(&mut server, 2, "workspace.open", json!({"path": lib}));
    let text_of = |server: &mut Server, module: &str| {
        request(server, 0, "module.text", json!({"module": module}))["data"].clone()
    };
    let version = text_of(&mut server, "Lib.Util")["version"]
        .as_i64()
        .unwrap();

    let mine = SHARED_UTIL.replace("Base = 1", "Base = 2");
    request(
        &mut server,
        3,
        "module.set_text",
        json!({"module": "App.Util", "text": mine}),
    );
    assert!(server.events().is_empty());
    request(&mut server, 4, "module.save", json!({"module": "App.Util"}));
    assert_eq!(std::fs::read_to_string(&util).unwrap(), mine);
    let lib_util = text_of(&mut server, "Lib.Util");
    assert_eq!(lib_util["text"], json!(mine), "{lib_util}");
    assert!(
        lib_util["version"].as_i64().unwrap() > version,
        "{lib_util}"
    );
    let events: Vec<Value> = server
        .events()
        .iter()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["data"]["project"], json!("Lib"), "{events:?}");
    assert_eq!(events[0]["data"]["text"], json!(mine), "{events:?}");

    // Unsaved text of its own in Lib.Util: App.Util's save is refused.
    let theirs = SHARED_UTIL.replace("Base = 1", "Base = 3");
    request(
        &mut server,
        5,
        "module.set_text",
        json!({"module": "Lib.Util", "text": theirs}),
    );
    let again = SHARED_UTIL.replace("Base = 1", "Base = 4");
    request(
        &mut server,
        6,
        "module.set_text",
        json!({"module": "App.Util", "text": again}),
    );
    let refused: Value = serde_json::from_str(
        &server
            .handle(
                &json!({"id": 7, "command": "module.save", "args": {"module": "App.Util"}})
                    .to_string(),
            )
            .line,
    )
    .unwrap();
    assert_eq!(refused["ok"], json!(false), "{refused}");
    assert_eq!(
        refused["errors"][0]["code"],
        json!("conflicting_edits"),
        "{refused}"
    );
    assert_eq!(std::fs::read_to_string(&util).unwrap(), mine);
    assert_eq!(text_of(&mut server, "Lib.Util")["text"], json!(theirs));

    // When the two agree, the save writes, and either module saves again.
    request(
        &mut server,
        8,
        "module.set_text",
        json!({"module": "App.Util", "text": theirs}),
    );
    request(&mut server, 9, "module.save", json!({"module": "App.Util"}));
    assert_eq!(std::fs::read_to_string(&util).unwrap(), theirs);
    request(
        &mut server,
        10,
        "module.save",
        json!({"module": "Lib.Util"}),
    );
    assert_eq!(std::fs::read_to_string(&util).unwrap(), theirs);
}

// cvr1 06:00 finding 2: App includes Util through a symlink, Lib includes the
// file itself. A save or an edit through the link writes the file the link
// names and leaves the link a link, so both projects (and a fresh open of
// Lib) read the same text from disk.
#[cfg(unix)]
#[test]
fn a_save_or_edit_through_a_symlink_include_writes_the_file_it_names() {
    let (app, lib, util) = shared_file_projects("shared-symlink");
    let link = app.with_file_name("Util.bas");
    std::os::unix::fs::symlink(&util, &link).unwrap();
    std::fs::write(
        &app,
        "<Project><PropertyGroup><ProjectName>App</ProjectName><OutputType>Library</OutputType>\
         </PropertyGroup><ItemGroup><ProjectReference Include=\"../Lib/Lib.basproj\"/>\
         <Module Include=\"Util.bas\"/></ItemGroup></Project>",
    )
    .unwrap();
    let is_link = |path: &Path| {
        std::fs::symlink_metadata(path)
            .unwrap()
            .file_type()
            .is_symlink()
    };
    let lib_text_on_open = |text: &str| {
        let mut fresh = initialized();
        request(&mut fresh, 1, "workspace.open", json!({"path": lib}));
        let read = request(&mut fresh, 2, "module.text", json!({"module": "Lib.Util"}));
        assert_eq!(read["data"]["text"], json!(text), "{read}");
    };
    let mut server = initialized();
    request(&mut server, 1, "workspace.open", json!({"path": app}));
    request(&mut server, 2, "workspace.open", json!({"path": lib}));

    let saved = SHARED_UTIL.replace("Base = 1", "Base = 2");
    request(
        &mut server,
        3,
        "module.set_text",
        json!({"module": "App.Util", "text": saved}),
    );
    request(&mut server, 4, "module.save", json!({"module": "App.Util"}));
    assert!(is_link(&link), "the save replaced the link with a file");
    assert_eq!(std::fs::read_to_string(&util).unwrap(), saved);
    let lib_util = request(&mut server, 5, "module.text", json!({"module": "Lib.Util"}));
    assert_eq!(lib_util["data"]["text"], json!(saved), "{lib_util}");
    lib_text_on_open(&saved);

    let edited = skills_call(
        &mut server,
        6,
        json!({"command_id": "edit.transaction", "input": {"workspace_path": app,
            "operations": [{"kind": "replace_text", "file_path": "App.Util", "old_text": "Base = 2", "new_text": "Base = 7"}]}}),
    );
    assert_eq!(edited["ok"], json!(true), "{edited}");
    let seven = SHARED_UTIL.replace("Base = 1", "Base = 7");
    assert!(is_link(&link), "the edit replaced the link with a file");
    assert_eq!(std::fs::read_to_string(&util).unwrap(), seven);
    lib_text_on_open(&seven);
    // Lib's own save then finds the file as the service last wrote it.
    request(&mut server, 7, "module.save", json!({"module": "Lib.Util"}));
    assert!(is_link(&link));
}

// cvr1 12:19 finding 4: Lib includes Util.bas, App a link to it, and Lib's
// save writes the file through Lib's path. A checkout retargets App's link to
// Other.bas, which holds the same bytes, after the save found the modules the
// file backs and while it waits for the write lock. App no longer reads the
// file: the save writes nothing (`path_changed`), and App keeps its text and
// saved digest instead of taking Lib's. Before, the save succeeded and App
// held Lib's text and digest for a file it no longer read.
#[cfg(unix)]
#[test]
fn a_save_while_another_projects_link_to_the_file_is_retargeted_writes_nothing() {
    let (app, lib, util) = shared_file_projects("alias-retarget");
    let link = app.with_file_name("Util.bas");
    std::os::unix::fs::symlink(&util, &link).unwrap();
    let other = util.with_file_name("Other.bas");
    std::fs::write(&other, SHARED_UTIL).unwrap();
    std::fs::write(
        &app,
        "<Project><PropertyGroup><ProjectName>App</ProjectName><OutputType>Library</OutputType>\
         </PropertyGroup><ItemGroup><ProjectReference Include=\"../Lib/Lib.basproj\"/>\
         <Module Include=\"Util.bas\"/></ItemGroup></Project>",
    )
    .unwrap();
    let mut server = initialized();
    request(&mut server, 1, "workspace.open", json!({"path": app}));
    request(&mut server, 2, "workspace.open", json!({"path": lib}));
    let saved = SHARED_UTIL.replace("Base = 1", "Base = 2");
    request(
        &mut server,
        3,
        "module.set_text",
        json!({"module": "Lib.Util", "text": saved}),
    );
    // Another writer holds the lock; the link moves while the save waits for it.
    let (held, holding) = std::sync::mpsc::channel();
    let checkout = {
        let (link, other) = (link.clone(), other.clone());
        std::thread::spawn(move || {
            let lock = calcvba_skills::commands::WriteLock::acquire().unwrap();
            held.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(300));
            std::fs::remove_file(&link).unwrap();
            std::os::unix::fs::symlink(&other, &link).unwrap();
            drop(lock);
        })
    };
    holding.recv().unwrap();
    let reply: Value = serde_json::from_str(
        &server
            .handle(
                &json!({"id": 4, "command": "module.save", "args": {"module": "Lib.Util"}})
                    .to_string(),
            )
            .line,
    )
    .unwrap();
    checkout.join().unwrap();
    assert_eq!(reply["ok"], json!(false), "{reply}");
    assert_eq!(reply["errors"][0]["code"], json!("path_changed"), "{reply}");
    assert_eq!(std::fs::read_to_string(&util).unwrap(), SHARED_UTIL);
    assert_eq!(std::fs::read_to_string(&other).unwrap(), SHARED_UTIL);
    let app_util = request(&mut server, 5, "module.text", json!({"module": "App.Util"}));
    assert_eq!(app_util["data"]["text"], json!(SHARED_UTIL), "{app_util}");
    // Saved again with the link where it now is, Lib's save writes Util.bas and
    // leaves App, which reads Other.bas, as it is.
    request(&mut server, 6, "module.save", json!({"module": "Lib.Util"}));
    assert_eq!(std::fs::read_to_string(&util).unwrap(), saved);
    assert_eq!(std::fs::read_to_string(&other).unwrap(), SHARED_UTIL);
    let app_util = request(&mut server, 7, "module.text", json!({"module": "App.Util"}));
    assert_eq!(app_util["data"]["text"], json!(SHARED_UTIL), "{app_util}");
}

// cvr1 12:19 finding 4, vbacli's edits: an edit to Lib's Util writes the file
// once for every module it backs, App's through its link among them. The link
// moves to Other.bas while the edit waits for the write lock: nothing is
// written (`path_changed`), whichever module's path the write went through.
#[cfg(unix)]
#[test]
fn an_edit_while_another_projects_link_to_the_file_is_retargeted_writes_nothing() {
    for (tag, edited) in [
        ("alias-edit-lib", "Lib.Util"),
        ("alias-edit-app", "App.Util"),
    ] {
        let (app, lib, util) = shared_file_projects(tag);
        let link = app.with_file_name("Util.bas");
        std::os::unix::fs::symlink(&util, &link).unwrap();
        let other = util.with_file_name("Other.bas");
        std::fs::write(&other, SHARED_UTIL).unwrap();
        std::fs::write(
            &app,
            "<Project><PropertyGroup><ProjectName>App</ProjectName><OutputType>Library</OutputType>\
             </PropertyGroup><ItemGroup><ProjectReference Include=\"../Lib/Lib.basproj\"/>\
             <Module Include=\"Util.bas\"/></ItemGroup></Project>",
        )
        .unwrap();
        let mut server = initialized();
        request(&mut server, 1, "workspace.open", json!({"path": app}));
        request(&mut server, 2, "workspace.open", json!({"path": lib}));
        let (held, holding) = std::sync::mpsc::channel();
        let checkout = {
            let (link, other) = (link.clone(), other.clone());
            std::thread::spawn(move || {
                let lock = calcvba_skills::commands::WriteLock::acquire().unwrap();
                held.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(300));
                std::fs::remove_file(&link).unwrap();
                std::os::unix::fs::symlink(&other, &link).unwrap();
                drop(lock);
            })
        };
        holding.recv().unwrap();
        let result = skills_call(
            &mut server,
            3,
            json!({"command_id": "edit.transaction", "input": {"workspace_path": app,
                "operations": [replace_in(edited, "Base = 5")]}}),
        );
        checkout.join().unwrap();
        assert_eq!(result["ok"], json!(false), "{edited}: {result}");
        assert_eq!(
            result["errors"][0]["code"],
            json!("path_changed"),
            "{edited}: {result}"
        );
        assert_eq!(std::fs::read_to_string(&util).unwrap(), SHARED_UTIL);
        assert_eq!(std::fs::read_to_string(&other).unwrap(), SHARED_UTIL);
    }
}

// cvr1 0249 finding 5: a rename in a file two projects share gives the other
// project the renamed declaration too; where that project still calls the
// old name, the rename adds a compile error there and is refused.
#[test]
fn a_rename_in_a_shared_file_that_breaks_the_other_project_is_refused() {
    let (app, lib, util) = shared_file_projects("shared-file-rename");
    let caller = "Attribute VB_Name = \"LibCode\"\r\nPublic Function Twice() As Long\r\n    Twice = 2 * Util.Base()\r\nEnd Function\r\n";
    std::fs::write(lib.with_file_name("LibCode.bas"), caller).unwrap();
    std::fs::write(
        &lib,
        "<Project><PropertyGroup><ProjectName>Lib</ProjectName><OutputType>Library</OutputType>\
         </PropertyGroup><ItemGroup><Module Include=\"../shared/Util.bas\"/>\
         <Module Include=\"LibCode.bas\"/></ItemGroup></Project>",
    )
    .unwrap();
    let mut server = initialized();
    request(&mut server, 1, "workspace.open", json!({"path": app}));
    let renamed = skills_call(
        &mut server,
        2,
        json!({"command_id": "edit.rename_symbol", "input": {"workspace_path": app,
            "symbol": "App.Util.Base", "new_name": "Root", "apply": true}}),
    );
    assert_eq!(renamed["ok"], json!(false), "{renamed}");
    assert_eq!(
        renamed["errors"][0]["code"],
        json!("rename_refused"),
        "{renamed}"
    );
    assert_eq!(std::fs::read_to_string(&util).unwrap(), SHARED_UTIL);
    let text = request(
        &mut server,
        3,
        "module.text",
        json!({"project": "Lib", "module": "Util"}),
    );
    assert_eq!(text["data"]["text"], json!(SHARED_UTIL));
}

// cvr1 finding 24: the same for an Office file the service has open.
#[test]
fn vbacli_works_on_the_snapshot_of_an_office_file_the_service_has_open() {
    let dir = scratch("shared-office");
    let book = dir.join("FormsWorkbook.xlsm");
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../calcvba-office/tests/formats/FormsWorkbook.xlsm"),
        &book,
    )
    .unwrap();
    let before = std::fs::read(&book).unwrap();
    let mut server = initialized();
    request(&mut server, 1, "workspace.open", json!({"path": book}));
    let saved = request(
        &mut server,
        2,
        "module.text",
        json!({"module": "ExampleForm"}),
    )["data"]["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(saved.contains("Answer = 42"), "{saved}");
    request(
        &mut server,
        3,
        "module.set_text",
        json!({"module": "ExampleForm", "text": saved.replace("Answer = 42", "Answer = 44")}),
    );
    let form = book.join("ExampleForm.frm");
    let replace = |old: &str, new: &str| {
        json!({"command_id": "edit.transaction", "input": {"workspace_path": book, "apply": true,
            "operations": [{"kind": "replace_text", "file_path": form, "old_text": old, "new_text": new}]}})
    };
    let refused = skills_call(&mut server, 4, replace("Answer = 44", "Answer = 45"));
    assert_eq!(
        refused["transport"]["workspace"],
        json!("shared"),
        "{refused}"
    );
    assert_eq!(
        refused["errors"][0]["code"],
        json!("unsaved_changes"),
        "{refused}"
    );
    assert_eq!(std::fs::read(&book).unwrap(), before);

    // Back to the saved text, the module is written into the workbook.
    request(
        &mut server,
        5,
        "module.set_text",
        json!({"module": "ExampleForm", "text": saved}),
    );
    let written = skills_call(&mut server, 6, replace("Answer = 42", "Answer = 43"));
    assert_eq!(written["ok"], json!(true), "{written}");
    assert_ne!(std::fs::read(&book).unwrap(), before);
    let text = request(
        &mut server,
        7,
        "module.text",
        json!({"module": "ExampleForm"}),
    );
    assert!(
        text["data"]["text"]
            .as_str()
            .unwrap()
            .contains("Answer = 43"),
        "{text}"
    );
}

/// `Shared/Shared.basproj` with Module1 and Module2; the project file.
fn shared_project(name: &str) -> PathBuf {
    let dir = scratch(name);
    std::fs::write(dir.join("Module1.bas"), SHARED_MODULE1).unwrap();
    std::fs::write(dir.join("Module2.bas"), SHARED_MODULE2).unwrap();
    let project = dir.join("Shared.basproj");
    std::fs::write(
        &project,
        "<Project><PropertyGroup><ProjectName>Shared</ProjectName><OutputType>Library</OutputType>\
         </PropertyGroup><ItemGroup><Module Include=\"Module1.bas\"/><Module Include=\"Module2.bas\"/>\
         </ItemGroup></Project>",
    )
    .unwrap();
    project
}

/// An IDE's client of `calcvba-service --shared` on stdio, as DNA Kode
/// starts its service process. A thread reads its lines, so a bridge that
/// stops answering fails the test instead of hanging it.
struct Ide {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    lines: std::sync::mpsc::Receiver<String>,
    next: u64,
    /// Event lines `call` skipped.
    skipped: usize,
}

impl Ide {
    fn start(endpoint: &str) -> Self {
        Self::spawn(
            "--shared",
            &[
                ("CALCVBA_SERVICE_ENDPOINT", endpoint),
                ("CALCVBA_SERVICE_IDLE_SECONDS", "60"),
            ],
        )
    }

    /// `calcvba-service <mode>` on stdio with `env` set.
    fn spawn(mode: &str, env: &[(&str, &str)]) -> Self {
        let child = Command::new(env!("CARGO_BIN_EXE_calcvba-service"))
            .arg(mode)
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("start calcvba-service --shared");
        Self::of(child)
    }

    /// The client of a service process started with piped stdin and stdout.
    fn of(mut child: std::process::Child) -> Self {
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            use std::io::BufRead;
            for line in std::io::BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            stdin,
            lines,
            next: 0,
            skipped: 0,
        }
    }

    fn line(&mut self) -> Value {
        let line = self
            .lines
            .recv_timeout(Duration::from_secs(30))
            .expect("a line from calcvba-service --shared within 30 s");
        serde_json::from_str(&line).expect("a JSON line")
    }

    /// The response to `command`; the events before it are skipped.
    fn call(&mut self, command: &str, args: Value) -> Value {
        use std::io::Write;
        self.next += 1;
        let request = json!({"id": self.next, "command": command, "args": args});
        writeln!(self.stdin, "{request}").unwrap();
        self.stdin.flush().unwrap();
        loop {
            let line = self.line();
            if line.get("event").is_none() {
                assert_eq!(line["id"], json!(self.next), "{line}");
                assert_eq!(line["ok"], json!(true), "{command}: {line}");
                return line;
            }
            self.skipped += 1;
        }
    }

    /// The process's exit, within 20 s.
    fn exit(mut self) -> std::process::ExitStatus {
        drop(self.stdin);
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            if Instant::now() > deadline {
                let _ = self.child.kill();
                panic!("calcvba-service --shared did not exit");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

// cvr1 0249 finding 8: DNA Kode starts `calcvba-service --shared` on stdio,
// which finds this user's service as vbacli does (or starts it); so the
// IDE's unsaved edit is what vbacli reads, and the IDE's `shutdown` ends only
// its own connection.
#[test]
fn an_ide_on_the_shared_service_and_vbacli_read_one_workspace() {
    let config = config("ide-agent");
    let project = shared_project("ide-agent-project");
    let mut ide = Ide::start(&config.endpoint);
    let hello = ide.call(
        "initialize",
        json!({"protocol": "1.2", "client": {"name": "dnakode", "version": "test"}, "events": ["diagnostics"]}),
    );
    assert_eq!(hello["data"]["server"]["name"], json!("calcvba-service"));
    ide.call("workspace.open", json!({"path": project}));
    let edited = format!(
        "{SHARED_MODULE1}Public Function Added() As Long\r\n    Added = Base() + 1\r\nEnd Function\r\n"
    );
    ide.call(
        "module.set_text",
        json!({"module": "Module1", "text": edited}),
    );

    // vbacli's client, as a vbacli process runs it.
    let input = json!({"workspace_path": project, "symbol": "Module1.Added"});
    let found = Router::new(Ok(config.clone()), "cli").run("nav.find_symbol", &input);
    assert_eq!(found["ok"], json!(true), "{found}");
    assert_eq!(found["transport"]["mode"], json!("service"), "{found}");
    assert_eq!(found["transport"]["workspace"], json!("shared"), "{found}");

    // The IDE's own work goes on through the bridge.
    let text = ide.call("module.text", json!({"module": "Module1"}));
    assert_eq!(text["data"]["text"], json!(edited));

    // DNA Kode's dispose sends `shutdown`: the bridge answers it and exits,
    // and the service goes on for vbacli.
    let bye = ide.call("shutdown", json!({}));
    assert_eq!(bye["command"], json!("shutdown"), "{bye}");
    assert!(ide.exit().success());
    let info = Router::new(Ok(config.clone()), "cli")
        .run("workspace.info", &json!({"workspace_path": project}));
    assert_eq!(info["ok"], json!(true), "{info}");
    assert_eq!(info["transport"]["mode"], json!("service"), "{info}");
    assert!(Router::new(Ok(config), "cli").stop_service());
}

// dk3, dk4: the service `--shared` starts holds nothing of the process that
// started it but the stdio it was given. DNA Kode (and its test runner) pass
// their own handles down to the bridge: here a pipe at descriptor 9 of the
// bridge, as a test runner's output pipe. Once the bridge has exited the pipe
// is closed, though the service it started runs on; it held the pipe until it
// idled out (900 s), and whoever read it waited that long.
#[cfg(unix)]
#[test]
fn the_service_shared_starts_does_not_hold_what_its_starter_inherited() {
    use std::io::Read;
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;
    let config = config("ide-handles");
    let (mut reader, writer) = std::io::pipe().unwrap();
    let fd = writer.as_raw_fd();
    let mut command = Command::new(env!("CARGO_BIN_EXE_calcvba-service"));
    command
        .arg("--shared")
        .env("CALCVBA_SERVICE_ENDPOINT", &config.endpoint)
        .env("CALCVBA_SERVICE_IDLE_SECONDS", "60")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // SAFETY: the closure runs in the child between fork and exec and only
    // calls dup2, which is async-signal-safe, on a descriptor the test holds.
    unsafe {
        command.pre_exec(move || {
            if libc::dup2(fd, 9) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut ide = Ide::of(command.spawn().expect("start calcvba-service --shared"));
    drop(writer);
    ide.call("initialize", json!({}));
    ide.call("shutdown", json!({}));
    assert!(ide.exit().success());
    let (tx, closed) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut rest = Vec::new();
        let _ = reader.read_to_end(&mut rest);
        let _ = tx.send(());
    });
    let closed = closed.recv_timeout(Duration::from_secs(10)).is_ok();
    assert!(Router::new(Ok(config), "cli").stop_service());
    assert!(
        closed,
        "the service --shared started holds the pipe its starter inherited"
    );
}

// cvr1 06:00 finding 8: an IDE learns from `initialize` whether its edits are
// in the workspace vbacli and the other clients use: `shared` through
// `--shared`; `private` on `--stdio`, and when `--shared` cannot reach the
// service, with `workspace_note` saying why. So an IDE never takes a private
// workspace for the shared one.
#[test]
fn initialize_says_whether_the_ide_shares_the_workspace() {
    let config = config("ide-workspace");
    let mut ide = Ide::start(&config.endpoint);
    let hello = ide.call("initialize", json!({}));
    assert_eq!(hello["data"]["workspace"], json!("shared"), "{hello}");
    assert!(hello["data"].get("workspace_note").is_none(), "{hello}");
    ide.call("shutdown", json!({}));
    assert!(ide.exit().success());
    assert!(Router::new(Ok(config), "cli").stop_service());

    let mut alone = Ide::spawn("--shared", &[("CALCVBA_SERVICE", "off")]);
    let hello = alone.call("initialize", json!({}));
    assert_eq!(hello["data"]["workspace"], json!("private"), "{hello}");
    let note = hello["data"]["workspace_note"].as_str().unwrap_or_default();
    assert!(note.contains("CALCVBA_SERVICE is off"), "{hello}");
    alone.call("shutdown", json!({}));
    assert!(alone.exit().success());

    let mut stdio = Ide::spawn("--stdio", &[]);
    let hello = stdio.call("initialize", json!({}));
    assert_eq!(hello["data"]["workspace"], json!("private"), "{hello}");
    assert!(hello["data"].get("workspace_note").is_none(), "{hello}");
    stdio.call("shutdown", json!({}));
    assert!(stdio.exit().success());
}

// cvr1 0249 finding 8: a project stays open while an IDE that opened it is
// connected. When the last one leaves, the project closes, so its unsaved
// text does not outlive the IDE: vbacli reads the files again.
#[test]
fn an_ides_projects_close_when_the_last_ide_that_opened_them_leaves() {
    let config = config("ide-leaves");
    let project = shared_project("ide-leaves-project");
    let edited = format!(
        "{SHARED_MODULE1}Public Function Added() As Long\r\n    Added = Base() + 1\r\nEnd Function\r\n"
    );
    let mut first = Ide::start(&config.endpoint);
    first.call("initialize", json!({}));
    first.call("workspace.open", json!({"path": project}));
    first.call(
        "module.set_text",
        json!({"module": "Module1", "text": edited}),
    );
    let mut second = Ide::start(&config.endpoint);
    second.call("initialize", json!({}));
    second.call("workspace.open", json!({"path": project}));
    let find = || {
        Router::new(Ok(config.clone()), "cli").run(
            "nav.find_symbol",
            &json!({"workspace_path": project, "symbol": "Module1.Added"}),
        )
    };

    first.call("shutdown", json!({}));
    assert!(first.exit().success());
    let found = find();
    assert_eq!(found["ok"], json!(true), "{found}");
    assert_eq!(found["transport"]["workspace"], json!("shared"), "{found}");

    second.call("shutdown", json!({}));
    assert!(second.exit().success());
    // The service sees the connection end on a thread of its own.
    let deadline = Instant::now() + Duration::from_secs(10);
    let gone = loop {
        let found = find();
        if found["transport"]["workspace"] != json!("shared") || Instant::now() > deadline {
            break found;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(gone["ok"], json!(false), "{gone}");
    assert_eq!(
        gone["errors"][0]["code"],
        json!("symbol_not_found"),
        "{gone}"
    );
    assert_eq!(gone["transport"]["mode"], json!("service"), "{gone}");
    assert!(Router::new(Ok(config), "cli").stop_service());
}

// cvr1 0249 finding 8: DNA Kode runs one bridge per open project, so on the
// shared service an IDE hears only of the projects it opened, not of every
// keystroke in another window's project; and its `workspace.close` lets go
// of a project another IDE still has open instead of closing it under it.
#[test]
fn an_ide_hears_of_its_own_projects_and_a_close_leaves_others_theirs() {
    let config = config("ide-own");
    let project = shared_project("ide-own-project");
    let other_dir = scratch("ide-own-other");
    std::fs::write(
        other_dir.join("Lone.bas"),
        "Attribute VB_Name = \"Lone\"\r\nPublic Function One() As Long\r\n    One = 1\r\nEnd Function\r\n",
    )
    .unwrap();
    let other = other_dir.join("Other.basproj");
    std::fs::write(
        &other,
        "<Project><PropertyGroup><ProjectName>Other</ProjectName><OutputType>Library</OutputType>\
         </PropertyGroup><ItemGroup><Module Include=\"Lone.bas\"/></ItemGroup></Project>",
    )
    .unwrap();
    let mut first = Ide::start(&config.endpoint);
    first.call("initialize", json!({"events": ["module_text"]}));
    first.call("workspace.open", json!({"path": project}));
    let mut second = Ide::start(&config.endpoint);
    second.call("initialize", json!({"events": ["module_text"]}));
    second.call("workspace.open", json!({"path": other}));
    second.call(
        "module.set_text",
        json!({"module": "Other.Lone", "text": "Attribute VB_Name = \"Lone\"\r\nPublic Function One() As Long\r\n    One = 2\r\nEnd Function\r\n"}),
    );
    first.call("ping", json!({}));
    assert_eq!(
        first.skipped, 0,
        "events for a project the IDE did not open"
    );

    // Both have Shared open: an edit in one is an event in the other.
    second.call("workspace.open", json!({"path": project}));
    let edited = SHARED_MODULE1.replace("Base = 1", "Base = 3");
    second.call(
        "module.set_text",
        json!({"module": "Shared.Module1", "text": edited}),
    );
    let event = first.line();
    assert_eq!(event["event"], json!("module_text"), "{event}");
    assert_eq!(event["data"]["module"], json!("Module1"), "{event}");
    assert_eq!(event["data"]["text"], json!(edited), "{event}");

    // The first IDE closes Shared; the second still has it, with its text.
    let closed = first.call("workspace.close", json!({"project": "Shared"}));
    assert_eq!(closed["data"]["closed"], json!(false), "{closed}");
    let text = second.call("module.text", json!({"module": "Shared.Module1"}));
    assert_eq!(text["data"]["text"], json!(edited), "{text}");
    // The last one to close it closes it.
    let closed = second.call("workspace.close", json!({"project": "Shared"}));
    assert_eq!(closed["data"]["closed"], json!(true), "{closed}");
    let status = second.call("workspace.status", json!({}));
    let names: Vec<&Value> = status["data"]["projects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|project| &project["name"])
        .collect();
    assert_eq!(names, [&json!("Other")], "{status}");

    first.call("shutdown", json!({}));
    assert!(first.exit().success());
    second.call("shutdown", json!({}));
    assert!(second.exit().success());
    assert!(Router::new(Ok(config), "cli").stop_service());
}

// 1.8: references one IDE gives a project are the other's too: it hears that
// the project's diagnostics changed, and the project that became referenced
// stays open for it when the first IDE leaves.
#[test]
fn references_one_ide_sets_are_the_other_ides_too() {
    let config = config("ide-references");
    let project = shared_project("ide-references-project");
    let dir = scratch("ide-references-lib");
    std::fs::write(
        dir.join("LibCode.bas"),
        "Attribute VB_Name = \"LibCode\"\r\nPublic Function FromLib() As Long\r\nEnd Function\r\n",
    )
    .unwrap();
    let lib = dir.join("Lib.basproj");
    std::fs::write(
        &lib,
        "<Project><PropertyGroup><ProjectName>Lib</ProjectName><OutputType>Library</OutputType>\
         </PropertyGroup><ItemGroup><Module Include=\"LibCode.bas\"/></ItemGroup></Project>",
    )
    .unwrap();
    let mut first = Ide::start(&config.endpoint);
    first.call("initialize", json!({}));
    first.call("workspace.open", json!({"path": project}));
    let mut second = Ide::start(&config.endpoint);
    second.call("initialize", json!({}));
    second.call("workspace.open", json!({"path": project}));
    let edited = format!(
        "{SHARED_MODULE1}Public Function Uses() As Long\r\n    Uses = Lib.LibCode.FromLib()\r\nEnd Function\r\n"
    );
    second.call(
        "module.set_text",
        json!({"module": "Shared.Module1", "text": edited}),
    );
    let errors = |ide: &mut Ide| {
        let answer = ide.call("diagnostics", json!({"project": "Shared"}));
        answer["data"]["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["severity"] == json!("error"))
            .count()
    };
    assert!(errors(&mut second) > 0);

    let set = first.call(
        "project.set_references",
        json!({"project": "Shared", "references": [{"kind": "project", "include": lib}]}),
    );
    assert_eq!(set["ok"], json!(true), "{set}");
    assert_eq!(errors(&mut second), 0);
    let text = second.call("module.text", json!({"module": "Shared.Module1"}));
    assert_eq!(text["data"]["text"], json!(edited), "{text}");

    first.call("shutdown", json!({}));
    assert!(first.exit().success());
    // The service sees the connection end on a thread of its own.
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(errors(&mut second), 0);
    let closed = second.call("workspace.close", json!({"project": "Lib"}));
    assert_eq!(closed["data"]["closed"], json!(true), "{closed}");

    second.call("shutdown", json!({}));
    assert!(second.exit().success());
    assert!(Router::new(Ok(config), "cli").stop_service());
}

// cvr1 0249 finding 8: a second DNA Kode window that opens a project the
// first has edited reads the module files from disk; so right after its
// `workspace.open` it hears of each module whose text in the service is not
// its file's (the first window's unsaved edit), with that text's version,
// and of no other.
#[test]
fn an_ide_that_opens_a_project_another_ide_edited_hears_its_unsaved_text() {
    let config = config("ide-unsaved");
    let project = shared_project("ide-unsaved-project");
    let mut first = Ide::start(&config.endpoint);
    first.call("initialize", json!({"events": ["module_text"]}));
    first.call("workspace.open", json!({"path": project}));
    let edited = SHARED_MODULE1.replace("Base = 1", "Base = 3");
    first.call(
        "module.set_text",
        json!({"module": "Shared.Module1", "text": edited}),
    );

    let mut second = Ide::start(&config.endpoint);
    second.call("initialize", json!({"events": ["module_text"]}));
    let opened = second.call("workspace.open", json!({"path": project}));
    let modules = &opened["data"]["projects"][0]["modules"];
    let version = modules
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["name"] == json!("Module1"))
        .map(|m| m["version"].clone())
        .unwrap();
    let event = second.line();
    assert_eq!(event["event"], json!("module_text"), "{event}");
    assert_eq!(event["data"]["project"], json!("Shared"), "{event}");
    assert_eq!(event["data"]["module"], json!("Module1"), "{event}");
    assert_eq!(event["data"]["text"], json!(edited), "{event}");
    assert_eq!(event["data"]["version"], version, "{event}");
    // Module2 is as its file has it: no event for it, nor for the first IDE.
    let skipped = second.skipped;
    second.call("ping", json!({}));
    assert_eq!(
        second.skipped, skipped,
        "events after the module_text event"
    );
    first.call("ping", json!({}));
    assert_eq!(first.skipped, 0, "events for another IDE's open");

    first.call("shutdown", json!({}));
    assert!(first.exit().success());
    second.call("shutdown", json!({}));
    assert!(second.exit().success());
    assert!(Router::new(Ok(config), "cli").stop_service());
}

// cvr1 15:29 finding 7: what another client sees of an edit to a file two
// projects include. With one `module.set_text` and `linked: true` both
// modules' texts come in one snapshot, as events and as answers; with a
// write per module, as a client of a service before 1.5 makes, the observer
// hears of a snapshot with the new text in one project only.
#[test]
fn an_observer_sees_a_linked_edit_in_one_snapshot() {
    let config = config("ide-linked");
    let (app, _, util) = shared_file_projects("ide-linked-projects");
    let mut editor = Ide::start(&config.endpoint);
    editor.call("initialize", json!({"events": ["module_text"]}));
    editor.call("workspace.open", json!({"path": app}));
    let mut observer = Ide::start(&config.endpoint);
    observer.call("initialize", json!({"events": ["module_text"]}));
    observer.call("workspace.open", json!({"path": app}));

    let text = |n: u32| SHARED_UTIL.replace("Base = 1", &format!("Base = {n}"));
    let mut edit = |observer: &mut Ide, text: &str| {
        let made = editor.call(
            "module.set_text",
            json!({"module": "App.Util", "text": text, "linked": true}),
        );
        assert_eq!(editor.skipped, 0, "events for the editor's own edit");
        let heard = [observer.line(), observer.line()];
        let mut projects: Vec<&str> = Vec::new();
        for event in &heard {
            assert_eq!(event["event"], json!("module_text"), "{event}");
            assert_eq!(event["snapshot"], made["snapshot"], "{event}");
            assert_eq!(event["data"]["text"], json!(text), "{event}");
            projects.push(event["data"]["project"].as_str().unwrap());
        }
        projects.sort();
        assert_eq!(projects, ["App", "Lib"]);
        for module in ["App.Util", "Lib.Util"] {
            let answer = observer.call("module.text", json!({"module": module}));
            assert_eq!(answer["snapshot"], made["snapshot"], "{answer}");
            assert_eq!(answer["data"]["text"], json!(text), "{answer}");
        }
    };
    edit(&mut observer, &text(2));
    edit(&mut observer, &text(3));
    // An editor closed without saving: its file's text again.
    edit(&mut observer, &std::fs::read_to_string(&util).unwrap());

    // A write per module: the observer hears of each on its own.
    let mut made = Vec::new();
    for module in ["App.Util", "Lib.Util"] {
        let one = editor.call(
            "module.set_text",
            json!({"module": module, "text": text(4)}),
        );
        made.push(one["snapshot"].clone());
    }
    let heard = [observer.line(), observer.line()];
    assert_eq!(
        heard.map(|event| event["snapshot"].clone()).to_vec(),
        made,
        "an event for each of the two writes"
    );
    assert_ne!(made[0], made[1]);

    editor.call("shutdown", json!({}));
    assert!(editor.exit().success());
    observer.call("shutdown", json!({}));
    assert!(observer.exit().success());
    assert!(Router::new(Ok(config), "cli").stop_service());
}

// cvr1 15:29 finding 7: a file has one text in the workspace. A project
// opened while another client holds unsaved text of a file they both
// include takes that text, not the disk's, and its opener hears of it as of
// the unsaved text in a project already open. Read from disk, its next
// linked edit would have put the disk's text over the other client's.
#[test]
fn a_project_opened_beside_unsaved_text_of_a_file_it_includes_takes_that_text() {
    let config = config("ide-linked-open");
    let (app, lib, util) = shared_file_projects("ide-linked-open-projects");
    let mut first = Ide::start(&config.endpoint);
    first.call("initialize", json!({"events": ["module_text"]}));
    first.call("workspace.open", json!({"path": lib}));
    let unsaved = SHARED_UTIL.replace("Base = 1", "Base = 2");
    first.call(
        "module.set_text",
        json!({"module": "Lib.Util", "text": unsaved, "version": 5, "linked": true}),
    );

    // App, which references Lib and includes Util.bas itself.
    let mut second = Ide::start(&config.endpoint);
    second.call("initialize", json!({"events": ["module_text"]}));
    let opened = second.call("workspace.open", json!({"path": app}));
    let mut heard = Vec::new();
    for _ in 0..2 {
        let event = second.line();
        assert_eq!(event["event"], json!("module_text"), "{event}");
        assert_eq!(event["data"]["module"], json!("Util"), "{event}");
        assert_eq!(event["data"]["text"], json!(unsaved), "{event}");
        assert_eq!(event["data"]["version"], json!(5), "{event}");
        heard.push(event["data"]["project"].as_str().unwrap().to_string());
    }
    heard.sort();
    assert_eq!(heard, ["App", "Lib"]);
    for project in opened["data"]["projects"].as_array().unwrap() {
        assert_eq!(project["modules"][0]["version"], json!(5), "{opened}");
    }
    assert_eq!(first.skipped, 0);

    // The file itself is as it was, and a save from either project writes
    // the one text.
    assert_eq!(std::fs::read_to_string(&util).unwrap(), SHARED_UTIL);
    second.call("module.save", json!({"module": "App.Util"}));
    assert_eq!(std::fs::read_to_string(&util).unwrap(), unsaved);

    first.call("shutdown", json!({}));
    assert!(first.exit().success());
    second.call("shutdown", json!({}));
    assert!(second.exit().success());
    assert!(Router::new(Ok(config), "cli").stop_service());
}

// cvr1 15:29 finding 7: unsaved text a newly opened project takes was made
// from the file as the service read it before, so a file another program
// has changed since refuses its save there too.
#[test]
fn unsaved_text_a_project_opens_with_does_not_save_over_a_changed_file() {
    let (app, lib, util) = shared_file_projects("linked-open-changed");
    let mut server = initialized();
    request(&mut server, 1, "workspace.open", json!({"path": lib}));
    let unsaved = SHARED_UTIL.replace("Base = 1", "Base = 2");
    request(
        &mut server,
        2,
        "module.set_text",
        json!({"module": "Lib.Util", "text": unsaved}),
    );
    let theirs = SHARED_UTIL.replace("Base = 1", "Base = 3");
    std::fs::write(&util, &theirs).unwrap();
    request(&mut server, 3, "workspace.open", json!({"path": app}));
    let text = request(&mut server, 4, "module.text", json!({"module": "App.Util"}));
    assert_eq!(text["data"]["text"], json!(unsaved), "{text}");
    let save = json!({"id": 5, "command": "module.save", "args": {"module": "App.Util"}});
    let refused: Value = serde_json::from_str(&server.handle(&save.to_string()).line).unwrap();
    assert_eq!(
        refused["errors"][0]["code"],
        json!("hash_mismatch"),
        "{refused}"
    );
    assert_eq!(std::fs::read_to_string(&util).unwrap(), theirs);
}

#[test]
fn opening_a_linked_project_refreshes_a_clean_open_copy_and_its_digest() {
    let (app, lib, util) = shared_file_projects("linked-open-clean");
    let mut server = Server::new();
    request(
        &mut server,
        0,
        "initialize",
        json!({"events": ["module_text"]}),
    );
    request(&mut server, 1, "workspace.open", json!({"path": lib}));
    let external = SHARED_UTIL.replace("Base = 1", "Base = 2");
    std::fs::write(&util, &external).unwrap();

    let opened = request(&mut server, 2, "workspace.open", json!({"path": app}));
    let events = server.events();
    assert_eq!(events.len(), 1, "{events:?}");
    let refreshed: Value = serde_json::from_str(&events[0]).unwrap();
    assert_eq!(refreshed["event"], "module_text");
    assert_eq!(refreshed["snapshot"], opened["snapshot"]);
    assert_eq!(refreshed["data"]["project"], "Lib");
    assert_eq!(refreshed["data"]["text"], json!(external));
    for (id, module) in [(3, "Lib.Util"), (4, "App.Util")] {
        let text = request(&mut server, id, "module.text", json!({"module": module}));
        assert_eq!(text["snapshot"], opened["snapshot"]);
        assert_eq!(text["data"]["text"], json!(external), "{module}");
    }
    let edited = external.replace("Base = 2", "Base = 3");
    request(
        &mut server,
        5,
        "module.set_text",
        json!({"module": "Lib.Util", "text": edited, "linked": true}),
    );
    request(&mut server, 6, "module.save", json!({"module": "Lib.Util"}));
    assert_eq!(std::fs::read_to_string(util).unwrap(), edited);
}

#[test]
fn opening_a_linked_project_with_conflicting_dirty_copies_is_atomic() {
    let (app, _, util) = shared_file_projects("linked-open-conflict");
    let mut server = initialized();
    request(&mut server, 1, "workspace.open", json!({"path": app}));
    for (id, module, value) in [(2, "Lib.Util", 2), (3, "App.Util", 3)] {
        let edited = SHARED_UTIL.replace("Base = 1", &format!("Base = {value}"));
        request(
            &mut server,
            id,
            "module.set_text",
            json!({"module": module, "text": edited}),
        );
    }
    let before = server.workspace().snapshot();
    let other = app.with_file_name("Other.basproj");
    std::fs::write(
        &other,
        r#"<Project><PropertyGroup><ProjectName>Other</ProjectName><OutputType>Library</OutputType></PropertyGroup><ItemGroup><Module Include="../shared/Util.bas"/></ItemGroup></Project>"#,
    )
    .unwrap();
    let open = json!({"id": 4, "command": "workspace.open", "args": {"path": other}});
    let response: Value = serde_json::from_str(&server.handle(&open.to_string()).line).unwrap();
    assert_eq!(
        response["errors"][0]["code"], "conflicting_edits",
        "{response}"
    );
    assert_eq!(response["snapshot"], before);
    assert_eq!(server.workspace().projects().len(), 2);
    assert_eq!(std::fs::read_to_string(util).unwrap(), SHARED_UTIL);
}

// cvr1 0249 finding 8: an IDE on the shared service that asks for
// `module_text` events hears of the text vbacli writes to a module it has
// open, at once, and not of its own edits.
#[test]
fn an_ide_hears_of_the_text_vbacli_writes() {
    let config = config("ide-hears");
    let project = shared_project("ide-hears-project");
    let mut ide = Ide::start(&config.endpoint);
    let hello = ide.call("initialize", json!({"events": ["module_text"]}));
    assert_eq!(hello["data"]["events"], json!(["module_text"]), "{hello}");
    ide.call("workspace.open", json!({"path": project}));
    // The IDE's own edit makes no event for it.
    let edited = SHARED_MODULE1.replace("Base = 1", "Base = 3");
    ide.call(
        "module.set_text",
        json!({"module": "Module1", "text": edited}),
    );
    ide.call(
        "module.set_text",
        json!({"module": "Module1", "text": SHARED_MODULE1}),
    );
    assert_eq!(ide.skipped, 0, "events for the IDE's own edits");

    let renamed = Router::new(Ok(config.clone()), "cli").run(
        "edit.rename_symbol",
        &json!({"workspace_path": project, "symbol": "Module2.Helper", "new_name": "Assist", "apply": true}),
    );
    assert_eq!(renamed["ok"], json!(true), "{renamed}");
    let written = std::fs::read_to_string(project.with_file_name("Module2.bas")).unwrap();
    let event = ide.line();
    assert_eq!(event["event"], json!("module_text"), "{event}");
    assert_eq!(event["data"]["project"], json!("Shared"), "{event}");
    assert_eq!(event["data"]["module"], json!("Module2"), "{event}");
    assert_eq!(event["data"]["text"], json!(written), "{event}");
    // Nothing else came: the next line is the next response.
    let skipped = ide.skipped;
    let pong = ide.call("ping", json!({}));
    assert_eq!(pong["command"], json!("ping"));
    assert_eq!(ide.skipped, skipped, "events after the module_text event");
    ide.call("shutdown", json!({}));
    assert!(ide.exit().success());
    assert!(Router::new(Ok(config), "cli").stop_service());
}
