#![allow(dead_code)]

use std::path::{Path, PathBuf};

use calcvba_skills::Sessions;
use serde_json::Value;

/// The sample project in `examples/skills/Orders`.
pub fn sample() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/skills/Orders")
        .canonicalize()
        .unwrap()
}

/// A fresh copy of the sample project, for tests that edit files.
pub fn sample_copy(name: &str) -> PathBuf {
    let dir = scratch(name);
    for entry in std::fs::read_dir(sample()).unwrap() {
        let path = entry.unwrap().path();
        std::fs::copy(&path, dir.join(path.file_name().unwrap())).unwrap();
    }
    dir
}

/// An empty scratch folder unique to this test process and `name`.
pub fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("vbacli-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

/// Run a command on `workspace` and return its envelope.
pub fn run(sessions: &mut Sessions, workspace: &Path, id: &str, mut input: Value) -> Value {
    input["workspace_path"] = Value::String(workspace.to_string_lossy().to_string());
    calcvba_skills::run(sessions, id, &input, "test")
}

/// The envelope's data, asserting it is ok.
pub fn ok(envelope: Value) -> Value {
    assert_eq!(envelope["ok"], Value::Bool(true), "{envelope:#}");
    envelope["data"].clone()
}

/// The envelope's first error code, asserting it failed.
pub fn error_code(envelope: &Value) -> String {
    assert_eq!(envelope["ok"], Value::Bool(false), "{envelope:#}");
    envelope["errors"][0]["code"].as_str().unwrap().to_string()
}

pub fn file_name(value: &Value) -> String {
    Path::new(value.as_str().unwrap())
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_string()
}
