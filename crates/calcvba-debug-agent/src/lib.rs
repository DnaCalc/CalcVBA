//! The in-process CalcVBA debug agent.
//!
//! The code being debugged is the code executing in its host process (standalone CalcVBA,
//! DNA Calc, later Excel through the XLL). The agent lives in that process: a [`Session`] on
//! the thread that owns the VM answers the adapter's requests and, while VBA is stopped, runs
//! the nested command loop there; the [`transport`] threads only move bytes. The debug adapter
//! (`calcvba-dap`) is a separate process that speaks the Debug Adapter Protocol to the IDE.
//! See `docs/design/vm3-debugger.md`, "Debugger process architecture".

pub mod attach;
pub mod hosted;
pub mod session;
pub mod standalone;
pub mod transport;
pub mod values;

use std::cell::RefCell;
use std::rc::Rc;

use calcvba_vm3::Vm3;
use calcvba_vm3::debug::{DebugHost, DebugResume, DebugStop};

pub use attach::AttachPoint;
pub use hosted::{Launch, LaunchedDebugger, SessionDebugger};
pub use session::{DebugCompiler, ModuleSource, Session, module_infos};
pub use transport::{Inbound, Link, Listener, Waker, connect};

/// The agent installed as the VM's in-place debug host. The host keeps a second handle to the
/// session for what happens outside a stop (configuration before the run, the exit report).
pub struct AgentHost<'p>(pub Rc<RefCell<Session<'p>>>);

impl<'h, 'p: 'h> DebugHost<'h> for AgentHost<'p> {
    fn attention(&mut self, vm: &mut Vm3<'h>) -> bool {
        self.0.borrow_mut().attention_running(vm)
    }

    fn stopped(&mut self, vm: &mut Vm3<'h>, stop: DebugStop) -> DebugResume {
        self.0.borrow_mut().stopped(vm, stop)
    }
}
