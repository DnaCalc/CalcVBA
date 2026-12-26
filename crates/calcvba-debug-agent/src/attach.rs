//! Attach by process id: a host that IDEs may attach to while it runs (DNA Calc, a standalone
//! host started with `--listen`) opens an [`AttachPoint`]. It listens on a loopback port, writes
//! the process's rendezvous file ([`calcvba_debug_wire::rendezvous_path`]: port and token,
//! readable only by the user); dropped, it removes the file and closes the port. The adapter's
//! `attach {processId}` reads that file and connects.
//!
//! A host between calls has no VBA running to look at the attention flag, so its waker must
//! also wake the owning thread (post to its message loop or task queue), which then calls
//! [`crate::Session::attention`]. While VBA is stopped the session runs the host's pump
//! ([`crate::Session::set_pump`]) between waits.

use std::io;
use std::net::{SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

use calcvba_debug_wire::{Hello, ModuleInfo, Rendezvous, new_token};

use crate::transport::{Link, Listener, Serving, Waker};

/// A listening agent with this process's rendezvous file.
pub struct AttachPoint {
    listener: Option<Listener>,
    /// The thread accepting adapters once [`Self::serve`] started it; stopped on drop.
    serving: Option<Serving>,
    addr: SocketAddr,
    token: String,
    path: PathBuf,
    hello: Arc<Mutex<Hello>>,
}

impl AttachPoint {
    /// Listen on `addr` (`127.0.0.1:0` picks a free port) and write the rendezvous file of this
    /// process for `hello.program`. `token` is the one adapters must present; `None` makes a
    /// fresh one.
    pub fn bind(addr: impl ToSocketAddrs, token: Option<String>, hello: Hello) -> io::Result<Self> {
        let token = token.unwrap_or_else(new_token);
        let listener = Listener::bind(addr, Some(token.clone()))?;
        let addr = listener.local_addr()?;
        let path = Rendezvous {
            pid: std::process::id(),
            port: addr.port(),
            token: token.clone(),
            program: hello.program.clone(),
        }
        .write()?;
        Ok(Self {
            listener: Some(listener),
            serving: None,
            addr,
            token,
            path,
            hello: Arc::new(Mutex::new(hello)),
        })
    }

    /// [`Self::bind`] on a free loopback port, then [`Self::serve`]: the usual host set-up.
    pub fn open(hello: Hello, waker: Waker) -> io::Result<(Self, Receiver<Link>)> {
        let mut point = Self::bind("127.0.0.1:0", None, hello)?;
        let incoming = point.serve(waker)?;
        Ok((point, incoming))
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// The token an adapter attaching by port must present.
    pub fn token(&self) -> &str {
        &self.token
    }

    /// The rendezvous file (removed when this is dropped).
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Wait for the first adapter that presents the token and greet it (a host that waits for
    /// its debugger before running).
    pub fn accept(&self, waker: Waker) -> io::Result<Link> {
        let listener = self
            .listener
            .as_ref()
            .ok_or_else(|| io::Error::other("the attach point already serves adapters"))?;
        let hello = self.hello();
        listener.accept(hello, waker)
    }

    /// Accept adapters on a background thread for as long as the receiver lives; give the
    /// receiver to [`crate::Session::adopt_from`]. Each adapter is greeted with the hello as it
    /// is then ([`Self::set_modules`]).
    pub fn serve(&mut self, waker: Waker) -> io::Result<Receiver<Link>> {
        let listener = self
            .listener
            .take()
            .ok_or_else(|| io::Error::other("the attach point already serves adapters"))?;
        let (incoming, serving) = listener.serve_stoppable(Arc::clone(&self.hello), waker)?;
        self.serving = Some(serving);
        Ok(incoming)
    }

    /// The modules the next adapter is told about, after the host compiled the project again.
    pub fn set_modules(&self, modules: Vec<ModuleInfo>) {
        if let Ok(mut hello) = self.hello.lock() {
            hello.modules = modules;
        }
    }

    fn hello(&self) -> Hello {
        self.hello
            .lock()
            .map(|hello| hello.clone())
            .unwrap_or_else(|poisoned| poisoned.into_inner().clone())
    }
}

impl Drop for AttachPoint {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        // The port closes and the accepting thread ends: a host that turns its debugger off
        // greets no adapter afterwards, and an add-in unloaded then has no agent thread left.
        if let Some(serving) = self.serving.take() {
            serving.stop();
        }
    }
}
