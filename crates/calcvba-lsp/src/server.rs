//! The language server: an editor's requests answered with the service's
//! commands, and the service's events passed on to the editor.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant, SystemTime};

use serde_json::{Value, json};

use crate::backend::Service;
use crate::convert::{self, TOKEN_TYPES};
use crate::documents::{
    Document, ModuleName, ProjectName, apply_changes, edit_between, line_lengths, offset_at,
    utf16_len,
};
use crate::{Incoming, framing, uri};

/// LSP's error codes used here.
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const NOT_INITIALIZED: i64 = -32002;
const REQUEST_FAILED: i64 = -32803;

/// How far above a file its project file is looked for, when the editor has no
/// folder open.
const PARENTS: usize = 4;
/// How long to wait before looking again for a project file that is new.
const LOOK_AGAIN: Duration = Duration::from_secs(1);
/// The most names a search over the workspace answers.
const SYMBOL_LIMIT: usize = 500;

/// Why a request has no answer.
struct Failure {
    code: i64,
    message: String,
    /// The service's own code.
    service: String,
}

type Answer = Result<Value, Failure>;

fn failed(message: impl Into<String>) -> Failure {
    Failure {
        code: REQUEST_FAILED,
        message: message.into(),
        service: String::new(),
    }
}

/// A module of a project this server opened.
struct Module {
    name: ModuleName,
    /// What its document is known by (see [`document_key`]); `None` for a
    /// module with no file.
    document: Option<String>,
}

pub(crate) struct Server {
    out: Box<dyn Write>,
    service: Service,
    incoming: Receiver<Incoming>,
    /// What came while an answer of the service was awaited.
    waiting: VecDeque<Incoming>,
    next_id: u64,
    initialized: bool,
    shutdown: bool,
    service_gone: bool,
    can_apply_edits: bool,
    can_watch_files: bool,
    /// The folders whose changed files the editor reports.
    watched: Vec<PathBuf>,
    /// When the folders of the files in no project were last looked through.
    looked: Option<Instant>,
    folders: Vec<PathBuf>,
    /// The documents the editor has open.
    documents: HashMap<String, Document>,
    /// Documents with edits the service does not have yet.
    unsent: BTreeSet<String>,
    /// Every module of the open projects, by [`ModuleName::key`].
    modules: HashMap<String, Module>,
    /// The projects made for one file each ([`Self::open_alone`]), by [`ProjectName::key`].
    alone: HashSet<String>,
    /// The file each open project was read from, by [`ProjectName::key`].
    project_paths: HashMap<String, String>,
    /// The project files opened or tried, with the project each gave.
    project_files: HashMap<PathBuf, Option<ProjectName>>,
    /// Each of those files as it was when it was read.
    project_stamps: HashMap<PathBuf, Option<Stamp>>,
    /// Modules whose text another client changed and no file has.
    changed_elsewhere: HashSet<String>,
    /// Diagnostics by [`ProjectName::key`], then by document.
    diagnostics: HashMap<String, HashMap<String, Vec<Value>>>,
}

/// What a document is known by: its file's real path, or its URI when it is no
/// file.
fn document_key(uri: &str) -> String {
    match uri::to_path(uri) {
        Some(path) => path_key(&path),
        None => uri.to_string(),
    }
}

fn path_key(path: &Path) -> String {
    let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    real.to_string_lossy().into_owned()
}

/// When a file was last written, and its length.
type Stamp = (SystemTime, u64);

fn stamp(path: &Path) -> Option<Stamp> {
    let file = std::fs::metadata(path).ok()?;
    Some((file.modified().ok()?, file.len()))
}

fn is_project_file(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("basproj") || e.eq_ignore_ascii_case("vbp"))
}

impl Server {
    pub(crate) fn new(
        out: Box<dyn Write>,
        service: Service,
        incoming: Receiver<Incoming>,
    ) -> Server {
        Server {
            out,
            service,
            incoming,
            waiting: VecDeque::new(),
            next_id: 0,
            initialized: false,
            shutdown: false,
            service_gone: false,
            can_apply_edits: false,
            can_watch_files: false,
            watched: Vec::new(),
            looked: None,
            folders: Vec::new(),
            documents: HashMap::new(),
            unsent: BTreeSet::new(),
            modules: HashMap::new(),
            alone: HashSet::new(),
            project_paths: HashMap::new(),
            project_files: HashMap::new(),
            project_stamps: HashMap::new(),
            changed_elsewhere: HashSet::new(),
            diagnostics: HashMap::new(),
        }
    }

    pub(crate) fn run(mut self) -> i32 {
        loop {
            if self.service_gone {
                eprintln!("calcvba-cli lsp: calcvba-service closed the connection");
                return 1;
            }
            let next = match self.waiting.pop_front() {
                Some(next) => next,
                // Edits go to the service once nothing more is waiting: a burst
                // of typing is analysed once.
                None if !self.unsent.is_empty() => match self.incoming.try_recv() {
                    Ok(next) => next,
                    Err(TryRecvError::Empty) => {
                        self.send_edits();
                        continue;
                    }
                    Err(TryRecvError::Disconnected) => return 1,
                },
                None => match self.incoming.recv() {
                    Ok(next) => next,
                    Err(_) => return 1,
                },
            };
            match next {
                Incoming::Editor(message) => {
                    if message["method"] == "exit" {
                        return i32::from(!self.shutdown);
                    }
                    self.editor_message(&message);
                }
                Incoming::EditorClosed => return i32::from(!self.shutdown),
                Incoming::EditorBroken(error) => {
                    eprintln!("calcvba-cli lsp: {error}");
                    return 1;
                }
                Incoming::Service(line) => {
                    if let Ok(event) = serde_json::from_str::<Value>(&line) {
                        self.service_event(&event);
                    }
                }
                Incoming::ServiceClosed => self.service_gone = true,
            }
        }
    }

    // ---- The two connections ---------------------------------------------

    fn write(&mut self, message: &Value) {
        // An editor that is gone is seen when its stream ends.
        let _ = framing::write(&mut self.out, message);
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.write(&json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    fn request_editor(&mut self, method: &str, params: Value) {
        self.next_id += 1;
        let id = format!("calcvba-{}", self.next_id);
        self.write(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
    }

    fn warn(&mut self, message: &str) {
        self.notify("window/showMessage", json!({"type": 2, "message": message}));
    }

    /// One command of the service, answered with its `data`.
    fn call(&mut self, command: &str, args: Value) -> Answer {
        self.call_with_snapshot(command, args).map(|(data, _)| data)
    }

    fn call_with_snapshot(&mut self, command: &str, args: Value) -> Result<(Value, u64), Failure> {
        let gone = || failed("calcvba-service closed the connection");
        if self.service_gone {
            return Err(gone());
        }
        self.next_id += 1;
        let id = self.next_id;
        let request = json!({"id": id, "command": command, "args": args});
        if !self.service.send(&request.to_string()) {
            self.service_gone = true;
            return Err(gone());
        }
        let mut reply = loop {
            match self.incoming.recv() {
                Ok(Incoming::Service(line)) => {
                    let Ok(value) = serde_json::from_str::<Value>(&line) else {
                        continue;
                    };
                    if value["id"] == json!(id) {
                        break value;
                    }
                    self.waiting.push_back(Incoming::Service(line));
                }
                Ok(Incoming::ServiceClosed) | Err(_) => {
                    self.service_gone = true;
                    return Err(gone());
                }
                Ok(other) => self.waiting.push_back(other),
            }
        };
        if reply["ok"] == true {
            let snapshot = reply["snapshot"].as_u64().unwrap_or(0);
            return Ok((reply["data"].take(), snapshot));
        }
        let error = &reply["errors"][0];
        Err(Failure {
            code: REQUEST_FAILED,
            message: error["message"]
                .as_str()
                .unwrap_or("the service gave no reason")
                .to_string(),
            service: error["code"].as_str().unwrap_or("").to_string(),
        })
    }

    // ---- The editor's messages ---------------------------------------------

    fn editor_message(&mut self, message: &Value) {
        let Some(method) = message["method"].as_str() else {
            // The answer to a request of ours.
            if message["result"]["applied"] == false {
                self.warn("The editor did not take in a change made to this module elsewhere. The next edit here replaces that change.");
            }
            return;
        };
        let params = &message["params"];
        let Some(id) = message.get("id") else {
            if self.initialized {
                self.notification(method, params);
            }
            return;
        };
        let answer = match method {
            "initialize" if !self.initialized => self.initialize(params),
            _ if !self.initialized => Err(Failure {
                code: NOT_INITIALIZED,
                ..failed("the first request is `initialize`")
            }),
            "initialize" => Err(Failure {
                code: INVALID_REQUEST,
                ..failed("already initialized")
            }),
            "shutdown" => {
                self.shutdown = true;
                Ok(Value::Null)
            }
            _ => {
                self.look_at_project_files();
                self.send_edits();
                self.request(method, params)
            }
        };
        let reply = match answer {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err(e) => {
                json!({"jsonrpc": "2.0", "id": id, "error": {"code": e.code, "message": e.message}})
            }
        };
        self.write(&reply);
    }

    fn initialize(&mut self, params: &Value) -> Answer {
        // The commands used here came with 1.5; a later 1.x service has them all.
        let service = self.call(
            "initialize",
            json!({
                "protocol": "1.8",
                "client": {"name": "calcvba-lsp", "version": env!("CARGO_PKG_VERSION")},
                "position_encoding": "utf-16",
                "events": ["diagnostics", "module_text"],
                "same_project_names": true,
            }),
        )?;
        self.initialized = true;
        if let Some(note) = service["workspace_note"].as_str() {
            self.notify("window/logMessage", json!({"type": 3, "message": note}));
        }
        let workspace = &params["capabilities"]["workspace"];
        self.can_apply_edits = workspace["applyEdit"] == true;
        self.can_watch_files = workspace["didChangeWatchedFiles"]["dynamicRegistration"] == true;
        self.folders = params["workspaceFolders"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|folder| folder["uri"].as_str())
            .chain(params["rootUri"].as_str())
            .filter_map(uri::to_path)
            .collect();
        self.folders.dedup();
        if self.can_watch_files {
            self.watched = self.folders.iter().map(|f| real_path(f)).collect();
        }
        Ok(json!({
            "serverInfo": {"name": "calcvba-lsp", "version": env!("CARGO_PKG_VERSION")},
            "capabilities": {
                "positionEncoding": "utf-16",
                "textDocumentSync": {"openClose": true, "change": 2, "save": true},
                "completionProvider": {"triggerCharacters": ["."]},
                "hoverProvider": true,
                "signatureHelpProvider": {"triggerCharacters": ["(", ","]},
                "definitionProvider": true,
                "referencesProvider": true,
                "documentHighlightProvider": true,
                "documentSymbolProvider": true,
                "workspaceSymbolProvider": true,
                "renameProvider": {"prepareProvider": true},
                "documentFormattingProvider": true,
                "documentRangeFormattingProvider": true,
                "documentOnTypeFormattingProvider": {"firstTriggerCharacter": "\n"},
                "semanticTokensProvider": {
                    "legend": {"tokenTypes": TOKEN_TYPES, "tokenModifiers": []},
                    "full": true,
                },
            },
        }))
    }

    fn notification(&mut self, method: &str, params: &Value) {
        let document = &params["textDocument"];
        let key = document["uri"].as_str().map(document_key);
        if key.is_some() {
            self.look_at_project_files();
        }
        match (method, key) {
            ("initialized", _) => self.start_workspace(),
            ("textDocument/didOpen", Some(key)) => self.did_open(&key, document),
            ("textDocument/didChange", Some(key)) => {
                let Some(open) = self.documents.get_mut(&key) else {
                    return;
                };
                if let Some(changes) = params["contentChanges"].as_array() {
                    apply_changes(&mut open.text, changes);
                }
                open.version = document["version"].as_i64().unwrap_or(open.version);
                self.unsent.insert(key);
            }
            ("textDocument/didSave", Some(key)) => {
                self.send_edits();
                if let Some(open) = self.documents.get_mut(&key) {
                    open.revert.clone_from(&open.text);
                    if let Some(module) = &open.module {
                        self.changed_elsewhere.remove(&module.key());
                    }
                }
            }
            ("textDocument/didClose", Some(key)) => self.did_close(&key),
            ("workspace/didChangeWatchedFiles", _) => {
                let changes = params["changes"].as_array().cloned().unwrap_or_default();
                for path in changes
                    .iter()
                    .filter_map(|change| change["uri"].as_str().and_then(uri::to_path))
                {
                    self.file_changed(&path);
                }
            }
            _ => {}
        }
    }

    fn start_workspace(&mut self) {
        if self.can_watch_files {
            self.request_editor(
                "client/registerCapability",
                json!({"registrations": [{
                    "id": "calcvba-files",
                    "method": "workspace/didChangeWatchedFiles",
                    "registerOptions": {
                        "watchers": [{"globPattern": "**/*.{bas,cls,frm,basproj,vbp}"}],
                    },
                }]}),
            );
        }
        for folder in self.folders.clone() {
            self.open_projects_in(&folder);
        }
    }

    // ---- Projects and modules ------------------------------------------------

    /// Open the project files in `folder` that were not tried before.
    fn open_projects_in(&mut self, folder: &Path) {
        let Ok(entries) = std::fs::read_dir(real_path(folder)) else {
            return;
        };
        let mut files: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .filter(|path| is_project_file(path))
            .collect();
        files.sort();
        for file in files {
            if !self.project_files.contains_key(&file) {
                self.open_project(&file);
            }
        }
    }

    fn open_project(&mut self, file: &Path) {
        self.project_files.insert(file.to_path_buf(), None);
        self.project_stamps.insert(file.to_path_buf(), stamp(file));
        match self.call("workspace.open", json!({"path": file.to_string_lossy()})) {
            Ok(data) => {
                self.learn_projects(&data);
                let project = data["projects"]
                    .as_array()
                    .and_then(|all| all.last())
                    .and_then(|project| ProjectName::of(project, "name"));
                self.project_files.insert(file.to_path_buf(), project);
            }
            Err(error) => {
                let file = file.display().to_string();
                let file = file.replace(r"\\?\UNC\", r"\\").replace(r"\\?\", "");
                self.warn(&format!("Cannot open {file}: {}", error.message));
            }
        }
    }

    fn learn_projects(&mut self, data: &Value) {
        for project in data["projects"].as_array().into_iter().flatten() {
            if let (Some(name), Some(path)) =
                (ProjectName::of(project, "name"), project["path"].as_str())
            {
                self.project_paths.insert(name.key(), path.to_string());
            }
            for info in project["modules"].as_array().into_iter().flatten() {
                self.learn_module(info, None);
            }
        }
    }

    /// Note a `ModuleInfo`; `document` names the document of a module that has
    /// no file.
    fn learn_module(&mut self, info: &Value, document: Option<&str>) {
        let Some(name) = ModuleName::of(info, "name") else {
            return;
        };
        let document = document
            .map(str::to_string)
            .or_else(|| info["file"].as_str().map(|file| path_key(Path::new(file))));
        self.modules.insert(name.key(), Module { name, document });
    }

    /// The module a document is. A file two projects include is a module of
    /// each: the first by its name, then by its project's file. Both stay when
    /// a project is read again; its id does not. A project made for the file
    /// alone comes after any that includes it.
    fn module_of(&self, key: &str) -> Option<ModuleName> {
        self.modules
            .values()
            .filter(|m| m.document.as_deref() == Some(key))
            .min_by_key(|m| {
                let project = m.name.project.key();
                let path = self.project_paths.get(&project);
                let alone = self.alone.contains(&project);
                (alone, m.name.qualified().to_lowercase(), path, project)
            })
            .map(|m| m.name.clone())
    }

    /// The document of a module, by the project and module a result names.
    fn document_of(&self, at: &Value) -> Option<String> {
        let name = ModuleName::of(at, "module")?;
        self.modules.get(&name.key())?.document.clone()
    }

    /// The URI of a document: the editor's own when it is open.
    fn uri_of(&self, key: &str) -> String {
        match self.documents.get(key) {
            Some(open) => open.uri.clone(),
            None if Path::new(key).is_absolute() => uri::from_path(Path::new(key)),
            None => key.to_string(),
        }
    }

    /// The module of a file in a project that includes it, not one made for
    /// the file alone.
    fn included_module(&self, key: &str) -> Option<ModuleName> {
        self.module_of(key)
            .filter(|module| !self.alone.contains(&module.project.key()))
    }

    /// Find the module of a file: in the open projects, or in a project file
    /// beside it or above it.
    fn find_module(&mut self, key: &str) -> Option<ModuleName> {
        if let Some(module) = self.included_module(key) {
            return Some(module);
        }
        let path = Path::new(key);
        if !path.is_absolute() {
            return None;
        }
        let folders: Vec<PathBuf> = self.folders.iter().map(|f| real_path(f)).collect();
        let top = folders.iter().find(|folder| path.starts_with(folder));
        for (level, folder) in path.ancestors().skip(1).enumerate() {
            if top.is_none() && level > PARENTS {
                break;
            }
            self.open_projects_in(folder);
            if let Some(module) = self.included_module(key) {
                return Some(module);
            }
            if top.is_some_and(|top| folder == top) {
                break;
            }
        }
        None
    }

    /// A project of its own for a file no project includes, with Excel's
    /// object model.
    fn open_alone(&mut self, key: &str, text: &str) -> Option<ModuleName> {
        let path = Path::new(key);
        let extension = path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase());
        let kind = match extension.as_deref() {
            Some("cls") => "class",
            Some("frm") => "form",
            _ => "standard",
        };
        let name = text
            .lines()
            .find_map(|line| line.trim().strip_prefix("Attribute VB_Name = \""))
            .and_then(|rest| rest.split('"').next())
            .filter(|name| !name.is_empty())
            .unwrap_or("Module1")
            .to_string();
        self.next_id += 1;
        // No other program's project has this name.
        let project = format!("File_{}_{}", std::process::id(), self.next_id);
        let opened = self.call(
            "workspace.open_inline",
            json!({"project": {
                "name": project,
                "modules": [{"name": name, "kind": kind, "text": text}],
            }}),
        );
        let mut args = match opened {
            Ok(data) => {
                self.learn_module(&data["projects"][0]["modules"][0], Some(key));
                let project = ProjectName::of(&data["projects"][0], "name")?;
                self.alone.insert(project.key());
                project.args()
            }
            Err(error) => {
                self.warn(&format!("Cannot read this file: {}", error.message));
                return None;
            }
        };
        args["references"] = json!([
            {"kind": "type_library", "include": "Excel", "guid": "00020813-0000-0000-C000-000000000046"},
            {"kind": "type_library", "include": "Office", "guid": "2DF8D04C-5BFA-101B-BDE5-00AA0044DE52"},
        ]);
        let excel = self.call("project.set_references", args);
        if let Err(error) = excel {
            eprintln!(
                "calcvba-cli lsp: no Excel object model: {}: {}",
                error.service, error.message
            );
        }
        self.module_of(key)
    }

    fn close_project(&mut self, project: &ProjectName) {
        let _ = self.call("workspace.close", project.args());
        let key = project.key();
        self.modules.retain(|_, m| m.name.project.key() != key);
        self.project_paths.remove(&key);
        self.alone.remove(&key);
    }

    // ---- Documents ---------------------------------------------------------

    fn did_open(&mut self, key: &str, document: &Value) {
        let text = document["text"].as_str().unwrap_or("").to_string();
        if document["uri"]
            .as_str()
            .and_then(uri::to_path)
            .is_some_and(|path| is_project_file(&path))
        {
            return;
        }
        let mut open = Document {
            uri: document["uri"].as_str().unwrap_or("").to_string(),
            version: document["version"].as_i64().unwrap_or(0),
            sent: text.clone(),
            revert: text.clone(),
            text,
            snapshot: 0,
            module: self.find_module(key),
            own_project: None,
        };
        let Some(module) = open.module.clone() else {
            open.module = self.open_alone(key, &open.text);
            open.own_project = open.module.as_ref().map(|m| m.project.clone());
            self.documents.insert(key.to_string(), open);
            return;
        };
        // The events of the project's opening say whose text the service has.
        self.take_service_events();
        let current = self
            .call("module.text", module.args())
            .ok()
            .and_then(|data| data["text"].as_str().map(str::to_string));
        let Some(current) = current else {
            self.documents.insert(key.to_string(), open);
            return;
        };
        let elsewhere = self.changed_elsewhere.contains(&module.key());
        let differs = current != open.text;
        open.revert = if elsewhere {
            current.clone()
        } else {
            std::fs::read_to_string(key).unwrap_or_else(|_| current.clone())
        };
        open.sent.clone_from(&current);
        self.documents.insert(key.to_string(), open);
        if differs && elsewhere {
            self.give_text(key, &current);
        } else if differs {
            self.unsent.insert(key.to_string());
        }
        self.publish(key);
    }

    fn did_close(&mut self, key: &str) {
        self.send_edits();
        let Some(open) = self.documents.remove(key) else {
            return;
        };
        if let Some(project) = open.own_project {
            self.close_project(&project);
        } else if let Some(module) = open.module
            && open.revert != open.text
        {
            // Closed without saving: its edits are gone.
            let mut args = module.args();
            args["text"] = json!(open.revert);
            args["linked"] = json!(true);
            let _ = self.call("module.set_text", args);
        }
    }

    /// Give the service the edits it does not have.
    fn send_edits(&mut self) {
        for key in std::mem::take(&mut self.unsent) {
            let Some(open) = self.documents.get_mut(&key) else {
                continue;
            };
            let Some(module) = open.module.clone() else {
                continue;
            };
            if open.text == open.sent {
                continue;
            }
            open.sent.clone_from(&open.text);
            let mut args = module.args();
            args["text"] = json!(open.text);
            args["version"] = json!(open.version);
            args["linked"] = json!(true);
            match self.call_with_snapshot("module.set_text", args) {
                Ok((_, snapshot)) => {
                    if let Some(open) = self.documents.get_mut(&key) {
                        open.snapshot = snapshot;
                    }
                    self.changed_elsewhere.remove(&module.key());
                }
                Err(error) => self.warn(&format!(
                    "An edit of {} did not reach the compiler: {}",
                    module.module, error.message
                )),
            }
        }
    }

    /// Put another client's text into the editor's document.
    fn give_text(&mut self, key: &str, text: &str) {
        let Some(open) = self.documents.get(key) else {
            return;
        };
        if !self.can_apply_edits {
            self.warn("This module was changed elsewhere, and this editor does not let a language server change a document. The next edit here replaces that change.");
            return;
        }
        let edit = json!({
            "label": "Change made elsewhere",
            "edit": {"documentChanges": [{
                "textDocument": {"uri": open.uri, "version": open.version},
                "edits": [edit_between(&open.text, text)],
            }]},
        });
        self.request_editor("workspace/applyEdit", edit);
    }

    /// An editor that does not watch files (Neovim on Linux) does not say that
    /// a project file changed, not even when it saved the file itself: it has
    /// no language for it. Nor does one that does, of a file outside the
    /// folders it has open. So look before each thing it asks or tells.
    fn look_at_project_files(&mut self) {
        let mut changed: Vec<PathBuf> = self
            .project_files
            .keys()
            .filter(|file| !self.is_watched(file))
            .filter(|file| self.project_stamps.get(*file) != Some(&stamp(file)))
            .cloned()
            .collect();
        changed.sort();
        for file in changed {
            self.file_changed(&file);
        }
        if self.looked.is_none_or(|at| at.elapsed() >= LOOK_AGAIN)
            && self
                .documents
                .iter()
                .any(|(key, open)| open.own_project.is_some() && !self.is_watched(Path::new(key)))
        {
            self.look_for_new_projects();
            self.looked = Some(Instant::now());
        }
    }

    fn is_watched(&self, file: &Path) -> bool {
        self.watched.iter().any(|folder| file.starts_with(folder))
    }

    /// Look for a new project file that includes an open file of no project,
    /// where opening the file looked.
    fn look_for_new_projects(&mut self) {
        let mut alone: Vec<String> = self
            .documents
            .iter()
            .filter(|(_, open)| open.own_project.is_some())
            .map(|(key, _)| key.clone())
            .collect();
        alone.sort();
        let mut found = false;
        for key in alone {
            found |= self.find_module(&key).is_some();
        }
        if found {
            self.find_modules_again();
        }
    }

    /// A file changed on disk, by a program other than the editor.
    fn file_changed(&mut self, path: &Path) {
        if is_project_file(path) {
            // As `open_projects_in` names it, also when it is gone.
            let path = match (path.parent(), path.file_name()) {
                (Some(folder), Some(name)) => real_path(folder).join(name),
                _ => path.to_path_buf(),
            };
            let Some(known) = self.project_files.remove(&path) else {
                self.look_for_new_projects();
                return;
            };
            if let Some(project) = known {
                self.close_project(&project);
            }
            if path.exists() {
                self.open_project(&path);
            }
            self.find_modules_again();
            return;
        }
        let key = path_key(path);
        // An open document's text is the editor's to change.
        if self.documents.contains_key(&key) {
            return;
        }
        let Some(module) = self.module_of(&key) else {
            return;
        };
        if self.changed_elsewhere.contains(&module.key()) {
            return;
        }
        if let Ok(text) = std::fs::read_to_string(path) {
            let mut args = module.args();
            args["text"] = json!(text);
            args["linked"] = json!(true);
            let _ = self.call("module.set_text", args);
        }
    }

    /// After a project was read again: its open documents have modules anew,
    /// with the editor's text.
    fn find_modules_again(&mut self) {
        let keys: Vec<String> = self.documents.keys().cloned().collect();
        for key in keys {
            self.find_module_again(key);
        }
    }

    fn find_module_again(&mut self, key: String) {
        let Some(module) = self.module_of(&key) else {
            self.leave_project(&key);
            return;
        };
        let current = self
            .call("module.text", module.args())
            .ok()
            .and_then(|data| data["text"].as_str().map(str::to_string));
        let Some(open) = self.documents.get_mut(&key) else {
            return;
        };
        let alone = open.own_project.take_if(|own| *own != module.project);
        open.module = Some(module);
        if let Some(current) = current {
            open.sent = current;
            self.unsent.insert(key);
        }
        if let Some(project) = alone {
            self.close_project(&project);
        }
    }

    /// An open document whose project no longer includes it, or is gone, is
    /// checked by itself, as one opened then is.
    fn leave_project(&mut self, key: &str) {
        let Some(text) = self
            .documents
            .get(key)
            .filter(|open| open.module.is_some())
            .map(|open| open.text.clone())
        else {
            return;
        };
        let module = self.open_alone(key, &text);
        if let Some(open) = self.documents.get_mut(key) {
            open.own_project = module.as_ref().map(|m| m.project.clone());
            open.module = module;
            open.sent = text;
        }
    }

    // ---- The service's events ------------------------------------------------

    /// Take in the events that came with the answers so far.
    fn take_service_events(&mut self) {
        let waiting = std::mem::take(&mut self.waiting);
        for next in waiting {
            match next {
                Incoming::Service(line) => {
                    if let Ok(event) = serde_json::from_str::<Value>(&line) {
                        self.service_event(&event);
                    }
                }
                other => self.waiting.push_back(other),
            }
        }
    }

    fn service_event(&mut self, event: &Value) {
        let data = &event["data"];
        match event["event"].as_str() {
            Some("diagnostics") => self.take_diagnostics(data),
            Some("module_text") => {
                self.text_changed(data, event["snapshot"].as_u64().unwrap_or(0));
            }
            _ => {}
        }
    }

    /// Another client changed a module.
    fn text_changed(&mut self, data: &Value, snapshot: u64) {
        let Some(name) = ModuleName::of(data, "module") else {
            return;
        };
        if data["removed"] == true {
            self.modules.remove(&name.key());
            self.changed_elsewhere.remove(&name.key());
            let open = self
                .documents
                .iter()
                .find(|(_, open)| open.module.as_ref() == Some(&name))
                .map(|(key, _)| key.clone());
            if let Some(key) = open {
                self.find_module_again(key);
            }
            return;
        }
        if let Some(previous) = data["previous_module"].as_str() {
            let old = ModuleName {
                project: name.project.clone(),
                module: previous.to_string(),
            };
            if let Some(mut known) = self.modules.remove(&old.key()) {
                known.name = name.clone();
                for open in self.documents.values_mut() {
                    if open.module.as_ref() == Some(&old) {
                        open.module = Some(name.clone());
                    }
                }
                self.modules.insert(name.key(), known);
            }
        }
        if !self.modules.contains_key(&name.key()) {
            // A module another client added.
            if let Ok(status) = self.call("workspace.status", json!({})) {
                let added = status["projects"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .flat_map(|p| p["modules"].as_array().into_iter().flatten())
                    .find(|m| ModuleName::of(m, "name").as_ref() == Some(&name));
                if let Some(added) = added {
                    self.learn_module(added, None);
                }
            }
        }
        let Some(text) = data["text"].as_str() else {
            return;
        };
        let document = self
            .modules
            .get(&name.key())
            .and_then(|m| m.document.clone());
        let Some(key) = document else { return };
        let Some(open) = self.documents.get_mut(&key) else {
            self.changed_elsewhere.insert(name.key());
            return;
        };
        // An edit made here since has replaced it.
        if snapshot < open.snapshot {
            return;
        }
        self.changed_elsewhere.insert(name.key());
        let Some(open) = self.documents.get_mut(&key) else {
            return;
        };
        open.sent = text.to_string();
        open.revert = text.to_string();
        if open.text != text {
            self.give_text(&key, text);
        }
    }

    fn take_diagnostics(&mut self, data: &Value) {
        let Some(project) = ProjectName::of(data, "project") else {
            return;
        };
        let mut found: HashMap<String, Vec<Value>> = HashMap::new();
        for diagnostic in data["diagnostics"].as_array().into_iter().flatten() {
            let Some(document) = self.document_of(diagnostic) else {
                continue;
            };
            found.entry(document).or_default().push(json!({
                "range": convert::range(&diagnostic["range"]),
                "severity": match diagnostic["severity"].as_str() {
                    Some("warning") => 2,
                    Some("info" | "information" | "note") => 3,
                    _ => 1,
                },
                "code": diagnostic["code"],
                "source": "vba",
                "message": diagnostic["message"],
            }));
        }
        let mut changed: BTreeSet<String> = found.keys().cloned().collect();
        let before = self.diagnostics.insert(project.key(), found);
        changed.extend(before.into_iter().flat_map(HashMap::into_keys));
        for document in changed {
            self.publish(&document);
        }
    }

    /// Send a document's diagnostics: those of every project that includes it.
    fn publish(&mut self, key: &str) {
        let mut all: Vec<Value> = Vec::new();
        for diagnostic in self
            .diagnostics
            .values()
            .filter_map(|found| found.get(key))
            .flatten()
        {
            if !all.contains(diagnostic) {
                all.push(diagnostic.clone());
            }
        }
        let uri = self.uri_of(key);
        self.notify(
            "textDocument/publishDiagnostics",
            json!({"uri": uri, "diagnostics": all}),
        );
    }

    // ---- Requests --------------------------------------------------------------

    fn request(&mut self, method: &str, params: &Value) -> Answer {
        if method == "workspace/symbol" {
            return self.workspace_symbols(params["query"].as_str().unwrap_or(""));
        }
        let answer = match method {
            "textDocument/completion" => self.completion(params),
            "textDocument/hover" => self.hover(params),
            "textDocument/signatureHelp" => self.signature_help(params),
            "textDocument/definition" => self.definition(params),
            "textDocument/references" => self.references(params),
            "textDocument/documentHighlight" => self.highlights(params),
            "textDocument/documentSymbol" => self.document_symbols(params),
            "textDocument/prepareRename" => self.prepare_rename(params),
            "textDocument/rename" => return self.rename(params),
            "textDocument/formatting" => self.format(params, None),
            "textDocument/rangeFormatting" => {
                let range = &params["range"];
                self.format(params, Some((range["start"].clone(), range["end"].clone())))
            }
            "textDocument/onTypeFormatting" => {
                // The line the caret left: the VBE lists a line then.
                match params["position"]["line"].as_u64() {
                    Some(line) if line > 0 => {
                        let left = json!({"line": line - 1, "character": 0});
                        self.format(params, Some((left.clone(), left)))
                    }
                    _ => Ok(Value::Null),
                }
            }
            "textDocument/semanticTokens/full" => self.semantic_tokens(params),
            _ => Err(Failure {
                code: METHOD_NOT_FOUND,
                ..failed(format!("no method `{method}`"))
            }),
        };
        match answer {
            // Nothing there is an answer, not an error.
            Err(e) if e.service == "symbol_not_found" => Ok(Value::Null),
            answer => answer,
        }
    }

    /// The request's document, and what names its module to the service.
    fn open_document(&self, params: &Value) -> Result<(&Document, Value), Failure> {
        let uri = params["textDocument"]["uri"].as_str().unwrap_or("");
        let open = self
            .documents
            .get(&document_key(uri))
            .ok_or_else(|| failed(format!("{uri} is not open")))?;
        let module = open
            .module
            .as_ref()
            .ok_or_else(|| failed(format!("{uri} is not a VBA module")))?;
        Ok((open, module.args()))
    }

    /// The module and `position` for the service.
    fn place(&self, params: &Value) -> Result<Value, Failure> {
        let (open, mut args) = self.open_document(params)?;
        args["position"] = service_position(&open.text, &params["position"]);
        Ok(args)
    }

    fn completion(&mut self, params: &Value) -> Answer {
        let place = self.place(params)?;
        let data = self.call("completion", place)?;
        let items: Vec<Value> = data["items"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(at, item)| {
                let kind = item["kind"].as_str().unwrap_or("");
                json!({
                    "label": item["label"],
                    "kind": convert::completion_kind(kind),
                    // An editor sorts by label otherwise, and a library's names come last.
                    "sortText": format!("{at:05}"),
                })
            })
            .collect();
        Ok(json!({"isIncomplete": false, "items": items}))
    }

    fn hover(&mut self, params: &Value) -> Answer {
        let place = self.place(params)?;
        let data = self.call("hover", place)?;
        let text = data["text"].as_str().unwrap_or("");
        Ok(json!({
            "contents": {"kind": "markdown", "value": format!("```vb\n{text}\n```")},
            "range": convert::range(&data["range"]),
        }))
    }

    fn signature_help(&mut self, params: &Value) -> Answer {
        let place = self.place(params)?;
        let data = self.call("signature.help", place)?;
        let parameters: Vec<Value> = data["parameters"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|p| json!({"label": p["label"]}))
            .collect();
        Ok(json!({
            "signatures": [{"label": data["label"], "parameters": parameters}],
            "activeSignature": 0,
            "activeParameter": data["active_parameter"],
        }))
    }

    fn location(&self, at: &Value) -> Option<Value> {
        let document = self.document_of(at)?;
        Some(json!({"uri": self.uri_of(&document), "range": convert::range(&at["range"])}))
    }

    fn definition(&mut self, params: &Value) -> Answer {
        let place = self.place(params)?;
        let data = self.call("symbol.definition", place)?;
        // A library member has no source.
        Ok(self
            .location(&data["symbol"]["declaration"])
            .unwrap_or(Value::Null))
    }

    fn references(&mut self, params: &Value) -> Answer {
        let mut args = self.place(params)?;
        args["include_declaration"] =
            json!(params["context"]["includeDeclaration"].as_bool() != Some(false));
        let data = self.call("symbol.references", args)?;
        let mut found: Vec<Value> = Vec::new();
        for reference in data["references"].as_array().into_iter().flatten() {
            if let Some(location) = self.location(reference)
                && !found.contains(&location)
            {
                found.push(location);
            }
        }
        Ok(json!(found))
    }

    fn highlights(&mut self, params: &Value) -> Answer {
        let place = self.place(params)?;
        let here = document_key(params["textDocument"]["uri"].as_str().unwrap_or(""));
        let data = self.call("symbol.references", place)?;
        let mut found: Vec<Value> = Vec::new();
        for reference in data["references"].as_array().into_iter().flatten() {
            let highlight = json!({"range": convert::range(&reference["range"])});
            if self.document_of(reference).as_deref() == Some(here.as_str())
                && !found.contains(&highlight)
            {
                found.push(highlight);
            }
        }
        Ok(json!(found))
    }

    fn document_symbols(&mut self, params: &Value) -> Answer {
        fn symbol(item: &Value) -> Value {
            json!({
                "name": item["name"],
                "detail": item["detail"].as_str().unwrap_or(""),
                "kind": convert::symbol_kind(item["kind"].as_str().unwrap_or("")),
                "range": convert::range(&item["range"]),
                "selectionRange": convert::range(&item["selection_range"]),
                "children": symbols(&item["children"]),
            })
        }
        fn symbols(items: &Value) -> Vec<Value> {
            items
                .as_array()
                .into_iter()
                .flatten()
                // An editor refuses a symbol without a name (a line half typed).
                .filter(|item| item["name"].as_str().is_some_and(|name| !name.is_empty()))
                .map(symbol)
                .collect()
        }
        let (_, module) = self.open_document(params)?;
        let data = self.call("outline", module)?;
        Ok(json!(symbols(&data["items"])))
    }

    fn workspace_symbols(&mut self, query: &str) -> Answer {
        let query = query.to_lowercase();
        let mut modules: Vec<ModuleName> = self.modules.values().map(|m| m.name.clone()).collect();
        modules.sort_by_key(ModuleName::key);
        let mut found: Vec<Value> = Vec::new();
        for module in modules {
            let data = self.call("symbol.declared", module.args())?;
            for symbol in data["symbols"].as_array().into_iter().flatten() {
                let name = symbol["name"].as_str().unwrap_or("");
                let kind = symbol["kind"].as_str().unwrap_or("");
                let container = symbol["container"].as_str().unwrap_or("");
                // Not the names inside a procedure.
                let local = matches!(kind, "parameter" | "label")
                    || (matches!(kind, "variable" | "const")
                        && !container.eq_ignore_ascii_case(&module.qualified()));
                if local || name.is_empty() || !name.to_lowercase().contains(&query) {
                    continue;
                }
                let Some(location) = self.location(&symbol["declaration"]) else {
                    continue;
                };
                let symbol = json!({
                    "name": name,
                    "kind": convert::symbol_kind(kind),
                    "containerName": container,
                    "location": location,
                });
                if !found.contains(&symbol) {
                    found.push(symbol);
                }
                if found.len() == SYMBOL_LIMIT {
                    return Ok(json!(found));
                }
            }
        }
        Ok(json!(found))
    }

    fn prepare_rename(&mut self, params: &Value) -> Answer {
        let place = self.place(params)?;
        let data = self.call("symbol.at", place)?;
        let symbol = &data["symbol"];
        let kind = symbol["kind"].as_str().unwrap_or("");
        if !symbol["declaration"].is_object() || matches!(kind, "project" | "module") {
            return Ok(Value::Null);
        }
        Ok(json!({
            "range": convert::range(&data["range"]),
            "placeholder": symbol["name"],
        }))
    }

    fn rename(&mut self, params: &Value) -> Answer {
        let mut args = self.place(params)?;
        args["new_name"] = params["newName"].clone();
        let data = self.call("edit.rename", args)?;
        let mut changes = serde_json::Map::new();
        for change in data["changes"].as_array().into_iter().flatten() {
            let document = self.document_of(change).ok_or_else(|| {
                failed(format!(
                    "{} has no file, so its names cannot be changed here",
                    change["module"].as_str().unwrap_or("a module")
                ))
            })?;
            // A file two projects include has the same edits in each.
            changes.insert(self.uri_of(&document), text_edits(&change["edits"]));
        }
        Ok(json!({"changes": changes}))
    }

    /// The listing the VBE gives a line; `range` is LSP's.
    fn format(&mut self, params: &Value, range: Option<(Value, Value)>) -> Answer {
        let (open, mut args) = self.open_document(params)?;
        if let Some((start, end)) = range {
            args["range"] = json!({
                "start": service_position(&open.text, &start),
                "end": service_position(&open.text, &end),
            });
        }
        let here = document_key(&open.uri);
        let data = self.call("edit.pretty_list", args)?;
        // Another module takes the new spelling of a name when it is listed.
        let edits = data["changes"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|change| self.document_of(change).as_deref() == Some(here.as_str()))
            .map(|change| text_edits(&change["edits"]));
        Ok(edits.unwrap_or_else(|| json!([])))
    }

    fn semantic_tokens(&mut self, params: &Value) -> Answer {
        let (open, module) = self.open_document(params)?;
        let lengths = line_lengths(&open.text);
        let data = self.call("syntax.classify", module)?;
        let spans = data["spans"].as_array().map_or(&[][..], Vec::as_slice);
        Ok(json!({"data": convert::semantic_tokens(spans, &lengths)}))
    }
}

fn real_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// An LSP position in `text` as the service takes it.
fn service_position(text: &str, position: &Value) -> Value {
    json!({"offset": utf16_len(&text[..offset_at(text, position)])})
}

fn text_edits(edits: &Value) -> Value {
    edits
        .as_array()
        .into_iter()
        .flatten()
        .map(|edit| json!({"range": convert::range(&edit["range"]), "newText": edit["new_text"]}))
        .collect()
}
