//! `--listen <endpoint>`: local connections, each a client session over the
//! one workspace. A Unix domain socket on Linux and macOS; a named pipe
//! (`\\.\pipe\<name>`) on Windows.
//!
//! A thread accepts connections and a thread per connection reads its
//! lines; every request is handled on the thread that called [`listen`],
//! one at a time in arrival order, so the workspace and any `run` stay on
//! that thread. After each request every connection gets the events it
//! asked for.
//!
//! With an idle time ([`listen_until_idle`]) the service exits once it has
//! had no connection and no request for that long: it first stops taking
//! connections, then serves any that came in meanwhile until they close.

use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

use crate::server::{Client, Server};

type Reader = Box<dyn Read + Send>;
type Writer = Box<dyn Write + Send>;

enum Message {
    Connected(u64, Writer),
    Line(u64, String),
    Closed(u64),
    Failed(io::Error),
}

struct Connection {
    client: Client,
    writer: Writer,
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
    let mut bound = Some(endpoint_guard);
    eprintln!("calcvba-service: listening on {endpoint}");
    let (tx, rx) = mpsc::channel();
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
            Message::Connected(id, writer) => {
                let client = Client::default();
                connections.insert(id, Connection { client, writer });
                continue;
            }
            Message::Closed(id) => {
                connections.remove(&id);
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
        if write_line(&mut connection.writer, &reply.line).is_err() {
            connections.remove(&id);
        }
        if reply.shutdown {
            return Ok(());
        }
        let mut gone = Vec::new();
        for (id, connection) in &mut connections {
            server.swap_client(&mut connection.client);
            let events = server.events();
            server.swap_client(&mut connection.client);
            if events
                .iter()
                .any(|event| write_line(&mut connection.writer, event).is_err())
            {
                gone.push(*id);
            }
        }
        for id in gone {
            connections.remove(&id);
        }
    }
}

fn write_line(writer: &mut Writer, line: &str) -> io::Result<()> {
    writeln!(writer, "{line}").and_then(|()| writer.flush())
}

fn accept(mut listener: platform::Listener, tx: Sender<Message>) {
    let mut next = 0;
    loop {
        match listener.accept() {
            Ok((reader, writer)) => {
                next += 1;
                let id = next;
                if tx.send(Message::Connected(id, writer)).is_err() {
                    return;
                }
                let tx = tx.clone();
                thread::spawn(move || read_lines(id, reader, tx));
            }
            Err(error) => {
                let _ = tx.send(Message::Failed(error));
                return;
            }
        }
    }
}

fn read_lines(id: u64, reader: Reader, tx: Sender<Message>) {
    for line in BufReader::new(reader).lines() {
        let Ok(line) = line else {
            break;
        };
        if tx.send(Message::Line(id, line)).is_err() {
            return;
        }
    }
    let _ = tx.send(Message::Closed(id));
}

#[cfg(unix)]
mod platform {
    use std::io;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;

    use super::{Reader, Writer};

    pub(super) struct Listener(UnixListener);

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
        pub(super) fn accept(&mut self) -> io::Result<(Reader, Writer)> {
            let (stream, _) = self.0.accept()?;
            let writer = stream.try_clone()?;
            Ok((Box::new(stream), Box::new(writer)))
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::io::{self, Read, Write};
    use std::ptr;

    use windows_sys::Win32::Foundation::{
        CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_BROKEN_PIPE, ERROR_IO_PENDING,
        ERROR_PIPE_CONNECTED, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX, ReadFile,
        WriteFile,
    };
    use windows_sys::Win32::System::IO::{GetOverlappedResult, OVERLAPPED};
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
        PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };
    use windows_sys::Win32::System::Threading::{CreateEventW, GetCurrentProcess};

    use super::{Reader, Writer};

    /// An owned kernel handle, closed on drop.
    struct Handle(HANDLE);

    // SAFETY: a kernel handle is a process-wide value; this one is owned by
    // exactly one `Handle`, which closes it once.
    unsafe impl Send for Handle {}

    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: `self.0` is an open handle this value owns.
            unsafe { CloseHandle(self.0) };
        }
    }

    pub(super) struct Listener {
        name: Vec<u16>,
        /// The pipe instance waiting for the next client.
        first: Option<Handle>,
    }

    /// Nothing to remove: a named pipe goes when its last handle closes.
    pub(super) struct Endpoint;

    /// Make the first instance of the pipe `endpoint` (a bare name is put
    /// under `\\.\pipe\`). It must be the first: another process serving
    /// the name is an error. Remote clients are refused.
    pub(super) fn bind(endpoint: &str) -> io::Result<(Listener, Endpoint)> {
        let full = if endpoint.starts_with(r"\\") {
            endpoint.to_string()
        } else {
            format!(r"\\.\pipe\{endpoint}")
        };
        let name: Vec<u16> = full.encode_utf16().chain(Some(0)).collect();
        let first = instance(&name, true)?;
        Ok((
            Listener {
                name,
                first: Some(first),
            },
            Endpoint,
        ))
    }

    fn instance(name: &[u16], first: bool) -> io::Result<Handle> {
        let mut open = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
        if first {
            open |= FILE_FLAG_FIRST_PIPE_INSTANCE;
        }
        // SAFETY: `name` is a NUL-terminated UTF-16 string that outlives the
        // call; a null security-attributes pointer asks for the defaults.
        let handle = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                open,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                65536,
                65536,
                0,
                ptr::null(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(Handle(handle))
    }

    impl Listener {
        pub(super) fn accept(&mut self) -> io::Result<(Reader, Writer)> {
            let pipe = match self.first.take() {
                Some(pipe) => pipe,
                None => instance(&self.name, false)?,
            };
            let mut overlapped = Overlapped::new()?;
            // SAFETY: `pipe` is an open overlapped pipe instance and
            // `overlapped` stays alive and in place until `wait` returns.
            let connected = unsafe { ConnectNamedPipe(pipe.0, overlapped.as_mut_ptr()) };
            if connected == 0 {
                // SAFETY: reads this thread's last error; no preconditions.
                match unsafe { GetLastError() } {
                    ERROR_PIPE_CONNECTED => {}
                    ERROR_IO_PENDING => {
                        overlapped.wait(&pipe)?;
                    }
                    error => return Err(io::Error::from_raw_os_error(error as i32)),
                }
            }
            // The next client's instance, made now so that the name always
            // has one waiting.
            self.first = Some(instance(&self.name, false)?);
            let writer = duplicate(&pipe)?;
            Ok((Box::new(Pipe(pipe)), Box::new(Pipe(writer))))
        }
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

    struct Pipe(Handle);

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
}
