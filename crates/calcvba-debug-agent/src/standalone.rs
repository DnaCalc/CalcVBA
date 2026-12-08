//! A standalone CalcVBA process under the debugger: the process's main thread owns the VM, runs
//! the entry procedure and is the thread the agent stops. The adapter either launched the
//! process and listens for it to connect back, or attaches to the port it listens on.

use std::cell::RefCell;
use std::io;
use std::net::SocketAddr;
use std::rc::Rc;
use std::sync::Arc;

use calcvba_debug_wire::{Event, Hello, OutputCategory, PROTOCOL, RunOutcome, RunState};
use calcvba_hal::{HostOutputChannel, HostServices, install_thread_output_tap};
use calcvba_ir::source_map::SourceMap;
use calcvba_ir::{CalcProgram, FuncId};
use calcvba_vm3::{Vm3, Vm3Error};

use crate::AgentHost;
use crate::session::{ModuleSource, Session, module_infos};
use crate::transport::{Listener, Waker, connect};

/// How the agent reaches its adapter.
pub enum Connection {
    /// Attach: listen on a loopback address and wait for the first adapter with the token.
    /// `announce` learns the bound address before the wait (to print it or write the
    /// rendezvous file).
    Listen {
        addr: String,
        token: Option<String>,
        announce: Box<dyn FnOnce(SocketAddr)>,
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
    pub stop_on_entry: bool,
    /// What the handshake names as the debuggee.
    pub name: String,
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
        modules: module_infos(&debug.sources),
    };
    let link = match connection {
        Connection::Listen {
            addr,
            token,
            announce,
        } => {
            let listener = Listener::bind(addr.as_str(), token)?;
            announce(listener.local_addr()?);
            listener.accept(hello(None), waker)?
        }
        Connection::Connect { addr, token } => connect(addr.as_str(), hello(Some(token)), waker)?,
    };
    let events = link.events();
    let session = Rc::new(RefCell::new(Session::new(
        link,
        vec![debug.program],
        vec![Some(debug.map)],
        debug.sources,
        pause,
    )));
    if debug.stop_on_entry {
        session.borrow_mut().stop_on_entry();
    }
    session.borrow_mut().configure(&mut vm);
    vm.set_debug_host(Some(Box::new(AgentHost(Rc::clone(&session)))))
        .map_err(|error| io::Error::other(format!("debug host: {error}")))?;
    let tap = install_thread_output_tap({
        let events = events.clone();
        Arc::new(move |channel: HostOutputChannel, text: &str| {
            if channel == HostOutputChannel::Host {
                events.event(Event::Output {
                    category: OutputCategory::Immediate,
                    text: format!("{text}\n"),
                });
            }
        })
    });
    let result = match debug.entry {
        None => vm.run_entry(),
        Some(func) => vm.invoke_function_values(func, Vec::new()).map(|_| ()),
    };
    drop(tap);
    drop(events);
    let outcome = outcome_of(result, vm.debug_take_terminated());
    let _ = vm.set_debug_host(None);
    drop(vm);
    let session = Rc::try_unwrap(session)
        .map_err(|_| io::Error::other("the VM still holds the agent"))?
        .into_inner();
    let mut session = session;
    session.exited(outcome.clone());
    session.into_link().finish();
    Ok(outcome)
}
