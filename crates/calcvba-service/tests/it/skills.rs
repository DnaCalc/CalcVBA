//! vbacli's commands through the service: `skills.call` in process, and
//! vbacli's router finding, starting and reusing a service process.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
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
    struct HostCatalog;

    impl TypeLibResolver for HostCatalog {
        fn resolve(&self, request: &TypeLibResolveRequest) -> Option<TypeLibMetadataBlob> {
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
                constants: vec![TypeLibConstantMetadata {
                    owner: "InventoryNumbers".into(),
                    name: "stockLimit".into(),
                    value: ComDefaultValue::Int(42),
                }],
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
    let mut server = Server::with_workspace(Workspace::with_type_libraries(Arc::new(HostCatalog)));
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
    let symbol = skills_call(
        &mut server,
        2,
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
        3,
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
    assert!(
        second["timings"]["load_ms"].as_f64().unwrap()
            < first["timings"]["load_ms"].as_f64().unwrap(),
        "{first}\n{second}"
    );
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
