//! Runs that park while a host call waits for its answer ([`calcvba_hal::wait`]).
//!
//! VM3 leaves its loop and keeps its frames. The frames of compiled code are on the stack, so a
//! run that may wait gets a stack of its own, and parks by leaving that. A handler or a nested
//! procedure that the host delivers has another one: the host's frames between it and the run
//! that raised it return, and none is ever left on a parked stack.

#[cfg(not(target_family = "wasm"))]
use crate::coroutine::{self, Coroutine};
use crate::helpers::jit_exec_state_mut;
use crate::runtime::JitRun;
use calcvba_hal::capability::{DetachedPolicies, PolicyDepth};
use calcvba_hal::wait::{self, Delivery, Parking};
use calcvba_rt_abi::{RawExecState, RunAbort};
use calcvba_runtime::events;
#[cfg(target_family = "wasm")]
use calcvba_wasm_code::coroutine::{self, Coroutine};
use std::any::{Any, TypeId};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// What a parked run and the one who resumes it share.
struct Shared {
    given_up: Cell<bool>,
    /// The run whose code the stack holds and its state, once they are there.
    run: Cell<Option<(*mut JitRun, *mut RawExecState)>>,
    /// What the thread had registered when the stack was entered. The rest is this run's, and is
    /// away while it is parked.
    policies: Cell<PolicyDepth>,
    executors: Cell<usize>,
    outcome: RefCell<Option<Box<dyn Any>>>,
}

thread_local! {
    static CURRENT: RefCell<Option<Rc<Shared>>> = const { RefCell::new(None) };
}

/// A run at a host call that waits for its answer. Dropping it gives it up.
pub struct Parked {
    coroutine: Coroutine,
    shared: Rc<Shared>,
    /// What its body gives.
    gives: TypeId,
    ended: bool,
}

pub enum Progress<T> {
    Finished(T),
    Parked(Parked),
}

/// Whether a run can park here. In a browser that depends on how the program was entered.
pub fn available() -> bool {
    coroutine::available()
}

/// Run `body` where its host calls may wait. `None` when there is no stack for it.
///
/// # Safety
/// What `body` borrows stays valid, and is used by nothing else, until the run ends. A
/// [`Parked`] that is leaked never runs again.
pub(crate) unsafe fn start<'a, T: 'static>(body: impl FnOnce() -> T + 'a) -> Option<Progress<T>> {
    let shared = Rc::new(Shared {
        given_up: Cell::new(false),
        run: Cell::new(None),
        policies: Cell::new(PolicyDepth::here()),
        executors: Cell::new(events::registered()),
        outcome: RefCell::new(None),
    });
    let inside = Rc::clone(&shared);
    let body: Box<dyn FnOnce() + 'a> = Box::new(move || {
        let _wait = wait::parking_scope(Parking {
            park,
            nested,
            give_up_nested,
        });
        let outcome = body();
        *inside.outcome.borrow_mut() = Some(Box::new(outcome));
    });
    // SAFETY: the caller's contract; `Parked` runs it to its end before it lets go of it.
    let body = unsafe { std::mem::transmute::<Box<dyn FnOnce() + 'a>, Box<dyn FnOnce()>>(body) };
    let coroutine = Coroutine::new(body)?;
    Some(
        Parked {
            coroutine,
            shared,
            gives: TypeId::of::<T>(),
            ended: false,
        }
        .run(),
    )
}

impl Parked {
    /// Go on: the host call is made again. `T` is what the body gives.
    pub fn resume<T: 'static>(self) -> Progress<T> {
        self.run()
    }

    fn run<T: 'static>(mut self) -> Progress<T> {
        self.step();
        if !self.ended {
            return Progress::Parked(self);
        }
        let outcome = self.shared.outcome.take().expect("a run that ended");
        Progress::Finished(*outcome.downcast().expect("the outcome of its own body"))
    }

    fn step(&mut self) {
        struct Back(Option<Rc<Shared>>);
        impl Drop for Back {
            fn drop(&mut self) {
                CURRENT.set(self.0.take());
            }
        }
        // What the resumer allows its own host calls comes back with the scope.
        let _wait = wait::scope(false);
        let _back = Back(CURRENT.replace(Some(Rc::clone(&self.shared))));
        self.shared.policies.set(PolicyDepth::here());
        self.shared.executors.set(events::registered());
        // One whose body panics out of here never goes on either.
        self.ended = true;
        self.ended = self.coroutine.resume();
    }
}

impl Drop for Parked {
    /// Its frames unwind, and none of its code runs. While the thread ends nothing can run any
    /// more, and the stack stays with what it owns. So it is on a page outside `coroutine::enter`.
    fn drop(&mut self) {
        let lives = || {
            CURRENT.try_with(|_| ()).is_ok()
                && events::thread_lives()
                && PolicyDepth::thread_lives()
                && available()
        };
        if !self.ended && lives() {
            self.shared.given_up.set(true);
            // A run that was given up only unwinds. One that waits again all the same keeps its
            // stack, to which its state still refers (`Coroutine::drop`).
            self.step();
            debug_assert!(self.ended, "a run that was given up waits again");
        }
    }
}

/// The run whose code the current stack holds: its handlers that are parked end before it does,
/// and it checks for the end of the right stack.
pub(crate) fn note_run(run: *mut JitRun, state: *mut RawExecState) {
    CURRENT.with_borrow(|current| {
        if let Some(shared) = current
            && shared.run.get().is_none()
        {
            shared.run.set(Some((run, state)));
        }
    });
}

fn current() -> Rc<Shared> {
    CURRENT
        .with_borrow(Option::clone)
        .expect("a parking scope is on a stack of its own")
}

/// Whether the run on this stack was given up, and only unwinds.
pub(crate) fn given_up() -> bool {
    CURRENT.with_borrow(|current| current.as_ref().is_some_and(|run| run.given_up.get()))
}

/// Leaves the stack. `false` when the run was given up.
pub(crate) fn park() -> bool {
    let shared = current();
    let policies: DetachedPolicies = shared.policies.get().detach();
    let executors = events::detach(shared.executors.get());
    let waits = wait::parked();
    // Whether this run built a string since its last `Declare` is no other run's affair.
    let built = calcvba_automation::bstr::take_built_on_thread();
    coroutine::park();
    calcvba_automation::bstr::take_built_on_thread();
    if built {
        calcvba_automation::bstr::record_string_build();
    }
    waits.attach();
    executors.attach();
    policies.attach();
    // The stack is this one, but on a page less of it may be left.
    if let Some((run, _)) = shared.run.get() {
        // SAFETY: the run lives on this stack, or on one further out that is parked behind it, and
        // nobody borrows it across a host call.
        unsafe { &mut *run }.current.native_low = crate::stack_guard::native_stack_limit();
    }
    !shared.given_up.get()
}

fn nested() -> usize {
    // SAFETY: as in `park`.
    current()
        .run
        .get()
        .map_or(0, |(run, _)| unsafe { &*run }.parked.len())
}

fn give_up_nested(kept: usize) {
    let Some((run, state)) = current().run.get() else {
        return;
    };
    // SAFETY: as in `park`; the borrow ends before the code on the parked stacks unwinds.
    let left = unsafe { &mut *run }.parked.split_off(kept);
    // SAFETY: the run is suspended in a host call, without a borrow of its state.
    let abort = || unsafe { jit_exec_state_mut(state) }.map(|exec| &mut exec.events.pending_abort);
    let before = abort().and_then(Option::take);
    // Innermost first.
    for parked in left {
        drop(parked);
    }
    // Only they were given up.
    if let Some(abort) = abort()
        && (before.is_some() || matches!(abort, Some(RunAbort::GivenUp)))
    {
        *abort = before;
    }
}

/// While code that the host delivers runs on `run`, perhaps on another stack than the run's own,
/// the run checks for the end of that stack.
pub(crate) struct OnThisStack {
    run: *mut JitRun,
    before: usize,
}

impl OnThisStack {
    /// # Safety
    /// `run` is the live run, suspended inside a host call with no borrow of it, until this drops.
    pub(crate) unsafe fn enter(run: *mut JitRun) -> Self {
        let low = crate::stack_guard::native_stack_limit();
        // SAFETY: the caller's contract; the borrow ends here.
        let before = std::mem::replace(&mut unsafe { &mut *run }.current.native_low, low);
        Self { run, before }
    }
}

impl Drop for OnThisStack {
    fn drop(&mut self) {
        // SAFETY: the contract of `enter`.
        unsafe { &mut *self.run }.current.native_low = self.before;
    }
}

/// Run code that the host delivers from a host call of `run`. `None` when it parked, and the host
/// then asks for its own call to wait and delivers it again; or when it could not run.
///
/// # Safety
/// `run` is the live run and `state` its state, suspended inside a host call with no borrow of
/// them, and `body` runs code on them. What `body` borrows lives as long as the run.
pub(crate) unsafe fn deliver<'a, T: 'static>(
    run: *mut JitRun,
    state: *mut RawExecState,
    body: impl FnOnce() -> T + 'a,
) -> Option<T> {
    // SAFETY: the caller's contract.
    let _stack = unsafe { OnThisStack::enter(run) };
    let progress = match wait::take_delivery() {
        Some(Delivery::Resume) => {
            // SAFETY: the caller's contract; the borrow ends here.
            let parked = unsafe { &mut *run }
                .parked
                .pop_if(|parked| parked.gives == TypeId::of::<T>())?;
            parked.resume()
        }
        Some(Delivery::Start) if wait::allowed() && available() => {
            let body = move || {
                note_run(run, state);
                // SAFETY: as above, on the stack that the body has to itself.
                let _stack = unsafe { OnThisStack::enter(run) };
                body()
            };
            // SAFETY: the run keeps what parked, and ends it before the host call returns.
            unsafe { start(body) }?
        }
        _ => {
            // The host's own frames are between this and the run, and cannot be parked.
            let _wait = wait::scope(false);
            return Some(body());
        }
    };
    match progress {
        Progress::Finished(outcome) => Some(outcome),
        Progress::Parked(parked) => {
            // SAFETY: as above.
            unsafe { &mut *run }.parked.push(parked);
            wait::pause();
            None
        }
    }
}

#[cfg(all(
    test,
    not(any(target_family = "wasm", all(windows, target_arch = "aarch64")))
))]
mod tests {
    use super::*;

    #[test]
    fn a_panic_in_a_run_reaches_the_one_who_started_it() {
        let body = || -> () { std::panic::panic_any("out") };
        let run = || {
            // SAFETY: the body borrows nothing.
            let _ = unsafe { start(body) };
        };
        let caught = std::panic::catch_unwind(run).unwrap_err();
        assert_eq!(caught.downcast_ref(), Some(&"out"));
    }
}
