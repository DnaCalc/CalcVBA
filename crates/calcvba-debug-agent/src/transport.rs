//! The agent's link to its adapter: a loopback TCP connection with a reader thread and a writer
//! thread. Neither thread touches VBA state: the reader queues requests for the owning VBA
//! thread and calls the waker (which sets the VM's attention flag and, in a host with a message
//! loop, posts a wake-up to the owning thread); the writer sends what the owning thread queued.

use std::io::{self, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use calcvba_debug_wire::{
    ErrorCode, Event, EventMessage, Hello, Line, Message, PROTOCOL, Reply, Request, Response,
    read_line, read_message, write_message,
};

/// Called by the reader thread after it queues a request (or sees the link close).
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// What the reader thread hands the owning thread.
#[derive(Debug, Clone, PartialEq)]
pub enum Inbound {
    Request(Request),
    /// A request this agent cannot read (a newer adapter's command), to refuse.
    Unknown {
        id: u64,
        error: String,
    },
    /// The adapter went away.
    Closed,
}

/// The owning thread's end of the link.
pub struct Link {
    inbox: Receiver<Inbound>,
    outbox: Sender<Message>,
    writer: Option<std::thread::JoinHandle<()>>,
}

/// A sender the owning thread may hand to output taps.
#[derive(Clone)]
pub struct EventSender(Sender<Message>);

impl EventSender {
    pub fn event(&self, event: Event) {
        let _ = self.0.send(Message::Event(EventMessage { event }));
    }
}

impl Link {
    /// Wait for the next request.
    pub fn recv(&self) -> Inbound {
        self.inbox.recv().unwrap_or(Inbound::Closed)
    }

    /// Wait at most `timeout` (for a host that pumps its own messages between waits).
    pub fn recv_timeout(&self, timeout: Duration) -> Option<Inbound> {
        match self.inbox.recv_timeout(timeout) {
            Ok(inbound) => Some(inbound),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => Some(Inbound::Closed),
        }
    }

    pub fn try_recv(&self) -> Option<Inbound> {
        match self.inbox.try_recv() {
            Ok(inbound) => Some(inbound),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Inbound::Closed),
        }
    }

    pub fn respond(&self, id: u64, result: Result<Reply, (ErrorCode, String)>) {
        let response = match result {
            Ok(reply) => Response::ok(id, reply),
            Err((code, message)) => Response::error(id, code, message),
        };
        let _ = self.outbox.send(Message::Response(response));
    }

    pub fn event(&self, event: Event) {
        let _ = self.outbox.send(Message::Event(EventMessage { event }));
    }

    pub fn events(&self) -> EventSender {
        EventSender(self.outbox.clone())
    }

    /// The writer thread, for a host whose session drops the link: joining it waits until
    /// what was queued is sent, once the link and every [`EventSender`] are gone. The link's
    /// [`Self::finish`] then only closes it.
    pub fn take_writer(&mut self) -> Option<JoinHandle<()>> {
        self.writer.take()
    }

    /// Send what is queued and close the connection. Drop every [`EventSender`] first: the
    /// writer stops when the last sender goes.
    pub fn finish(self) {
        let Self { outbox, writer, .. } = self;
        drop(outbox);
        if let Some(writer) = writer {
            let _ = writer.join();
        }
    }

    /// A link over in-memory channels, for tests and for hosts that carry the wire themselves:
    /// returns the link, the sender of its requests and the receiver of what it sends.
    pub fn in_memory() -> (Self, Sender<Inbound>, Receiver<Message>) {
        let (in_tx, in_rx) = mpsc::channel();
        let (out_tx, out_rx) = mpsc::channel();
        (
            Self {
                inbox: in_rx,
                outbox: out_tx,
                writer: None,
            },
            in_tx,
            out_rx,
        )
    }

    fn start(stream: TcpStream, waker: Waker) -> io::Result<Self> {
        stream.set_nodelay(true)?;
        let read_half = stream.try_clone()?;
        let (in_tx, in_rx) = mpsc::channel();
        let (out_tx, out_rx) = mpsc::channel::<Message>();
        std::thread::Builder::new()
            .name("calcvba-debug-reader".into())
            .spawn(move || {
                let mut input = BufReader::new(read_half);
                loop {
                    match read_line(&mut input) {
                        Ok(Some(Line::Message(Message::Request(request)))) => {
                            if in_tx.send(Inbound::Request(request)).is_err() {
                                return;
                            }
                            waker();
                        }
                        // A newer adapter's command: the session refuses it.
                        Ok(Some(Line::Unreadable {
                            kind,
                            id: Some(id),
                            error,
                        })) if kind.as_deref() == Some("request") => {
                            if in_tx.send(Inbound::Unknown { id, error }).is_err() {
                                return;
                            }
                            waker();
                        }
                        Ok(Some(_)) => {}
                        Ok(None) | Err(_) => {
                            let _ = in_tx.send(Inbound::Closed);
                            waker();
                            return;
                        }
                    }
                }
            })?;
        let mut write_half = stream;
        let writer = std::thread::Builder::new()
            .name("calcvba-debug-writer".into())
            .spawn(move || {
                for message in out_rx {
                    if write_message(&mut write_half, &message).is_err() {
                        return;
                    }
                }
                let _ = write_half.shutdown(std::net::Shutdown::Both);
            })?;
        Ok(Self {
            inbox: in_rx,
            outbox: out_tx,
            writer: Some(writer),
        })
    }
}

/// What `shared` holds, also after a thread that held it panicked.
fn held<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A listening agent, for attach.
pub struct Listener {
    listener: TcpListener,
    token: Option<String>,
    handshake: Duration,
    /// Set when the host stops listening ([`Serving::stop`]): a handshake under way ends, and
    /// the next connection ends the accept loop.
    stopped: Arc<AtomicBool>,
}

/// The thread [`Listener::serve_shared`] accepts adapters on, for its owner to stop.
pub(crate) struct Serving {
    addr: SocketAddr,
    stopped: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Serving {
    /// Close the port: the accept loop ends at the next connection, which this makes itself,
    /// and the thread is joined. A handshake under way ends within [`Handshake::PAUSE`], because
    /// the owner is a host's window thread, which must not wait for a peer.
    pub(crate) fn stop(mut self) {
        self.stopped.store(true, Ordering::Release);
        let woken = TcpStream::connect_timeout(&self.addr, Duration::from_secs(1)).is_ok();
        if let Some(thread) = self.thread.take()
            && (woken || thread.is_finished())
        {
            let _ = thread.join();
        }
    }
}

/// A connection during its handshake. A read or write waits until the deadline of the whole
/// handshake, or until the host stops listening. It polls, because on Windows shutting a socket
/// down does not end a read that waits on it, and a read that timed out may have lost data.
struct Handshake<'a> {
    stream: &'a TcpStream,
    deadline: Instant,
    stopped: &'a AtomicBool,
}

impl Handshake<'_> {
    const PAUSE: Duration = Duration::from_millis(10);

    fn wait<T>(&self, mut attempt: impl FnMut() -> io::Result<T>) -> io::Result<T> {
        loop {
            if self.stopped.load(Ordering::Acquire) {
                return Err(io::ErrorKind::ConnectionAborted.into());
            }
            match attempt() {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                done => return done,
            }
            if Instant::now() >= self.deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            std::thread::sleep(Self::PAUSE);
        }
    }
}

impl Read for &Handshake<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        // Also for a peer that never stops sending.
        if Instant::now() >= self.deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.wait(|| (&mut &*self.stream).read(buffer))
    }
}

impl Write for &Handshake<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.wait(|| (&mut &*self.stream).write(bytes))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Listener {
    /// Listen on a loopback address (`127.0.0.1:0` picks a free port).
    pub fn bind(addr: impl ToSocketAddrs, token: Option<String>) -> io::Result<Self> {
        let listener = TcpListener::bind(addr)?;
        if !listener.local_addr()?.ip().is_loopback() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the debug agent listens on loopback addresses only",
            ));
        }
        Ok(Self {
            listener,
            token,
            handshake: Duration::from_secs(10),
            stopped: Arc::default(),
        })
    }

    /// How long a connecting adapter has to send its attach message (10 s by default).
    pub fn set_handshake_timeout(&mut self, timeout: Duration) {
        self.handshake = timeout;
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Accept adapters until one presents the token, then greet it.
    pub fn accept(&self, hello: Hello, waker: Waker) -> io::Result<Link> {
        self.accept_with(&|| hello.clone(), waker)
    }

    /// [`Self::accept`], greeting the adapter with what `hello` gives after its handshake.
    fn accept_with(&self, hello: &dyn Fn() -> Hello, waker: Waker) -> io::Result<Link> {
        loop {
            let accepted = self.listener.accept();
            if self.stopped.load(Ordering::Acquire) {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "the agent stopped listening",
                ));
            }
            let stream = match accepted {
                Ok((stream, _)) => stream,
                // The peer went away before it was accepted.
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::ConnectionAborted
                            | io::ErrorKind::ConnectionReset
                            | io::ErrorKind::Interrupted
                    ) =>
                {
                    continue;
                }
                Err(error) => return Err(error),
            };
            let greeted = self.greet(&stream, hello);
            // One that went away meanwhile leaves the port open for the next.
            if let Ok(true) = greeted
                && let Ok(link) = Link::start(stream, Arc::clone(&waker))
            {
                return Ok(link);
            }
        }
    }

    /// The handshake with a peer: whether it may attach.
    fn greet(&self, stream: &TcpStream, hello: &dyn Fn() -> Hello) -> io::Result<bool> {
        stream.set_nodelay(true)?;
        // A peer that connects and says nothing, or doesn't read, is dropped after the deadline.
        stream.set_nonblocking(true)?;
        let peer = Handshake {
            stream,
            deadline: Instant::now() + self.handshake,
            stopped: &self.stopped,
        };
        let refusal = match read_message(&mut BufReader::new(&peer)) {
            Ok(Some(Message::Attach { protocol, .. })) if protocol != PROTOCOL => Some(format!(
                "wire protocol {protocol}; this agent speaks {PROTOCOL}"
            )),
            Ok(Some(Message::Attach { token, .. })) => (self.token.is_some()
                && token != self.token)
                .then(|| "the token does not match".to_string()),
            _ => Some("expected an attach message".to_string()),
        };
        if let Some(message) = refusal {
            write_message(
                &mut &peer,
                &Message::Response(Response::error(0, ErrorCode::Unauthorized, message)),
            )?;
            return Ok(false);
        }
        write_message(&mut &peer, &Message::Hello(hello()))?;
        stream.set_nonblocking(false)?;
        Ok(true)
    }
}

impl Listener {
    /// Accept adapters on a background thread, one after another, for as long as the returned
    /// receiver lives: each accepted link is sent and the waker called, so the owning thread
    /// adopts it ([`crate::Session::adopt_from`]). An adapter can attach to a host that is
    /// already running VBA, detach, and another can attach later.
    pub fn serve(self, hello: Hello, waker: Waker) -> io::Result<Receiver<Link>> {
        self.serve_shared(Arc::new(Mutex::new(hello)), waker)
    }

    /// [`Self::serve`], greeting each adapter with `hello` as it is when the adapter attaches.
    pub fn serve_shared(
        self,
        hello: Arc<Mutex<Hello>>,
        waker: Waker,
    ) -> io::Result<Receiver<Link>> {
        self.serve_stoppable(hello, waker)
            .map(|(incoming, _serving)| incoming)
    }

    /// [`Self::serve_shared`], with the thread for its owner to stop.
    pub(crate) fn serve_stoppable(
        self,
        hello: Arc<Mutex<Hello>>,
        waker: Waker,
    ) -> io::Result<(Receiver<Link>, Serving)> {
        let addr = self.local_addr()?;
        let stopped = Arc::clone(&self.stopped);
        let (links, incoming) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("calcvba-debug-listener".into())
            .spawn(move || {
                let greeting = || held(&hello).clone();
                while let Ok(link) = self.accept_with(&greeting, Arc::clone(&waker)) {
                    if links.send(link).is_err() {
                        return;
                    }
                    waker();
                }
            })?;
        Ok((
            incoming,
            Serving {
                addr,
                stopped,
                thread: Some(thread),
            },
        ))
    }
}

/// Connect back to a launching adapter and greet it (`hello.token` is the adapter's token).
pub fn connect(addr: impl ToSocketAddrs, hello: Hello, waker: Waker) -> io::Result<Link> {
    let mut stream = TcpStream::connect(addr)?;
    stream.set_nodelay(true)?;
    write_message(&mut stream, &Message::Hello(hello))?;
    Link::start(stream, waker)
}
