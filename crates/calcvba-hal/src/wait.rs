//! A host call whose answer comes later (a MsgBox on a page): the host asks here whether the
//! running procedure can wait, and the engine parks the run at the call instead of raising its
//! error. Resuming makes the same call again, and the host then answers it.
//!
//! Only a call made directly by the outermost procedures of a run that the host started as
//! resumable can wait. Every nested entry (an event handler, a worksheet function, another
//! project's macro, `Application.Run`) runs on the host's own stack, which cannot be parked, so
//! it enters with waiting refused.

use std::cell::Cell;

thread_local! {
    static ALLOWED: Cell<bool> = const { Cell::new(false) };
    static REQUESTED: Cell<bool> = const { Cell::new(false) };
    static REPEATED: Cell<bool> = const { Cell::new(false) };
}

/// Restores what the enclosing entry allowed.
#[must_use]
pub struct WaitScope(bool);

impl Drop for WaitScope {
    fn drop(&mut self) {
        ALLOWED.set(self.0);
        REPEATED.set(false);
    }
}

/// Engines: whether host calls until the scope drops may wait.
pub fn scope(allowed: bool) -> WaitScope {
    REQUESTED.set(false);
    WaitScope(ALLOWED.replace(allowed))
}

/// Hosts: whether the call being made can wait for its answer.
pub fn allowed() -> bool {
    ALLOWED.get()
}

/// Engines: the next host call is the one the run was parked at, made again.
pub fn repeat() {
    REPEATED.set(true);
}

/// Hosts: whether this call is the parked one made again: a host that records its calls
/// already has this one.
pub fn repeated() -> bool {
    ALLOWED.get() && REPEATED.get()
}

/// Hosts: [`repeated`], by the part of the host that answers the call. Later calls are new.
pub fn take_repeated() -> bool {
    ALLOWED.get() && REPEATED.replace(false)
}

/// Hosts: park the run at this call. When this returns `true` the call must return an error
/// (which no VBA code sees) having changed nothing, and answer when it is made again.
pub fn request() -> bool {
    let allowed = ALLOWED.get();
    if allowed {
        REQUESTED.set(true);
    }
    allowed
}

/// Engines: whether the host call that just failed asked to wait.
pub fn take_request() -> bool {
    ALLOWED.get() && REQUESTED.replace(false)
}
