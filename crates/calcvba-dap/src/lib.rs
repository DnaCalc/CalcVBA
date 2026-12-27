//! The CalcVBA debug adapter: a separate process between the IDE and the host process that
//! executes the VBA. It speaks the Debug Adapter Protocol over stdio to the IDE (as netcoredbg
//! does for .NET) and the CalcVBA debug wire protocol over a loopback socket to the in-process
//! agent (`calcvba-debug-agent`). It owns everything DAP-specific: sequence numbers, the small
//! integer ids DAP clients expect, source paths and source references, launch and attach, the
//! launched process's output and exit code. See `docs/design/vm3-debugger.md`, "Debugger
//! process architecture".

pub mod framing;

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command as Process, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use calcvba_debug_wire::{
    BreakWatch, Command, ErrorCode, ErrorInfo, ErrorTrapping, EvaluateContext, Event, Hello, Line,
    Message, ModuleEdit, ModuleInfo, PROTOCOL, Rendezvous, Reply, Request, RunOutcome,
    SourceBreakpoint, StopReason, Variable, WatchKind, WireError, new_token, read_line,
    read_message, revision_text, write_message,
};
use serde_json::{Value, json};

use framing::{read_dap, write_dap};

/// How the adapter starts hosts it launches.
#[derive(Debug, Clone)]
pub struct AdapterConfig {
    /// The standalone host executable (`calcvba-cli`); a launch request's `hostPath` overrides it.
    pub host: PathBuf,
    /// Arguments before the program: the host's debug subcommand.
    pub host_args: Vec<String>,
}

/// What the adapter's loop handles. Agent inputs carry the generation of the connection they
/// came from: after a restart the old host's last lines and its close are ignored.
enum Input {
    Dap(Value),
    DapClosed,
    Agent(u64, Message),
    /// A response a newer agent sent that this adapter cannot read: fail its request.
    AgentUnreadable(u64, u64, String),
    AgentClosed(u64),
    Output(&'static str, String),
    /// A launched host's stdout or stderr reached its end.
    OutputClosed,
}

/// How long a launched host's exit waits for its last events and output lines: a process it
/// started can keep its stdout or stderr open.
const DRAIN: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Launch,
    Attach,
}

struct Pending {
    seq: i64,
    command: String,
    arguments: Value,
    /// The adapter's own request (a restart's replay): no DAP response.
    internal: bool,
    /// A replayed setBreakpoints: the DAP ids the client already has for these breakpoints.
    replay: Option<Vec<u64>>,
    /// An applyEdits: the files' documents once the run takes it.
    documents: Documents,
}

/// Files and the text the client gives for them, or none: the file's own.
type Documents = Vec<(PathBuf, Option<Document>)>;

/// The text the client gave for a file in place of what the file holds: the launch's
/// `sourceTexts`, or an edit the run took.
struct Document {
    text: String,
    /// The revision of what the file held then. A file that holds something else now was
    /// saved since, and is the newer text.
    file: Option<String>,
}

/// A statement `gotoTargets` offered, in its module's text of `revision`.
struct GotoTarget {
    module: u64,
    revision: String,
    line: u32,
    column: u32,
}

/// The client's last setBreakpoints for one source, to replay after a restart.
struct BreakpointSet {
    /// The source's identity: its path, source reference or name.
    key: String,
    arguments: Value,
    /// DAP ids of its breakpoints, in request order.
    ids: Vec<u64>,
}

struct Adapter<W: Write> {
    out: W,
    seq: i64,
    inputs: Sender<Input>,
    agent: Option<TcpStream>,
    child: Option<Child>,
    mode: Option<Mode>,
    modules: Vec<ModuleInfo>,
    next_id: u64,
    pending: HashMap<u64, Pending>,
    /// DAP frame id `i + 1` is the agent's frame `frames[i]`; valid for one stop.
    frames: Vec<u64>,
    /// DAP variables reference `i + 1` is the agent's reference `references[i]`.
    references: Vec<u64>,
    /// DAP goto targets by id, valid for one stop and until an edit of their module. No id
    /// is used twice.
    goto_targets: HashMap<u64, GotoTarget>,
    next_goto_target: u64,
    exited: bool,
    terminated: bool,
    agent_connected: bool,
    supports_watch_context: bool,
    config: AdapterConfig,
    /// The Error Trapping option the client chose.
    trapping: ErrorTrapping,
    /// The run-time error VBA is stopped at.
    error: Option<ErrorInfo>,
    /// VBA is stopped (between a stopped event and a resume).
    paused: bool,
    /// The connection to the current host's agent.
    generation: u64,
    /// The launch request's arguments, for a restart.
    launched: Option<Value>,
    /// The files whose text the client gave, which the host runs and the client's lines are
    /// in ([`Adapter::document`]).
    documents: Vec<(PathBuf, Document)>,
    /// DAP breakpoint ids are the adapter's: agent id -> DAP id for the current host.
    breakpoint_ids: HashMap<u64, u64>,
    next_breakpoint: u64,
    breakpoint_sets: Vec<BreakpointSet>,
    /// The client's last setDataBreakpoints and the DAP ids it got, to replay after a restart.
    data_breakpoints: Option<(Value, Vec<u64>)>,
    /// Agent break watch id -> DAP id for the current host.
    watch_ids: HashMap<u64, u64>,
    /// Lines of the launched host's Debug.Print output the agent sent whose copy on the host's
    /// stderr has not been read yet, by text (below zero: the copy came first).
    echoes: HashMap<String, i64>,
    /// The launched hosts' stdout and stderr pipes not yet at their end.
    open_pipes: usize,
    /// When the launched host was seen to have exited, its exit not yet reported.
    child_ended: Option<Instant>,
}

/// Line `line` (1-based) of `text`, trimmed, when it has any text; lines break at CR, LF and
/// CRLF.
fn line_text(text: &str, line: u32) -> Option<&str> {
    let mut rest = text;
    for _ in 1..line {
        let end = rest.find(['\r', '\n'])?;
        let skip = if rest[end..].starts_with("\r\n") {
            2
        } else {
            1
        };
        rest = &rest[end + skip..];
    }
    let end = rest.find(['\r', '\n']).unwrap_or(rest.len());
    Some(rest[..end].trim_matches([' ', '\t'])).filter(|l| !l.is_empty())
}

fn str_arg<'a>(arguments: &'a Value, name: &str) -> Option<&'a str> {
    arguments.get(name).and_then(Value::as_str)
}

/// The text of the file at `path`, read as the host reads a module's: UTF-8, else a character
/// a byte.
fn file_text(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    Some(
        String::from_utf8(bytes)
            .unwrap_or_else(|error| error.into_bytes().iter().map(|&b| char::from(b)).collect()),
    )
}

fn same_path(a: &Path, b: &Path) -> bool {
    let canonical = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let (a, b) = (canonical(a), canonical(b));
    if cfg!(windows) {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    } else {
        a == b
    }
}

/// Serve one debug session over `input`/`output` (the adapter's stdin and stdout).
pub fn serve(
    input: impl Read + Send + 'static,
    output: impl Write,
    config: AdapterConfig,
) -> io::Result<()> {
    let (inputs, receiver) = mpsc::channel();
    {
        let inputs = inputs.clone();
        std::thread::Builder::new()
            .name("calcvba-dap-stdin".into())
            .spawn(move || {
                let mut input = BufReader::new(input);
                while let Ok(Some(message)) = read_dap(&mut input) {
                    if inputs.send(Input::Dap(message)).is_err() {
                        return;
                    }
                }
                let _ = inputs.send(Input::DapClosed);
            })?;
    }
    Adapter::new(output, inputs, config).run(receiver)
}

impl<W: Write> Adapter<W> {
    fn new(out: W, inputs: Sender<Input>, config: AdapterConfig) -> Self {
        Adapter {
            out,
            seq: 0,
            inputs,
            agent: None,
            child: None,
            mode: None,
            modules: Vec::new(),
            next_id: 0,
            pending: HashMap::new(),
            frames: Vec::new(),
            references: Vec::new(),
            goto_targets: HashMap::new(),
            next_goto_target: 0,
            exited: false,
            terminated: false,
            agent_connected: false,
            supports_watch_context: false,
            config,
            trapping: ErrorTrapping::Off,
            error: None,
            paused: false,
            generation: 0,
            launched: None,
            documents: Vec::new(),
            breakpoint_ids: HashMap::new(),
            next_breakpoint: 0,
            breakpoint_sets: Vec::new(),
            data_breakpoints: None,
            watch_ids: HashMap::new(),
            echoes: HashMap::new(),
            open_pipes: 0,
            child_ended: None,
        }
    }

    fn run(&mut self, receiver: Receiver<Input>) -> io::Result<()> {
        loop {
            match receiver.recv_timeout(Duration::from_millis(50)) {
                Ok(Input::Dap(message)) => {
                    if !self.dap(message)? {
                        return Ok(());
                    }
                }
                Ok(Input::DapClosed) => {
                    self.end_child();
                    return Ok(());
                }
                Ok(Input::Agent(generation, message)) if generation == self.generation => {
                    self.agent_message(message)?;
                }
                Ok(Input::AgentUnreadable(generation, id, error))
                    if generation == self.generation =>
                {
                    if let Some(pending) = self.pending.remove(&id)
                        && !pending.internal
                    {
                        let message = format!(
                            "the CalcVBA host sent a reply this adapter cannot read (a newer host?): {error}"
                        );
                        self.fail(pending.seq, &pending.command, &message)?;
                    }
                }
                Ok(Input::AgentClosed(generation)) if generation == self.generation => {
                    self.agent = None;
                    if self.mode == Some(Mode::Attach) {
                        self.terminate_session()?;
                    }
                }
                // From a host a restart ended.
                Ok(Input::Agent(..) | Input::AgentUnreadable(..) | Input::AgentClosed(_)) => {}
                Ok(Input::Output(category, text)) => {
                    // While the agent is connected, Debug.Print reaches the IDE through it; the
                    // host's own stderr copy would repeat it, also a copy read after the agent
                    // closed.
                    let copy = category == "stderr" && self.agent_connected && self.echo(&text);
                    if !copy
                        && (category == "stdout" || !self.agent_connected || self.agent.is_none())
                    {
                        self.event("output", json!({"category": category, "output": text}))?;
                    }
                }
                Ok(Input::OutputClosed) => self.open_pipes = self.open_pipes.saturating_sub(1),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
            self.poll_child()?;
        }
    }

    fn send(&mut self, mut message: Value) -> io::Result<()> {
        self.seq += 1;
        message["seq"] = json!(self.seq);
        write_dap(&mut self.out, &message)
    }

    fn event(&mut self, event: &str, body: Value) -> io::Result<()> {
        self.send(json!({"type": "event", "event": event, "body": body}))
    }

    fn agent_capabilities(&mut self) -> io::Result<()> {
        self.event(
            "capabilities",
            json!({"capabilities": {"supportsWatchContext": self.supports_watch_context}}),
        )
    }

    fn respond(&mut self, seq: i64, command: &str, body: Value) -> io::Result<()> {
        self.send(json!({
            "type": "response", "request_seq": seq, "success": true,
            "command": command, "body": body,
        }))
    }

    fn fail(&mut self, seq: i64, command: &str, message: &str) -> io::Result<()> {
        self.send(json!({
            "type": "response", "request_seq": seq, "success": false,
            "command": command, "message": message,
            "body": {"error": {"id": 1, "format": message, "showUser": true}},
        }))
    }

    /// A request the agent refused: the error carries the agent's code (`variables.code`,
    /// `needsReset`, `compile`, ...), so an IDE offers the VBE's reset prompt for an edit that
    /// needs a reset and not for one that does not compile.
    fn fail_with(
        &mut self,
        seq: i64,
        command: &str,
        message: &str,
        code: calcvba_debug_wire::ErrorCode,
    ) -> io::Result<()> {
        let code = serde_json::to_value(code).unwrap_or(Value::Null);
        self.send(json!({
            "type": "response", "request_seq": seq, "success": false,
            "command": command, "message": message,
            "body": {"error": {
                "id": 1, "format": message, "showUser": true, "variables": {"code": code},
            }},
        }))
    }

    /// Whether a stderr `line` is the host's copy of Debug.Print output the agent sent.
    fn echo(&mut self, line: &str) -> bool {
        let count = self.echoes.entry(line.to_string()).or_default();
        let copy = *count > 0 || self.agent.is_some();
        if copy {
            *count -= 1;
        }
        if *count == 0 {
            self.echoes.remove(line);
        }
        copy
    }

    fn poll_child(&mut self) -> io::Result<()> {
        let status = match self.child.as_mut().map(Child::try_wait) {
            Some(Ok(Some(status))) => status,
            _ => return Ok(()),
        };
        // What the host sent before it ended reaches the IDE before its exit: its agent's last
        // events and its last output lines.
        let ended = *self.child_ended.get_or_insert_with(Instant::now);
        if (self.agent.is_some() || self.open_pipes > 0) && ended.elapsed() < DRAIN {
            return Ok(());
        }
        self.child = None;
        self.child_ended = None;
        if !self.exited {
            self.exited = true;
            self.event("exited", json!({"exitCode": status.code().unwrap_or(-1)}))?;
        }
        self.terminate_session()
    }

    fn terminate_session(&mut self) -> io::Result<()> {
        if !self.terminated {
            self.terminated = true;
            self.event("terminated", json!({}))?;
        }
        Ok(())
    }

    fn end_child(&mut self) {
        self.child_ended = None;
        if let Some(mut child) = self.child.take() {
            let deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < deadline {
                if let Ok(Some(_)) = child.try_wait() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            // Only the host this adapter launched.
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    /// Forward a command to the agent; its response is answered as DAP request `seq`.
    fn forward(
        &mut self,
        seq: i64,
        command: &str,
        arguments: Value,
        wire: Command,
    ) -> io::Result<()> {
        let Some(agent) = self.agent.as_mut() else {
            return self.fail(seq, command, "no CalcVBA host is connected");
        };
        self.next_id += 1;
        let id = self.next_id;
        write_message(agent, &Message::Request(Request { id, command: wire }))?;
        self.pending.insert(
            id,
            Pending {
                seq,
                command: command.to_string(),
                arguments,
                internal: false,
                replay: None,
                documents: Vec::new(),
            },
        );
        Ok(())
    }

    /// Send the adapter's own request; its reply is handled here, not answered.
    fn internal(&mut self, wire: Command, arguments: Value, replay: Option<Vec<u64>>) {
        let command = match &wire {
            Command::SetBreakpoints { .. } => "setBreakpoints",
            _ => "internal",
        };
        self.internal_as(command, wire, arguments, replay);
    }

    fn internal_as(
        &mut self,
        command: &str,
        wire: Command,
        arguments: Value,
        replay: Option<Vec<u64>>,
    ) {
        let Some(agent) = self.agent.as_mut() else {
            return;
        };
        self.next_id += 1;
        let id = self.next_id;
        if write_message(agent, &Message::Request(Request { id, command: wire })).is_ok() {
            self.pending.insert(
                id,
                Pending {
                    seq: 0,
                    command: command.into(),
                    arguments,
                    internal: true,
                    replay,
                    documents: Vec::new(),
                },
            );
        }
    }

    /// The DAP id of the current host's breakpoint or break watch `agent` (the agent numbers
    /// both together).
    fn breakpoint_id(&self, agent: u64) -> u64 {
        self.breakpoint_ids
            .get(&agent)
            .or_else(|| self.watch_ids.get(&agent))
            .copied()
            .unwrap_or(agent)
    }

    /// A source's identity across hosts: the module it names (one file can be a module of
    /// several linked projects), else its path, else its source reference, else its name.
    fn source_key(&self, source: &Value) -> String {
        if let Ok(info) = self.resolve(source) {
            return format!(
                "module:{}.{}",
                info.project.to_lowercase(),
                info.name.to_lowercase()
            );
        }
        if let Some(path) = str_arg(source, "path") {
            let path = Path::new(path);
            return path
                .canonicalize()
                .unwrap_or_else(|_| path.to_path_buf())
                .to_string_lossy()
                .into_owned();
        }
        match source.get("sourceReference").and_then(Value::as_u64) {
            Some(reference) => format!("#{reference}"),
            None => format!("name:{}", str_arg(source, "name").unwrap_or("")),
        }
    }

    /// The wire request for a DAP setBreakpoints, or why the source names no one module of the
    /// program.
    fn breakpoints_command(&self, arguments: &Value) -> Result<Command, String> {
        let source = arguments.get("source").cloned().unwrap_or(json!({}));
        let breakpoints: Vec<SourceBreakpoint> = arguments
            .get("breakpoints")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(|b| {
                        Some(SourceBreakpoint {
                            line: u32::try_from(b.get("line")?.as_u64()?).ok()?,
                            column: b
                                .get("column")
                                .and_then(Value::as_u64)
                                .and_then(|c| u32::try_from(c).ok()),
                            condition: str_arg(b, "condition").map(str::to_string),
                            hit_condition: str_arg(b, "hitCondition").map(str::to_string),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        // The client's lines are in an edited buffer, not in any text the host compiled: give
        // a revision no compiled module has, so nothing binds.
        let modified = arguments
            .get("sourceModified")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let (module, revision) = self.module_of(&source)?;
        Ok(Command::SetBreakpoints {
            module,
            revision: if modified {
                "modified".into()
            } else {
                revision
            },
            breakpoints,
        })
    }

    /// The break watches a DAP setDataBreakpoints names, one per breakpoint: `None` for a dataId
    /// that is not `changes:<context>:expression` or `true:<context>:expression`, the context
    /// being the Watch dialog's: `Module.Procedure`, `Module` (All Procedures) or empty (All
    /// Modules).
    fn break_watches(arguments: &Value) -> Vec<Option<BreakWatch>> {
        arguments
            .get("breakpoints")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .map(|b| {
                        let id = str_arg(b, "dataId")?;
                        let (kind, rest) = id.split_once(':')?;
                        let (procedure, expression) = rest.split_once(':')?;
                        let kind = match kind {
                            "changes" => WatchKind::WhenChanged,
                            "true" => WatchKind::WhenTrue,
                            _ => return None,
                        };
                        Some(BreakWatch {
                            procedure: procedure.to_string(),
                            expression: expression.to_string(),
                            kind,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The VBE's Reset and a fresh run of the launch (dc-jz14k.6): end the host, start it again
    /// on the files as they are now, with the edits the run took that no file has been saved
    /// over, then replay the client's exception filter and breakpoints and let it run.
    fn restart(&mut self, seq: i64, arguments: &Value) -> io::Result<()> {
        if self.mode != Some(Mode::Launch) {
            return self.fail(
                seq,
                "restart",
                "restart needs a launch session; in an attach session terminate is the Reset",
            );
        }
        let launch = arguments
            .get("arguments")
            .filter(|launch| launch.get("program").is_some())
            .cloned()
            .unwrap_or_else(|| self.launch_again());
        if let Some(agent) = self.agent.as_mut() {
            self.next_id += 1;
            let request = Request {
                id: self.next_id,
                command: Command::Terminate,
            };
            let _ = write_message(agent, &Message::Request(request));
        }
        self.agent = None;
        self.end_child();
        self.resumed();
        for (_, pending) in std::mem::take(&mut self.pending) {
            if !pending.internal {
                self.fail(pending.seq, &pending.command, "the session restarted")?;
            }
        }
        self.breakpoint_ids.clear();
        self.watch_ids.clear();
        self.echoes.clear();
        if let Err(error) = self.launch(&launch) {
            self.fail(seq, "restart", &error)?;
            return self.terminate_session();
        }
        if self.trapping != ErrorTrapping::Off {
            let trapping = self.trapping;
            self.internal(Command::SetErrorTrapping { trapping }, json!({}), None);
        }
        let sets: Vec<(Value, Vec<u64>)> = self
            .breakpoint_sets
            .iter()
            .map(|set| (set.arguments.clone(), set.ids.clone()))
            .collect();
        for (arguments, ids) in sets {
            if let Ok(wire) = self.breakpoints_command(&arguments) {
                self.internal(wire, arguments, Some(ids));
            }
        }
        if let Some((arguments, ids)) = self.data_breakpoints.clone() {
            let watches = Self::break_watches(&arguments)
                .into_iter()
                .flatten()
                .collect();
            self.internal_as(
                "setDataBreakpoints",
                Command::SetBreakWatches { watches },
                arguments,
                Some(ids),
            );
        }
        self.internal(Command::ConfigurationDone, json!({}), None);
        self.respond(seq, "restart", json!({}))?;
        self.agent_capabilities()
    }

    fn resumed(&mut self) {
        self.frames.clear();
        self.references.clear();
        self.goto_targets.clear();
        self.error = None;
        self.paused = false;
    }

    fn info(&self, id: u64) -> Option<&ModuleInfo> {
        self.modules.iter().find(|info| info.id == id)
    }

    /// The DAP source for a module id: its file when it has one, else a `sourceReference`
    /// equal to the id. A name another project also uses is qualified by the project. The
    /// source names its module in `adapterData` (`{project, module}`), which a client hands
    /// back unchanged: one file can be a module of several linked projects (cvr1 12:19 finding
    /// 3), and the module identity outlives this host's module ids (a restart).
    fn source_of(&self, id: u64) -> Value {
        let Some(info) = self.info(id) else {
            return json!({"name": format!("module {id}"), "sourceReference": id});
        };
        let identity = json!({"project": info.project, "module": info.name});
        if let Some(path) = &info.path {
            let name = Path::new(path)
                .file_name()
                .map_or_else(|| info.name.clone(), |n| n.to_string_lossy().into_owned());
            return json!({"name": name, "path": path, "origin": info.project,
                "adapterData": identity});
        }
        let shared = self
            .modules
            .iter()
            .any(|other| other.id != id && other.name.eq_ignore_ascii_case(&info.name));
        let name = if shared && !info.project.is_empty() {
            format!("{}.{}", info.project, info.name)
        } else {
            info.name.clone()
        };
        json!({"name": name, "sourceReference": id, "origin": info.project,
            "adapterData": identity})
    }

    /// The compiled module a DAP source names: the module its `adapterData` names, else the
    /// one module read from its path (`origin` choosing the project when several linked
    /// projects include the file), else its `sourceReference`, else the one module with its
    /// name. A path several modules share, with no project to choose one, names none.
    fn resolve(&self, source: &Value) -> Result<&ModuleInfo, String> {
        let named = source
            .get("adapterData")
            .and_then(|data| Some((str_arg(data, "project")?, str_arg(data, "module")?)));
        if let Some((project, module)) = named {
            return self
                .modules
                .iter()
                .find(|info| {
                    info.project.eq_ignore_ascii_case(project)
                        && info.name.eq_ignore_ascii_case(module)
                })
                .ok_or_else(|| format!("no module {project}.{module} in the program"));
        }
        if let Some(path) = str_arg(source, "path") {
            let mut read: Vec<&ModuleInfo> = self
                .modules
                .iter()
                .filter(|info| {
                    info.path
                        .as_deref()
                        .is_some_and(|own| same_path(Path::new(own), Path::new(path)))
                })
                .collect();
            if read.len() > 1
                && let Some(origin) = str_arg(source, "origin")
                && read
                    .iter()
                    .any(|info| info.project.eq_ignore_ascii_case(origin))
            {
                read.retain(|info| info.project.eq_ignore_ascii_case(origin));
            }
            match read.as_slice() {
                [info] => return Ok(info),
                [] => {}
                several => {
                    let projects: Vec<&str> =
                        several.iter().map(|info| info.project.as_str()).collect();
                    return Err(format!(
                        "{path} is a module of more than one linked project ({}): name the project in the source's origin",
                        projects.join(", ")
                    ));
                }
            }
        }
        if let Some(reference) = source.get("sourceReference").and_then(Value::as_u64)
            && let Some(info) = self.info(reference)
        {
            return Ok(info);
        }
        let unknown = || "not a module of the program being debugged".to_string();
        let name = str_arg(source, "name").ok_or_else(unknown)?;
        let stem = Path::new(name)
            .file_stem()
            .map_or(name.to_string(), |stem| stem.to_string_lossy().into_owned());
        let mut named = self.modules.iter().filter(|info| {
            info.name.eq_ignore_ascii_case(&stem)
                || format!("{}.{}", info.project, info.name).eq_ignore_ascii_case(&stem)
        });
        let info = named.next().ok_or_else(unknown)?;
        match named.next() {
            None => Ok(info),
            Some(_) => Err(format!(
                "{name} names a module of more than one linked project: name the project"
            )),
        }
    }

    /// The compiled module a DAP source names ([`Self::resolve`]), and the revision of the
    /// text the client's lines are in. A client mapping into a `source` reply can give
    /// that reply's revision. Ordinary file positions use the file's document revision.
    fn module_of(&self, source: &Value) -> Result<(u64, String), String> {
        let info = self.resolve(source)?;
        if let Some(revision) = source
            .get("adapterData")
            .and_then(|data| str_arg(data, "positionRevision"))
        {
            return Ok((info.id, revision.to_string()));
        }
        let revision = Self::file_of(info, source)
            .and_then(|path| self.document(path))
            .map_or_else(|| info.revision.clone(), |text| revision_text(&text));
        Ok((info.id, revision))
    }

    /// The file a DAP source for the module `info` is of: the source's path, else the
    /// module's own file.
    fn file_of<'a>(info: &'a ModuleInfo, source: &'a Value) -> Option<&'a Path> {
        str_arg(source, "path")
            .or(info.path.as_deref())
            .map(Path::new)
    }

    /// The text of the file at `path` as the client has it: the one the client gave (the
    /// launch's `sourceTexts`, an edit the run took), unless the file has been saved since;
    /// else what the file holds.
    fn document(&self, path: &Path) -> Option<String> {
        match self.given(path) {
            Some(document) => Some(document.text.clone()),
            None => file_text(path),
        }
    }

    /// The text the client gave for the file at `path`, if the file has not been saved since.
    fn given(&self, path: &Path) -> Option<&Document> {
        let (_, document) = self
            .documents
            .iter()
            .find(|(own, _)| same_path(own, path))?;
        match file_text(path) {
            Some(text) if document.file.as_deref() != Some(&*revision_text(&text)) => None,
            _ => Some(document),
        }
    }

    /// The client's text for the file at `path` from now on.
    fn give(text: String, path: &Path) -> Document {
        Document {
            text,
            file: file_text(path).map(|text| revision_text(&text)),
        }
    }

    /// The edits of an applyEdits request, and the documents their files have once the run
    /// takes them: an edit's text, or the file's own for an edit without text.
    fn edits_of(&self, arguments: &Value) -> Result<(Vec<ModuleEdit>, Documents), String> {
        let items = arguments
            .get("edits")
            .and_then(Value::as_array)
            .ok_or("applyEdits needs edits")?;
        let mut edits = Vec::with_capacity(items.len());
        let mut documents = Vec::new();
        for item in items {
            let source = item.get("source").cloned().unwrap_or(json!({}));
            let info = self
                .resolve(&source)
                .map_err(|why| format!("unknown source {source}: {why}"))?;
            let file = Self::file_of(info, &source);
            let text = match str_arg(item, "text") {
                Some(text) => text.to_string(),
                None => {
                    let path = file.ok_or("an edit without text needs a source path")?;
                    file_text(path).ok_or_else(|| format!("cannot read {}", path.display()))?
                }
            };
            if let Some(path) = file {
                let given = str_arg(item, "text").map(|text| Self::give(text.into(), path));
                documents.push((path.to_path_buf(), given));
            }
            edits.push(ModuleEdit {
                module: info.id,
                text,
            });
        }
        Ok((edits, documents))
    }

    /// Set the documents of an edit the run took.
    fn edited_documents(&mut self, documents: Documents) {
        for (path, document) in documents {
            self.documents.retain(|(own, _)| !same_path(own, &path));
            if let Some(document) = document {
                self.documents.push((path, document));
            }
        }
    }

    /// The launch's arguments for a restart: the files' text is what the client last gave, or
    /// saved since.
    fn launch_again(&self) -> Value {
        let mut launch = self.launched.clone().unwrap_or(json!({}));
        let texts: Vec<Value> = self
            .documents
            .iter()
            .filter_map(|(path, _)| {
                let document = self.given(path)?;
                Some(json!({"path": path, "text": document.text}))
            })
            .collect();
        if texts.is_empty() {
            if let Some(launch) = launch.as_object_mut() {
                launch.remove("sourceTexts");
            }
        } else {
            launch["sourceTexts"] = Value::Array(texts);
        }
        launch
    }

    fn handle_id(list: &mut Vec<u64>, agent: u64) -> u64 {
        list.push(agent);
        list.len() as u64
    }

    fn lookup(list: &[u64], id: u64) -> Option<u64> {
        list.get((id as usize).checked_sub(1)?).copied()
    }

    /// Handle one DAP message; `false` ends the session.
    fn dap(&mut self, message: Value) -> io::Result<bool> {
        if str_arg(&message, "type") != Some("request") {
            return Ok(true);
        }
        let seq = message.get("seq").and_then(Value::as_i64).unwrap_or(0);
        let command = str_arg(&message, "command").unwrap_or("").to_string();
        let arguments = message.get("arguments").cloned().unwrap_or(json!({}));
        match command.as_str() {
            "initialize" => {
                self.respond(
                    seq,
                    &command,
                    json!({
                        "supportsConfigurationDoneRequest": true,
                        "supportsTerminateRequest": true,
                        "supportsEvaluateForHovers": true,
                        "supportsConditionalBreakpoints": false,
                        "supportsHitConditionalBreakpoints": false,
                        "supportsBreakpointLocationsRequest": true,
                        "supportsLoadedSourcesRequest": true,
                        "supportsDataBreakpoints": true,
                        "supportsSetVariable": true,
                        "supportsSetExpression": true,
                        "supportsRestartRequest": true,
                        "supportsStepBack": false,
                        "supportsExceptionInfoRequest": true,
                        "supportsGotoTargetsRequest": true,
                        "supportsWatchContext": false,
                        // The VBE's Error Trapping options (Tools > Options > General), worded
                        // as the Options dialog's documentation words them. They are one
                        // choice: with several filters set, the widest applies.
                        "exceptionBreakpointFilters": [
                            {"filter": "all", "label": "Break on All Errors", "default": false,
                             "description": "Any error causes the project to enter break mode, whether or not an error handler is active and whether or not the code is in a class module."},
                            {"filter": "classModule", "label": "Break in Class Module", "default": false,
                             "description": "Any unhandled error produced in a class module causes the project to enter break mode at the line of code in the class module which produced the error."},
                            {"filter": "unhandled", "label": "Break on Unhandled Errors", "default": true,
                             "description": "If an error handler is active, the error is trapped without entering break mode. If there is no active error handler, the error causes the project to enter break mode. An unhandled error in a class module, however, causes the project to enter break mode on the line of code that invoked the offending procedure of the class."},
                        ],
                    }),
                )?;
            }
            "launch" => match self.launch(&arguments) {
                Ok(()) => {
                    self.respond(seq, &command, json!({}))?;
                    self.agent_capabilities()?;
                    self.event("initialized", json!({}))?;
                }
                Err(error) => self.fail(seq, &command, &error)?,
            },
            "attach" => match self.attach(&arguments) {
                Ok(()) => {
                    self.respond(seq, &command, json!({}))?;
                    self.agent_capabilities()?;
                    self.event("initialized", json!({}))?;
                }
                Err(error) => self.fail(seq, &command, &error)?,
            },
            "setBreakpoints" => match self.breakpoints_command(&arguments) {
                Ok(wire) => self.forward(seq, &command, arguments, wire)?,
                Err(message) => {
                    let unbound: Vec<Value> = arguments
                        .get("breakpoints")
                        .and_then(Value::as_array)
                        .map(|list| {
                            list.iter()
                                .map(|b| {
                                    json!({"verified": false, "line": b.get("line"),
                                        "message": message})
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    self.respond(seq, &command, json!({"breakpoints": unbound}))?;
                }
            },
            "breakpointLocations" => {
                let source = arguments.get("source").cloned().unwrap_or(json!({}));
                let line = arguments
                    .get("line")
                    .and_then(Value::as_u64)
                    .and_then(|line| u32::try_from(line).ok())
                    .unwrap_or(1);
                let end_line = arguments
                    .get("endLine")
                    .and_then(Value::as_u64)
                    .and_then(|line| u32::try_from(line).ok());
                match self.module_of(&source) {
                    Ok((module, revision)) => {
                        let wire = Command::BreakpointLocations {
                            module,
                            revision,
                            line,
                            end_line,
                        };
                        self.forward(seq, &command, arguments, wire)?;
                    }
                    Err(_) => self.respond(seq, &command, json!({"breakpoints": []}))?,
                }
            }
            // The VBE's Set Next Statement: a line's target is the statement that starts on it
            // (as a breakpoint binds), in the text the module was compiled from; `goto` asks
            // the agent, which refuses a line outside the stopped procedure with the VBE's
            // message.
            "gotoTargets" => {
                let source = arguments.get("source").cloned().unwrap_or(json!({}));
                let line = arguments
                    .get("line")
                    .and_then(Value::as_u64)
                    .and_then(|line| u32::try_from(line).ok())
                    .unwrap_or(1);
                match self.module_of(&source) {
                    Ok((module, revision)) => {
                        let wire = Command::BreakpointLocations {
                            module,
                            revision,
                            line,
                            end_line: None,
                        };
                        self.forward(seq, &command, arguments, wire)?;
                    }
                    Err(why) => self.fail(seq, &command, &why)?,
                }
            }
            "goto" => {
                let target = arguments
                    .get("targetId")
                    .and_then(Value::as_u64)
                    .and_then(|id| self.goto_targets.get(&id));
                match target {
                    Some(target) => {
                        let wire = Command::SetNextStatement {
                            module: target.module,
                            revision: Some(target.revision.clone()),
                            line: target.line,
                            column: Some(target.column),
                        };
                        self.forward(seq, &command, arguments, wire)?;
                    }
                    None => self.fail(
                        seq,
                        &command,
                        "the goto target is from an earlier stop or before an edit: ask for the line's targets again",
                    )?,
                }
            }
            "setExceptionBreakpoints" => {
                let filters: Vec<&str> = arguments
                    .get("filters")
                    .and_then(Value::as_array)
                    .map(|list| list.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                let trapping = if filters.contains(&"all") {
                    ErrorTrapping::BreakOnAllErrors
                } else if filters.contains(&"classModule") {
                    ErrorTrapping::BreakInClassModule
                } else if filters.contains(&"unhandled") {
                    ErrorTrapping::BreakOnUnhandledErrors
                } else {
                    ErrorTrapping::Off
                };
                self.trapping = trapping;
                self.forward(
                    seq,
                    &command,
                    arguments,
                    Command::SetErrorTrapping { trapping },
                )?;
            }
            "configurationDone" => {
                self.forward(seq, &command, arguments, Command::ConfigurationDone)?;
            }
            "exceptionInfo" => match self.error.clone() {
                Some(error) => {
                    let mode = if self.trapping == ErrorTrapping::BreakOnAllErrors {
                        "always"
                    } else {
                        "unhandled"
                    };
                    self.respond(
                        seq,
                        &command,
                        json!({
                            "exceptionId": error.number.to_string(),
                            "description": match &error.explanation {
                                Some(why) => format!("{}\n{why}", error.description),
                                None => error.description.clone(),
                            },
                            "breakMode": mode,
                            "details": {
                                "message": format!(
                                    "Run-time error '{}':\n\n{}",
                                    error.number, error.description
                                ),
                                "typeName": "Run-time error",
                            },
                        }),
                    )?;
                }
                None => self.fail(seq, &command, "VBA is not stopped at a run-time error")?,
            },
            "restart" => self.restart(seq, &arguments)?,
            "dataBreakpointInfo" => {
                let reference = arguments
                    .get("variablesReference")
                    .and_then(Value::as_u64)
                    .filter(|&id| id != 0);
                let wire = Command::WatchTarget {
                    reference: reference.and_then(|id| Self::lookup(&self.references, id)),
                    variable: str_arg(&arguments, "name").unwrap_or("").to_string(),
                    frame: arguments
                        .get("frameId")
                        .and_then(Value::as_u64)
                        .and_then(|id| Self::lookup(&self.frames, id)),
                };
                if reference.is_some()
                    && matches!(
                        wire,
                        Command::WatchTarget {
                            reference: None,
                            ..
                        }
                    )
                {
                    self.respond(
                        seq,
                        &command,
                        json!({"dataId": null, "description": "unknown variables reference"}),
                    )?;
                } else {
                    self.forward(seq, &command, arguments, wire)?;
                }
            }
            "setDataBreakpoints" => {
                let watches = Self::break_watches(&arguments);
                let wire = Command::SetBreakWatches {
                    watches: watches.iter().flatten().cloned().collect(),
                };
                self.forward(seq, &command, arguments, wire)?;
            }
            "loadedSources" => {
                let sources: Vec<Value> = self
                    .modules
                    .iter()
                    .map(|info| self.source_of(info.id))
                    .collect();
                self.respond(seq, &command, json!({"sources": sources}))?;
            }
            "threads" => {
                self.respond(
                    seq,
                    &command,
                    json!({"threads": [{"id": 1, "name": "VBA"}]}),
                )?;
            }
            "stackTrace" => self.forward(seq, &command, arguments, Command::StackTrace)?,
            "scopes" => {
                let frame = arguments
                    .get("frameId")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                match Self::lookup(&self.frames, frame) {
                    Some(frame) => {
                        self.forward(seq, &command, arguments, Command::Scopes { frame })?;
                    }
                    None => self.fail(seq, &command, "unknown frame")?,
                }
            }
            "variables" => {
                let reference = arguments
                    .get("variablesReference")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let number = |name: &str| {
                    arguments
                        .get(name)
                        .and_then(Value::as_u64)
                        .and_then(|n| u32::try_from(n).ok())
                };
                let (start, count) = (number("start"), number("count").filter(|&n| n > 0));
                match Self::lookup(&self.references, reference) {
                    Some(reference) => {
                        let wire = Command::Variables {
                            reference,
                            start,
                            count,
                        };
                        self.forward(seq, &command, arguments, wire)?;
                    }
                    None => self.respond(seq, &command, json!({"variables": []}))?,
                }
            }
            "evaluate" => {
                let expression = str_arg(&arguments, "expression").unwrap_or("").to_string();
                let frame = arguments
                    .get("frameId")
                    .and_then(Value::as_u64)
                    .and_then(|id| Self::lookup(&self.frames, id));
                let context = match str_arg(&arguments, "context") {
                    Some("repl") => EvaluateContext::Repl,
                    Some("hover") => EvaluateContext::Hover,
                    _ => EvaluateContext::Watch,
                };
                // CalcVBA's own argument: the Watch dialog's context, as a break watch's
                // dataId gives it, in place of a frame the client would choose.
                let wire = match str_arg(&arguments, "watchContext") {
                    Some(_) if !self.supports_watch_context => {
                        self.fail_with(
                            seq,
                            &command,
                            "the connected CalcVBA agent does not support scoped watches",
                            ErrorCode::Unsupported,
                        )?;
                        return Ok(true);
                    }
                    Some(scope) => Command::EvaluateWatch {
                        context: scope.to_string(),
                        expression,
                    },
                    None => Command::Evaluate {
                        expression,
                        frame,
                        context,
                    },
                };
                self.forward(seq, &command, arguments, wire)?;
            }
            "setVariable" => {
                let reference = arguments
                    .get("variablesReference")
                    .and_then(Value::as_u64)
                    .and_then(|id| Self::lookup(&self.references, id));
                let name = str_arg(&arguments, "name").unwrap_or("").to_string();
                let value = str_arg(&arguments, "value").unwrap_or("").to_string();
                match reference {
                    Some(reference) => {
                        let wire = Command::SetVariable {
                            reference,
                            variable: name,
                            value,
                        };
                        self.forward(seq, &command, arguments, wire)?;
                    }
                    None => self.fail(seq, &command, "unknown variables reference")?,
                }
            }
            "setExpression" => {
                let wire = Command::SetExpression {
                    expression: str_arg(&arguments, "expression").unwrap_or("").to_string(),
                    value: str_arg(&arguments, "value").unwrap_or("").to_string(),
                    frame: arguments
                        .get("frameId")
                        .and_then(Value::as_u64)
                        .and_then(|id| Self::lookup(&self.frames, id)),
                };
                self.forward(seq, &command, arguments, wire)?;
            }
            "source" => {
                let module = match arguments.get("source").map(|source| self.resolve(source)) {
                    Some(Ok(info)) => Ok(info.id),
                    named => arguments
                        .get("sourceReference")
                        .and_then(Value::as_u64)
                        .and_then(|reference| self.info(reference))
                        .map(|info| info.id)
                        .ok_or_else(|| match named {
                            Some(Err(why)) => why,
                            _ => "unknown source".to_string(),
                        }),
                };
                match module {
                    Ok(module) => {
                        self.forward(seq, &command, arguments, Command::Source { module })?;
                    }
                    Err(why) => self.fail(seq, &command, &why)?,
                }
            }
            "continue" | "next" | "stepIn" | "stepOut" | "pause" => {
                let wire = match command.as_str() {
                    "continue" => Command::Continue,
                    "next" => Command::StepOver,
                    "stepIn" => Command::StepIn,
                    "stepOut" => Command::StepOut,
                    _ => Command::Pause,
                };
                self.forward(seq, &command, arguments, wire)?;
            }
            // Edit and continue, a CalcVBA request (DAP has none):
            // `{edits: [{source, text?}]}`, what the file at the source's path holds when `text`
            // is absent. After it the client's lines are in the edited text: it sets those
            // sources' breakpoints again.
            "applyEdits" => match self.edits_of(&arguments) {
                Ok((edits, documents)) => {
                    self.forward(seq, &command, arguments, Command::ApplyEdits { edits })?;
                    let id = self.next_id;
                    if let Some(pending) = self.pending.get_mut(&id) {
                        pending.documents = documents;
                    }
                }
                Err(message) => self.fail(seq, &command, &message)?,
            },
            "terminate" => self.forward(seq, &command, arguments, Command::Terminate)?,
            "disconnect" => {
                let terminate = arguments
                    .get("terminateDebuggee")
                    .and_then(Value::as_bool)
                    .unwrap_or(self.mode == Some(Mode::Launch));
                if let Some(agent) = self.agent.as_mut() {
                    self.next_id += 1;
                    let wire = if terminate {
                        Command::Terminate
                    } else {
                        Command::Disconnect
                    };
                    let _ = write_message(
                        agent,
                        &Message::Request(Request {
                            id: self.next_id,
                            command: wire,
                        }),
                    );
                }
                self.respond(seq, &command, json!({}))?;
                self.end_child();
                return Ok(false);
            }
            _ => self.fail(seq, &command, &format!("unsupported request {command}"))?,
        }
        Ok(true)
    }

    fn start_agent_reader(&mut self, stream: TcpStream, hello: Hello) -> io::Result<()> {
        stream.set_nodelay(true)?;
        let read_half = stream.try_clone()?;
        let inputs = self.inputs.clone();
        self.generation += 1;
        let generation = self.generation;
        std::thread::Builder::new()
            .name("calcvba-dap-agent".into())
            .spawn(move || {
                let mut input = BufReader::new(read_half);
                loop {
                    let input = match read_line(&mut input) {
                        Ok(Some(Line::Message(message))) => Input::Agent(generation, message),
                        Ok(Some(Line::Unreadable {
                            kind,
                            id: Some(id),
                            error,
                        })) if kind.as_deref() == Some("response") => {
                            Input::AgentUnreadable(generation, id, error)
                        }
                        // An event a newer agent added.
                        Ok(Some(Line::Unreadable { .. })) => continue,
                        Ok(None) | Err(_) => break,
                    };
                    if inputs.send(input).is_err() {
                        return;
                    }
                }
                let _ = inputs.send(Input::AgentClosed(generation));
            })?;
        self.agent = Some(stream);
        self.modules = hello.modules;
        self.supports_watch_context = hello.supports_watch_context;
        self.agent_connected = true;
        Ok(())
    }

    fn pipe(&mut self, stream: impl Read + Send + 'static, category: &'static str) {
        let inputs = self.inputs.clone();
        let spawned = std::thread::Builder::new()
            .name(format!("calcvba-dap-{category}"))
            .spawn(move || {
                let mut lines = BufReader::new(stream);
                let mut line = String::new();
                loop {
                    line.clear();
                    match lines.read_line(&mut line) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            if inputs.send(Input::Output(category, line.clone())).is_err() {
                                return;
                            }
                        }
                    }
                }
                let _ = inputs.send(Input::OutputClosed);
            });
        if spawned.is_ok() {
            self.open_pipes += 1;
        }
    }

    fn launch(&mut self, arguments: &Value) -> Result<(), String> {
        let program = str_arg(arguments, "program").ok_or("launch needs a program")?;
        self.launched = Some(arguments.clone());
        self.documents = match arguments.get("sourceTexts") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(items)) => items
                .iter()
                .map(
                    |item| match (str_arg(item, "path"), str_arg(item, "text")) {
                        (Some(path), Some(text)) => {
                            let path = PathBuf::from(path);
                            let document = Self::give(text.into(), &path);
                            Ok((path, document))
                        }
                        _ => Err("each of sourceTexts is {path, text}".to_string()),
                    },
                )
                .collect::<Result<_, _>>()?,
            Some(_) => return Err("sourceTexts is an array of {path, text}".into()),
        };
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let token = new_token();
        let host = str_arg(arguments, "hostPath")
            .map(PathBuf::from)
            .unwrap_or_else(|| self.config.host.clone());
        let mut process = Process::new(&host);
        process.args(&self.config.host_args).arg(program);
        if let Some(modules) = arguments.get("modules").and_then(Value::as_array) {
            process.args(modules.iter().filter_map(Value::as_str));
        }
        if arguments
            .get("designMode")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            // The VBE's design mode: the host runs nothing, for the Immediate window (dk3).
            process.arg("--design");
        } else if let Some(entry) = str_arg(arguments, "entry") {
            process.args(["--entry", entry]);
        }
        if arguments
            .get("stopOnEntry")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            process.arg("--stop-on-entry");
        }
        // The editor's texts, which may be saved nowhere, reach the host on its stdin: a pipe
        // only the host reads.
        let texts = if self.documents.is_empty() {
            None
        } else {
            let texts: Vec<Value> = self
                .documents
                .iter()
                .map(|(path, document)| json!({"path": path, "text": document.text}))
                .collect();
            process.args(["--texts", "-"]);
            Some(Value::Array(texts).to_string())
        };
        process
            .args(["--connect", &format!("127.0.0.1:{port}")])
            .env("CALCVBA_DEBUG_TOKEN", &token)
            .stdin(if texts.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(cwd) = str_arg(arguments, "cwd") {
            process.current_dir(cwd);
        }
        let mut child = process
            .spawn()
            .map_err(|e| format!("cannot start {}: {e}", host.display()))?;
        if let (Some(mut stdin), Some(texts)) = (child.stdin.take(), texts) {
            // On its own thread: the pipe holds less than the texts may be, and a host that
            // ends without reading them ends the launch below.
            std::thread::Builder::new()
                .name("calcvba-dap-texts".into())
                .spawn(move || {
                    let _ = stdin.write_all(texts.as_bytes());
                })
                .map_err(|e| e.to_string())?;
        }
        if let Some(stdout) = child.stdout.take() {
            self.pipe(stdout, "stdout");
        }
        if let Some(stderr) = child.stderr.take() {
            self.pipe(stderr, "stderr");
        }
        self.child = Some(child);
        self.mode = Some(Mode::Launch);
        let connected = self
            .await_agent(&listener, &token)
            .and_then(|(stream, hello)| {
                self.start_agent_reader(stream, hello)
                    .map_err(|e| e.to_string())
            });
        if connected.is_err() {
            self.end_child();
        }
        connected
    }

    /// The connection of the host this adapter launched: the one whose hello has `token`. Another
    /// local process that finds the port first is dropped.
    fn await_agent(
        &mut self,
        listener: &TcpListener,
        token: &str,
    ) -> Result<(TcpStream, Hello), String> {
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut refused = None;
        loop {
            match listener.accept() {
                Ok((stream, _)) => match Self::agent_hello(&stream, token) {
                    Ok(hello) => return Ok((stream, hello)),
                    Err(error) => refused = Some(error),
                },
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    if let Some(Ok(Some(status))) = self.child.as_mut().map(Child::try_wait) {
                        return Err(format!(
                            "the host exited ({status}) before its debug agent connected"
                        ));
                    }
                    if Instant::now() > deadline {
                        return Err(refused
                            .unwrap_or_else(|| "the host's debug agent did not connect".into()));
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => return Err(error.to_string()),
            }
        }
    }

    fn agent_hello(stream: &TcpStream, token: &str) -> Result<Hello, String> {
        stream.set_nonblocking(false).map_err(|e| e.to_string())?;
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .map_err(|e| e.to_string())?;
        let mut input = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
        let hello = match read_message(&mut input) {
            Ok(Some(Message::Hello(hello))) => hello,
            other => return Err(format!("expected the agent's hello, got {other:?}")),
        };
        if hello.token.as_deref() != Some(token) || hello.protocol != PROTOCOL {
            return Err("the connecting agent is not the host this adapter launched".into());
        }
        stream.set_read_timeout(None).map_err(|e| e.to_string())?;
        Ok(hello)
    }

    fn attach(&mut self, arguments: &Value) -> Result<(), String> {
        let (port, token) = match arguments.get("processId").and_then(Value::as_u64) {
            Some(pid) => {
                let pid = u32::try_from(pid).map_err(|_| "bad processId")?;
                let rendezvous = Rendezvous::read(pid).map_err(|e| {
                    format!("process {pid} is not a CalcVBA host waiting for a debugger: {e}")
                })?;
                (rendezvous.port, Some(rendezvous.token))
            }
            None => (
                arguments
                    .get("port")
                    .and_then(Value::as_u64)
                    .and_then(|port| u16::try_from(port).ok())
                    .ok_or("attach needs a processId or a port")?,
                str_arg(arguments, "token").map(str::to_string),
            ),
        };
        let mut stream =
            TcpStream::connect(("127.0.0.1", port)).map_err(|e| format!("connect: {e}"))?;
        stream.set_nodelay(true).map_err(|e| e.to_string())?;
        write_message(
            &mut stream,
            &Message::Attach {
                protocol: PROTOCOL,
                token,
            },
        )
        .map_err(|e| e.to_string())?;
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .map_err(|e| e.to_string())?;
        let mut input = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
        let hello = match read_message(&mut input) {
            Ok(Some(Message::Hello(hello))) => hello,
            Ok(Some(Message::Response(response))) => {
                return Err(response
                    .error
                    .map_or("refused".into(), |error| error.message));
            }
            other => return Err(format!("expected the agent's hello, got {other:?}")),
        };
        if hello.protocol != PROTOCOL {
            return Err(format!(
                "unsupported CalcVBA agent protocol {}",
                hello.protocol
            ));
        }
        drop(input);
        stream.set_read_timeout(None).map_err(|e| e.to_string())?;
        self.mode = Some(Mode::Attach);
        self.start_agent_reader(stream, hello)
            .map_err(|e| e.to_string())
    }

    fn agent_message(&mut self, message: Message) -> io::Result<()> {
        match message {
            Message::Response(response) => {
                let Some(pending) = self.pending.remove(&response.id) else {
                    return Ok(());
                };
                match response.into_result() {
                    Ok(reply) => self.reply(pending, reply),
                    Err(_) if pending.internal => Ok(()),
                    Err(WireError { code, message }) => {
                        self.fail_with(pending.seq, &pending.command, &message, code)
                    }
                }
            }
            Message::Event(event) => self.agent_event(event.event),
            _ => Ok(()),
        }
    }

    fn range_fields(&mut self, range: Option<&calcvba_debug_wire::Range>) -> Value {
        match range {
            Some(range) => json!({
                "source": self.source_of(range.module),
                "line": range.line, "column": range.column,
                "endLine": range.end_line, "endColumn": range.end_column,
            }),
            None => json!({"line": 0, "column": 0, "endLine": 0, "endColumn": 0}),
        }
    }

    /// A DAP variable's (or evaluate result's) reference, element count and expression.
    fn children_fields(&mut self, value: &mut Value, variable: &Variable) {
        value["variablesReference"] = json!(if variable.reference == 0 {
            0
        } else {
            Self::handle_id(&mut self.references, variable.reference)
        });
        if let Some(count) = variable.indexed {
            value["indexedVariables"] = json!(count);
        }
        if let Some(expression) = &variable.evaluate_name {
            value["evaluateName"] = json!(expression);
        }
    }

    /// Answer setDataBreakpoints: one DAP breakpoint per requested one, in order; a dataId that
    /// names no break watch is unverified here.
    fn data_breakpoints_reply(
        &mut self,
        seq: i64,
        arguments: Value,
        states: Vec<calcvba_debug_wire::BreakpointState>,
        replay: Option<Vec<u64>>,
    ) -> io::Result<()> {
        let watches = Self::break_watches(&arguments);
        let mut states = states.into_iter();
        let mut ids = Vec::with_capacity(watches.len());
        let mut list = Vec::with_capacity(watches.len());
        for (index, watch) in watches.iter().enumerate() {
            let id = match replay.as_ref().and_then(|ids| ids.get(index)) {
                Some(&id) => id,
                None => {
                    self.next_breakpoint += 1;
                    self.next_breakpoint
                }
            };
            ids.push(id);
            let mut value = json!({"id": id, "verified": false});
            match watch {
                None => {
                    value["message"] = json!(
                        "not a CalcVBA data id (changes:Module.Procedure:expression, changes:Module:expression or changes::expression; true: for Break When Value Is True)"
                    );
                }
                Some(_) => {
                    if let Some(state) = states.next() {
                        value["verified"] = json!(state.verified);
                        if state.verified {
                            self.watch_ids.insert(state.id, id);
                        }
                        if let Some(message) = state.message {
                            value["message"] = json!(message);
                        }
                    }
                }
            }
            list.push(value);
        }
        if replay.is_some() {
            for breakpoint in list {
                self.event(
                    "breakpoint",
                    json!({"reason": "changed", "breakpoint": breakpoint}),
                )?;
            }
            return Ok(());
        }
        self.data_breakpoints = Some((arguments, ids));
        self.respond(seq, "setDataBreakpoints", json!({"breakpoints": list}))
    }

    fn reply(&mut self, pending: Pending, reply: Reply) -> io::Result<()> {
        let Pending {
            seq,
            command,
            arguments,
            internal,
            replay,
            documents,
        } = pending;
        let body = match reply {
            Reply::Breakpoints { breakpoints } if command == "setDataBreakpoints" => {
                return self.data_breakpoints_reply(seq, arguments, breakpoints, replay);
            }
            Reply::WatchTarget {
                procedure,
                expression,
            } => json!({
                "dataId": format!("changes:{procedure}:{expression}"),
                "description": format!("Break When Value Changes: {expression} in {procedure}"),
                "accessTypes": ["write"],
                "canPersist": false,
            }),
            Reply::Breakpoints { breakpoints } => {
                // DAP ids: the ones the client has (a replay), else new ones.
                let ids: Vec<u64> = match &replay {
                    Some(ids) => ids.clone(),
                    None => breakpoints
                        .iter()
                        .map(|_| {
                            self.next_breakpoint += 1;
                            self.next_breakpoint
                        })
                        .collect(),
                };
                let list: Vec<Value> = breakpoints
                    .iter()
                    .zip(&ids)
                    .map(|(b, &id)| {
                        self.breakpoint_ids.insert(b.id, id);
                        let mut value = self.range_fields(b.range.as_ref());
                        value["id"] = json!(id);
                        value["verified"] = json!(b.verified);
                        if b.range.is_none() {
                            value = json!({"id": id, "verified": b.verified});
                            if let Some(source) = arguments.get("source") {
                                value["source"] = source.clone();
                            }
                        }
                        if let Some(message) = &b.message {
                            value["message"] = json!(message);
                        }
                        value
                    })
                    .collect();
                if replay.is_some() {
                    for breakpoint in list {
                        self.event(
                            "breakpoint",
                            json!({"reason": "changed", "breakpoint": breakpoint}),
                        )?;
                    }
                    return Ok(());
                }
                let key = self.source_key(arguments.get("source").unwrap_or(&json!({})));
                self.breakpoint_sets.retain(|set| set.key != key);
                self.breakpoint_sets.push(BreakpointSet {
                    key,
                    arguments: arguments.clone(),
                    ids,
                });
                json!({"breakpoints": list})
            }
            Reply::Locations { ranges } if command == "gotoTargets" => {
                let text = arguments.get("source").and_then(|source| {
                    let info = self.resolve(source).ok()?;
                    self.document(Self::file_of(info, source)?)
                });
                let mut targets = Vec::new();
                for range in ranges {
                    let Some(revision) = self.info(range.module).map(|info| &info.revision) else {
                        continue;
                    };
                    let target = GotoTarget {
                        module: range.module,
                        revision: revision.clone(),
                        line: range.line,
                        column: range.column,
                    };
                    self.next_goto_target += 1;
                    self.goto_targets.insert(self.next_goto_target, target);
                    let label = text
                        .as_deref()
                        .and_then(|text| line_text(text, range.line))
                        .map_or_else(|| format!("Line {}", range.line), str::to_string);
                    targets.push(json!({"id": self.next_goto_target, "label": label,
                        "line": range.line, "column": range.column,
                        "endLine": range.end_line, "endColumn": range.end_column}));
                }
                json!({"targets": targets})
            }
            Reply::Locations { ranges } => {
                let list: Vec<Value> = ranges
                    .iter()
                    .map(|range| {
                        json!({"line": range.line, "column": range.column,
                            "endLine": range.end_line, "endColumn": range.end_column})
                    })
                    .collect();
                json!({"breakpoints": list})
            }
            Reply::StackTrace { frames } => {
                let start = arguments
                    .get("startFrame")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as usize;
                let levels = arguments
                    .get("levels")
                    .and_then(Value::as_u64)
                    .filter(|&levels| levels > 0)
                    .map_or(usize::MAX, |levels| levels as usize);
                let total = frames.len();
                let list: Vec<Value> = frames
                    .iter()
                    .skip(start)
                    .take(levels)
                    .map(|frame| {
                        let mut value = self.range_fields(frame.range.as_ref());
                        value["id"] = json!(Self::handle_id(&mut self.frames, frame.id));
                        value["name"] = json!(frame.name);
                        // A Call Stack row that is no VBA frame (`[<Non-Basic Code>]`).
                        if frame.id == 0 {
                            value["presentationHint"] = json!("label");
                        }
                        value
                    })
                    .collect();
                json!({"stackFrames": list, "totalFrames": total})
            }
            Reply::Scopes { scopes } => {
                let list: Vec<Value> = scopes
                    .iter()
                    .map(|scope| {
                        json!({
                            "name": scope.name,
                            "variablesReference": Self::handle_id(&mut self.references, scope.reference),
                            "expensive": false,
                            "presentationHint": if scope.name == "Locals" { "locals" } else { "globals" },
                        })
                    })
                    .collect();
                json!({"scopes": list})
            }
            Reply::Variables { variables } => {
                let list: Vec<Value> = variables
                    .iter()
                    .map(|variable| {
                        let mut value = json!({"name": variable.name, "value": variable.value,
                            "type": variable.type_name});
                        self.children_fields(&mut value, variable);
                        value
                    })
                    .collect();
                json!({"variables": list})
            }
            // setVariable and setExpression answer with the new value.
            Reply::Evaluate { value: variable } => {
                let key = if command == "evaluate" {
                    "result"
                } else {
                    "value"
                };
                let mut value = json!({key: variable.value, "type": variable.type_name});
                self.children_fields(&mut value, &variable);
                value
            }
            Reply::Source { text } => {
                json!({"content": text, "mimeType": "text/x-vba", "revision": revision_text(&text)})
            }
            Reply::Edited { changed, modules } => {
                self.edited_documents(documents);
                let before = std::mem::replace(&mut self.modules, modules);
                let modules = &self.modules;
                self.goto_targets.retain(|_, target| {
                    modules
                        .iter()
                        .any(|info| info.id == target.module && info.revision == target.revision)
                });
                let changed_sources: Vec<Value> = self
                    .modules
                    .iter()
                    .filter(|info| {
                        !before
                            .iter()
                            .any(|old| old.id == info.id && old.revision == info.revision)
                    })
                    .map(|info| self.source_of(info.id))
                    .collect();
                self.respond(seq, &command, json!({"changed": changed}))?;
                for source in changed_sources {
                    self.event(
                        "loadedSource",
                        json!({"reason": "changed", "source": source}),
                    )?;
                }
                return Ok(());
            }
            // The VBE's Reset in a host that stays loaded: the stop is over and the session
            // goes on (a host that exits after its run ends the session when it closes).
            Reply::Done if command == "terminate" && self.mode == Some(Mode::Attach) => {
                let was_paused = self.paused;
                self.resumed();
                self.respond(seq, &command, json!({}))?;
                if was_paused {
                    self.event(
                        "continued",
                        json!({"threadId": 1, "allThreadsContinued": true}),
                    )?;
                }
                return Ok(());
            }
            _ if internal => return Ok(()),
            Reply::Modules { .. } | Reply::Done => {
                if matches!(command.as_str(), "continue" | "next" | "stepIn" | "stepOut") {
                    self.resumed();
                }
                if command == "continue" {
                    json!({"allThreadsContinued": true})
                } else {
                    json!({})
                }
            }
        };
        self.respond(seq, &command, body)
    }

    fn agent_event(&mut self, event: Event) -> io::Result<()> {
        match event {
            Event::Stopped(stopped) => {
                self.resumed();
                self.paused = true;
                let (reason, description) = match stopped.reason {
                    StopReason::Entry => ("entry", "Entry"),
                    StopReason::Breakpoint if stopped.watch.is_some() => {
                        ("data breakpoint", "Break watch")
                    }
                    StopReason::Breakpoint => ("breakpoint", "Breakpoint"),
                    StopReason::Step => ("step", "Step"),
                    StopReason::Pause => ("pause", "Paused"),
                    StopReason::Stop => ("pause", "Stop statement"),
                    StopReason::Assert => ("pause", "Debug.Assert"),
                    StopReason::Error => ("exception", "Run-time error"),
                    StopReason::Goto => ("goto", "Set Next Statement"),
                };
                let mut body = json!({
                    "reason": reason, "description": description, "threadId": 1,
                    "allThreadsStopped": true,
                });
                let mut ids: Vec<u64> = stopped
                    .breakpoints
                    .iter()
                    .map(|&id| self.breakpoint_id(id))
                    .collect();
                if let Some(watch) = stopped.watch {
                    ids.push(self.watch_ids.get(&watch).copied().unwrap_or(watch));
                }
                if !ids.is_empty() {
                    body["hitBreakpointIds"] = json!(ids);
                }
                if let Some(error) = &stopped.error {
                    body["text"] = json!(format!(
                        "Run-time error '{}': {}",
                        error.number, error.description
                    ));
                }
                self.error = stopped.error;
                self.event("stopped", body)
            }
            Event::Continued => {
                self.resumed();
                self.event(
                    "continued",
                    json!({"threadId": 1, "allThreadsContinued": true}),
                )
            }
            Event::Output { text, .. } => {
                // A launched host also prints it on the stderr this adapter reads.
                if self.mode == Some(Mode::Launch) {
                    for line in text.split_inclusive('\n') {
                        let count = self.echoes.entry(line.to_string()).or_default();
                        *count += 1;
                        if *count == 0 {
                            self.echoes.remove(line);
                        }
                    }
                }
                self.event("output", json!({"category": "console", "output": text}))
            }
            Event::Breakpoint { breakpoint } => {
                let mut value = self.range_fields(breakpoint.range.as_ref());
                value["id"] = json!(self.breakpoint_id(breakpoint.id));
                value["verified"] = json!(breakpoint.verified);
                self.event(
                    "breakpoint",
                    json!({"reason": "changed", "breakpoint": value}),
                )
            }
            Event::Exited { outcome } => {
                let text = match outcome {
                    RunOutcome::Completed | RunOutcome::Terminated => None,
                    RunOutcome::Error {
                        number,
                        description,
                    } => Some(format!("Run-time error '{number}':\n\n{description}\n")),
                    RunOutcome::Failed { message } => Some(format!("{message}\n")),
                };
                if let Some(text) = text {
                    self.event("output", json!({"category": "stderr", "output": text}))?;
                }
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use calcvba_debug_wire::{EventMessage, OutputCategory};
    use std::io::Cursor;

    /// An adapter in a launch session whose host's agent is connected (generation 1), and the
    /// agent's end of that connection.
    fn launched() -> (Adapter<Vec<u8>>, Receiver<Input>, TcpStream) {
        let (inputs, receiver) = mpsc::channel();
        let mut adapter = Adapter::new(
            Vec::new(),
            inputs,
            AdapterConfig {
                host: PathBuf::new(),
                host_args: Vec::new(),
            },
        );
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (agent_end, _) = listener.accept().unwrap();
        adapter.mode = Some(Mode::Launch);
        adapter.agent = Some(stream);
        adapter.agent_connected = true;
        adapter.generation = 1;
        (adapter, receiver, agent_end)
    }

    fn printed(text: &str) -> Input {
        Input::Agent(
            1,
            Message::Event(EventMessage {
                event: Event::Output {
                    category: OutputCategory::Immediate,
                    text: text.into(),
                },
            }),
        )
    }

    /// The `output` and `exited` events the adapter sent, in order.
    fn sent(adapter: &Adapter<Vec<u8>>) -> Vec<String> {
        let mut input = Cursor::new(adapter.out.clone());
        let mut events = Vec::new();
        while let Some(message) = read_dap(&mut input).unwrap() {
            match message["event"].as_str() {
                Some("output") => events.push(format!(
                    "{}: {}",
                    message["body"]["category"].as_str().unwrap(),
                    message["body"]["output"].as_str().unwrap()
                )),
                Some("exited") => events.push("exited".into()),
                _ => {}
            }
        }
        events
    }

    #[test]
    fn a_protocol_1_agent_without_watch_context_gets_no_scoped_requests() {
        let (inputs, _receiver) = mpsc::channel();
        let mut adapter = Adapter::new(
            Vec::new(),
            inputs,
            AdapterConfig {
                host: PathBuf::new(),
                host_args: Vec::new(),
            },
        );
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        // The adapter signals once it has answered the watch; the peer then looks for bytes
        // without blocking, so neither side waits on a socket read with no bound.
        let (handled, answered) = mpsc::channel::<()>();
        let peer = std::thread::spawn(move || -> Result<Vec<u8>, String> {
            let (mut stream, _) = listener.accept().map_err(|e| e.to_string())?;
            let mut input = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
            let attach = read_message(&mut input).map_err(|e| e.to_string())?;
            if !matches!(attach, Some(Message::Attach { protocol: 1, .. })) {
                return Err(format!("expected a protocol 1 attach, got {attach:?}"));
            }
            writeln!(
                stream,
                "{}",
                json!({"type": "hello", "protocol": 1, "pid": 7, "host": "older",
                    "program": "Probe", "state": "idle", "modules": []})
            )
            .map_err(|e| e.to_string())?;
            answered
                .recv_timeout(Duration::from_secs(30))
                .map_err(|e| format!("adapter did not answer: {e}"))?;
            stream.set_nonblocking(true).map_err(|e| e.to_string())?;
            let mut forwarded = input.buffer().to_vec();
            let mut chunk = [0u8; 512];
            loop {
                match input.get_mut().read(&mut chunk) {
                    Ok(0) => break,
                    Ok(count) => forwarded.extend_from_slice(&chunk[..count]),
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                    Err(error) => return Err(error.to_string()),
                }
            }
            Ok(forwarded)
        });
        for (seq, command, arguments) in [
            (1, "initialize", json!({})),
            (2, "attach", json!({"port": port})),
            (
                3,
                "evaluate",
                json!({"context": "watch", "watchContext": "Mod", "expression": "x"}),
            ),
        ] {
            adapter
                .dap(json!({"seq": seq, "type": "request", "command": command, "arguments": arguments}))
                .unwrap();
        }
        handled.send(()).unwrap();
        let forwarded = peer.join().unwrap().unwrap();
        assert!(
            forwarded.is_empty(),
            "forwarded bytes to an older agent: {:?}",
            String::from_utf8_lossy(&forwarded)
        );
        let mut output = Cursor::new(adapter.out);
        let messages: Vec<Value> = std::iter::from_fn(|| read_dap(&mut output).unwrap()).collect();
        assert_eq!(messages[0]["body"]["supportsWatchContext"], false);
        let capabilities = messages
            .iter()
            .find(|msg| msg["event"] == "capabilities")
            .unwrap();
        assert_eq!(
            capabilities["body"]["capabilities"]["supportsWatchContext"],
            false
        );
        let refusal = messages.iter().find(|msg| msg["request_seq"] == 3).unwrap();
        assert_eq!(refusal["success"], false);
        assert_eq!(refusal["body"]["error"]["variables"]["code"], "unsupported");
    }

    #[test]
    fn compiled_positions_keep_their_revision_after_the_source_file_is_saved() {
        let (mut adapter, _inputs, _agent) = launched();
        let path = std::env::temp_dir().join(format!(
            "calcvba-dap-revision-{}-Tools.bas",
            std::process::id()
        ));
        let running = "Sub Main()\r\nStop\r\nEnd Sub\r\n";
        let saved = format!("' line inserted on disk\r\n{running}");
        std::fs::write(&path, &saved).unwrap();
        let revision = revision_text(running);
        adapter.modules = vec![ModuleInfo {
            id: 1,
            project: "Work".into(),
            name: "Tools".into(),
            path: Some(path.to_string_lossy().into_owned()),
            revision: revision.clone(),
            lines: 4,
        }];
        let ordinary = adapter.source_of(1);
        let mut mapped = ordinary.clone();
        mapped["adapterData"]["positionRevision"] = json!(revision);
        let ordinary = adapter.module_of(&ordinary);
        let mapped = adapter.module_of(&mapped);
        std::fs::remove_file(path).unwrap();
        assert_eq!(ordinary, Ok((1, revision_text(&saved))));
        assert_eq!(mapped, Ok((1, revision)));
    }

    #[test]
    fn a_debug_print_reaches_the_ide_once_when_its_stderr_copy_comes_after_the_agent_closed() {
        let (mut adapter, receiver, _agent) = launched();
        let inputs = adapter.inputs.clone();
        for input in [
            printed("r is 42\n"),
            printed("a\r\nb\n"),
            Input::AgentClosed(1),
            // The host's own copies, read from its stderr after its agent connection closed.
            Input::Output("stderr", "r is 42\n".into()),
            Input::Output("stderr", "a\r\n".into()),
            Input::Output("stderr", "b\n".into()),
            // Not a copy: the IDE shows it.
            Input::Output("stderr", "thread 'main' panicked\n".into()),
            Input::DapClosed,
        ] {
            inputs.send(input).unwrap();
        }
        adapter.run(receiver).unwrap();
        assert_eq!(
            sent(&adapter),
            [
                "console: r is 42\n",
                "console: a\r\nb\n",
                "stderr: thread 'main' panicked\n"
            ]
        );
    }

    #[test]
    fn the_hosts_exit_reaches_the_ide_after_its_last_output() {
        let (mut adapter, receiver, _agent) = launched();
        let mut child = Process::new(std::env::current_exe().unwrap())
            .arg("--list")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        child.wait().unwrap();
        adapter.child = Some(child);
        let inputs = adapter.inputs.clone();
        // The host has ended; its agent's last event is still on its way.
        let late = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            for input in [printed("last\n"), Input::AgentClosed(1)] {
                inputs.send(input).unwrap();
            }
            std::thread::sleep(Duration::from_millis(200));
            inputs.send(Input::DapClosed).unwrap();
        });
        adapter.run(receiver).unwrap();
        late.join().unwrap();
        assert_eq!(sent(&adapter), ["console: last\n", "exited"]);
    }

    /// cvr1 12:19 finding 3: Lib and Root both include Tools.bas. A source names its module
    /// (`adapterData`), or its project (`origin`) when the path alone names two; breakpoints of
    /// the two modules are kept apart for a restart.
    #[test]
    fn a_file_of_two_linked_projects_needs_the_project_its_source_names() {
        let (mut adapter, _inputs, _agent) = launched();
        let path = std::env::temp_dir().join(format!(
            "calcvba-dap-shared-{}-Tools.bas",
            std::process::id()
        ));
        let file = path.to_string_lossy().into_owned();
        let info = |id: u64, project: &str| ModuleInfo {
            id,
            project: project.into(),
            name: "Tools".into(),
            path: Some(file.clone()),
            revision: format!("{id}:1"),
            lines: 1,
        };
        adapter.modules = vec![info(1, "Lib"), info(2, "Root")];
        let id = |source: Value| adapter.module_of(&source).map(|(id, _)| id);
        assert_eq!(id(adapter.source_of(2)), Ok(2));
        assert_eq!(id(adapter.source_of(1)), Ok(1));
        assert_eq!(id(json!({"path": file, "origin": "Root"})), Ok(2));
        assert_eq!(id(json!({"path": file, "origin": "lib"})), Ok(1));
        let bare = id(json!({"path": file}));
        assert!(
            bare.as_ref().is_err_and(|why| why.contains("Lib, Root")),
            "{bare:?}"
        );
        assert!(id(json!({"name": "Tools.bas"})).is_err());
        assert!(id(json!({"adapterData": {"project": "Other", "module": "Tools"}})).is_err());
        assert_ne!(
            adapter.source_key(&adapter.source_of(1)),
            adapter.source_key(&adapter.source_of(2))
        );
        assert_eq!(
            adapter.source_key(&json!({"path": file, "origin": "Root"})),
            adapter.source_key(&adapter.source_of(2))
        );
    }
}
