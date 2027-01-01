//! `--listen <endpoint>`: local connections, each a client session over the
//! one workspace. A Unix domain socket on Linux and macOS; a named pipe
//! (`\\.\pipe\<name>`) on Windows, open to this user only.
//!
//! A thread accepts connections, and each connection has a thread that
//! reads its lines and one that writes its output. Every request is handled
//! on the thread that called [`listen`], one at a time in arrival order, so
//! the workspace and any `run` stay on that thread. After each request
//! every connection gets the events it asked for.
//!
//! Output goes to a connection through a bounded queue, so a client that
//! stops reading never holds up the others: once [`QUEUE_LINES`] lines wait
//! for it, the service closes that connection. Requests wait in a queue of
//! that length too, and a line past [`MAX_LINE`] or a connection past
//! [`MAX_CONNECTIONS`] is closed.
//!
//! With an idle time ([`listen_until_idle`]) the service exits once it has
//! had no connection and no request for that long: it first stops taking
//! connections, then serves any that came in meanwhile until they close.

use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::thread;
use std::time::Duration;

use crate::server::{Client, Server};

type Reader = Box<dyn Read + Send>;
type Writer = Box<dyn Write + Send>;

/// Connect to a service listening at `endpoint` (`--listen`): the reader
/// and the writer of one connection. A thread may wait in a read while
/// another writes: on Windows the pipe is opened for overlapped I/O, as the
/// service's own end is (a synchronous pipe handle serialises the two, so a
/// pending read holds up every write), and it must be served by this user.
pub fn connect(endpoint: &str) -> io::Result<(Box<dyn Read + Send>, Box<dyn Write + Send>)> {
    platform::client(endpoint)
}

/// The lines a connection's output queue holds. A client that lets this
/// many responses and events wait unread has stopped reading, and the
/// service closes its connection.
const QUEUE_LINES: usize = 1024;

/// The longest request line. Texts of whole projects travel in one line.
const MAX_LINE: u64 = 64 << 20;

/// The connections open at one time; each has two threads.
const MAX_CONNECTIONS: usize = 256;

/// How long the service waits, when it shuts down, for the response to
/// `shutdown` to reach the client that asked.
const SHUTDOWN_FLUSH: Duration = Duration::from_secs(5);

enum Message {
    Connected(u64, Output),
    Line(u64, String),
    Closed(u64),
    Failed(io::Error),
}

struct Connection {
    client: Client,
    output: Output,
}

/// A connection's output: the queue its writer thread drains, and a way to
/// end the connection from the service's side.
struct Output {
    queue: SyncSender<String>,
    closer: platform::Closer,
    /// Disconnected when the writer thread ends.
    done: Receiver<()>,
}

impl Output {
    fn new(writer: Writer, closer: platform::Closer) -> io::Result<Self> {
        let (queue, lines) = mpsc::sync_channel(QUEUE_LINES);
        let (finished, done) = mpsc::channel::<()>();
        thread::Builder::new().spawn(move || {
            write_lines(writer, &lines);
            drop(finished);
        })?;
        Ok(Self {
            queue,
            closer,
            done,
        })
    }

    /// Queue `line`; false when the connection is gone or has stopped
    /// reading.
    fn send(&self, line: &str) -> bool {
        self.queue.try_send(format!("{line}\n")).is_ok()
    }

    /// End a connection that stopped reading: its client sees the end of
    /// the stream, and its reader and writer threads stop.
    fn retire(self) {
        self.closer.close();
    }

    /// Let the writer thread write what is queued, for at most `within`.
    fn finish(self, within: Duration) {
        let Self { queue, done, .. } = self;
        drop(queue);
        let _ = done.recv_timeout(within);
    }
}

/// Serve `server` at `endpoint` until a client's `shutdown` is answered.
pub fn listen(endpoint: &str, server: Server) -> io::Result<()> {
    listen_until_idle(endpoint, server, None)
}

/// Serve `server` at `endpoint` until a client's `shutdown` is answered or,
/// with `idle`, until it has had no connection and no request for that long.
pub fn listen_until_idle(
    endpoint: &str,
    mut server: Server,
    idle: Option<Duration>,
) -> io::Result<()> {
    let (listener, endpoint_guard) = platform::bind(endpoint)?;
    server.serve_shared();
    let mut bound = Some(endpoint_guard);
    eprintln!("calcvba-service: listening on {endpoint}");
    let (tx, rx) = mpsc::sync_channel(QUEUE_LINES);
    thread::spawn(move || accept(listener, tx));
    let mut connections: BTreeMap<u64, Connection> = BTreeMap::new();
    loop {
        let message = match idle {
            None => match rx.recv() {
                Ok(message) => message,
                Err(_) => return Ok(()),
            },
            Some(idle) => match rx.recv_timeout(idle) {
                Ok(message) => message,
                Err(RecvTimeoutError::Timeout) if connections.is_empty() => {
                    // Take no more connections, then serve any that came
                    // in before that.
                    bound = None;
                    match rx.try_recv() {
                        Ok(message) => message,
                        Err(_) => return Ok(()),
                    }
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            },
        };
        let (id, line) = match message {
            Message::Connected(id, output) => {
                let client = Client::default();
                connections.insert(id, Connection { client, output });
                continue;
            }
            Message::Closed(id) => {
                if let Some(connection) = connections.remove(&id) {
                    leave(&mut server, &mut connections, connection.client);
                }
                if bound.is_none() && connections.is_empty() {
                    return Ok(());
                }
                continue;
            }
            Message::Failed(error) => return Err(error),
            Message::Line(id, line) => (id, line),
        };
        let Some(connection) = connections.get_mut(&id) else {
            continue;
        };
        if line.trim().is_empty() {
            continue;
        }
        server.swap_client(&mut connection.client);
        let reply = server.handle(&line);
        server.swap_client(&mut connection.client);
        let sent = connection.output.send(&reply.line);
        if reply.shutdown {
            if sent && let Some(connection) = connections.remove(&id) {
                connection.output.finish(SHUTDOWN_FLUSH);
            }
            return Ok(());
        }
        if !sent && let Some(connection) = connections.remove(&id) {
            connection.output.retire();
            leave(&mut server, &mut connections, connection.client);
        }
        publish(&mut server, &mut connections);
    }
}

/// Send every connection the events it asked for; retire those that have
/// stopped reading.
fn publish(server: &mut Server, connections: &mut BTreeMap<u64, Connection>) {
    loop {
        let mut gone = Vec::new();
        for (id, connection) in connections.iter_mut() {
            server.swap_client(&mut connection.client);
            let events = server.events();
            server.swap_client(&mut connection.client);
            if !events.iter().all(|event| connection.output.send(event)) {
                gone.push(*id);
            }
        }
        let mut changed = false;
        for id in gone {
            if let Some(connection) = connections.remove(&id) {
                connection.output.retire();
                changed |= server.release(&connection.client);
            }
        }
        if !changed {
            return;
        }
    }
}

/// A connection has gone: the projects only it held open close, and the
/// others hear of it.
fn leave(server: &mut Server, connections: &mut BTreeMap<u64, Connection>, gone: Client) {
    if server.release(&gone) {
        publish(server, connections);
    }
}

fn write_lines(mut writer: Writer, lines: &Receiver<String>) {
    for line in lines {
        if writer
            .write_all(line.as_bytes())
            .and_then(|()| writer.flush())
            .is_err()
        {
            return;
        }
    }
}

fn accept(mut listener: platform::Listener, tx: SyncSender<Message>) {
    let open = Arc::new(AtomicUsize::new(0));
    let mut next = 0;
    loop {
        match listener.accept() {
            Ok((reader, writer, closer)) => {
                if open.load(Ordering::Acquire) >= MAX_CONNECTIONS {
                    continue;
                }
                // No thread to be had closes this connection, not the service.
                let Ok(output) = Output::new(writer, closer) else {
                    continue;
                };
                next += 1;
                let id = next;
                if tx.send(Message::Connected(id, output)).is_err() {
                    return;
                }
                open.fetch_add(1, Ordering::AcqRel);
                let (lines, count) = (tx.clone(), Arc::clone(&open));
                let reading = thread::Builder::new().spawn(move || {
                    read_lines(id, reader, lines);
                    count.fetch_sub(1, Ordering::AcqRel);
                });
                if reading.is_err() {
                    open.fetch_sub(1, Ordering::AcqRel);
                    if tx.send(Message::Closed(id)).is_err() {
                        return;
                    }
                }
            }
            Err(error) => {
                let _ = tx.send(Message::Failed(error));
                return;
            }
        }
    }
}

fn read_lines(id: u64, reader: Reader, tx: SyncSender<Message>) {
    let mut reader = BufReader::new(reader);
    loop {
        let mut line = String::new();
        match reader.by_ref().take(MAX_LINE).read_line(&mut line) {
            Ok(read) if read > 0 && (line.ends_with('\n') || (read as u64) < MAX_LINE) => {}
            _ => break,
        }
        if tx.send(Message::Line(id, line)).is_err() {
            return;
        }
    }
    let _ = tx.send(Message::Closed(id));
}

#[cfg(unix)]
mod platform {
    use std::io;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::PathBuf;

    use super::{Reader, Writer};

    pub(super) struct Listener(UnixListener);

    /// Ends a connection from the service's side.
    pub(super) struct Closer(UnixStream);

    impl Closer {
        /// Shut the socket down both ways: the client reads what was sent
        /// and then the end of the stream, and a blocked read or write on
        /// the service's side returns.
        pub(super) fn close(&self) {
            let _ = self.0.shutdown(std::net::Shutdown::Both);
        }
    }

    /// The socket's path, removed when the service stops listening.
    pub(super) struct Endpoint(PathBuf);

    impl Drop for Endpoint {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    /// Bind the socket at `endpoint`, readable and writable by this user
    /// only. A path that exists is an error: the service never removes a
    /// file it did not make.
    pub(super) fn bind(endpoint: &str) -> io::Result<(Listener, Endpoint)> {
        let listener = UnixListener::bind(endpoint)?;
        let path = Endpoint(PathBuf::from(endpoint));
        std::fs::set_permissions(&path.0, std::fs::Permissions::from_mode(0o600))?;
        Ok((Listener(listener), path))
    }

    impl Listener {
        pub(super) fn accept(&mut self) -> io::Result<(Reader, Writer, Closer)> {
            // The socket's permissions follow its creation, and a folder of the caller's choice
            // may be open to others: the kernel says who connected.
            let stream = loop {
                match self.0.accept() {
                    Ok((stream, _)) if is_this_user(&stream) => break stream,
                    Ok(_) => {}
                    // The client left before it was accepted.
                    Err(error) if error.kind() == io::ErrorKind::ConnectionAborted => {}
                    Err(error) => return Err(error),
                }
            };
            let writer = stream.try_clone()?;
            let closer = Closer(stream.try_clone()?);
            Ok((Box::new(stream), Box::new(writer), closer))
        }
    }

    /// A client's connection to the socket `endpoint`; reads and writes on
    /// a socket do not wait for each other.
    pub(super) fn client(endpoint: &str) -> io::Result<(Reader, Writer)> {
        let stream = UnixStream::connect(endpoint)?;
        if !is_this_user(&stream) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "another user serves this socket",
            ));
        }
        Ok((Box::new(stream.try_clone()?), Box::new(stream)))
    }

    /// Whether the process at the other end runs as this user.
    fn is_this_user(stream: &UnixStream) -> bool {
        // SAFETY: geteuid has no preconditions and cannot fail.
        peer_uid(stream).is_ok_and(|uid| uid == unsafe { libc::geteuid() })
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn peer_uid(stream: &UnixStream) -> io::Result<libc::uid_t> {
        let mut peer = libc::ucred {
            pid: 0,
            uid: 0,
            gid: 0,
        };
        let mut len = size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: the socket is open, and `peer` and `len` describe one writable `ucred`.
        let read = unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&raw mut peer).cast(),
                &raw mut len,
            )
        };
        if read == 0 {
            Ok(peer.uid)
        } else {
            Err(io::Error::last_os_error())
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    fn peer_uid(stream: &UnixStream) -> io::Result<libc::uid_t> {
        let (mut uid, mut gid) = (0, 0);
        // SAFETY: the socket is open and both ids are writable.
        if unsafe { libc::getpeereid(stream.as_raw_fd(), &raw mut uid, &raw mut gid) } == 0 {
            Ok(uid)
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::io::{self, Read, Write};
    use std::ptr;
    use std::sync::Arc;

    use windows_sys::Win32::Foundation::{
        CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_BROKEN_PIPE, ERROR_IO_PENDING,
        ERROR_NO_DATA, ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED, GetLastError, HANDLE,
        INVALID_HANDLE_VALUE, LocalFree,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{
        GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
        TokenUser,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX, ReadFile,
        WriteFile,
    };
    use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
        PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };
    use windows_sys::Win32::System::Threading::{
        CreateEventW, GetCurrentProcess, OpenProcessToken,
    };

    use super::{Reader, Writer};

    /// An owned kernel handle, closed on drop.
    struct Handle(HANDLE);

    // SAFETY: a kernel handle is a process-wide value; this one is owned by
    // exactly one `Handle`, which closes it once.
    unsafe impl Send for Handle {}

    // SAFETY: shared handles are only passed to kernel calls, which any
    // thread may make on a handle concurrently; none of them closes it.
    unsafe impl Sync for Handle {}

    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: `self.0` is an open handle this value owns.
            unsafe { CloseHandle(self.0) };
        }
    }

    pub(super) struct Listener {
        name: Vec<u16>,
        /// Who may open the pipe: every instance is made with it.
        security: OwnerOnly,
        /// The pipe instance waiting for the next client.
        first: Option<Handle>,
    }

    /// A security descriptor whose DACL lets this process's user, and no
    /// one else, open the pipe (as the Unix socket's mode 0600 does). Not
    /// the default DACL, which also lets Everyone and Anonymous read.
    struct OwnerOnly(PSECURITY_DESCRIPTOR);

    // SAFETY: the descriptor is memory this value owns and frees once; the
    // kernel only reads it.
    unsafe impl Send for OwnerOnly {}

    impl Drop for OwnerOnly {
        fn drop(&mut self) {
            // SAFETY: the descriptor came from LocalAlloc (through
            // ConvertStringSecurityDescriptorToSecurityDescriptorW).
            unsafe { LocalFree(self.0) };
        }
    }

    impl OwnerOnly {
        fn new() -> io::Result<Self> {
            let sddl = format!("D:P(A;;GA;;;{})", user_sid()?);
            let sddl: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
            let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
            // SAFETY: `sddl` is NUL-terminated and `descriptor` is a valid
            // place for the new descriptor's address.
            let ok = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl.as_ptr(),
                    SDDL_REVISION_1,
                    &mut descriptor,
                    ptr::null_mut(),
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(descriptor))
        }
    }

    /// This process's user's SID, as text (`S-1-5-21-...`).
    pub(super) fn user_sid() -> io::Result<String> {
        let mut token: HANDLE = ptr::null_mut();
        // SAFETY: the pseudo-handle of this process needs no closing and
        // `token` is a valid place for the token's handle.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = Handle(token);
        let mut len = 0u32;
        // SAFETY: a null buffer of length 0 asks only for the length.
        unsafe { GetTokenInformation(token.0, TokenUser, ptr::null_mut(), 0, &mut len) };
        // u64s, so the TOKEN_USER at its start is aligned.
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
        // SAFETY: GetTokenInformation wrote a TOKEN_USER at the buffer's
        // start (aligned for it) and the SID it points to after it.
        let sid = unsafe { (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        let mut text = ptr::null_mut();
        // SAFETY: `sid` is a valid SID inside `buffer`, which is alive.
        if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `text` is a NUL-terminated UTF-16 string from LocalAlloc;
        // it is read up to its NUL and then freed once.
        let string = unsafe {
            let len = (0..).take_while(|&i| *text.add(i) != 0).count();
            let string = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
            LocalFree(text.cast());
            string
        };
        Ok(string)
    }

    /// Nothing to remove: a named pipe goes when its last handle closes.
    pub(super) struct Endpoint;

    /// Ends a connection from the service's side; it shares the
    /// connection's handles, so they stay open while it can use them.
    pub(super) struct Closer {
        pipe: Arc<Handle>,
        writer: Arc<Handle>,
    }

    impl Closer {
        /// Disconnect the client, then cancel the reads and writes in
        /// flight on the service's side: those threads see an error and
        /// stop, and any later read or write fails at once.
        pub(super) fn close(&self) {
            // SAFETY: both handles are open (this value shares them) and
            // a null OVERLAPPED cancels every operation on the handle.
            unsafe {
                DisconnectNamedPipe(self.pipe.0);
                CancelIoEx(self.pipe.0, ptr::null());
                CancelIoEx(self.writer.0, ptr::null());
            }
        }
    }

    /// Make the first instance of the pipe `endpoint` (a bare name is put
    /// under `\\.\pipe\`). It must be the first: another process serving
    /// the name is an error. Remote clients are refused, and only this
    /// process's user may open it.
    pub(super) fn bind(endpoint: &str) -> io::Result<(Listener, Endpoint)> {
        let full = if endpoint.starts_with(r"\\") {
            endpoint.to_string()
        } else {
            format!(r"\\.\pipe\{endpoint}")
        };
        let name: Vec<u16> = full.encode_utf16().chain(Some(0)).collect();
        let security = OwnerOnly::new()?;
        let first = instance(&name, &security, true)?;
        Ok((
            Listener {
                name,
                security,
                first: Some(first),
            },
            Endpoint,
        ))
    }

    fn instance(name: &[u16], security: &OwnerOnly, first: bool) -> io::Result<Handle> {
        let mut open = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
        if first {
            open |= FILE_FLAG_FIRST_PIPE_INSTANCE;
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: security.0,
            bInheritHandle: 0,
        };
        // SAFETY: `name` is a NUL-terminated UTF-16 string and `attributes`
        // points to a valid descriptor; both outlive the call.
        let handle = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                open,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                65536,
                65536,
                0,
                &attributes,
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(Handle(handle))
    }

    /// Wait for a client on the instance `pipe`.
    fn connect(pipe: &Handle) -> io::Result<()> {
        let mut overlapped = Overlapped::new()?;
        // SAFETY: `pipe` is an open overlapped pipe instance and
        // `overlapped` stays alive and in place until `wait` returns.
        if unsafe { ConnectNamedPipe(pipe.0, overlapped.as_mut_ptr()) } != 0 {
            return Ok(());
        }
        // SAFETY: reads this thread's last error; no preconditions.
        match unsafe { GetLastError() } {
            ERROR_PIPE_CONNECTED => Ok(()),
            ERROR_IO_PENDING => overlapped.wait(pipe).map(drop),
            error => Err(io::Error::from_raw_os_error(error as i32)),
        }
    }

    /// Whether `error` says that a client opened the pipe and closed it
    /// again before it was accepted, which is no fault of the pipe's.
    fn client_left(error: &io::Error) -> bool {
        let gone = [ERROR_NO_DATA, ERROR_BROKEN_PIPE, ERROR_PIPE_NOT_CONNECTED];
        (error.raw_os_error()).is_some_and(|code| gone.contains(&(code as u32)))
    }

    impl Listener {
        pub(super) fn accept(&mut self) -> io::Result<(Reader, Writer, Closer)> {
            let mut pipe = match self.first.take() {
                Some(pipe) => pipe,
                None => instance(&self.name, &self.security, false)?,
            };
            while let Err(error) = connect(&pipe) {
                if !client_left(&error) {
                    return Err(error);
                }
                // Made before the old one closes, so that the name stays this process's.
                pipe = instance(&self.name, &self.security, false)?;
            }
            // The next client's instance, made now so that the name always
            // has one waiting.
            self.first = Some(instance(&self.name, &self.security, false)?);
            let writer = Arc::new(duplicate(&pipe)?);
            let pipe = Arc::new(pipe);
            let closer = Closer {
                pipe: Arc::clone(&pipe),
                writer: Arc::clone(&writer),
            };
            Ok((Box::new(Pipe(pipe)), Box::new(Pipe(writer)), closer))
        }
    }

    /// A client's connection to the pipe `endpoint`, served by a process of
    /// this user (`calcvba-service --shared`). It is opened for overlapped
    /// I/O, as the service's own end is, so a read waiting for the service's
    /// next line does not hold up the client's next write.
    pub(super) fn client(endpoint: &str) -> io::Result<(Reader, Writer)> {
        use std::os::windows::fs::OpenOptionsExt;
        use std::os::windows::io::IntoRawHandle;
        use windows_sys::Win32::Foundation::ERROR_PIPE_BUSY;
        let mut tries = 0;
        let pipe = loop {
            match std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .custom_flags(FILE_FLAG_OVERLAPPED)
                .open(endpoint)
            {
                Ok(pipe) => break pipe,
                // Every instance is connected; the service makes a new one as
                // it accepts.
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) && tries < 100 => {
                    tries += 1;
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(e) => return Err(e),
            }
        };
        if !calcvba_skills::service::served_by_this_user(&pipe)? {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{endpoint} is served by a process of another user"),
            ));
        }
        let pipe = Handle(pipe.into_raw_handle() as HANDLE);
        let writer = Arc::new(duplicate(&pipe)?);
        Ok((Box::new(Pipe(Arc::new(pipe))), Box::new(Pipe(writer))))
    }

    /// A second handle to `pipe`, so the reader and the writer each own
    /// one. Overlapped operations on the two do not wait for each other.
    fn duplicate(pipe: &Handle) -> io::Result<Handle> {
        let mut out: HANDLE = ptr::null_mut();
        // SAFETY: the pseudo-handle of this process needs no closing.
        let process = unsafe { GetCurrentProcess() };
        // SAFETY: `pipe.0` is open and `out` is a valid place for the copy.
        let ok = unsafe {
            DuplicateHandle(
                process,
                pipe.0,
                process,
                &mut out,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Handle(out))
    }

    /// One overlapped operation's OVERLAPPED and event, boxed so the
    /// structure does not move while the operation is in flight.
    struct Overlapped {
        inner: Box<OVERLAPPED>,
        _event: Handle,
    }

    impl Overlapped {
        fn new() -> io::Result<Self> {
            // SAFETY: null attributes and name make an unnamed manual-reset
            // event with default security, initially not signalled.
            let event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
            if event.is_null() {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: OVERLAPPED is plain data; all zeroes is its documented
            // initial state.
            let mut inner: Box<OVERLAPPED> = Box::new(unsafe { std::mem::zeroed() });
            inner.hEvent = event;
            Ok(Self {
                inner,
                _event: Handle(event),
            })
        }

        fn as_mut_ptr(&mut self) -> *mut OVERLAPPED {
            &mut *self.inner
        }

        /// Wait for the operation started with this OVERLAPPED on `handle`;
        /// the bytes it moved.
        fn wait(&mut self, handle: &Handle) -> io::Result<u32> {
            let mut moved = 0u32;
            // SAFETY: the operation was started on `handle` with this
            // OVERLAPPED, which is alive; waiting makes the call blocking.
            let ok = unsafe { GetOverlappedResult(handle.0, &*self.inner, &mut moved, 1) };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(moved)
        }
    }

    struct Pipe(Arc<Handle>);

    impl Pipe {
        /// Start a read into, or a write from, `len` bytes at `buffer` and
        /// wait for it.
        fn transfer(&self, read: bool, buffer: *mut u8, len: usize) -> io::Result<usize> {
            let mut overlapped = Overlapped::new()?;
            let len = u32::try_from(len).unwrap_or(u32::MAX);
            // SAFETY: `buffer` holds `len` bytes borrowed for this call, which
            // waits for the operation to finish before returning; the
            // OVERLAPPED stays in place until then.
            let ok = unsafe {
                if read {
                    ReadFile(
                        self.0.0,
                        buffer,
                        len,
                        ptr::null_mut(),
                        overlapped.as_mut_ptr(),
                    )
                } else {
                    WriteFile(
                        self.0.0,
                        buffer,
                        len,
                        ptr::null_mut(),
                        overlapped.as_mut_ptr(),
                    )
                }
            };
            if ok == 0 {
                // SAFETY: reads this thread's last error; no preconditions.
                let error = unsafe { GetLastError() };
                if error != ERROR_IO_PENDING {
                    return Err(io::Error::from_raw_os_error(error as i32));
                }
            }
            overlapped.wait(&self.0).map(|moved| moved as usize)
        }
    }

    impl Read for Pipe {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            match self.transfer(true, buf.as_mut_ptr(), buf.len()) {
                // The client closed its end: the end of the stream.
                Err(error) if error.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) => Ok(0),
                other => other,
            }
        }
    }

    impl Write for Pipe {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.transfer(false, buf.as_ptr().cast_mut(), buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[cfg(test)]
    mod tests {
        use std::io::{Read, Write};
        use std::ptr;

        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
            SE_KERNEL_OBJECT,
        };
        use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};

        use super::{bind, user_sid};

        /// The DACL of a pipe instance, as SDDL.
        fn dacl(handle: &super::Handle) -> String {
            let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
            // SAFETY: `handle` is an open pipe instance with READ_CONTROL;
            // the descriptor is written to `descriptor` and freed below.
            let error = unsafe {
                GetSecurityInfo(
                    handle.0,
                    SE_KERNEL_OBJECT,
                    DACL_SECURITY_INFORMATION,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    &mut descriptor,
                )
            };
            assert_eq!(error, 0, "GetSecurityInfo");
            let mut text = ptr::null_mut();
            // SAFETY: `descriptor` is the valid descriptor read above.
            let ok = unsafe {
                ConvertSecurityDescriptorToStringSecurityDescriptorW(
                    descriptor,
                    SDDL_REVISION_1,
                    DACL_SECURITY_INFORMATION,
                    &mut text,
                    ptr::null_mut(),
                )
            };
            assert_ne!(
                ok, 0,
                "ConvertSecurityDescriptorToStringSecurityDescriptorW"
            );
            // SAFETY: `text` is a NUL-terminated UTF-16 string from
            // LocalAlloc, read up to its NUL; both allocations are freed once.
            unsafe {
                let len = (0..).take_while(|&i| *text.add(i) != 0).count();
                let sddl = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
                LocalFree(text.cast());
                LocalFree(descriptor);
                sddl
            }
        }

        /// A client that opens the pipe and closes it before the service has accepted it leaves
        /// Windows' error 232 to the accept. It is that client's alone: the next is served.
        #[test]
        fn a_client_that_leaves_at_once_does_not_end_the_service() {
            let name = format!(r"\\.\pipe\calcvba-service-gone-{}", std::process::id());
            let (mut listener, _endpoint) = bind(&name).unwrap();
            let open = || {
                std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&name)
            };
            drop(open().unwrap());
            std::thread::scope(|scope| {
                let accepted = scope.spawn(move || {
                    let (mut reader, _writer, _closer) = listener.accept()?;
                    let mut said = [0; 5];
                    reader.read_exact(&mut said).map(|()| said)
                });
                let mut next = loop {
                    match open() {
                        Ok(pipe) => break pipe,
                        Err(error) => assert!(!accepted.is_finished(), "{error}"),
                    }
                    std::thread::sleep(std::time::Duration::from_millis(5));
                };
                next.write_all(b"hello").unwrap();
                assert_eq!(accepted.join().unwrap().unwrap(), *b"hello");
            });
        }

        #[test]
        fn every_pipe_instance_lets_only_this_user_open_it() {
            let name = format!(r"\\.\pipe\calcvba-service-dacl-{}", std::process::id());
            let (mut listener, _endpoint) = bind(&name).unwrap();
            let sid = user_sid().unwrap();
            // Windows writes its own administrator, the user of GitHub's machines, as LA.
            let sid = if sid.ends_with("-500") { "LA" } else { &sid };
            let first = listener.first.take().unwrap();
            let later = super::instance(&listener.name, &listener.security, false).unwrap();
            for handle in [&first, &later] {
                let sddl = dacl(handle);
                // Protected, so nothing is inherited, with one ACE: this user's.
                assert!(sddl.starts_with("D:P"), "{sddl}");
                let aces: Vec<&str> = sddl.split('(').skip(1).collect();
                assert_eq!(aces.len(), 1, "{sddl}");
                assert!(aces[0].starts_with("A;;"), "{sddl}");
                assert!(aces[0].ends_with(&format!(";;;{sid})")), "{sddl}");
            }
        }
    }
}
