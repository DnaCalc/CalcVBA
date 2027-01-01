//! The service without its transport: one request line in, one response
//! line out.

mod libraries;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use calcvba_language_service::pretty::changed_ranges;
use calcvba_language_service::{
    CompletionItem, Diagnostic, DiagnosticSeverity, DocumentElement, DocumentNode, ExcludedKind,
    Location, ModuleId, ModuleKind, NameKind, NewReference, ProjectId, RenameError, Solution,
    Symbol, TextEdit, TextRange, Workspace, WorkspaceDiagnostic, WorkspaceError,
};
use calcvba_symbol::manifest::{
    ModuleAttributes, ModuleUnit, ProjectKind, ProjectReference, SymbolProjectManifest,
};
use serde_json::{Map, Value, json};

use calcvba_skills::sha256::sha256_hex;

use crate::convert::{Encoding, PositionError, offset_of, range_json};
use crate::protocol::{CAPABILITIES, COMMANDS, PROTOCOL_VERSION, SERVER_NAME, codes};
use crate::run::{RunRequest, Runner, argument, backend_arg};

/// One response line, and whether the service should now exit.
pub struct Reply {
    pub line: String,
    pub shutdown: bool,
}

/// A command's failure: a protocol error code, a message and details.
pub(crate) struct Failure {
    code: &'static str,
    message: String,
    details: Option<Value>,
}

pub(crate) fn fail(code: &'static str, message: impl Into<String>) -> Failure {
    Failure {
        code,
        message: message.into(),
        details: None,
    }
}

type Outcome = Result<Value, Failure>;

/// The service state: the workspace, the `run` session and the current
/// client's session.
pub struct Server {
    ws: Workspace,
    runner: Runner,
    client: Client,
    /// The workspaces vbacli's commands (`skills.call`) work on, kept
    /// loaded between calls.
    skills: calcvba_skills::Sessions,
    /// The SHA-256 of each module file's bytes as this service last read or
    /// wrote them: `module.save` writes only over those.
    saved: std::collections::HashMap<ModuleId, String>,
    /// How many connected clients hold each project open ([`Client::opened`]).
    holds: std::collections::HashMap<ProjectId, usize>,
    /// The projects each `project.set_references` made a project reference
    /// (the project, and those with the projects they reference): every
    /// client that opened the project holds them too ([`Self::adopt`]).
    referenced: Vec<(ProjectId, Vec<ProjectId>)>,
    /// Whose workspace this is, as `initialize` reports it (cvr1 06:00
    /// finding 8): every connection's of a `--listen` service, or this
    /// stdio client's alone.
    workspace: WorkspaceKind,
    /// The referenced libraries read for the object browser's requests and completion.
    libraries: calcvba_language_service::libraries::Libraries,
}

/// `initialize`'s `workspace`: `shared` (a `--listen` service, the one
/// `--shared` and vbacli reach) or `private` (stdio), with why a client
/// that asked for the shared one is alone.
#[derive(Clone, Debug, Default)]
enum WorkspaceKind {
    Shared,
    #[default]
    Private,
    PrivateBecause(String),
}

/// One client session's settings: what `initialize` set, and the
/// diagnostics events it was last sent. Clients connected to one service
/// share its workspace; each has its own `Client`.
#[derive(Default)]
pub struct Client {
    initialized: bool,
    encoding: Encoding,
    /// Whether the client asked for diagnostics events.
    diagnostics_events: bool,
    /// Whether the client asked for `module_text` events.
    text_events: bool,
    /// Whether the client tells projects of one name apart by `project_id`:
    /// it may open a project beside another of its name.
    same_names: bool,
    /// The solution whose module texts the client has: as of its own last
    /// request (whose edits it made itself) or the last `module_text`
    /// events it was sent.
    texts_seen: Option<Solution>,
    /// The snapshot the last events were for.
    published_snapshot: Option<u64>,
    /// Each project's last published diagnostics.
    published: BTreeMap<PublishedKey, Published>,
    /// The projects this client opened (`workspace.open`,
    /// `workspace.open_inline`): with `--listen` they stay open while a
    /// client that opened them is connected ([`Server::release`]).
    opened: Vec<ProjectId>,
    /// Modules whose text the client is owed a `module_text` event for
    /// though its snapshot holds it: another client's unsaved text in a
    /// project this client opened after it (the client read the file).
    owed: Vec<ModuleId>,
    /// How many of [`Server::referenced`] this client has taken account of.
    adopted: usize,
}

/// A project of a client's `diagnostics` events: its folded name, then the
/// project for a client that tells projects of one name apart.
type PublishedKey = (String, Option<ProjectId>);

/// A project's diagnostics as last published.
struct Published {
    /// The project's name as written.
    name: String,
    project: ProjectId,
    /// The diagnostics' JSON text.
    diagnostics: String,
}

impl Default for Server {
    fn default() -> Self {
        Self::new()
    }
}

impl Server {
    pub fn new() -> Self {
        Self::with_workspace(Workspace::new())
    }

    /// A server over `ws` (a workspace with its own type library resolver).
    pub fn with_workspace(ws: Workspace) -> Self {
        let skills = calcvba_skills::Sessions::with_type_libraries(ws.type_libraries());
        Self {
            ws,
            runner: Runner::default(),
            client: Client::default(),
            skills,
            saved: Default::default(),
            holds: Default::default(),
            referenced: Vec::new(),
            workspace: WorkspaceKind::default(),
            libraries: Default::default(),
        }
    }

    /// Serve every connection of a `--listen` service: `initialize` says
    /// `workspace: shared`.
    pub fn serve_shared(&mut self) {
        self.workspace = WorkspaceKind::Shared;
    }

    /// Serve one stdio client that asked for the shared workspace and could
    /// not reach it: `initialize` says `workspace: private` and, in
    /// `workspace_note`, `reason`.
    pub fn serve_alone_because(&mut self, reason: String) {
        self.workspace = WorkspaceKind::PrivateBecause(reason);
    }

    /// Make `client` the session the next requests and [`Self::events`]
    /// are for, and hand back the one that was current.
    pub fn swap_client(&mut self, client: &mut Client) {
        std::mem::swap(&mut self.client, client);
    }

    /// The workspace the service holds.
    pub fn workspace(&self) -> &Workspace {
        &self.ws
    }

    /// Answer one request line.
    pub fn handle(&mut self, line: &str) -> Reply {
        let received = Instant::now();
        let request: Value = match serde_json::from_str(line) {
            Ok(value @ Value::Object(_)) => value,
            Ok(_) => return self.invalid(received, "a request is a JSON object"),
            Err(error) => return self.invalid(received, &format!("not JSON: {error}")),
        };
        let id = request.get("id").cloned().unwrap_or(Value::Null);
        if !(id.is_number() || id.is_string()) {
            return self.invalid(received, "the request has no `id` (a number or string)");
        }
        let Some(command) = request.get("command").and_then(Value::as_str) else {
            return self.invalid(received, "the request has no `command`");
        };
        let command = command.to_string();
        let empty = Value::Object(Map::new());
        let args = request.get("args").unwrap_or(&empty).clone();
        let started = Instant::now();
        let mut snapshot = None;
        let outcome = if command != "initialize" && !self.client.initialized {
            Err(fail(
                codes::NOT_INITIALIZED,
                "the first request of a session is `initialize`",
            ))
        } else {
            match self.check_snapshot(&args) {
                Err(failure) => Err(failure),
                Ok(()) => {
                    self.ws.allow_same_project_names(self.client.same_names);
                    let outcome = self.dispatch(&command, &args, &mut snapshot);
                    if self.client.initialized && snapshot.is_none() {
                        snapshot = Some(self.ws.snapshot());
                    }
                    // The client has the texts it gave; what a vbacli
                    // command wrote it hears of as other clients do.
                    if self.client.text_events && command != "skills.call" {
                        self.client.texts_seen = Some(self.ws.current_solution());
                    }
                    outcome
                }
            }
        };
        let execute_ms = started.elapsed().as_secs_f64() * 1000.0;
        let shutdown = command == "shutdown" && outcome.is_ok();
        let (ok, data, errors) = match outcome {
            Ok(data) => (true, data, Vec::new()),
            Err(failure) => {
                let mut error = json!({"code": failure.code, "message": failure.message});
                if let Some(details) = failure.details {
                    error["details"] = details;
                }
                (false, Value::Null, vec![error])
            }
        };
        let mut response = json!({
            "id": id,
            "ok": ok,
            "command": command,
            "protocol": PROTOCOL_VERSION,
            "data": data,
            "errors": errors,
        });
        if let Some(snapshot) = snapshot {
            response["snapshot"] = json!(snapshot);
        }
        response["timings"] = json!({
            "execute_ms": round_ms(execute_ms),
            "total_ms": round_ms(received.elapsed().as_secs_f64() * 1000.0),
        });
        Reply {
            line: response.to_string(),
            shutdown,
        }
    }

    /// The event lines to write after the last response: the client's
    /// `module_text` events, then its `diagnostics` events.
    pub fn events(&mut self) -> Vec<String> {
        self.adopt();
        let mut lines = self.text_events();
        lines.extend(self.diagnostics_events());
        lines
    }

    /// With `module_text` events on, one for each module of a project the
    /// client opened whose text is not the text the client has (another
    /// client's edit, or a file a vbacli command wrote), and one with
    /// `removed` for each such module it had that is gone.
    fn text_events(&mut self) -> Vec<String> {
        if !self.client.text_events {
            return Vec::new();
        }
        let owed = std::mem::take(&mut self.client.owed);
        let current = self.ws.current_solution();
        let Some(seen) = self.client.texts_seen.replace(current.clone()) else {
            return Vec::new();
        };
        if seen.snapshot() == current.snapshot() && owed.is_empty() {
            return Vec::new();
        }
        let same = |a: &str, b: &str| (a.as_ptr() == b.as_ptr() && a.len() == b.len()) || a == b;
        let event = |data: Value| {
            json!({
                "event": "module_text",
                "protocol": PROTOCOL_VERSION,
                "snapshot": current.snapshot(),
                "data": data,
            })
            .to_string()
        };
        let opened = &self.client.opened;
        let mut lines = Vec::new();
        for project in current
            .projects()
            .into_iter()
            .filter(|p| opened.contains(p))
        {
            for module in current.modules(project) {
                let Some(text) = current.module_text(module) else {
                    continue;
                };
                let name = current.module_name(module);
                let previous_name = seen.module_name(module).filter(|old| Some(*old) != name);
                if previous_name.is_none()
                    && !owed.contains(&module)
                    && seen
                        .module_text(module)
                        .is_some_and(|before| same(before, text))
                {
                    continue;
                }
                let mut data = json!({
                    "project": current.project_name(project),
                    "project_id": project.to_string(),
                    "module": name,
                    "text": text,
                    "version": current.module_version(module),
                });
                if let Some(previous_name) = previous_name {
                    data["previous_module"] = json!(previous_name);
                }
                lines.push(event(data));
            }
        }
        for project in seen.projects().into_iter().filter(|p| opened.contains(p)) {
            for module in seen.modules(project) {
                if current.module_text(module).is_none() {
                    lines.push(event(json!({
                        "project": seen.project_name(project),
                        "project_id": project.to_string(),
                        "module": seen.module_name(module),
                        "text": Value::Null,
                        "removed": true,
                    })));
                }
            }
        }
        lines
    }

    /// With diagnostics events on and the snapshot moved, a `diagnostics`
    /// event for each project whose diagnostics changed (empty for a closed
    /// project). A client that knows projects by name alone hears, of
    /// several with one name, only of its own.
    fn diagnostics_events(&mut self) -> Vec<String> {
        let snapshot = self.ws.snapshot();
        if !self.client.diagnostics_events || self.client.published_snapshot == Some(snapshot) {
            return Vec::new();
        }
        self.client.published_snapshot = Some(snapshot);
        let mut current = BTreeMap::new();
        for project in self.ws.projects() {
            let name = self.ws.project_name(project).to_string();
            if !self.client.same_names
                && !self.client.opened.contains(&project)
                && self.ws.projects_by_name(&name).len() > 1
            {
                continue;
            }
            let diagnostics = self.diagnostics_json(&self.ws.diagnostics(project));
            current.insert(
                (
                    name.to_ascii_lowercase(),
                    self.client.same_names.then_some(project),
                ),
                Published {
                    name,
                    project,
                    diagnostics: Value::Array(diagnostics).to_string(),
                },
            );
        }
        let mut lines = Vec::new();
        let event = |of: &Published, diagnostics: &str| {
            let diagnostics: Value = serde_json::from_str(diagnostics).unwrap_or_default();
            json!({
                "event": "diagnostics",
                "protocol": PROTOCOL_VERSION,
                "snapshot": snapshot,
                "data": {
                    "project": of.name,
                    "project_id": of.project.to_string(),
                    "diagnostics": diagnostics,
                },
            })
            .to_string()
        };
        for (key, now) in &current {
            let before = self.client.published.get(key).map(|p| &p.diagnostics);
            if before != Some(&now.diagnostics) {
                lines.push(event(now, &now.diagnostics));
            }
        }
        for (key, before) in &self.client.published {
            if !current.contains_key(key) {
                lines.push(event(before, "[]"));
            }
        }
        self.client.published = current;
        lines
    }

    /// Note that the current client holds `projects` open.
    fn hold(&mut self, projects: &[ProjectId]) {
        for project in projects {
            if !self.client.opened.contains(project) {
                self.client.opened.push(*project);
                *self.holds.entry(*project).or_default() += 1;
            }
        }
    }

    /// Hold what other clients made this client's projects reference, as if
    /// it had opened the project with those references.
    fn adopt(&mut self) {
        let new = self.referenced[self.client.adopted..].to_vec();
        self.client.adopted = self.referenced.len();
        for (project, referenced) in new {
            if self.client.opened.contains(&project) {
                self.owe_unsaved(&referenced);
                self.hold(&referenced);
            }
        }
    }

    /// Owe the client the unsaved text of each of `projects` it did not have
    /// open: it reads their files.
    fn owe_unsaved(&mut self, projects: &[ProjectId]) {
        if !self.client.text_events {
            return;
        }
        for project in projects {
            if self.client.opened.contains(project) {
                continue;
            }
            for module in self.ws.modules(*project) {
                let unsaved = self.saved.get(&module).is_some_and(|sha| {
                    self.ws
                        .module_text(module)
                        .is_some_and(|text| sha256_hex(text.as_bytes()) != *sha)
                });
                if unsaved {
                    self.client.owed.push(module);
                }
            }
        }
    }

    /// Note the module files of `projects` as read: what `module.save` may
    /// write over.
    fn note_saved(&mut self, projects: &[ProjectId]) {
        for project in projects {
            for module in self.ws.modules(*project) {
                if self.ws.module_file(module).is_some()
                    && !self.saved.contains_key(&module)
                    && let Some(text) = self.ws.module_text(module)
                {
                    self.saved.insert(module, sha256_hex(text.as_bytes()));
                }
            }
        }
    }

    /// One client fewer holds `project`; whether another still does.
    fn let_go(&mut self, project: ProjectId) -> bool {
        match self.holds.get_mut(&project) {
            Some(count) if *count > 1 => {
                *count -= 1;
                true
            }
            _ => {
                self.holds.remove(&project);
                false
            }
        }
    }

    /// A client that has gone lets go of the projects it opened: each that
    /// no other connected client opened is closed, as by `workspace.close`,
    /// so an IDE's unsaved text goes with the IDE (cvr1 0249 finding 8).
    /// Whether the workspace changed.
    pub fn release(&mut self, gone: &Client) -> bool {
        let mut changed = false;
        for project in &gone.opened {
            if !self.let_go(*project) && self.ws.projects().contains(project) {
                changed |= self.ws.close_project(*project).is_ok();
            }
        }
        changed
    }

    fn invalid(&self, received: Instant, message: &str) -> Reply {
        let response = json!({
            "id": Value::Null,
            "ok": false,
            "command": Value::Null,
            "protocol": PROTOCOL_VERSION,
            "data": Value::Null,
            "errors": [{"code": codes::INVALID_REQUEST, "message": message}],
            "timings": {"execute_ms": 0.0, "total_ms": round_ms(received.elapsed().as_secs_f64() * 1000.0)},
        });
        Reply {
            line: response.to_string(),
            shutdown: false,
        }
    }

    fn check_snapshot(&self, args: &Value) -> Result<(), Failure> {
        let Some(expected) = args.get("if_snapshot") else {
            return Ok(());
        };
        let expected = expected
            .as_u64()
            .ok_or_else(|| fail(codes::INVALID_ARGS, "`if_snapshot` is a number"))?;
        if expected != self.ws.snapshot() {
            return Err(stale(expected, self.ws.snapshot()));
        }
        Ok(())
    }

    /// Run `command`. An edit sets `snapshot` to the snapshot it made.
    fn dispatch(&mut self, command: &str, args: &Value, snapshot: &mut Option<u64>) -> Outcome {
        match command {
            "initialize" => self.initialize(args),
            "shutdown" => Ok(json!({})),
            "ping" => Ok(json!({"pong": true})),
            "workspace.open" => self.open(args),
            "workspace.open_inline" => self.open_inline(args),
            "workspace.close" => self.close(args),
            "workspace.status" => Ok(json!({"projects": self.project_infos(&self.ws.projects())})),
            "project.set_references" => self.set_references(args),
            "reference.available" => Ok(available_references()),
            "module.text" => self.module_text(args),
            "module.add" => self.module_add(args),
            "module.rename" => self.module_rename(args),
            "module.remove" => self.module_remove(args),
            "module.set_text" => self.module_set_text(args),
            "module.change" => self.module_change(args),
            "module.save" => self.module_save(args),
            "syntax.tree" => self.syntax_tree(args),
            "syntax.classify" => self.classify(args),
            "watch.check" => watch_check(args),
            "outline" => self.outline(args),
            "diagnostics" => self.diagnostics(args),
            "symbol.at" => self.symbol_at(args),
            "symbol.declared" => self.symbol_declared(args),
            "symbol.find" => self.symbol_find(args),
            "symbol.search" => self.symbol_search(args),
            "symbol.definition" => self.symbol_definition(args),
            "symbol.references" => self.symbol_references(args),
            "completion" => self.completion(args),
            "hover" => self.hover(args),
            "signature.help" => self.signature_help(args),
            "type.info" => self.type_info(args),
            "type.members" => self.type_members(args),
            "library.types" => self.library_types(args),
            "library.members" => self.library_members(args),
            "project.members" => self.project_members(args),
            "edit.rename" => self.rename(args, snapshot),
            "edit.pretty_list" => self.pretty_list(args, snapshot),
            "skills.call" => self.skills_call(args),
            "compile" => self.compile(args),
            "run" => self.run(args),
            _ => Err(fail(
                codes::UNKNOWN_COMMAND,
                format!("no command `{command}`"),
            )),
        }
    }

    // ---- Session --------------------------------------------------------

    fn initialize(&mut self, args: &Value) -> Outcome {
        let asked = args
            .get("protocol")
            .and_then(Value::as_str)
            .unwrap_or(PROTOCOL_VERSION);
        let major = |v: &str| v.split('.').next().unwrap_or("").to_string();
        if major(asked) != major(PROTOCOL_VERSION) {
            return Err(fail(
                codes::PROTOCOL_MISMATCH,
                format!("this service speaks protocol {PROTOCOL_VERSION}, not {asked}"),
            ));
        }
        let encoding = match args.get("position_encoding").and_then(Value::as_str) {
            None => Encoding::Utf16,
            Some(text) => Encoding::parse(text).ok_or_else(|| {
                fail(
                    codes::INVALID_ARGS,
                    format!("position_encoding is `utf-16` or `utf-8`, not `{text}`"),
                )
            })?,
        };
        let mut events = Vec::new();
        match args.get("events") {
            None | Some(Value::Null) => {}
            Some(Value::Array(names)) => {
                for name in names {
                    match name.as_str() {
                        Some("diagnostics") => events.push("diagnostics"),
                        Some("module_text") => events.push("module_text"),
                        _ => {
                            let name = name.as_str().map_or(name.to_string(), str::to_string);
                            return Err(fail(
                                codes::INVALID_ARGS,
                                format!(
                                    "no event `{name}`: the events are `diagnostics` and `module_text`"
                                ),
                            ));
                        }
                    }
                }
            }
            Some(_) => return Err(fail(codes::INVALID_ARGS, "`events` is an array")),
        }
        let same_names = match args.get("same_project_names") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(same_names)) => *same_names,
            Some(_) => {
                return Err(fail(
                    codes::INVALID_ARGS,
                    "`same_project_names` is a boolean",
                ));
            }
        };
        self.client.encoding = encoding;
        self.client.initialized = true;
        self.client.same_names = same_names;
        self.client.diagnostics_events = events.contains(&"diagnostics");
        self.client.text_events = events.contains(&"module_text");
        self.client.texts_seen = Some(self.ws.current_solution());
        self.client.adopted = self.referenced.len();
        self.client.published_snapshot = None;
        self.client.published.clear();
        let mut data = json!({
            "protocol": PROTOCOL_VERSION,
            "server": {"name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION")},
            "position_encoding": encoding.as_str(),
            "commands": COMMANDS,
            "capabilities": CAPABILITIES,
            "events": events,
            "workspace": match self.workspace {
                WorkspaceKind::Shared => "shared",
                WorkspaceKind::Private | WorkspaceKind::PrivateBecause(_) => "private",
            },
        });
        if let WorkspaceKind::PrivateBecause(reason) = &self.workspace {
            data["workspace_note"] = json!(reason);
        }
        Ok(data)
    }

    // ---- vbacli -----------------------------------------------------------

    /// A vbacli command (CalcVBASkills) with its input, answered with
    /// vbacli's envelope. Relative paths are the client's: read from `cwd`
    /// and shown against it.
    fn skills_call(&mut self, args: &Value) -> Outcome {
        let command = str_arg(args, "command_id")?;
        let empty = Value::Object(Map::new());
        let input = args.get("input").unwrap_or(&empty);
        let folder = match args.get("cwd") {
            None | Some(Value::Null) => None,
            Some(Value::String(cwd)) if Path::new(cwd).is_absolute() => Some(Path::new(cwd)),
            Some(_) => return Err(fail(codes::INVALID_ARGS, "`cwd` is an absolute path")),
        };
        // A project open here is read from this workspace's snapshot, and
        // the texts the call writes to their files come back to it.
        let base = self.ws.snapshot();
        self.skills.share(self.ws.current_solution());
        let skills = &mut self.skills;
        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            calcvba_skills::session::in_folder(folder, || {
                calcvba_skills::run(skills, command, input, "service")
            })
        }));
        if ran.is_ok()
            && let Some(written) = self.skills.finish_shared()
        {
            let before = self.ws.current_solution();
            self.ws
                .try_apply(base, written)
                .map_err(workspace_failure)?;
            // What vbacli wrote is in the files now.
            for project in self.ws.projects() {
                for module in self.ws.modules(project) {
                    if self.ws.module_file(module).is_some()
                        && let Some(text) = self.ws.module_text(module)
                        && before.module_text(module) != Some(text)
                    {
                        self.saved.insert(module, sha256_hex(text.as_bytes()));
                    }
                }
            }
        }
        ran.map_err(|panic| {
            // A command that panicked may have left its workspace half
            // changed: load the workspaces again on the next call.
            self.skills = calcvba_skills::Sessions::with_type_libraries(self.ws.type_libraries());
            let message = panic
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| panic.downcast_ref::<&str>().copied())
                .unwrap_or("a panic");
            fail(
                codes::INTERNAL_ERROR,
                format!("{command} failed: {message}"),
            )
        })
    }

    // ---- Workspace and modules -----------------------------------------

    fn open(&mut self, args: &Value) -> Outcome {
        let path = Path::new(str_arg(args, "path")?);
        let base = self.ws.snapshot();
        let mut candidate = Workspace::from_solution(self.ws.current_solution());
        let live = candidate.projects();
        let ids = if Workspace::is_office_project_path(path) {
            let root = candidate
                .load_office_file(path)
                .map_err(workspace_failure)?;
            candidate.project_closure(root)
        } else {
            candidate
                .load_project_file(path)
                .map_err(workspace_failure)?
        };
        self.publish_open(base, candidate.current_solution(), &ids, &live)?;
        // A project another client has open may hold its unsaved text,
        // which this client, reading the files, does not have.
        let shared: Vec<_> = ids.iter().copied().filter(|p| live.contains(p)).collect();
        self.owe_unsaved(&shared);
        self.hold(&ids);
        self.note_saved(&ids);
        Ok(json!({"projects": self.project_infos(&ids)}))
    }

    /// Give an open project other references, its modules' text as it is.
    /// The client writes the project file.
    fn set_references(&mut self, args: &Value) -> Outcome {
        let project = self.project_arg(args)?;
        let origin = self.ws.project_origin(project);
        if origin.is_some_and(Workspace::is_office_project_path) {
            return Err(fail(
                codes::INVALID_ARGS,
                "an Office file's references are changed in the Office file",
            ));
        }
        let folder = origin.and_then(Path::parent);
        let references = args
            .get("references")
            .and_then(Value::as_array)
            .ok_or_else(|| fail(codes::INVALID_ARGS, "`references` is an array"))?
            .iter()
            .map(|reference| reference_arg(reference, folder))
            .collect::<Result<Vec<_>, _>>()?;
        let base = self.ws.snapshot();
        let live = self.ws.projects();
        let next = self
            .ws
            .with_references(project, references)
            .map_err(workspace_failure)?;
        let closure = next.project_closure(project);
        self.publish_open(base, next, &closure, &live)?;
        self.note_saved(&closure);
        let referenced = closure.iter().copied().filter(|p| *p != project).collect();
        self.referenced.push((project, referenced));
        self.adopt();
        Ok(json!({"projects": self.project_infos(&closure)}))
    }

    /// Publish the open and all its linked documents together. A common unsaved
    /// text keeps the digest it was edited against. Clean copies take the newly read
    /// file and digest.
    fn publish_open(
        &mut self,
        base: u64,
        read: Solution,
        opened: &[ProjectId],
        live: &[ProjectId],
    ) -> Result<(), Failure> {
        let file_of = |module: ModuleId| {
            read.module_file(module)
                .map(calcvba_skills::commands::write_destination)
        };
        let mut files: BTreeMap<PathBuf, (Vec<ModuleId>, Vec<ModuleId>)> = BTreeMap::new();
        for module in opened
            .iter()
            .filter(|project| !live.contains(project))
            .flat_map(|project| read.modules(*project))
        {
            if let Some(file) = file_of(module) {
                files.entry(file).or_default().0.push(module);
            }
        }
        for module in live.iter().flat_map(|project| read.modules(*project)) {
            if let Some(group) = file_of(module).and_then(|file| files.get_mut(&file)) {
                group.1.push(module);
            }
        }
        let mut next = read.clone();
        let mut saved = Vec::new();
        let mut changed = Vec::new();
        for (file, (fresh, existing)) in files {
            let text_of = |module| read.module_text(module).unwrap_or_default();
            let version_of = |module| read.module_version(module).unwrap_or(0);
            let mut dirty = existing.iter().filter_map(|&module| {
                let text = text_of(module);
                let digest = self.saved.get(&module)?;
                (sha256_hex(text.as_bytes()) != *digest).then(|| (text, digest, version_of(module)))
            });
            let (text, digest, version) = if let Some((text, digest, mut version)) = dirty.next() {
                for (other, other_digest, other_version) in dirty {
                    if text != other || digest != other_digest {
                        return Err(fail(
                            codes::CONFLICTING_EDITS,
                            format!(
                                "{} has different unsaved edits in its open projects",
                                file.display()
                            ),
                        ));
                    }
                    version = version.max(other_version);
                }
                (text, digest.clone(), version)
            } else {
                let text = text_of(fresh[0]);
                if fresh.iter().any(|&module| text_of(module) != text) {
                    return Err(fail(
                        codes::CONFLICTING_EDITS,
                        format!(
                            "{} changed while its projects were being opened",
                            file.display()
                        ),
                    ));
                }
                (text, sha256_hex(text.as_bytes()), 0)
            };
            for (module, version) in fresh.into_iter().map(|module| (module, version)).chain(
                existing
                    .into_iter()
                    .map(|module| (module, version.max(version_of(module).saturating_add(1)))),
            ) {
                if text_of(module) != text {
                    next = next
                        .with_module_text(module, text, version)
                        .map_err(workspace_failure)?;
                    changed.push(module);
                }
                saved.push((module, digest.clone()));
            }
        }
        self.ws.try_apply(base, next).map_err(workspace_failure)?;
        self.saved.extend(saved);
        if self.client.text_events {
            self.client.owed.extend(changed);
        }
        Ok(())
    }

    /// Close a project, unless another connected client opened it: then
    /// this client only lets go of it.
    fn close(&mut self, args: &Value) -> Outcome {
        let project = self.project_arg(args)?;
        if let Some(at) = self.client.opened.iter().position(|p| *p == project) {
            self.client.opened.remove(at);
            if self.let_go(project) {
                return Ok(json!({"closed": false}));
            }
        } else if self.holds.contains_key(&project) {
            return Ok(json!({"closed": false}));
        }
        self.ws.close_project(project).map_err(workspace_failure)?;
        Ok(json!({"closed": true}))
    }

    fn open_inline(&mut self, args: &Value) -> Outcome {
        let project = args
            .get("project")
            .ok_or_else(|| fail(codes::INVALID_ARGS, "missing `project`"))?;
        let name = str_arg(project, "name")?;
        let mut modules = Vec::new();
        for module in project
            .get("modules")
            .and_then(Value::as_array)
            .ok_or_else(|| fail(codes::INVALID_ARGS, "`project.modules` is an array"))?
        {
            let module_name = str_arg(module, "name")?;
            modules.push(ModuleUnit {
                module_name: module_name.to_string(),
                module_kind: module_kind(module.get("kind").and_then(Value::as_str))?,
                attributes: ModuleAttributes::named(module_name),
                source: str_arg(module, "text")?.to_string(),
            });
        }
        let references = project
            .get("references")
            .and_then(Value::as_array)
            .map(|names| {
                names
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|name| ProjectReference::Project {
                        referenced_project_name: name.to_string(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let manifest = SymbolProjectManifest {
            project_name: name.to_string(),
            project_kind: ProjectKind::Source,
            modules,
            references,
            reference_projects: Vec::new(),
            conditional_constants: Default::default(),
            conditional_compilation_target: Default::default(),
            codepage: None,
        };
        let id = self.ws.add_project(manifest).map_err(workspace_failure)?;
        self.hold(&[id]);
        Ok(json!({"projects": self.project_infos(&[id])}))
    }

    fn module_text(&self, args: &Value) -> Outcome {
        let module = self.module_arg(args)?;
        Ok(json!({
            "module": self.ws.module_name(module),
            "text": self.ws.module_text(module),
            "version": self.ws.module_version(module),
        }))
    }

    fn module_add(&mut self, args: &Value) -> Outcome {
        let project = self.project_arg(args)?;
        let name = str_arg(args, "name")?;
        let kind = module_kind(args.get("kind").and_then(Value::as_str))?;
        let supplied = args.get("text").and_then(Value::as_str);
        let path = match args.get("path") {
            None | Some(Value::Null) => None,
            Some(Value::String(path)) if !path.is_empty() => {
                let path = PathBuf::from(path);
                Some(if path.is_absolute() {
                    path
                } else {
                    let parent = self.ws.project_origin(project).and_then(Path::parent);
                    parent
                        .ok_or_else(|| {
                            fail(
                                codes::INVALID_ARGS,
                                "give an absolute `path` for an inline project",
                            )
                        })?
                        .join(path)
                })
            }
            _ => return Err(fail(codes::INVALID_ARGS, "`path` is a nonempty string")),
        };
        let disk = if let Some(path) = &path {
            match std::fs::read(path) {
                Ok(bytes) => Some(bytes),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => {
                    return Err(fail(
                        codes::IO_ERROR,
                        format!("cannot read `{}`: {error}", path.display()),
                    ));
                }
            }
        } else {
            None
        };
        let text = match (supplied, disk.as_deref()) {
            (Some(text), _) => text,
            (None, Some(bytes)) => std::str::from_utf8(bytes).map_err(|error| {
                fail(
                    codes::IO_ERROR,
                    format!("module file is not UTF-8: {error}"),
                )
            })?,
            (None, None) => "",
        };
        let (read, module) = self
            .ws
            .with_module_at(project, name, kind, text, path.clone())
            .map_err(workspace_failure)?;
        let (next, listed) =
            self.list_solution(args, read, module, &[TextRange::new(0, text.len() as u32)]);
        if let Some(path) = path {
            let bytes = match &disk {
                Some(bytes) => bytes,
                None => {
                    let bytes = next.module_text(module).unwrap_or_default().as_bytes();
                    calcvba_skills::commands::write_new(&path, bytes)
                        .map_err(|error| fail(codes::IO_ERROR, error.message))?;
                    bytes
                }
            };
            self.saved.insert(module, sha256_hex(bytes));
        }
        self.ws = Workspace::from_solution(next);
        Ok(self.with_changes(self.module_info(module), listed))
    }

    fn module_remove(&mut self, args: &Value) -> Outcome {
        let module = self.module_arg(args)?;
        self.ws.remove_module(module).map_err(workspace_failure)?;
        Ok(json!({}))
    }

    fn module_rename(&mut self, args: &Value) -> Outcome {
        let module = self.module_arg(args)?;
        let name = str_arg(args, "new_name")?;
        calcvba_language_service::rename::validate_identifier(name)
            .map_err(|error| rename_refused("invalid_name", &error.to_string()))?;
        if name.chars().count() > 31 {
            return Err(rename_refused(
                "invalid_name",
                "a module name has at most 31 characters",
            ));
        }
        let linked = self.ws.linked_modules(module);
        let text = self.ws.module_text(module);
        if linked
            .iter()
            .any(|other| self.ws.module_text(*other) != text)
        {
            return Err(fail(
                codes::CONFLICTING_EDITS,
                "the modules backed by this file have different text",
            ));
        }
        let base = self.ws.snapshot();
        let modules = std::iter::once(module).chain(linked.iter().copied());
        let version = modules
            .clone()
            .filter_map(|id| self.ws.module_version(id))
            .max()
            .unwrap_or_default()
            .saturating_add(1);
        let mut next = self.ws.current_solution();
        for id in modules {
            next = next
                .with_module_name(id, name, version)
                .map_err(workspace_failure)?;
        }
        self.ws.try_apply(base, next).map_err(workspace_failure)?;
        Ok(self.with_linked(self.module_info(module), &linked))
    }

    fn module_set_text(&mut self, args: &Value) -> Outcome {
        let module = self.module_arg(args)?;
        let text = str_arg(args, "text")?;
        let version = self.next_version(module, args);
        let linked = self.linked_arg(module, args)?;
        let before = self.ws.module_text(module).unwrap_or("").to_string();
        let base = self.ws.snapshot();
        let mut next = self
            .ws
            .current_solution()
            .with_module_text(module, text, version)
            .map_err(workspace_failure)?;
        next = with_linked_text(next, module, &linked, version)?;
        self.ws.try_apply(base, next).map_err(workspace_failure)?;
        let listed = self.list_given(args, module, &changed_ranges(&before, text))?;
        Ok(self.with_linked(self.with_changes(self.module_info(module), listed), &linked))
    }

    /// With `linked: true` (1.5), the other open modules read from the
    /// module's file (a file two projects include, Roslyn's linked
    /// documents): a write gives them the text it leaves in `module`, in the
    /// same snapshot. None without it, or for a module with no file.
    fn linked_arg(&self, module: ModuleId, args: &Value) -> Result<Vec<ModuleId>, Failure> {
        match args.get("linked") {
            None | Some(Value::Null) | Some(Value::Bool(false)) => Ok(Vec::new()),
            Some(Value::Bool(true)) => Ok(self
                .ws
                .module_file(module)
                .map(|path| {
                    let target = calcvba_skills::commands::write_destination(path);
                    self.sharing_file(module, &target)
                })
                .unwrap_or_default()),
            Some(_) => Err(fail(codes::INVALID_ARGS, "`linked` is a boolean")),
        }
    }

    /// `info` with the `ModuleInfo` of each linked module the command wrote.
    fn with_linked(&self, mut info: Value, linked: &[ModuleId]) -> Value {
        if !linked.is_empty() {
            info["linked"] = json!(
                linked
                    .iter()
                    .map(|other| self.module_info(*other))
                    .collect::<Vec<_>>()
            );
        }
        info
    }

    /// Write the module's text to its file (an IDE's save), under the
    /// write lock vbacli's edits take, if the file still holds the bytes
    /// this service last read or wrote there, or `expected_sha256`.
    fn module_save(&mut self, args: &Value) -> Outcome {
        let module = self.module_arg(args)?;
        let name = self.ws.module_name(module).unwrap_or_default().to_string();
        let project = self
            .ws
            .module_project(module)
            .map(|p| self.ws.project_name(p).to_string())
            .unwrap_or_default();
        let project_id = self.project_id_of(module);
        let Some(path) = self.ws.module_file(module).map(Path::to_path_buf) else {
            return Err(fail(
                codes::NOT_EDITABLE,
                format!(
                    "module {name} has no file of its own (it was made in memory or is inside an Office file)"
                ),
            ));
        };
        let expected = match args.get("expected_sha256") {
            None | Some(Value::Null) => self.saved.get(&module).cloned().ok_or_else(|| {
                fail(
                    codes::INVALID_ARGS,
                    format!("no record of what {name}'s file held: give `expected_sha256`"),
                )
            })?,
            Some(Value::String(sha)) => sha.clone(),
            Some(_) => {
                return Err(fail(codes::INVALID_ARGS, "`expected_sha256` is a string"));
            }
        };
        let text = self.ws.module_text(module).unwrap_or_default().to_string();
        // The file the Include names, found once (cvr1 09:09 finding 4): the
        // modules it backs and the write both go by it, and the write is
        // `path_changed` if the Include names another file meanwhile.
        let target = calcvba_skills::commands::write_destination(&path);
        // Two projects can include one file (cvr1 0249 finding 5): each
        // other module it backs takes the saved text, unless it holds
        // different unsaved text of its own, which refuses the save.
        let sharing = self.sharing_file(module, &target);
        let mut follow = Vec::new();
        for other in &sharing {
            let theirs = self.ws.module_text(*other).unwrap_or_default();
            if theirs == text {
                continue;
            }
            let unsaved = self.saved.get(other) != Some(&sha256_hex(theirs.as_bytes()));
            if unsaved {
                let other_name = format!(
                    "{}.{}",
                    self.project_of(*other).unwrap_or_default(),
                    self.ws.module_name(*other).unwrap_or_default()
                );
                return Err(Failure {
                    code: codes::CONFLICTING_EDITS,
                    message: format!(
                        "{other_name} is read from the same file and has other unsaved text: \
                         give the two the same text, or save {other_name} first"
                    ),
                    details: Some(json!({"module": other_name, "file": path.to_string_lossy()})),
                });
            }
            follow.push(*other);
        }
        // The other modules' paths go through the write with it (cvr1 12:19 finding 4): each
        // must still name the file written, or that module would take the text and digest of
        // a file it no longer reads.
        let aliases: Vec<std::path::PathBuf> = sharing
            .iter()
            .filter_map(|other| self.ws.module_file(*other).map(Path::to_path_buf))
            .collect();
        calcvba_skills::commands::write_checked_shared(
            &path,
            &aliases,
            &target,
            &expected,
            text.as_bytes(),
        )
        .map_err(|error| {
            let code = match error.code {
                "hash_mismatch" => codes::HASH_MISMATCH,
                "path_changed" => codes::PATH_CHANGED,
                _ => codes::IO_ERROR,
            };
            Failure {
                code,
                message: error.message,
                details: error.details,
            }
        })?;
        // A path retargeted since the write's last look reads another file: its module keeps
        // what it holds.
        let reads_target = |other: &ModuleId| {
            self.ws
                .module_file(*other)
                .is_some_and(|p| calcvba_skills::commands::write_destination(p) == target)
        };
        let sharing: Vec<ModuleId> = sharing.into_iter().filter(reads_target).collect();
        let follow: Vec<ModuleId> = follow.into_iter().filter(reads_target).collect();
        let sha = sha256_hex(text.as_bytes());
        self.saved.insert(module, sha.clone());
        for other in sharing {
            self.saved.insert(other, sha.clone());
        }
        for other in follow {
            let version = self.ws.module_version(other).unwrap_or(0) + 1;
            self.ws
                .set_module_text(other, &text, version)
                .map_err(workspace_failure)?;
            // Not this client's own edit: it hears of it as of another's.
            if self.client.text_events {
                self.client.owed.push(other);
            }
        }
        Ok(json!({
            "module": name,
            "project": project,
            "project_id": project_id,
            "file": path.to_string_lossy(),
            "sha256": sha,
        }))
    }

    /// The other open modules read from `file`, the `write_destination` of
    /// `module`'s file: the file `write_checked_to` replaces.
    fn sharing_file(&self, module: ModuleId, file: &Path) -> Vec<ModuleId> {
        let identity = calcvba_skills::commands::write_destination;
        self.ws
            .projects()
            .into_iter()
            .flat_map(|project| self.ws.modules(project))
            .filter(|other| {
                *other != module
                    && self
                        .ws
                        .module_file(*other)
                        .is_some_and(|p| identity(p) == *file)
            })
            .collect()
    }

    fn module_change(&mut self, args: &Value) -> Outcome {
        let module = self.module_arg(args)?;
        let changes = args
            .get("changes")
            .and_then(Value::as_array)
            .ok_or_else(|| fail(codes::INVALID_ARGS, "`changes` is an array"))?;
        let version = self.next_version(module, args);
        let linked = self.linked_arg(module, args)?;
        let base = self.ws.snapshot();
        let mut next = self.ws.current_solution();
        // Where each change's text now is: later changes move or take in
        // earlier ones.
        let mut given: Vec<TextRange> = Vec::new();
        for change in changes {
            let range = change
                .get("range")
                .ok_or_else(|| fail(codes::INVALID_ARGS, "a change has no `range`"))?;
            let range = self.range_in(&next, module, range)?;
            let text = str_arg(change, "text")?;
            next = next
                .with_text_change(module, range, text, version)
                .map_err(workspace_failure)?;
            given = given_after(&given, range, text.len() as u32);
        }
        next = with_linked_text(next, module, &linked, version)?;
        self.ws.try_apply(base, next).map_err(workspace_failure)?;
        let listed = self.list_given(args, module, &given)?;
        Ok(self.with_linked(self.with_changes(self.module_info(module), listed), &linked))
    }

    /// With `pretty_list: true`, pretty-list the lines of `module` that
    /// `given` (the text a module command gave) touch, as the VBE does
    /// text given through `AddFromString`, `InsertLines` or `ReplaceLine`.
    /// Returns the edits, ranges in the text the command left.
    fn list_given(
        &mut self,
        args: &Value,
        module: ModuleId,
        given: &[TextRange],
    ) -> Result<Option<Vec<Value>>, Failure> {
        let base = self.ws.snapshot();
        let (after, changes) = self.list_solution(args, self.ws.current_solution(), module, given);
        self.ws.try_apply(base, after).map_err(workspace_failure)?;
        Ok(changes)
    }

    fn list_solution(
        &self,
        args: &Value,
        read: Solution,
        module: ModuleId,
        given: &[TextRange],
    ) -> (Solution, Option<Vec<Value>>) {
        if !args
            .get("pretty_list")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return (read, None);
        }
        let (after, edits) = read.with_pretty_listing(module, given);
        let changes = self.changes_json(&read, &edits);
        (after, Some(changes))
    }

    /// `info` with the pretty listing's `changes`, when there was one.
    fn with_changes(&self, mut info: Value, changes: Option<Vec<Value>>) -> Value {
        if let Some(changes) = changes {
            info["changes"] = json!(changes);
        }
        info
    }

    // ---- Syntax ------------------------------------------------------------

    fn syntax_tree(&self, args: &Value) -> Outcome {
        let module = self.module_arg(args)?;
        let trivia = args.get("trivia").and_then(Value::as_bool).unwrap_or(false);
        let index = self.ws.line_index(module).ok_or_else(unknown_module)?;
        match args
            .get("view")
            .and_then(Value::as_str)
            .unwrap_or("document")
        {
            "document" => {
                let root = self.ws.document_tree(module).ok_or_else(unknown_module)?;
                let text = self.ws.module_text(module).ok_or_else(unknown_module)?;
                Ok(json!({"root": self.document_json(&index, text, &root, trivia)}))
            }
            "compiler" => {
                let parse = self.ws.module_parse(module).ok_or_else(unknown_module)?;
                let excluded: Vec<Value> = parse
                    .excluded
                    .iter()
                    .map(|line| {
                        json!({
                            "range": range_json(&index, self.client.encoding, line.range),
                            "kind": match line.kind {
                                ExcludedKind::Directive => "directive",
                                ExcludedKind::Inactive => "inactive",
                                ExcludedKind::Header => "header",
                            },
                        })
                    })
                    .collect();
                let root = parse.parse.syntax();
                Ok(json!({
                    "root": self.node_json(&index, root, trivia),
                    "excluded": excluded,
                }))
            }
            other => Err(fail(
                codes::INVALID_ARGS,
                format!("`view` is `document` or `compiler`, not `{other}`"),
            )),
        }
    }

    fn document_json(
        &self,
        index: &calcvba_language_service::LineIndex,
        text: &str,
        node: &DocumentNode,
        trivia: bool,
    ) -> Value {
        let mut children = Vec::new();
        for child in &node.children {
            match child {
                DocumentElement::Node(child) => {
                    children.push(self.document_json(index, text, child, trivia))
                }
                DocumentElement::Token(token) => {
                    if !trivia && token.kind.is_trivia() {
                        continue;
                    }
                    children.push(json!({
                        "kind": token.kind.name(),
                        "text": text.get(token.range.start as usize..token.range.end as usize),
                        "range": range_json(index, self.client.encoding, token.range),
                    }));
                }
            }
        }
        json!({
            "kind": format!("{:?}", node.kind),
            "range": range_json(index, self.client.encoding, node.range),
            "children": children,
        })
    }

    fn node_json(
        &self,
        index: &calcvba_language_service::LineIndex,
        node: calcvba_syntax::SyntaxNode<'_>,
        trivia: bool,
    ) -> Value {
        use calcvba_syntax::SyntaxElement;
        let (start, end) = node.text_range();
        let mut children = Vec::new();
        for child in node.children() {
            match child {
                SyntaxElement::Node(child) => children.push(self.node_json(index, child, trivia)),
                SyntaxElement::Token(token) => {
                    if !trivia && token.kind.is_trivia() {
                        continue;
                    }
                    let range =
                        TextRange::new(token.offset, token.offset + token.text.len() as u32);
                    children.push(json!({
                        "kind": format!("{:?}", token.kind),
                        "text": token.text,
                        "range": range_json(index, self.client.encoding, range),
                    }));
                }
            }
        }
        json!({
            "kind": format!("{:?}", node.kind()),
            "range": range_json(index, self.client.encoding, TextRange::new(start, end)),
            "children": children,
        })
    }

    fn classify(&self, args: &Value) -> Outcome {
        let module = self.module_arg(args)?;
        let range = match args.get("range") {
            Some(range) => Some(self.range_in(&self.ws, module, range)?),
            None => None,
        };
        let index = self.ws.line_index(module).ok_or_else(unknown_module)?;
        let spans: Vec<Value> = self
            .ws
            .classify(module, range)
            .into_iter()
            .map(|span| {
                json!({
                    "range": range_json(&index, self.client.encoding, span.range),
                    "class": span.class.as_str(),
                })
            })
            .collect();
        Ok(json!({"spans": spans}))
    }

    fn outline(&self, args: &Value) -> Outcome {
        let module = self.module_arg(args)?;
        let index = self.ws.line_index(module).ok_or_else(unknown_module)?;
        fn item(
            index: &calcvba_language_service::LineIndex,
            encoding: Encoding,
            outline: &calcvba_language_service::OutlineItem,
        ) -> Value {
            json!({
                "name": outline.name,
                "kind": outline_kind(outline.kind),
                "range": range_json(index, encoding, outline.range),
                "selection_range": range_json(index, encoding, outline.selection_range),
                "detail": outline.detail,
                "children": outline.children.iter().map(|c| item(index, encoding, c)).collect::<Vec<_>>(),
            })
        }
        let items: Vec<Value> = self
            .ws
            .outline(module)
            .iter()
            .map(|i| item(&index, self.client.encoding, i))
            .collect();
        Ok(json!({"items": items}))
    }

    // ---- Diagnostics and compile ---------------------------------------

    fn diagnostics(&self, args: &Value) -> Outcome {
        let diagnostics = if args.get("module").is_some() {
            let module = self.module_arg(args)?;
            self.ws.module_diagnostics(module)
        } else {
            let project = self.project_arg(args)?;
            self.ws.diagnostics(project)
        };
        Ok(json!({"diagnostics": self.diagnostics_json(&diagnostics)}))
    }

    /// `compile`: what `run` compiles, the project and the projects it
    /// references, referenced projects first, up to the first that fails.
    fn compile(&self, args: &Value) -> Outcome {
        let project = self.project_arg(args)?;
        let diagnostics = self.ws.closure_compile_diagnostics(project);
        let ok = !diagnostics
            .iter()
            .any(|d| d.diagnostic.severity == DiagnosticSeverity::Error);
        Ok(json!({"ok": ok, "diagnostics": self.diagnostics_json(&diagnostics)}))
    }

    /// `run`: a public Sub or Function of a standard module, with its
    /// `Debug.Print` output and result.
    fn run(&mut self, args: &Value) -> Outcome {
        let module = self.module_arg(args)?;
        let project = self
            .ws
            .current_solution()
            .module_project(module)
            .ok_or_else(unknown_module)?;
        let module_name = self
            .ws
            .current_solution()
            .module_name(module)
            .ok_or_else(unknown_module)?
            .to_string();
        let procedure = str_arg(args, "procedure")?;
        let arguments = match args.get("arguments") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(items)) => items.iter().map(argument).collect::<Result<_, _>>()?,
            Some(_) => return Err(fail(codes::INVALID_ARGS, "`arguments` is an array")),
        };
        let backend = backend_arg(args.get("backend").and_then(Value::as_str))?;
        let max_steps = match args.get("max_steps") {
            None | Some(Value::Null) => u64::MAX,
            Some(value) => value
                .as_u64()
                .ok_or_else(|| fail(codes::INVALID_ARGS, "`max_steps` is a whole number"))?,
        };
        self.runner.run(
            &self.ws.current_solution(),
            RunRequest {
                project,
                module: &module_name,
                procedure,
                arguments,
                backend,
                max_steps,
            },
        )
    }

    fn diagnostics_json(&self, diagnostics: &[WorkspaceDiagnostic]) -> Vec<Value> {
        diagnostics
            .iter()
            .map(|d| {
                let Diagnostic {
                    code,
                    severity,
                    message,
                    ..
                } = &d.diagnostic;
                let mut out = json!({
                    "code": code.as_str(),
                    "severity": severity.as_str(),
                    "message": message,
                });
                if let Some(module) = d.module {
                    out["project"] = json!(self.project_of(module));
                    out["project_id"] = json!(self.project_id_of(module));
                    out["module"] = json!(self.ws.module_name(module));
                    if let (Some(range), Some(index)) = (d.range, self.ws.line_index(module)) {
                        out["range"] = range_json(&index, self.client.encoding, range);
                    }
                }
                out
            })
            .collect()
    }

    // ---- Symbols ---------------------------------------------------------

    fn symbol_at(&self, args: &Value) -> Outcome {
        let (module, offset) = self.position_arg(args)?;
        let (range, symbol) = self
            .ws
            .symbol_at(module, offset)
            .ok_or_else(|| fail(codes::SYMBOL_NOT_FOUND, "no name resolves at the position"))?;
        Ok(json!({
            "symbol": self.symbol_json(&symbol),
            "range": self.range_json(module, range),
        }))
    }

    fn symbol_declared(&self, args: &Value) -> Outcome {
        let module = self.module_arg(args)?;
        let symbols: Vec<Value> = self
            .ws
            .declared_symbols(module)
            .iter()
            .map(|s| self.symbol_json(s))
            .collect();
        let errors = self.diagnostics_json(&self.ws.declaration_errors(module));
        Ok(json!({"symbols": symbols, "declaration_errors": errors}))
    }

    fn symbol_find(&self, args: &Value) -> Outcome {
        let name = str_arg(args, "name")?;
        let kind = match args.get("kind").and_then(Value::as_str) {
            Some(kind) => Some(
                NameKind::parse(kind)
                    .ok_or_else(|| fail(codes::INVALID_ARGS, format!("no symbol kind `{kind}`")))?,
            ),
            None => None,
        };
        let project = if args.get("project").is_some() || project_id_arg(args)?.is_some() {
            Some(self.project_arg(args)?)
        } else {
            None
        };
        let symbols: Vec<Value> = self
            .ws
            .find_symbols(name)
            .iter()
            .filter(|s| kind.is_none_or(|k| s.kind == k))
            .filter(|s| project.is_none() || s.project == project)
            .map(|s| self.symbol_json(s))
            .collect();
        Ok(json!({"symbols": symbols}))
    }

    fn symbol_definition(&self, args: &Value) -> Outcome {
        let symbol = self.symbol_arg(args)?;
        Ok(json!({"symbol": self.symbol_json(&symbol)}))
    }

    fn symbol_references(&self, args: &Value) -> Outcome {
        let symbol = self.symbol_arg(args)?;
        let include_declaration = args
            .get("include_declaration")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let references: Vec<Value> = self
            .ws
            .symbol_references(&symbol, include_declaration)
            .into_iter()
            .map(|location| {
                let mut out = self.location_json(location);
                out["is_declaration"] = json!(symbol.declaration == Some(location));
                out
            })
            .collect();
        Ok(json!({"symbol": self.symbol_json(&symbol), "references": references}))
    }

    fn completion(&self, args: &Value) -> Outcome {
        let (module, offset) = self.position_arg(args)?;
        let items: Vec<Value> = self
            .ws
            .completions_with_libraries(module, offset, &self.libraries)
            .iter()
            .map(completion_item_json)
            .collect();
        Ok(json!({"items": items}))
    }

    fn hover(&self, args: &Value) -> Outcome {
        let (module, offset) = self.position_arg(args)?;
        let hover = self
            .ws
            .hover(module, offset)
            .ok_or_else(|| fail(codes::SYMBOL_NOT_FOUND, "no name resolves at the position"))?;
        Ok(json!({
            "range": self.range_json(module, hover.range),
            "kind": hover.kind.as_str(),
            "text": hover.text,
        }))
    }

    fn signature_help(&self, args: &Value) -> Outcome {
        let (module, offset) = self.position_arg(args)?;
        let help = self
            .ws
            .signature_help(module, offset)
            .ok_or_else(|| fail(codes::SYMBOL_NOT_FOUND, "the position is not in a call"))?;
        let parameters: Vec<Value> = help
            .parameters
            .iter()
            .map(|p| {
                json!({
                    "name": p.name,
                    "label": p.label,
                    "optional": p.optional,
                    "param_array": p.param_array,
                })
            })
            .collect();
        Ok(json!({
            "label": help.label,
            "parameters": parameters,
            "active_parameter": help.active_parameter,
        }))
    }

    fn type_info(&self, args: &Value) -> Outcome {
        let (module, offset) = self.position_arg(args)?;
        let info = self.ws.type_at(module, offset).ok_or_else(|| {
            fail(
                codes::SYMBOL_NOT_FOUND,
                "no typed expression at the position",
            )
        })?;
        Ok(json!({
            "range": self.range_json(module, info.range),
            "type": info.type_name,
        }))
    }

    fn type_members(&self, args: &Value) -> Outcome {
        let (project, type_name) = match args.get("type").and_then(Value::as_str) {
            Some(name) => (self.project_arg(args)?, name.to_string()),
            None => {
                let (module, offset) = self.position_arg(args)?;
                let info = self.ws.type_at(module, offset).ok_or_else(|| {
                    fail(
                        codes::SYMBOL_NOT_FOUND,
                        "no typed expression at the position",
                    )
                })?;
                let project = self.ws.module_project(module).ok_or_else(unknown_module)?;
                (project, info.type_name)
            }
        };
        let members = self.ws.type_members(project, &type_name).ok_or_else(|| {
            fail(
                codes::SYMBOL_NOT_FOUND,
                format!("`{type_name}` is not a type of the project"),
            )
        })?;
        let members: Vec<Value> = members.iter().map(completion_item_json).collect();
        Ok(json!({"type": type_name, "members": members}))
    }

    // ---- Edits -------------------------------------------------------------

    fn rename(&mut self, args: &Value, snapshot: &mut Option<u64>) -> Outcome {
        let new_name = str_arg(args, "new_name")?;
        let apply = args.get("apply").and_then(Value::as_bool).unwrap_or(false);
        let (module, offset) = if args.get("symbol_id").is_some() {
            let symbol = self.symbol_arg(args)?;
            let declaration = symbol.declaration.filter(|d| !d.range.is_empty());
            let Some(declaration) = declaration else {
                return Err(rename_refused(
                    "not_renamable",
                    "this name cannot be renamed",
                ));
            };
            (declaration.module, declaration.range.start)
        } else {
            self.position_arg(args)?
        };
        let read = self.ws.current_solution();
        let plan = read
            .rename_plan(module, offset, new_name)
            .map_err(|error| match &error {
                RenameError::NotRenamable => rename_refused("not_renamable", &error.to_string()),
                RenameError::InvalidName(_) => rename_refused("invalid_name", &error.to_string()),
                RenameError::Conflict(_) => rename_refused("conflict", &error.to_string()),
                RenameError::BreaksCompile { new_errors, .. } => Failure {
                    code: codes::RENAME_REFUSED,
                    message: error.to_string(),
                    details: Some(json!({
                        "reason": "breaks_compile",
                        "new_errors": self.diagnostics_json(new_errors),
                    })),
                },
            })?;
        let edits = plan.edits;
        let changes = self.changes_json(&read, &edits);
        *snapshot = Some(read.snapshot());
        let mut data = json!({"changes": changes});
        if !plan.late_bound.is_empty() {
            data["late_bound_uses"] = json!(
                plan.late_bound
                    .iter()
                    .map(|l| self.location_json(*l))
                    .collect::<Vec<_>>()
            );
        }
        if apply {
            let after = read.with_edits(&edits);
            let applied = self
                .ws
                .try_apply(read.snapshot(), after)
                .map_err(workspace_failure)?;
            data["snapshot_after"] = json!(applied);
        }
        Ok(data)
    }

    /// `edit.pretty_list`: the edits that pretty-list the lines `range`
    /// touches (the whole module without one), as the VBE does to a line it
    /// takes in; made on the workspace with `apply`.
    fn pretty_list(&mut self, args: &Value, snapshot: &mut Option<u64>) -> Outcome {
        let module = self.module_arg(args)?;
        let apply = args.get("apply").and_then(Value::as_bool).unwrap_or(false);
        let read = self.ws.current_solution();
        let range = match args.get("range") {
            Some(range) => self.range_in(&read, module, range)?,
            None => TextRange::new(0, read.module_text(module).map_or(0, |t| t.len() as u32)),
        };
        let edits = read.pretty_list(module, &[range]);
        let changes = self.changes_json(&read, &edits);
        *snapshot = Some(read.snapshot());
        let mut data = json!({"changes": changes});
        if apply {
            let after = read.with_edits(&edits);
            let applied = self
                .ws
                .try_apply(read.snapshot(), after)
                .map_err(workspace_failure)?;
            data["snapshot_after"] = json!(applied);
        }
        Ok(data)
    }

    fn changes_json(&self, solution: &Solution, edits: &[TextEdit]) -> Vec<Value> {
        let mut out: Vec<Value> = Vec::new();
        let mut current: Option<ModuleId> = None;
        for edit in edits {
            let Some(index) = solution.line_index(edit.module) else {
                continue;
            };
            let edit_json = json!({
                "range": range_json(&index, self.client.encoding, edit.range),
                "new_text": edit.new_text,
            });
            if current == Some(edit.module)
                && let Some(edits) = out.last_mut().and_then(|last| last["edits"].as_array_mut())
            {
                edits.push(edit_json);
                continue;
            }
            current = Some(edit.module);
            out.push(json!({
                "project": solution.module_project(edit.module).map(|p| solution.project_name(p)),
                "project_id": solution.module_project(edit.module).map(|p| p.to_string()),
                "module": solution.module_name(edit.module),
                "edits": [edit_json],
            }));
        }
        out
    }

    // ---- Arguments ---------------------------------------------------------

    fn project_arg(&self, args: &Value) -> Result<ProjectId, Failure> {
        if let Some(id) = project_id_arg(args)? {
            return self.project_with_id(id);
        }
        match args.get("project").and_then(Value::as_str) {
            Some(name) => self.project_named(name)?.ok_or_else(|| {
                fail(
                    codes::PROJECT_NOT_FOUND,
                    format!("no open project `{name}`"),
                )
            }),
            None => {
                let projects = self.ws.projects();
                match projects.as_slice() {
                    [only] => Ok(*only),
                    [] => Err(fail(codes::PROJECT_NOT_FOUND, "no project is open")),
                    _ => Err(fail(
                        codes::INVALID_ARGS,
                        "name the `project`: more than one is open",
                    )),
                }
            }
        }
    }

    /// The open project whose `project_id` is `id`.
    fn project_with_id(&self, id: &str) -> Result<ProjectId, Failure> {
        self.ws
            .projects()
            .into_iter()
            .find(|project| project.to_string() == id)
            .ok_or_else(|| {
                fail(
                    codes::PROJECT_NOT_FOUND,
                    format!("no open project has the id `{id}`"),
                )
            })
    }

    /// The open project named `name`: among those the client opened, else
    /// among all. Several are an error, never the first of them.
    fn project_named(&self, name: &str) -> Result<Option<ProjectId>, Failure> {
        self.one_project(name, self.ws.projects_by_name(name))
    }

    /// The one of `projects`, all named `name`, that the client can mean.
    fn one_project(
        &self,
        name: &str,
        projects: Vec<ProjectId>,
    ) -> Result<Option<ProjectId>, Failure> {
        match self.own_or_all(projects, |project| *project).as_slice() {
            [] => Ok(None),
            [only] => Ok(Some(*only)),
            several => Err(self.ambiguous_project(name, several)),
        }
    }

    /// Those of `found` in projects the client opened, or all when none is.
    fn own_or_all<T: Copy>(&self, found: Vec<T>, project: impl Fn(&T) -> ProjectId) -> Vec<T> {
        let own: Vec<T> = found
            .iter()
            .copied()
            .filter(|item| self.client.opened.contains(&project(item)))
            .collect();
        if own.is_empty() { found } else { own }
    }

    fn ambiguous_project(&self, name: &str, projects: &[ProjectId]) -> Failure {
        let listed: Vec<Value> = projects
            .iter()
            .map(|project| {
                let mut out = json!({
                    "project": self.ws.project_name(*project),
                    "project_id": project.to_string(),
                });
                if let Some(path) = self.ws.project_origin(*project) {
                    out["path"] = json!(path.to_string_lossy());
                }
                out
            })
            .collect();
        Failure {
            code: codes::AMBIGUOUS_PROJECT,
            message: format!(
                "{} open projects are named `{name}`: give the `project_id`",
                projects.len()
            ),
            details: Some(json!({"projects": listed})),
        }
    }

    fn module_arg(&self, args: &Value) -> Result<ModuleId, Failure> {
        let name = str_arg(args, "module")?;
        let not_found = || fail(codes::MODULE_NOT_FOUND, format!("no module `{name}`"));
        if let Some(id) = project_id_arg(args)? {
            let project = self.project_with_id(id)?;
            // `Project.Module` too, as without the id.
            let module = match name.split_once('.') {
                Some((owner, module))
                    if owner.eq_ignore_ascii_case(self.ws.project_name(project)) =>
                {
                    module
                }
                _ => name,
            };
            return self
                .ws
                .module_by_name(project, module)
                .ok_or_else(not_found);
        }
        if let Some(project) = args.get("project").and_then(Value::as_str) {
            let project = self.project_named(project)?.ok_or_else(not_found)?;
            return self.ws.module_by_name(project, name).ok_or_else(not_found);
        }
        if let Some((project, module)) = name.split_once('.')
            && let Some(project) = self.project_named(project)?
        {
            return self
                .ws
                .module_by_name(project, module)
                .ok_or_else(not_found);
        }
        let found: Vec<(ProjectId, ModuleId)> = self
            .ws
            .projects()
            .into_iter()
            .filter_map(|p| Some((p, self.ws.module_by_name(p, name)?)))
            .collect();
        let found = self.own_or_all(found, |(project, _)| *project);
        match found.as_slice() {
            [(_, only)] => Ok(*only),
            [] => Err(not_found()),
            // `Project.Module` would not tell these apart.
            [(first, _), rest @ ..]
                if rest.iter().all(|(other, _)| {
                    self.ws
                        .project_name(*other)
                        .eq_ignore_ascii_case(self.ws.project_name(*first))
                }) =>
            {
                let projects: Vec<ProjectId> = found.iter().map(|(project, _)| *project).collect();
                Err(self.ambiguous_project(self.ws.project_name(*first), &projects))
            }
            _ => Err(fail(
                codes::MODULE_NOT_FOUND,
                format!("`{name}` names a module in more than one project: write `Project.{name}`"),
            )),
        }
    }

    /// `module` and `position`, as a module and a byte offset.
    fn position_arg(&self, args: &Value) -> Result<(ModuleId, u32), Failure> {
        let module = self.module_arg(args)?;
        let position = args
            .get("position")
            .ok_or_else(|| fail(codes::INVALID_ARGS, "missing `position`"))?;
        let offset = self.offset_in(&self.ws, module, position)?;
        Ok((module, offset))
    }

    fn offset_in(
        &self,
        solution: &Solution,
        module: ModuleId,
        position: &Value,
    ) -> Result<u32, Failure> {
        let index = solution.line_index(module).ok_or_else(unknown_module)?;
        let text = solution.module_text(module).ok_or_else(unknown_module)?;
        offset_of(&index, text, self.client.encoding, position).map_err(|error| match error {
            PositionError::Malformed => fail(
                codes::INVALID_ARGS,
                "a position is {\"line\", \"column\"} or {\"offset\"}",
            ),
            PositionError::OutOfRange => fail(
                codes::POSITION_OUT_OF_RANGE,
                format!("{position} is outside the module"),
            ),
        })
    }

    fn range_in(
        &self,
        solution: &Solution,
        module: ModuleId,
        range: &Value,
    ) -> Result<TextRange, Failure> {
        let start = range
            .get("start")
            .ok_or_else(|| fail(codes::INVALID_ARGS, "a range has `start` and `end`"))?;
        let end = range
            .get("end")
            .ok_or_else(|| fail(codes::INVALID_ARGS, "a range has `start` and `end`"))?;
        let start = self.offset_in(solution, module, start)?;
        let end = self.offset_in(solution, module, end)?;
        if end < start {
            return Err(fail(codes::INVALID_ARGS, "a range ends before it starts"));
        }
        Ok(TextRange::new(start, end))
    }

    /// The symbol named by `symbol_id`, or at `module` + `position`.
    fn symbol_arg(&self, args: &Value) -> Result<Symbol, Failure> {
        if let Some(id) = args.get("symbol_id").and_then(Value::as_str) {
            // The id's project is meant by name: in the project given, or
            // where several have the name, in the client's own.
            let project = match project_id_arg(args)? {
                Some(project) => Some(self.project_with_id(project)?),
                None => match self.ws.symbol_id_projects(id) {
                    several if several.len() > 1 => {
                        let name = self.ws.project_name(several[0]);
                        self.one_project(name, several)?
                    }
                    _ => None,
                },
            };
            return match project {
                Some(project) => self.ws.symbol_by_id_in(project, id),
                None => self.ws.symbol_by_id(id),
            }
            .ok_or_else(|| fail(codes::SYMBOL_NOT_FOUND, format!("no symbol `{id}`")));
        }
        let (module, offset) = self.position_arg(args)?;
        self.ws
            .symbol_at(module, offset)
            .map(|(_, symbol)| symbol)
            .ok_or_else(|| fail(codes::SYMBOL_NOT_FOUND, "no name resolves at the position"))
    }

    /// The module's next version: the request's `version`, else one more.
    fn next_version(&self, module: ModuleId, args: &Value) -> i32 {
        args.get("version")
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok())
            .unwrap_or_else(|| self.ws.module_version(module).unwrap_or(0) + 1)
    }

    // ---- Results -----------------------------------------------------------

    fn project_of(&self, module: ModuleId) -> Option<&str> {
        self.ws
            .module_project(module)
            .map(|p| self.ws.project_name(p))
    }

    fn project_id_of(&self, module: ModuleId) -> Option<String> {
        self.ws.module_project(module).map(|p| p.to_string())
    }

    fn range_json(&self, module: ModuleId, range: TextRange) -> Value {
        match self.ws.line_index(module) {
            Some(index) => range_json(&index, self.client.encoding, range),
            None => Value::Null,
        }
    }

    fn location_json(&self, location: Location) -> Value {
        json!({
            "project": self.project_of(location.module),
            "project_id": self.project_id_of(location.module),
            "module": self.ws.module_name(location.module),
            "range": self.range_json(location.module, location.range),
        })
    }

    fn symbol_json(&self, symbol: &Symbol) -> Value {
        let mut out = json!({
            "symbol_id": symbol.id,
            "name": symbol.name,
            "kind": symbol.kind.as_str(),
        });
        if let Some(project) = symbol.project {
            out["project_id"] = json!(project.to_string());
        }
        if let Some(container) = &symbol.container {
            out["container"] = json!(container);
        }
        if let Some(declaration) = symbol.declaration {
            out["declaration"] = self.location_json(declaration);
        }
        if let Some(type_name) = &symbol.type_name {
            out["type"] = json!(type_name);
        }
        if let Some(text) = &symbol.declaration_text {
            out["signature"] = json!(text);
        }
        out
    }

    fn module_info(&self, module: ModuleId) -> Value {
        let mut info = json!({
            "name": self.ws.module_name(module),
            "project": self.project_of(module),
            "project_id": self.project_id_of(module),
            "kind": self.ws.module_kind(module).map(module_kind_name),
            "version": self.ws.module_version(module),
            "line_count": self.ws.line_index(module).map(|i| i.line_count()),
        });
        if let Some(path) = self.ws.module_file(module) {
            info["file"] = json!(path.to_string_lossy());
        }
        info
    }

    fn project_infos(&self, projects: &[ProjectId]) -> Vec<Value> {
        projects
            .iter()
            .map(|project| {
                let references: Vec<String> = self
                    .ws
                    .compiler_manifest(*project)
                    .references
                    .iter()
                    .map(|r| match r {
                        ProjectReference::Project {
                            referenced_project_name,
                        }
                        | ProjectReference::HostInjected {
                            referenced_project_name,
                        } => referenced_project_name.clone(),
                        ProjectReference::ExcelSolver => "Solver".into(),
                        ProjectReference::TypeLibrary { name, .. }
                        | ProjectReference::Native { name, .. } => name.clone(),
                    })
                    .collect();
                let mut info = json!({
                    "name": self.ws.project_name(*project),
                    "project_id": project.to_string(),
                    "modules": self.ws.modules(*project).into_iter().map(|m| self.module_info(m)).collect::<Vec<_>>(),
                    "references": references,
                });
                if let Some(path) = self.ws.project_origin(*project) {
                    info["path"] = json!(path.to_string_lossy());
                }
                info
            })
            .collect()
    }
}

/// `solution` with each of `linked` holding the text `module` has there.
fn with_linked_text(
    mut solution: Solution,
    module: ModuleId,
    linked: &[ModuleId],
    version: i32,
) -> Result<Solution, Failure> {
    let Some(text) = solution.module_text(module).map(str::to_string) else {
        return Ok(solution);
    };
    for other in linked {
        if solution.module_text(*other) != Some(text.as_str())
            || solution.module_version(*other) != Some(version)
        {
            solution = solution
                .with_module_text(*other, &text, version)
                .map_err(workspace_failure)?;
        }
    }
    Ok(solution)
}

/// The ranges `given` after the text at `range` became `len` bytes of new
/// text, with that text's range; a given range the change touches is taken
/// into it.
fn given_after(given: &[TextRange], range: TextRange, len: u32) -> Vec<TextRange> {
    let shift = |at: u32| at - (range.end - range.start) + len;
    let mut taken = TextRange::new(range.start, range.start + len);
    let mut out = Vec::new();
    for g in given {
        if g.end < range.start {
            out.push(*g);
        } else if g.start > range.end {
            out.push(TextRange::new(shift(g.start), shift(g.end)));
        } else {
            let end = if g.end > range.end {
                shift(g.end)
            } else {
                taken.end
            };
            taken = TextRange::new(taken.start.min(g.start), taken.end.max(end));
        }
    }
    out.push(taken);
    out
}

/// The VBE's Add Watch check (dk3 Q1): text that is not one expression is refused with
/// "Invalid watch expression". Names are not looked up: a watch of a name the project does not
/// define shows `<Out of context>`.
fn watch_check(args: &Value) -> Outcome {
    let expression = args
        .get("expression")
        .and_then(Value::as_str)
        .ok_or_else(|| fail(codes::INVALID_ARGS, "`expression` is a string"))?;
    let parse = calcvba_syntax::parse_expression(expression);
    // The expression is the whole text: nothing is left after it.
    let whole = !expression.trim().is_empty()
        && parse.errors().is_empty()
        && parse.syntax().width() as usize == expression.len();
    Ok(if whole {
        json!({"valid": true})
    } else {
        json!({"valid": false, "message": "Invalid watch expression"})
    })
}

fn str_arg<'a>(args: &'a Value, name: &str) -> Result<&'a str, Failure> {
    args.get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| fail(codes::INVALID_ARGS, format!("missing `{name}` (a string)")))
}

/// The request's `project_id`, when it has one.
fn project_id_arg(args: &Value) -> Result<Option<&str>, Failure> {
    match args.get("project_id") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(id)) => Ok(Some(id)),
        Some(_) => Err(fail(codes::INVALID_ARGS, "`project_id` is a string")),
    }
}

/// A completion item: `label`, `kind`, and `symbol_id` when it has one.
fn completion_item_json(item: &CompletionItem) -> Value {
    let mut value = json!({"label": item.label, "kind": item.kind.as_str()});
    if let Some(id) = &item.symbol_id {
        value["symbol_id"] = json!(id);
    }
    value
}

fn module_kind(kind: Option<&str>) -> Result<ModuleKind, Failure> {
    match kind.map(str::to_ascii_lowercase).as_deref() {
        None | Some("standard") => Ok(ModuleKind::Procedural),
        Some("class") => Ok(ModuleKind::Class),
        Some("document") => Ok(ModuleKind::Document),
        Some("form") => Ok(ModuleKind::Form),
        Some(other) => Err(fail(
            codes::INVALID_ARGS,
            format!("a module kind is standard, class, document or form, not `{other}`"),
        )),
    }
}

fn module_kind_name(kind: ModuleKind) -> &'static str {
    match kind {
        ModuleKind::Procedural => "standard",
        ModuleKind::Class => "class",
        ModuleKind::Document => "document",
        ModuleKind::Form => "form",
        ModuleKind::Extension => "extension",
    }
}

fn outline_kind(kind: calcvba_language_service::OutlineKind) -> &'static str {
    use calcvba_language_service::OutlineKind;
    match kind {
        OutlineKind::Sub => "sub",
        OutlineKind::Function => "function",
        OutlineKind::PropertyGet => "property_get",
        OutlineKind::PropertyLet => "property_let",
        OutlineKind::PropertySet => "property_set",
        OutlineKind::Declare => "declare",
        OutlineKind::Event => "event",
        OutlineKind::Type => "type",
        OutlineKind::Field => "field",
        OutlineKind::Enum => "enum",
        OutlineKind::EnumMember => "enum_member",
        OutlineKind::Const => "const",
        OutlineKind::Variable => "variable",
    }
}

/// One of `project.set_references`' `references`. A project's `include` is
/// a path, absolute or from `folder`, the referring project's.
fn reference_arg(reference: &Value, folder: Option<&Path>) -> Result<NewReference, Failure> {
    let include = str_arg(reference, "include")?;
    let text = |name: &str| match reference.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(fail(codes::INVALID_ARGS, format!("`{name}` is a string"))),
    };
    let number = |name: &str| match reference.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .and_then(|number| u32::try_from(number).ok())
            .map(Some)
            .ok_or_else(|| fail(codes::INVALID_ARGS, format!("`{name}` is a number"))),
    };
    let version = |name: &str| {
        number(name)?
            .map(u16::try_from)
            .transpose()
            .map_err(|_| fail(codes::INVALID_ARGS, format!("`{name}` is at most 65535")))
    };
    Ok(NewReference::Other(match str_arg(reference, "kind")? {
        "project" => {
            let path = Path::new(include);
            let path = match folder {
                _ if path.is_absolute() => path.to_path_buf(),
                Some(folder) => folder.join(path),
                None => {
                    return Err(fail(
                        codes::INVALID_ARGS,
                        "give an absolute `include` for a reference of an inline project",
                    ));
                }
            };
            return Ok(NewReference::ProjectFile(path));
        }
        "host" => ProjectReference::HostInjected {
            referenced_project_name: include.to_string(),
        },
        "type_library" => ProjectReference::TypeLibrary {
            name: include.to_string(),
            guid: text("guid")?,
            version_major: version("version_major")?,
            version_minor: version("version_minor")?,
            lcid: number("lcid")?,
            import_lib: text("import_lib")?,
        },
        "native" => ProjectReference::Native {
            name: include.to_string(),
            path: text("path")?,
        },
        other => {
            return Err(fail(
                codes::INVALID_ARGS,
                format!(
                    "a reference is a `project`, `host`, `type_library` or `native`, not `{other}`"
                ),
            ));
        }
    }))
}

/// The type libraries registered on this computer.
fn available_references() -> Value {
    let libraries: Vec<Value> = calcvba_com::installed_typelibs()
        .into_iter()
        .map(|library| {
            json!({
                "description": library.description,
                "guid": library.guid,
                "version_major": library.major_version,
                "version_minor": library.minor_version,
                "lcid": library.lcid,
                "path": library.path,
                "platforms": library.platforms,
            })
        })
        .collect();
    json!({"libraries": libraries})
}

fn workspace_failure(error: WorkspaceError) -> Failure {
    match error {
        WorkspaceError::DuplicateProject(_)
        | WorkspaceError::ProjectNameTaken { .. }
        | WorkspaceError::SameNameInReferences { .. }
        | WorkspaceError::SameNameInReferrer { .. } => {
            fail(codes::DUPLICATE_PROJECT, error.to_string())
        }
        WorkspaceError::DuplicateModule(_) => fail(codes::DUPLICATE_MODULE, error.to_string()),
        WorkspaceError::UnknownModule => fail(codes::MODULE_NOT_FOUND, error.to_string()),
        WorkspaceError::UnknownProject => fail(codes::PROJECT_NOT_FOUND, error.to_string()),
        WorkspaceError::InvalidRange { .. } => {
            fail(codes::POSITION_OUT_OF_RANGE, error.to_string())
        }
        WorkspaceError::Load(_) => fail(codes::LOAD_FAILED, error.to_string()),
        WorkspaceError::StaleSnapshot { expected, current } => stale(expected, current),
    }
}

fn stale(expected: u64, current: u64) -> Failure {
    Failure {
        code: codes::STALE_SNAPSHOT,
        message: format!("the workspace is at snapshot {current}, not {expected}"),
        details: Some(json!({"expected": expected, "current": current})),
    }
}

fn rename_refused(reason: &str, message: &str) -> Failure {
    Failure {
        code: codes::RENAME_REFUSED,
        message: message.to_string(),
        details: Some(json!({"reason": reason})),
    }
}

fn unknown_module() -> Failure {
    fail(codes::MODULE_NOT_FOUND, "unknown module")
}

fn round_ms(ms: f64) -> f64 {
    (ms * 1000.0).round() / 1000.0
}
