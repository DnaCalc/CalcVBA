//! A host session under the debugger (docs/design/vm3-debugger.md, "Debugger process
//! architecture" > Hosts). The host compiles its project for the debugger
//! ([`Module::load_project_for_debugging`]) and prepares it on VM3; the session then runs every
//! call in VM3 frames (its typed entries refuse, so a host falls back to the dynamic route) and
//! takes the host's debug agent: [`OwnedSession::attach_debugger`] enables debugging on the
//! session's VM and installs the agent as its in-place [`DebugHost`]. A call the host makes into
//! the session (a worksheet function a recalculation calls, a macro, an event handler) stops in
//! place on the owner thread. While no VBA runs, the host's idle handler lets the agent answer
//! ([`OwnedSession::debug_idle`]).
use super::*;
use calcvba_ir::source_map::SourceMap;
use calcvba_vm3::Vm3;
use calcvba_vm3::debug::{DebugHost, DebugPauseHandle};

/// The reason a session under the debugger gives for its typed entries.
pub(crate) const DEBUG_TYPED: &str = "a session under the debugger runs every call in VM3 frames";

/// The session's code as the debug agent sees it.
pub struct DebugTarget<'a> {
    /// The linked programs, in link order: referenced projects first, the project last.
    pub programs: Vec<&'a CalcProgram>,
    /// Their source maps, parallel to `programs` (`None`: nothing in that unit stops).
    pub maps: Vec<Option<&'a SourceMap>>,
    /// Requests a pause from any thread (the agent's transport waker sets it).
    pub pause: DebugPauseHandle,
}

/// What a host installs into a session's VM.
pub struct DebugInstall<'a> {
    /// The VM's in-place debug host (the agent).
    pub host: Box<dyn DebugHost<'a> + 'a>,
    /// The host's idle handler: [`OwnedSession::debug_idle`] runs it with the VM while no VBA
    /// runs, so the agent answers requests that arrive between calls.
    pub idle: Box<dyn FnMut(&mut Vm3<'a>) + 'a>,
}

/// Builds the agent for a session's VM. The agent borrows the session's programs and maps, so
/// the session builds it in place.
pub trait DebugInstaller {
    fn install<'a>(self: Box<Self>, target: DebugTarget<'a>) -> DebugInstall<'a>;
}

impl<'a> Session<'a> {
    pub(crate) fn attach_debugger(&self, installer: Box<dyn DebugInstaller>) -> Result<(), Error> {
        let Executable::Interpreter(state) = &self.executable else {
            return Err(Error::UnsupportedBackend(
                "the debugger runs sessions on VM3".into(),
            ));
        };
        let module: &'a Module = self.module;
        let map = module.source_map.as_ref().ok_or_else(|| {
            Error::UnsupportedBackend("the project was not compiled for the debugger".into())
        })?;
        if self.suspended.get() != 0 {
            return Err(Error::Reentry);
        }
        let _executing = self
            .executing
            .try_borrow_mut()
            .map_err(|_| Error::Reentry)?;
        let mut vm = state.try_borrow_mut().map_err(|_| Error::Reentry)?;
        let maps: Vec<Option<&'a SourceMap>> = module
            .reference_programs
            .iter()
            .map(|_| None)
            .chain(std::iter::once(Some(map)))
            .collect();
        let pause = vm.enable_debugging(&maps).map_err(vm_error)?;
        let install = installer.install(DebugTarget {
            programs: self.programs.clone(),
            maps,
            pause,
        });
        vm.set_debug_host(Some(install.host)).map_err(vm_error)?;
        *self.debug_idle.borrow_mut() = Some(install.idle);
        Ok(())
    }

    pub(crate) fn detach_debugger(&self) -> Result<(), Error> {
        let Executable::Interpreter(state) = &self.executable else {
            return Ok(());
        };
        let _executing = self
            .executing
            .try_borrow_mut()
            .map_err(|_| Error::Reentry)?;
        let mut vm = state.try_borrow_mut().map_err(|_| Error::Reentry)?;
        if self.debug_idle.borrow_mut().take().is_some() {
            vm.clear_breakpoints();
            vm.set_debug_host(None).map_err(vm_error)?;
        }
        Ok(())
    }

    pub(crate) fn debugger_attached(&self) -> bool {
        self.debug_idle.borrow().is_some()
    }

    pub(crate) fn debug_idle(&self) -> Result<(), Error> {
        let Executable::Interpreter(state) = &self.executable else {
            return Ok(());
        };
        if self.suspended.get() != 0 {
            return Err(Error::Reentry);
        }
        let _executing = self
            .executing
            .try_borrow_mut()
            .map_err(|_| Error::Reentry)?;
        let mut idle = self
            .debug_idle
            .try_borrow_mut()
            .map_err(|_| Error::Reentry)?;
        let Some(idle) = idle.as_mut() else {
            return Ok(());
        };
        let _codepage =
            calcvba_runtime::ansi::enter_codepage(effective_codepage(self.host, self.module));
        let _object_scope = self.object_owner.borrow().enter();
        let mut vm = state.try_borrow_mut().map_err(|_| Error::Reentry)?;
        idle(&mut vm);
        Ok(())
    }
}

impl OwnedSession {
    /// Whether this session can take a debugger: its project was compiled for the debugger and
    /// it runs on VM3.
    pub fn debuggable(&self) -> bool {
        self.cell.with_dependent(|_, s| {
            s.module.debuggable() && matches!(s.executable, Executable::Interpreter(_))
        })
    }

    /// Enable debugging on the session's VM and install the agent `installer` builds. Refused
    /// while VBA of this session runs, and for a session that is not [`Self::debuggable`].
    pub fn attach_debugger(&self, installer: Box<dyn DebugInstaller>) -> Result<(), Error> {
        self.cell
            .with_dependent(|_, s| s.attach_debugger(installer))
    }

    /// Remove the agent and its breakpoints; calls go on running in VM3 frames.
    pub fn detach_debugger(&self) -> Result<(), Error> {
        self.cell.with_dependent(|_, s| s.detach_debugger())
    }

    /// Whether an agent is installed.
    pub fn debugger_attached(&self) -> bool {
        self.cell.with_dependent(|_, s| s.debugger_attached())
    }

    /// The host's idle handler: the agent answers what arrived while no VBA runs (an adapter
    /// that attached, breakpoints it set). `Error::Reentry` while VBA of this session runs or
    /// is stopped: the agent answers there.
    pub fn debug_idle(&self) -> Result<(), Error> {
        self.cell.with_dependent(|_, s| s.debug_idle())
    }
}
