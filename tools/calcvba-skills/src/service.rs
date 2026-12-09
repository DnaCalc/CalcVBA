//! Routing commands through calcvba-service, the warm process: find the
//! service at this user's endpoint or start it there, send the command as
//! `skills.call` and return the envelope it answers. The workspace stays
//! loaded in the service between vbacli calls. When no service can start
//! the command runs in this process, and `transport.fallback` says why.
//!
//! A started service listens on a Unix domain socket in a folder only this
//! user can open (`$XDG_RUNTIME_DIR/calcvba`, else `<temp>/calcvba-<uid>`),
//! or a named pipe on Windows, named after the service executable's path,
//! size and time, so a rebuilt service gets its own endpoint (a pipe whose
//! server runs as another user is refused). It exits after
//! `CALCVBA_SERVICE_IDLE_SECONDS` (default 900) without a request or a
//! connection.
//!
//! Environment: `CALCVBA_SERVICE` is the service executable (default
//! `calcvba-service` next to vbacli) or `off`; `CALCVBA_SERVICE_ENDPOINT`
//! overrides the endpoint.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::catalog;
use crate::commands::{self, META_COMMANDS};
use crate::envelope::round_ms;
use crate::session::Sessions;

/// The service protocol version this client asks for: `skills.call` came in 1.1.
const PROTOCOL: &str = "1.1";

/// How long a started service may take to listen.
const START_TIMEOUT: Duration = Duration::from_secs(30);

/// Idle seconds before a started service exits, unless
/// `CALCVBA_SERVICE_IDLE_SECONDS` says otherwise.
const DEFAULT_IDLE_SECONDS: u64 = 900;

/// Where the service is and how to start it.
#[derive(Debug, Clone)]
pub struct ServiceConfig {
    /// The calcvba-service executable.
    pub exe: PathBuf,
    /// A Unix socket path or a Windows pipe name (`\\.\pipe\...`).
    pub endpoint: String,
    /// Held while a client starts the service, so only one starts.
    pub lock: PathBuf,
    /// The started service's stderr.
    pub log: PathBuf,
    /// `--idle-exit` for a started service.
    pub idle_seconds: u64,
}

impl ServiceConfig {
    /// The service for this user and this vbacli, from the environment; the
    /// error is why commands run in process instead.
    pub fn from_env() -> Result<ServiceConfig, String> {
        let me =
            std::env::current_exe().map_err(|e| format!("cannot find vbacli's own path: {e}"))?;
        Self::from_env_for(&me)
    }

    /// [`Self::from_env`] for the program at `me`: vbacli, or the
    /// calcvba-service beside it (`calcvba-service --shared`, an IDE's
    /// bridge), which so find the same service.
    pub fn from_env_for(me: &Path) -> Result<ServiceConfig, String> {
        let exe = match std::env::var("CALCVBA_SERVICE") {
            Ok(value)
                if matches!(
                    value.trim().to_ascii_lowercase().as_str(),
                    "off" | "0" | "no" | "false" | "none"
                ) =>
            {
                return Err("CALCVBA_SERVICE is off".to_string());
            }
            Ok(value) if !value.trim().is_empty() => PathBuf::from(value.trim()),
            _ => me.with_file_name(format!("calcvba-service{}", std::env::consts::EXE_SUFFIX)),
        };
        let identity = identity(&exe)?;
        let dir = platform::private_dir()?;
        let endpoint = match std::env::var("CALCVBA_SERVICE_ENDPOINT") {
            Ok(value) if !value.trim().is_empty() => value.trim().to_string(),
            _ => platform::endpoint(&dir, &identity),
        };
        let idle_seconds = std::env::var("CALCVBA_SERVICE_IDLE_SECONDS")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(DEFAULT_IDLE_SECONDS);
        Ok(ServiceConfig {
            exe,
            endpoint,
            lock: dir.join(format!("service-{identity}.lock")),
            log: dir.join(format!("service-{identity}.log")),
            idle_seconds,
        })
    }
}

/// This user's private folder: the service's endpoint (on Unix), its locks
/// and log, and the lock edits write files under.
pub(crate) fn private_dir() -> Result<PathBuf, String> {
    platform::private_dir()
}

/// A short name for the service executable as built: its path, size and
/// modification time.
fn identity(exe: &Path) -> Result<String, String> {
    let missing = |e: io::Error| {
        format!(
            "no calcvba-service at {} ({e}); build it with `cargo build -p calcvba-service` or set CALCVBA_SERVICE",
            exe.display()
        )
    };
    let path = exe.canonicalize().map_err(missing)?;
    let meta = std::fs::metadata(&path).map_err(missing)?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let key = format!("{}|{}|{modified}", path.display(), meta.len());
    Ok(crate::sha256::sha256_hex(key.as_bytes())[..16].to_string())
}

/// Runs commands through the service, or in process when it cannot.
pub struct Router {
    config: Result<ServiceConfig, String>,
    /// `cli` or `mcp`: the transport mode of a command run in process.
    client: &'static str,
    connection: Option<Connection>,
    /// Why the service could not start: later calls of this router run in
    /// process at once rather than wait for another start.
    unavailable: Option<String>,
    local: Sessions,
}

impl Router {
    pub fn new(config: Result<ServiceConfig, String>, client: &'static str) -> Self {
        Self {
            config,
            client,
            connection: None,
            unavailable: None,
            local: Sessions::default(),
        }
    }

    /// A router to this user's service ([`ServiceConfig::from_env`]).
    pub fn from_env(client: &'static str) -> Self {
        Self::new(ServiceConfig::from_env(), client)
    }

    /// Run `command_id` with `input` and return its envelope.
    pub fn run(&mut self, command_id: &str, input: &Value) -> Value {
        let start = Instant::now();
        let Some((args, mutates)) = forwarded(command_id, input) else {
            return commands::run(&mut self.local, command_id, input, self.client);
        };
        match self.call(&args, mutates) {
            Ok(Ok(mut envelope)) => {
                envelope["timings"]["total_ms"] =
                    json!(round_ms(start.elapsed().as_secs_f64() * 1000.0));
                envelope
            }
            Ok(Err(lost)) => {
                let error =
                    crate::envelope::CommandError::new(crate::envelope::code::IO_ERROR, lost);
                let mut envelope = crate::envelope::envelope(
                    command_id,
                    Err(error),
                    crate::envelope::Timings::default(),
                    &crate::envelope::Transport {
                        mode: "service",
                        workspace: None,
                    },
                );
                envelope["timings"]["total_ms"] =
                    json!(round_ms(start.elapsed().as_secs_f64() * 1000.0));
                envelope
            }
            Err(reason) => {
                self.connection = None;
                let mut envelope = commands::run(&mut self.local, command_id, input, self.client);
                envelope["transport"]["fallback"] = json!(reason);
                envelope
            }
        }
    }

    /// Ask the service to run a command. `Err` is why it could not (run the
    /// command here instead); `Ok(Err)` is a lost connection during an edit,
    /// which may or may not have happened, so it is not run again.
    fn call(&mut self, args: &Value, mutates: bool) -> Result<Result<Value, String>, String> {
        let config = self.config.as_ref().map_err(Clone::clone)?;
        if let Some(reason) = &self.unavailable {
            return Err(reason.clone());
        }
        for attempt in 0..2 {
            let connection = match &mut self.connection {
                Some(connection) => connection,
                None => match open(config) {
                    Ok(connection) => self.connection.insert(connection),
                    Err(reason) => {
                        self.unavailable = Some(reason.clone());
                        return Err(reason);
                    }
                },
            };
            match connection.request("skills.call", args) {
                Ok(response) if response["ok"] == json!(true) => {
                    return Ok(Ok(response["data"].clone()));
                }
                Ok(response) => {
                    return Err(format!(
                        "calcvba-service at {} did not run the command: {}",
                        config.endpoint, response["errors"][0]["message"]
                    ));
                }
                Err(error) => {
                    self.connection = None;
                    let lost = format!(
                        "lost the connection to calcvba-service at {}: {error}",
                        config.endpoint
                    );
                    if mutates {
                        return Ok(Err(format!(
                            "{lost}; the edit may or may not have been made, so read the files again"
                        )));
                    }
                    if attempt == 1 {
                        return Err(lost);
                    }
                }
            }
        }
        unreachable!("the second attempt returns")
    }

    /// Ask a running service to exit; whether one answered. Starts none.
    pub fn stop_service(&mut self) -> bool {
        let Ok(config) = &self.config else {
            return false;
        };
        let connection = match self.connection.take() {
            Some(connection) => Some(connection),
            None => connect(&config.endpoint)
                .ok()
                .and_then(|c| initialize(c).ok()),
        };
        connection
            .and_then(|mut c| c.request("shutdown", &json!({})).ok())
            .is_some_and(|response| response["ok"] == json!(true))
    }

    /// The service this router uses and whether one answers there; or why
    /// commands run in process. Starts none.
    pub fn service_status(&mut self) -> Value {
        match &self.config {
            Err(reason) => json!({"running": false, "fallback": reason}),
            Ok(config) => {
                let running = self.connection.is_some()
                    || connect(&config.endpoint)
                        .ok()
                        .and_then(|c| initialize(c).ok())
                        .is_some();
                json!({
                    "running": running,
                    "exe": config.exe.to_string_lossy(),
                    "endpoint": config.endpoint,
                    "log": config.log.to_string_lossy(),
                    "idle_seconds": config.idle_seconds,
                })
            }
        }
    }
}

/// The `skills.call` arguments for a command the service should run, and
/// whether it edits: `None` for one that needs no workspace or whose input
/// is wrong (it answers at once here). The workspace and relative paths are
/// read from this process's folder and environment, not the service's.
fn forwarded(command_id: &str, input: &Value) -> Option<(Value, bool)> {
    if META_COMMANDS.contains(&command_id) {
        return None;
    }
    let command = catalog::find(command_id)?;
    if !command.params.iter().any(|p| p.name == "workspace_path") {
        return None;
    }
    let mut map: Map<String, Value> = catalog::normalize_input(command, input).ok()?;
    let cwd = std::env::current_dir().ok()?;
    let workspace = match map.get("workspace_path").and_then(Value::as_str) {
        Some(path) if !path.trim().is_empty() => cwd.join(path),
        _ => match std::env::var("CALCVBA_WORKSPACE") {
            Ok(path) if !path.trim().is_empty() => cwd.join(path),
            _ => cwd.clone(),
        },
    };
    map.insert(
        "workspace_path".into(),
        json!(workspace.to_string_lossy().to_string()),
    );
    let args = json!({
        "command_id": command.id,
        "input": Value::Object(map),
        "cwd": cwd.to_string_lossy().to_string(),
    });
    Some((args, command.mutates))
}

/// One connection to the service.
struct Connection {
    reader: BufReader<Box<dyn Read + Send>>,
    writer: Box<dyn Write + Send>,
    next: u64,
}

impl Connection {
    fn request(&mut self, command: &str, args: &Value) -> io::Result<Value> {
        self.next += 1;
        let request = json!({"id": self.next, "command": command, "args": args});
        writeln!(self.writer, "{request}")?;
        self.writer.flush()?;
        loop {
            let mut line = String::new();
            if self.reader.read_line(&mut line)? == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "the service closed the connection",
                ));
            }
            // Skip anything that is not this request's response.
            if let Ok(response) = serde_json::from_str::<Value>(&line)
                && response.get("id") == Some(&json!(self.next))
            {
                return Ok(response);
            }
        }
    }
}

fn connect(endpoint: &str) -> io::Result<Connection> {
    let (reader, writer) = platform::connect(endpoint)?;
    Ok(Connection {
        reader: BufReader::new(reader),
        writer,
        next: 0,
    })
}

fn initialize(mut connection: Connection) -> Result<Connection, String> {
    let response = connection
        .request(
            "initialize",
            &json!({"protocol": PROTOCOL, "client": {"name": "vbacli", "version": env!("CARGO_PKG_VERSION")}}),
        )
        .map_err(|e| format!("calcvba-service did not answer the handshake: {e}"))?;
    if response["ok"] != json!(true) {
        return Err(format!(
            "calcvba-service refused the handshake: {}",
            response["errors"][0]["message"]
        ));
    }
    Ok(connection)
}

/// A connection to the running service, starting it when none answers.
fn open(config: &ServiceConfig) -> Result<Connection, String> {
    initialize(reach(config, &connect)?)
}

/// Connect to the service at `config.endpoint` with `connect`, starting the
/// service there when none answers. An IDE's bridge (`calcvba-service
/// --shared`) reaches the service this way too, with a connection of its own
/// kind, so the IDE and vbacli share one workspace.
pub fn reach<T>(
    config: &ServiceConfig,
    connect: &dyn Fn(&str) -> io::Result<T>,
) -> Result<T, String> {
    match connect(&config.endpoint) {
        Ok(connection) => Ok(connection),
        // A pipe another user serves, or will not let this user open: no
        // service of this user's can start under that name either.
        Err(e) if cfg!(windows) && e.kind() == io::ErrorKind::PermissionDenied => {
            Err(e.to_string())
        }
        Err(_) => start(config, connect),
    }
}

/// Whether the process serving the pipe `pipe` runs as this user (a pipe
/// name is open to every login on the machine).
#[cfg(windows)]
pub fn served_by_this_user(pipe: &File) -> io::Result<bool> {
    platform::served_by_this_user(pipe)
}

/// Start the service at the endpoint and connect to it.
fn start<T>(config: &ServiceConfig, connect: &dyn Fn(&str) -> io::Result<T>) -> Result<T, String> {
    let exe = &config.exe;
    if !exe.is_file() {
        return Err(format!(
            "no calcvba-service at {}; build it with `cargo build -p calcvba-service` or set CALCVBA_SERVICE",
            exe.display()
        ));
    }
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&config.lock)
        .map_err(|e| format!("cannot open {}: {e}", config.lock.display()))?;
    lock.lock()
        .map_err(|e| format!("cannot lock {}: {e}", config.lock.display()))?;
    // Another client may have started it while this one waited.
    if let Ok(connection) = connect(&config.endpoint) {
        return Ok(connection);
    }
    platform::remove_stale(&config.endpoint);
    let log = File::create(&config.log)
        .map(Stdio::from)
        .unwrap_or_else(|_| Stdio::null());
    let mut command = Command::new(exe);
    command
        .arg("--listen")
        .arg(&config.endpoint)
        .arg("--idle-exit")
        .arg(config.idle_seconds.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log);
    platform::detach(&mut command);
    let mut child = command
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", exe.display()))?;
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        if let Ok(connection) = connect(&config.endpoint) {
            reap(child);
            return Ok(connection);
        }
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!(
                "calcvba-service exited ({status}) before it listened; see {}",
                config.log.display()
            ));
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "calcvba-service did not listen at {} in {} s",
                config.endpoint,
                START_TIMEOUT.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Collect the started service's exit status when it ends, if this process
/// is still running then.
fn reap(mut child: Child) {
    std::thread::spawn(move || {
        let _ = child.wait();
    });
}

#[cfg(unix)]
mod platform {
    use std::io::{self, Read, Write};
    use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
    use std::os::unix::net::UnixStream;
    use std::os::unix::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    pub(super) type Pair = (Box<dyn Read + Send>, Box<dyn Write + Send>);

    pub(super) fn connect(endpoint: &str) -> io::Result<Pair> {
        let stream = UnixStream::connect(endpoint)?;
        let reader = stream.try_clone()?;
        Ok((Box::new(reader), Box::new(stream)))
    }

    /// A folder only this user can open: `$XDG_RUNTIME_DIR/calcvba`, else
    /// `<temp>/calcvba-<uid>`.
    pub(super) fn private_dir() -> Result<PathBuf, String> {
        // SAFETY: getuid has no preconditions and cannot fail.
        let uid = unsafe { libc::getuid() };
        let dir = match std::env::var("XDG_RUNTIME_DIR") {
            Ok(runtime) if Path::new(&runtime).is_absolute() => Path::new(&runtime).join("calcvba"),
            _ => std::env::temp_dir().join(format!("calcvba-{uid}")),
        };
        match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("cannot make {}: {e}", dir.display())),
        }
        let meta = std::fs::symlink_metadata(&dir)
            .map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
        if !meta.is_dir() || meta.uid() != uid || meta.permissions().mode() & 0o077 != 0 {
            return Err(format!(
                "{} is not a folder only this user can open",
                dir.display()
            ));
        }
        Ok(dir)
    }

    pub(super) fn endpoint(dir: &Path, identity: &str) -> String {
        dir.join(format!("service-{identity}.sock"))
            .to_string_lossy()
            .to_string()
    }

    /// Remove a socket nothing answers at (its service ended without
    /// removing it), so a new service can listen there.
    pub(super) fn remove_stale(endpoint: &str) {
        if std::fs::symlink_metadata(endpoint).is_ok_and(|m| m.file_type().is_socket()) {
            let _ = std::fs::remove_file(endpoint);
        }
    }

    /// Keep the service out of the terminal's process group, so Ctrl+C on
    /// the caller does not stop it.
    pub(super) fn detach(command: &mut Command) {
        command.process_group(0);
    }
}

#[cfg(windows)]
mod platform {
    use std::io::{self, Read, Write};
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::time::Duration;

    pub(super) type Pair = (Box<dyn Read + Send>, Box<dyn Write + Send>);

    /// ERROR_PIPE_BUSY: every instance is connected; the service makes a
    /// new one as it accepts.
    const ERROR_PIPE_BUSY: i32 = 231;

    /// Connect to the pipe `endpoint`, served by a process of this user.
    /// A pipe name is open to every login on the machine (the Unix socket
    /// is in a folder only this user can open), so a pipe another user
    /// made first under this name is refused, not sent source.
    pub(super) fn connect(endpoint: &str) -> io::Result<Pair> {
        let mut tries = 0;
        loop {
            match std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(endpoint)
            {
                Ok(pipe) => {
                    if !server::is_this_user(&pipe)? {
                        return Err(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            format!("{endpoint} is served by a process of another user"),
                        ));
                    }
                    let reader = pipe.try_clone()?;
                    return Ok((Box::new(reader), Box::new(pipe)));
                }
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && tries < 100 => {
                    tries += 1;
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => return Err(e),
            }
        }
    }

    pub(super) fn served_by_this_user(pipe: &std::fs::File) -> io::Result<bool> {
        server::is_this_user(pipe)
    }

    /// The lock and log folder, in this user's temporary folder.
    pub(super) fn private_dir() -> Result<PathBuf, String> {
        let dir = std::env::temp_dir().join("calcvba");
        std::fs::create_dir_all(&dir).map_err(|e| format!("cannot make {}: {e}", dir.display()))?;
        Ok(dir)
    }

    pub(super) fn endpoint(_dir: &Path, identity: &str) -> String {
        let user: String = std::env::var("USERNAME")
            .unwrap_or_default()
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .collect();
        format!(r"\\.\pipe\calcvba-service-{user}-{identity}")
    }

    /// A pipe goes when its service ends.
    pub(super) fn remove_stale(_endpoint: &str) {}

    /// Who serves a pipe.
    mod server {
        use std::io;
        use std::os::windows::io::AsRawHandle;
        use std::ptr;

        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::Security::{
            EqualSid, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser,
        };
        use windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId;
        use windows_sys::Win32::System::Threading::{
            GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
        };

        /// An owned kernel handle, closed on drop.
        struct Handle(HANDLE);

        impl Drop for Handle {
            fn drop(&mut self) {
                // SAFETY: `self.0` is an open handle this value owns.
                unsafe { CloseHandle(self.0) };
            }
        }

        /// A process token's TOKEN_USER, in u64s so it is aligned.
        struct TokenUserInfo(Vec<u64>);

        impl TokenUserInfo {
            fn of(process: HANDLE) -> io::Result<Self> {
                let mut token: HANDLE = ptr::null_mut();
                // SAFETY: `process` is a process handle with query access and
                // `token` is a valid place for the token's handle.
                if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                let token = Handle(token);
                let mut len = 0u32;
                // SAFETY: a null buffer of length 0 asks only for the length.
                unsafe { GetTokenInformation(token.0, TokenUser, ptr::null_mut(), 0, &mut len) };
                let mut buffer = vec![0u64; (len as usize).div_ceil(8).max(1)];
                // SAFETY: `buffer` holds at least `len` bytes.
                let ok = unsafe {
                    GetTokenInformation(
                        token.0,
                        TokenUser,
                        buffer.as_mut_ptr().cast(),
                        len,
                        &mut len,
                    )
                };
                if ok == 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(Self(buffer))
            }

            fn same_user(&self, other: &Self) -> bool {
                // SAFETY: each buffer starts with the TOKEN_USER that
                // GetTokenInformation wrote (aligned), whose SID lies inside
                // the same live buffer.
                unsafe {
                    let ours = (*self.0.as_ptr().cast::<TOKEN_USER>()).User.Sid;
                    let theirs = (*other.0.as_ptr().cast::<TOKEN_USER>()).User.Sid;
                    EqualSid(ours, theirs) != 0
                }
            }
        }

        /// Whether the process serving `pipe` runs as this process's user.
        /// A server this process may not query belongs to someone else.
        pub(super) fn is_this_user(pipe: &std::fs::File) -> io::Result<bool> {
            let mut pid = 0u32;
            // SAFETY: `pipe` is an open client end of a named pipe and `pid`
            // is a valid place for the server's process id.
            if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) } == 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: opening a process by id has no preconditions; a null
            // handle is a failure.
            let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
            if process.is_null() {
                return Ok(false);
            }
            let process = Handle(process);
            let Ok(theirs) = TokenUserInfo::of(process.0) else {
                return Ok(false);
            };
            // SAFETY: the pseudo-handle of this process needs no closing.
            let ours = TokenUserInfo::of(unsafe { GetCurrentProcess() })?;
            Ok(ours.same_user(&theirs))
        }
    }

    /// No console window, and out of the caller's Ctrl+C group.
    pub(super) fn detach(command: &mut Command) {
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// cvr1 0249 finding 8: vbacli and the calcvba-service beside it (an
    /// IDE's `calcvba-service --shared`) find one service.
    #[test]
    fn vbacli_and_the_service_beside_it_find_one_endpoint() {
        let dir = std::env::temp_dir().join(format!("vbacli-unit-{}-endpoint", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let service = dir.join(format!("calcvba-service{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&service, "a calcvba-service").unwrap();
        let vbacli = dir.join(format!("vbacli{}", std::env::consts::EXE_SUFFIX));
        let from_vbacli = ServiceConfig::from_env_for(&vbacli).unwrap();
        let from_service = ServiceConfig::from_env_for(&service).unwrap();
        assert_eq!(from_vbacli.endpoint, from_service.endpoint);
        assert_eq!(from_vbacli.lock, from_service.lock);
        assert_eq!(from_vbacli.exe, from_service.exe);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
