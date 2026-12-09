//! A standalone CalcVBA process under the debugger: the process's main thread owns the VM, runs
//! the entry procedure and is the thread the agent stops. The adapter either launched the
//! process and listens for it to connect back, or attaches to the port it listens on.

use std::cell::RefCell;
use std::io;
use std::net::SocketAddr;
use std::rc::Rc;
use std::sync::Arc;

use calcvba_debug_wire::{Hello, PROTOCOL, RunOutcome, RunState};
use calcvba_hal::{HostServices, install_thread_output_tap};
use calcvba_ir::source_map::SourceMap;
use calcvba_ir::{CalcProgram, FuncId};
use calcvba_vm3::{Vm3, Vm3Error};

use crate::session::{DebugCompiler, ModuleSource, Session, module_infos};
use crate::transport::{Waker, connect};
use crate::{AgentHost, AttachPoint};

/// How the agent reaches its adapter.
pub enum Connection {
    /// Attach: listen on a loopback address, write this process's rendezvous file (removed
    /// when the run ends) and wait for the first adapter with the token. `announce` learns
    /// the bound address before the wait.
    Listen {
        addr: String,
        token: Option<String>,
        announce: Box<dyn FnOnce(SocketAddr)>,
        /// Wait for the first adapter (and its `configurationDone`) before running; otherwise
        /// run at once and let adapters attach while the VBA runs.
        wait: bool,
    },
    /// Launch: connect back to the adapter that started this process.
    Connect { addr: String, token: String },
}

/// A compiled program to run under the agent.
pub struct DebugProgram<'p> {
    /// One debug compilation; the entry runs in it.
    pub program: &'p CalcProgram,
    pub map: &'p SourceMap,
    pub sources: Vec<ModuleSource>,
    /// The procedure to run; `None` runs the program's `Sub Main`.
    pub entry: Option<FuncId>,
    /// Run nothing: after configuration the host stays in the VBE's design mode, where the
    /// Immediate window and watches run in the project, until the adapter's Reset
    /// (`terminate`) or disconnect ([`Session::serve_design`]). `entry` is not used.
    pub design: bool,
    pub stop_on_entry: bool,
    /// What the handshake names as the debuggee.
    pub name: String,
    /// Compiles watches, Immediate lines and edits (unit 0 is `program`); without it only
    /// variable names evaluate and edits are refused.
    pub compiler: Option<Box<dyn DebugCompiler + 'p>>,
}

fn outcome_of(result: Result<(), Vm3Error>, terminated: bool) -> RunOutcome {
    if terminated {
        return RunOutcome::Terminated;
    }
    match result {
        Ok(()) => RunOutcome::Completed,
        Err(Vm3Error::Fault(fault) | Vm3Error::EventAbort(fault)) => RunOutcome::Error {
            number: fault.code,
            description: fault.message.to_string(),
        },
        Err(error) => RunOutcome::Failed {
            message: error.to_string(),
        },
    }
}

/// Run the program with the agent attached; returns how the VBA run ended.
pub fn run(
    debug: DebugProgram<'_>,
    host: &dyn HostServices,
    connection: Connection,
) -> io::Result<RunOutcome> {
    let mut vm = Vm3::link(&[debug.program], host)
        .map_err(|error| io::Error::other(format!("link: {error}")))?;
    let pause = vm
        .enable_debugging(&[Some(debug.map)])
        .map_err(|error| io::Error::other(format!("debugging: {error}")))?;
    let waker: Waker = {
        let pause = pause.clone();
        Arc::new(move || pause.request())
    };
    let hello = |token: Option<String>| Hello {
        protocol: PROTOCOL,
        pid: std::process::id(),
        host: "calcvba-cli".into(),
        program: debug.name.clone(),
        token,
        state: RunState::Configuring,
        modules: module_infos(&[debug.program], &debug.sources),
        supports_watch_context: true,
    };
    let (link, incoming, attach_point) = match connection {
        Connection::Listen {
            addr,
            token,
            announce,
            wait,
        } => {
            let mut greeting = hello(None);
            if !wait {
                greeting.state = RunState::Running;
            }
            let mut point = AttachPoint::bind(addr.as_str(), token, greeting)?;
            announce(point.local_addr());
            if wait {
                let link = point.accept(waker)?;
                (Some(link), None, Some(point))
            } else {
                let incoming = point.serve(waker)?;
                (None, Some(incoming), Some(point))
            }
        }
        Connection::Connect { addr, token } => (
            Some(connect(addr.as_str(), hello(Some(token)), waker)?),
            None,
            None,
        ),
    };
    let session = Rc::new(RefCell::new(Session::new(
        link,
        vec![debug.program],
        vec![Some(debug.map)],
        debug.sources,
        pause,
    )));
    if let Some(incoming) = incoming {
        session.borrow_mut().adopt_from(incoming);
    }
    if let Some(compiler) = debug.compiler {
        session.borrow_mut().set_compiler(compiler);
    }
    if debug.stop_on_entry {
        session.borrow_mut().stop_on_entry();
    }
    // What VBA prints goes to the IDE, Immediate lines run before the run included.
    let tap = install_thread_output_tap(session.borrow().output_tap());
    if debug.design {
        session.borrow_mut().serve_design(&mut vm);
        drop(tap);
        let mut session = Rc::try_unwrap(session)
            .map_err(|_| io::Error::other("the VM still holds the agent"))?
            .into_inner();
        drop(vm);
        session.exited(RunOutcome::Completed);
        if let Some(link) = session.into_link() {
            link.finish();
        }
        drop(attach_point);
        return Ok(RunOutcome::Completed);
    }
    session.borrow_mut().configure(&mut vm);
    vm.set_debug_host(Some(Box::new(AgentHost(Rc::clone(&session)))))
        .map_err(|error| io::Error::other(format!("debug host: {error}")))?;
    let result = match debug.entry {
        None => vm.run_entry(),
        Some(func) => vm.invoke_function_values(func, Vec::new()).map(|_| ()),
    };
    drop(tap);
    let outcome = outcome_of(result, vm.debug_take_terminated());
    let _ = vm.set_debug_host(None);
    drop(vm);
    let session = Rc::try_unwrap(session)
        .map_err(|_| io::Error::other("the VM still holds the agent"))?
        .into_inner();
    let mut session = session;
    session.exited(outcome.clone());
    if let Some(link) = session.into_link() {
        link.finish();
    }
    drop(attach_point);
    Ok(outcome)
}
