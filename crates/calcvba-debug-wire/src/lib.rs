//! The CalcVBA debug wire protocol: one JSON object per line between the in-process debug agent
//! (inside the host that executes the VBA) and the debug adapter process (which speaks the Debug
//! Adapter Protocol to the IDE). See `docs/design/vm3-debugger.md`, "Debugger process
//! architecture".
//!
//! The connecting side speaks first. On attach the adapter connects to a listening agent and
//! sends [`Message::Attach`] with the agent's token; on launch the adapter listens, starts the
//! host, and the host's agent connects back and sends [`Message::Hello`] with the adapter's
//! token. After the handshake the adapter sends [`Message::Request`]s, the agent answers each
//! with one [`Message::Response`] carrying the same id, and sends [`Message::Event`]s at any
//! time. Frame ids and variable references are opaque and valid only for the pause that
//! produced them.

use std::io::{self, BufRead, Write};

use serde::{Deserialize, Serialize};

/// The wire protocol version both sides must agree on.
pub const PROTOCOL: u32 = 1;

/// The longest line either side reads (16 MiB): module sources are the largest messages.
pub const MAX_FRAME: usize = 16 << 20;

/// One line of the wire.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Message {
    /// The adapter's first line to a listening agent.
    Attach {
        protocol: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<String>,
    },
    /// The agent's first line (after a valid `Attach`, or on connecting back).
    Hello(Hello),
    Request(Request),
    Response(Response),
    Event(EventMessage),
}

/// Who the agent is and what it has compiled.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Hello {
    pub protocol: u32,
    pub pid: u32,
    /// The host kind, e.g. `calcvba-cli` or `dna-calc`.
    pub host: String,
    /// What is being debugged: a source file, project folder or workbook.
    pub program: String,
    /// On connecting back, the token the adapter gave the host it launched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    pub state: RunState,
    pub modules: Vec<ModuleInfo>,
    /// The agent can handle `EvaluateWatch` in a qualified Watch context.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_watch_context: bool,
}

/// What the agent's owner thread is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RunState {
    /// Waiting for `configurationDone` before running the entry.
    Configuring,
    Running,
    /// Loaded, with no VBA executing (a host between calls).
    Idle,
    Paused,
}

/// One compiled module.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModuleInfo {
    /// The module's identity for this connection: names repeat across linked projects.
    pub id: u64,
    /// The linked project (unit) the module belongs to.
    pub project: String,
    pub name: String,
    /// The file the module was read from, when it has one (a `.bas` file or a `.basproj` member).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The compiled source revision (`hash:len`, hash in hex).
    pub revision: String,
    pub lines: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub id: u64,
    pub command: Command,
}

/// What the adapter asks of the agent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "name", rename_all = "camelCase")]
pub enum Command {
    Modules,
    Source {
        module: u64,
    },
    /// Replace the module's line breakpoints. The lines are in the source text whose revision
    /// is given (the adapter's copy of the file): a module compiled from other text binds
    /// nothing.
    SetBreakpoints {
        module: u64,
        revision: String,
        breakpoints: Vec<SourceBreakpoint>,
    },
    /// Where line breakpoints on lines `line..=end_line` of the module's text (of the given
    /// revision) bind: per line, the first statement that starts there. Text the module was not
    /// compiled from has none.
    BreakpointLocations {
        module: u64,
        revision: String,
        line: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        end_line: Option<u32>,
    },
    /// Replace the break watches: the VBE's Add Watch with Watch Type Break When Value Is True
    /// or Break When Value Changes. Each compiles in its procedure (`Module.Procedure`) and is
    /// evaluated after each statement while that procedure has an activation. The reply has
    /// one state per watch, in order; the ids are the ones `Stopped::watch` names.
    SetBreakWatches {
        watches: Vec<BreakWatch>,
    },
    /// What a break watch on a variable shown under `reference` (or, without one, on the
    /// expression `variable` in `frame`) watches: its procedure and expression.
    WatchTarget {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reference: Option<u64>,
        variable: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frame: Option<u64>,
    },
    /// Which run-time errors stop, as the VBE's Error Trapping option.
    SetErrorTrapping {
        trapping: ErrorTrapping,
    },
    /// The adapter has sent its breakpoints: a waiting entry may run.
    ConfigurationDone,
    Pause,
    Continue,
    StepIn,
    StepOver,
    StepOut,
    StackTrace,
    Scopes {
        frame: u64,
    },
    /// A variables reference's children. An array's elements page: `start` is the first
    /// element's storage index and `count` how many (at most 1000 a request; the first 1000
    /// without them).
    Variables {
        reference: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        count: Option<u32>,
    },
    Evaluate {
        expression: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frame: Option<u64>,
        #[serde(default)]
        context: EvaluateContext,
    },
    /// The value the Watches window shows for `expression` in `context`, the Watch dialog's,
    /// named as [`BreakWatch::procedure`] names it: a procedure's newest activation, or what
    /// the module sees wherever VBA is stopped (All Procedures). With no context (All
    /// Modules) it sees what the host's project makes public, and nothing else. Also while no
    /// VBA runs, the VBE's design mode.
    EvaluateWatch {
        context: String,
        expression: String,
    },
    /// Assign `value`, a VBA expression, to `variable` (a name shown under `reference`: an
    /// edit in the Locals window): `<variable> = <value>` runs as an Immediate line in the
    /// variable's frame. The reply shows the new value. A value with elements or fields is
    /// refused.
    SetVariable {
        reference: u64,
        variable: String,
        value: String,
    },
    /// Assign `value` to `expression` in a frame (an edit to a watch), as `SetVariable` does.
    SetExpression {
        expression: String,
        value: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frame: Option<u64>,
    },
    /// Go on with edited module texts (edit and continue). The host compiles the edited project,
    /// and the run takes the new code when only bodies of procedures with no activation
    /// changed. Allowed while stopped, or before `configurationDone`. Breakpoints in changed
    /// procedures are cleared: set them again against the new revisions.
    ApplyEdits {
        edits: Vec<ModuleEdit>,
    },
    /// The VBE's Set Next Statement: the stopped procedure goes on at the statement on `line`
    /// (1-based) of `module`, at `column` for a line with several. Only a line of the
    /// procedure the stop is in; the next step or continue runs that statement, again if it
    /// had run. A `Stopped` event with reason `Goto` follows the reply. With the revision of
    /// the text the line is in, a module an edit has changed since refuses it.
    SetNextStatement {
        module: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revision: Option<String>,
        line: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        column: Option<u32>,
    },
    /// End the VBA run (the VBE's Reset).
    Terminate,
    /// Clear breakpoints and let the host run on without a debugger.
    Disconnect,
}

/// A break watch: the VBE's Add Watch dialog with a Watch Type that breaks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BreakWatch {
    /// The watch's context: `Module.Procedure` (a property's: `Module.Size(Get)`,
    /// `Module.Size(Let)`), `Module` for the Watch dialog's Module context
    /// (All Procedures), or empty for (All Modules), which sees the project's Public names
    /// only; with either it breaks whatever procedure runs.
    pub procedure: String,
    pub expression: String,
    pub kind: WatchKind,
}

/// The Add Watch dialog's Watch Types that break.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WatchKind {
    /// Break When Value Is True.
    WhenTrue,
    /// Break When Value Changes.
    WhenChanged,
}

/// The VBE's Error Trapping options (Tools > Options > General), and `Off` for no error stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ErrorTrapping {
    Off,
    BreakOnAllErrors,
    BreakInClassModule,
    BreakOnUnhandledErrors,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceBreakpoint {
    /// 1-based line.
    pub line: u32,
    /// 1-based byte column, for a line with several statements.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hit_condition: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Response {
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<Reply>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<WireError>,
}

impl Response {
    pub fn ok(id: u64, body: Reply) -> Self {
        Self {
            id,
            body: Some(body),
            error: None,
        }
    }

    pub fn error(id: u64, code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            id,
            body: None,
            error: Some(WireError {
                code,
                message: message.into(),
            }),
        }
    }

    pub fn into_result(self) -> Result<Reply, WireError> {
        match (self.body, self.error) {
            (_, Some(error)) => Err(error),
            (Some(body), None) => Ok(body),
            (None, None) => Ok(Reply::Done),
        }
    }
}

/// The agent's answer to one command.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Reply {
    Done,
    Modules {
        modules: Vec<ModuleInfo>,
    },
    Source {
        text: String,
    },
    Breakpoints {
        breakpoints: Vec<BreakpointState>,
    },
    /// Statement extents, for `BreakpointLocations`.
    Locations {
        ranges: Vec<Range>,
    },
    /// For `WatchTarget`.
    WatchTarget {
        procedure: String,
        expression: String,
    },
    StackTrace {
        frames: Vec<Frame>,
    },
    Scopes {
        scopes: Vec<Scope>,
    },
    Variables {
        variables: Vec<Variable>,
    },
    Evaluate {
        value: Variable,
    },
    /// The edit took: the procedures that changed, and every module with its new revision.
    Edited {
        changed: Vec<String>,
        modules: Vec<ModuleInfo>,
    },
}

/// A module's whole new text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModuleEdit {
    /// A [`ModuleInfo::id`].
    pub module: u64,
    pub text: String,
}

/// Where evaluated text comes from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EvaluateContext {
    /// A watch: an expression whose value is shown.
    #[default]
    Watch,
    /// A data tip over the source: an expression, as a watch.
    Hover,
    /// The Immediate window: a statement, or `?`/`Print` and a print list; text that is no
    /// statement is read as an expression.
    Repl,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireError {
    pub code: ErrorCode,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ErrorCode {
    /// Malformed or out-of-order request.
    BadRequest,
    /// The request needs a paused VBA thread.
    NotPaused,
    /// A frame id or variable reference from an earlier pause, or unknown.
    StaleHandle,
    UnknownModule,
    /// Valid, but this agent or runtime does not do it yet.
    Unsupported,
    /// The expression or statement does not compile in the frame, or raised a run-time error.
    Evaluation,
    /// A watch names what its context does not define: the Watch window's value
    /// `<Expression not defined in context>` (the message), not an error the IDE reports
    /// (cvr1 06:00 finding 12).
    NotDefinedInContext,
    /// The procedure of a watch's context is not on the call stack: the Watch window's value
    /// `<Out of context>` (the message).
    OutOfContext,
    /// The edited text does not compile.
    Compile,
    /// The run cannot go on with this edit; it needs a reset first. The run is unchanged.
    NeedsReset,
    /// The token in the handshake did not match.
    Unauthorized,
}

/// Where a breakpoint landed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BreakpointState {
    pub id: u64,
    pub verified: bool,
    /// The statement the breakpoint stops at, when bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<Range>,
    /// Why it is not bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// A source range: 1-based lines and 1-based byte columns, end exclusive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Range {
    /// A [`ModuleInfo::id`].
    pub module: u64,
    pub line: u32,
    pub column: u32,
    pub end_line: u32,
    pub end_column: u32,
}

/// One activation, top of stack first in a stack trace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Frame {
    /// 0 for a row of the VBE's Call Stack that is no VBA frame (`[<Non-Basic Code>]`).
    pub id: u64,
    /// `Project.Module.Procedure`, as the VBE's Call Stack names it.
    pub name: String,
    /// The paused statement (top frame) or the call site (callers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<Range>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Scope {
    pub name: String,
    pub reference: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Variable {
    pub name: String,
    pub value: String,
    pub type_name: String,
    /// Non-zero when the value has children (array elements, UDT fields, object members).
    #[serde(default)]
    pub reference: u64,
    /// An expression that names this variable in its frame (`a(2)`, `p.x`), for a watch or an
    /// assignment; none when no expression reaches it (a module variable a local hides).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evaluate_name: Option<String>,
    /// An array's element count (the children page by storage index).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub indexed: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventMessage {
    pub event: Event,
}

/// What the agent reports unasked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Event {
    Stopped(Stopped),
    Continued,
    Output {
        category: OutputCategory,
        text: String,
    },
    Breakpoint {
        breakpoint: BreakpointState,
    },
    /// The VBA run ended; the host may stay loaded (`Idle`) or exit.
    Exited {
        outcome: RunOutcome,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Stopped {
    pub reason: StopReason,
    /// Identifies this pause; handles from it expire on resume.
    pub pause: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub breakpoints: Vec<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<Range>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorInfo>,
    /// The break watch that stopped (reason `Breakpoint`, no breakpoint ids).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StopReason {
    Entry,
    Breakpoint,
    Step,
    Pause,
    /// A VBA `Stop` statement.
    Stop,
    /// A false `Debug.Assert`.
    Assert,
    /// An untrapped VBA run-time error.
    Error,
    /// Set Next Statement moved the stop.
    Goto,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorInfo {
    pub number: i32,
    pub description: String,
    /// When the error came from a request about an object outside the project: the request, its
    /// route, who decided and what the COM server answered, in one line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explanation: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OutputCategory {
    /// `Debug.Print`, the Immediate window.
    Immediate,
    Stdout,
    Stderr,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RunOutcome {
    Completed,
    /// An untrapped VBA run-time error ended the run.
    Error {
        number: i32,
        description: String,
    },
    /// The debugger ended the run (`terminate`).
    Terminated,
    /// The host could not compile or run the program.
    Failed {
        message: String,
    },
}

/// The revision text of a module source: FNV-1a (64-bit) over its bytes and its length, as
/// `hash:len` with the hash in hex. Equal to the compiler's `SourceRevision` of the same text.
pub fn revision_text(source: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in source.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}:{}", source.len())
}

/// Write one message as a line.
pub fn write_message(out: &mut impl Write, message: &Message) -> io::Result<()> {
    let mut line = serde_json::to_vec(message).map_err(io::Error::other)?;
    line.push(b'\n');
    out.write_all(&line)?;
    out.flush()
}

/// One line of the wire as read.
#[derive(Debug, Clone, PartialEq)]
pub enum Line {
    Message(Message),
    /// JSON this side cannot read: a command, reply or event a newer peer added. `id` is the
    /// line's `id`, so an agent can refuse an unknown request and an adapter can fail the
    /// request an unreadable response answers; the link goes on.
    Unreadable {
        kind: Option<String>,
        id: Option<u64>,
        error: String,
    },
}

/// Read one message; `Ok(None)` at end of stream. A line longer than [`MAX_FRAME`] is
/// refused as invalid data without reading past the limit.
pub fn read_message(input: &mut impl BufRead) -> io::Result<Option<Message>> {
    match read_line(input)? {
        None => Ok(None),
        Some(Line::Message(message)) => Ok(Some(message)),
        Some(Line::Unreadable { error, .. }) => {
            Err(io::Error::new(io::ErrorKind::InvalidData, error))
        }
    }
}

/// Read one line as [`read_message`] does, but give a well-formed JSON object this side cannot
/// read as [`Line::Unreadable`] rather than as an error. Text that is no JSON object is an error.
pub fn read_line(input: &mut impl BufRead) -> io::Result<Option<Line>> {
    let mut line = Vec::new();
    loop {
        line.clear();
        let limit = (MAX_FRAME + 1) as u64;
        if io::Read::take(&mut *input, limit).read_until(b'\n', &mut line)? == 0 {
            return Ok(None);
        }
        if line.len() > MAX_FRAME {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("a wire message longer than {MAX_FRAME} bytes"),
            ));
        }
        if !line.trim_ascii().is_empty() {
            break;
        }
    }
    match serde_json::from_slice(&line) {
        Ok(message) => Ok(Some(Line::Message(message))),
        Err(error) => {
            let Ok(serde_json::Value::Object(object)) = serde_json::from_slice(&line) else {
                return Err(io::Error::new(io::ErrorKind::InvalidData, error));
            };
            Ok(Some(Line::Unreadable {
                kind: object
                    .get("type")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string),
                id: object.get("id").and_then(serde_json::Value::as_u64),
                error: error.to_string(),
            }))
        }
    }
}

/// Where a listening agent tells local adapters how to attach to it: the host process id, the
/// loopback port and the token. Readable only by the user who started the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rendezvous {
    pub pid: u32,
    pub port: u16,
    pub token: String,
    pub program: String,
}

/// Returns the current process UID on Linux without extra dependencies.
#[cfg(unix)]
fn current_unix_uid() -> Option<u32> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata("/proc/self").ok().map(|meta| meta.uid())
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

#[cfg(unix)]
fn ensure_private_dir(folder: &std::path::Path) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    match std::fs::symlink_metadata(folder) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "debug rendezvous directory is not a regular directory",
                ));
            }
            if let Some(uid) = current_unix_uid()
                && meta.uid() != uid
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "debug rendezvous directory is not owned by the current user",
                ));
            }
            if meta.mode() & 0o077 != 0 {
                std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700))?;
            }
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let mut builder = std::fs::DirBuilder::new();
            builder.recursive(true).mode(0o700);
            builder.create(folder)?;
            std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700))
        }
        Err(error) => Err(error),
    }
}

#[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "x86")))]
const UNIX_O_NOFOLLOW: i32 = 0x20000;
#[cfg(all(target_os = "linux", any(target_arch = "aarch64", target_arch = "arm")))]
const UNIX_O_NOFOLLOW: i32 = 0x8000;
#[cfg(any(
    target_os = "macos",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
const UNIX_O_NOFOLLOW: i32 = 0x0100;
#[cfg(all(
    unix,
    not(any(
        all(target_os = "linux", any(target_arch = "x86_64", target_arch = "x86", target_arch = "aarch64", target_arch = "arm")),
        target_os = "macos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    ))
))]
const UNIX_O_NOFOLLOW: i32 = 0;

/// The rendezvous file of process `pid`, in a private per-user runtime folder.
pub fn rendezvous_path(pid: u32) -> std::path::PathBuf {
    #[cfg(unix)]
    {
        if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") {
            let runtime = std::path::PathBuf::from(runtime);
            if !runtime.as_os_str().is_empty() && runtime.is_absolute() {
                return runtime.join("calcvba-debug").join(format!("{pid}.json"));
            }
        }
        let tag = current_unix_uid().map_or_else(
            || {
                std::env::var("USER")
                    .ok()
                    .map(|user| {
                        user.chars()
                            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                            .collect::<String>()
                    })
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "user".to_string())
            },
            |uid| uid.to_string(),
        );
        std::env::temp_dir()
            .join(format!("calcvba-debug-{tag}"))
            .join(format!("{pid}.json"))
    }
    #[cfg(not(unix))]
    {
        std::env::temp_dir()
            .join("calcvba-debug")
            .join(format!("{pid}.json"))
    }
}

impl Rendezvous {
    /// Write this process's rendezvous file; the host removes it when it stops listening.
    pub fn write(&self) -> io::Result<std::path::PathBuf> {
        let path = rendezvous_path(self.pid);
        if let Some(folder) = path.parent() {
            #[cfg(unix)]
            ensure_private_dir(folder)?;
            #[cfg(not(unix))]
            std::fs::create_dir_all(folder)?;
        }
        let mut options = std::fs::OpenOptions::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
            if let Ok(meta) = std::fs::symlink_metadata(&path) {
                let owned = current_unix_uid().is_none_or(|uid| meta.uid() == uid);
                if !owned || meta.file_type().is_dir() {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "existing debug rendezvous path cannot be replaced",
                    ));
                }
                std::fs::remove_file(&path)?;
            }
            options
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(UNIX_O_NOFOLLOW);
        }
        #[cfg(not(unix))]
        {
            options.write(true).create(true).truncate(true);
        }
        let mut file = options.open(&path)?;
        file.write_all(&serde_json::to_vec(self).map_err(io::Error::other)?)?;
        Ok(path)
    }

    pub fn read(pid: u32) -> io::Result<Self> {
        let path = rendezvous_path(pid);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            let meta = std::fs::symlink_metadata(&path)?;
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "debug rendezvous path is not a regular file",
                ));
            }
            let mut file = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(UNIX_O_NOFOLLOW)
                .open(&path)?;
            let mut bytes = Vec::new();
            io::Read::read_to_end(&mut file, &mut bytes)?;
            return serde_json::from_slice(&bytes)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error));
        }
        #[cfg(not(unix))]
        {
            let bytes = std::fs::read(path)?;
            serde_json::from_slice(&bytes)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
        }
    }
}

/// Constant-time comparison for session tokens.
pub fn tokens_equal(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let max = a.len().max(b.len());
    let mut diff = a.len() ^ b.len();
    for i in 0..max {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        diff |= usize::from(x ^ y);
    }
    std::hint::black_box(diff) == 0
}

/// A fresh session token: 128 bits from the OS CSPRNG (`/dev/urandom` on Unix).
pub fn new_token() -> String {
    let mut bytes = [0u8; 16];
    #[cfg(unix)]
    {
        use std::io::Read;
        let mut urandom =
            std::fs::File::open("/dev/urandom").expect("failed to open /dev/urandom for token");
        urandom
            .read_exact(&mut bytes)
            .expect("failed to read 16 random bytes from /dev/urandom");
    }
    #[cfg(not(unix))]
    {
        use std::collections::hash_map::RandomState;
        use std::hash::{BuildHasher, Hasher};
        for (index, chunk) in bytes.chunks_exact_mut(8).enumerate() {
            let mut hasher = RandomState::new().build_hasher();
            hasher.write_usize(index);
            hasher.write_u128(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |elapsed| elapsed.as_nanos()),
            );
            chunk.copy_from_slice(&hasher.finish().to_le_bytes());
        }
    }
    let mut out = String::with_capacity(32);
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(message: Message) -> String {
        let mut bytes = Vec::new();
        write_message(&mut bytes, &message).unwrap();
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(text.ends_with('\n') && text.matches('\n').count() == 1);
        let read = read_message(&mut bytes.as_slice()).unwrap().unwrap();
        assert_eq!(read, message);
        text
    }

    #[test]
    fn every_message_shape_is_one_line_that_reads_back() {
        let text = round_trip(Message::Request(Request {
            id: 7,
            command: Command::SetBreakpoints {
                module: 1,
                revision: revision_text("Sub Main()\nEnd Sub\n"),
                breakpoints: vec![SourceBreakpoint {
                    line: 3,
                    column: None,
                    condition: Some("i = 2\nx".into()),
                    hit_condition: None,
                }],
            },
        }));
        assert!(text.starts_with(r#"{"type":"request","id":7,"command":{"name":"setBreakpoints""#));
        round_trip(Message::Attach {
            protocol: PROTOCOL,
            token: Some(new_token()),
        });
        round_trip(Message::Response(Response::ok(
            7,
            Reply::StackTrace {
                frames: vec![Frame {
                    id: 1 << 40,
                    name: "Main.Main".into(),
                    range: Some(Range {
                        module: 1,
                        line: 3,
                        column: 5,
                        end_line: 3,
                        end_column: 12,
                    }),
                }],
            },
        )));
        round_trip(Message::Response(Response::error(
            8,
            ErrorCode::StaleHandle,
            "frame from an earlier pause",
        )));
        round_trip(Message::Event(EventMessage {
            event: Event::Stopped(Stopped {
                reason: StopReason::Breakpoint,
                pause: 1,
                breakpoints: vec![1],
                location: None,
                error: None,
                watch: None,
            }),
        }));
        round_trip(Message::Event(EventMessage {
            event: Event::Exited {
                outcome: RunOutcome::Error {
                    number: 11,
                    description: "Division by zero".into(),
                },
            },
        }));
        let text = round_trip(Message::Request(Request {
            id: 9,
            command: Command::Pause,
        }));
        assert_eq!(
            text,
            "{\"type\":\"request\",\"id\":9,\"command\":{\"name\":\"pause\"}}\n"
        );
    }

    #[test]
    fn a_response_without_body_or_error_is_done() {
        let response: Response = serde_json::from_str(r#"{"id":3}"#).unwrap();
        assert_eq!(response.into_result(), Ok(Reply::Done));
    }

    /// A reader that counts what it hands out.
    struct Counted<R> {
        inner: R,
        read: usize,
    }

    impl<R: io::Read> io::Read for Counted<R> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = self.inner.read(buf)?;
            self.read += n;
            Ok(n)
        }
    }

    #[test]
    fn an_unterminated_line_stops_at_the_frame_limit() {
        // cvr1 finding 17: a peer streaming one endless line must not grow the reader's memory.
        let endless = io::Read::take(io::repeat(b'a'), 4 * MAX_FRAME as u64);
        let mut input = io::BufReader::new(Counted {
            inner: endless,
            read: 0,
        });
        let error = read_message(&mut input).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(input.get_ref().read <= MAX_FRAME + 2 * 8192);
    }

    #[test]
    fn a_breakpoint_request_names_a_module_id_and_its_revision() {
        // cvr1 finding 16: a module name alone is ambiguous across linked units, and a request
        // without the text's revision can bind an old line number.
        let by_name = r#"{"type":"request","id":1,"command":{"name":"setBreakpoints","module":"Module1","breakpoints":[]}}"#;
        assert!(serde_json::from_str::<Message>(by_name).is_err());
        let no_revision = r#"{"type":"request","id":1,"command":{"name":"setBreakpoints","module":2,"breakpoints":[]}}"#;
        assert!(serde_json::from_str::<Message>(no_revision).is_err());
        let full = r#"{"type":"request","id":1,"command":{"name":"setBreakpoints","module":2,"revision":"00:0","breakpoints":[]}}"#;
        assert!(serde_json::from_str::<Message>(full).is_ok());
    }

    #[test]
    fn tokens_differ() {
        assert_ne!(new_token(), new_token());
        assert_eq!(new_token().len(), 32);
        assert!(tokens_equal("abc123", "abc123"));
        assert!(!tokens_equal("abc123", "abc124"));
        assert!(!tokens_equal("abc123", "abc12"));
    }

    #[test]
    fn rendezvous_round_trips_in_private_dir() {
        let r = Rendezvous {
            pid: std::process::id().wrapping_add(1_000_000),
            port: 12345,
            token: new_token(),
            program: "test.bas".into(),
        };
        let path = r.write().expect("write rendezvous");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file_mode = std::fs::symlink_metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(file_mode, 0o600);
            let dir_mode = std::fs::symlink_metadata(path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700);
        }
        let read = Rendezvous::read(r.pid).expect("read rendezvous");
        assert_eq!(read, r);
        let _ = std::fs::remove_file(&path);
    }
}
