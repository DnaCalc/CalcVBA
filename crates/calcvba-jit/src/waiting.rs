//! Runs that park while a host call waits for its answer ([`calcvba_hal::wait`]).
//!
//! VM3 leaves its loop and keeps its frames. The frames of compiled code are on the stack, so a
//! run that may wait gets a stack of its own, and parks by leaving that. A handler or a nested
//! procedure that the host delivers has another one: the host's frames between it and the run
//! that raised it return, and none is ever left on a parked stack.

#[cfg(not(target_family = "wasm"))]
use crate::coroutine::{self, Coroutine};
use crate::runtime::JitRun;
use calcvba_hal::capability::{DetachedPolicies, PolicyDepth};
use calcvba_hal::wait::{self, Delivery};
use calcvba_runtime::events;
#[cfg(target_family = "wasm")]
use calcvba_wasm_code::coroutine::{self, Coroutine};
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// What a parked run and the one who resumes it share.
struct Shared {
    given_up: Cell<bool>,
    /// The run whose code the stack holds, once it is there.
    run: Cell<*mut JitRun>,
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
        run: Cell::new(std::ptr::null_mut()),
        policies: Cell::new(PolicyDepth::here()),
        executors: Cell::new(events::registered()),
        outcome: RefCell::new(None),
    });
    let inside = Rc::clone(&shared);
    let body: Box<dyn FnOnce() + 'a> = Box::new(move || {
        let _wait = wait::parking_scope(park);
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
            ended: false,
        }
        .run(),
    )
}

impl Parked {
    /// Go on: the host call is made again. `T` is what the body gives.
    pub fn resume<T: 'static>(self) -> Progress<T> {
        self.shared.policies.set(PolicyDepth::here());
        self.shared.executors.set(events::registered());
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
        self.ended = self.coroutine.resume();
    }
}

impl Drop for Parked {
    /// Its frames unwind, and none of its code runs. While the thread ends nothing can run any
    /// more, and what the stack owns is lost.
    fn drop(&mut self) {
        let lives = || {
            CURRENT.try_with(|_| ()).is_ok()
                && events::thread_lives()
                && PolicyDepth::thread_lives()
        };
        if !self.ended && lives() {
            self.shared.given_up.set(true);
            self.shared.policies.set(PolicyDepth::here());
            self.shared.executors.set(events::registered());
            self.step();
            debug_assert!(self.ended, "a run that was given up waits again");
        }
    }
}

/// The run whose code the current stack holds: its handlers that are parked end before it does,
/// and it checks for the end of the right stack.
pub(crate) fn note_run(run: *mut JitRun) {
    CURRENT.with_borrow(|current| {
        if let Some(shared) = current
            && shared.run.get().is_null()
        {
            shared.run.set(run);
        }
    });
}

/// Leaves the stack. `false` when the run was given up.
fn park() -> bool {
    let shared = CURRENT
        .with_borrow(Option::clone)
        .expect("a parking scope is on a stack of its own");
    let policies: DetachedPolicies = shared.policies.get().detach();
    let executors = events::detach(shared.executors.get());
    let waits = wait::parked();
    coroutine::park();
    waits.attach();
    executors.attach();
    policies.attach();
    // SAFETY: the run lives on this stack, or on one further out that is parked behind it, and
    // nobody borrows it across a host call.
    if let Some(run) = unsafe { shared.run.get().as_mut() } {
        run.current.native_low = crate::stack_guard::native_stack_limit();
        if shared.given_up.get() {
            // Innermost first. The caller of the outermost holds itself, not one of these.
            for parked in std::mem::take(&mut run.parked) {
                drop(parked);
            }
        }
    }
    !shared.given_up.get()
}

/// Run code that the host delivers from a host call of `run`. `None` when it parked: the host
/// then asks for its own call to wait, and delivers it again.
///
/// # Safety
/// `run` is the live run, suspended inside a host call with no borrow of it, and `body` runs code
/// on it. What `body` borrows lives as long as the run.
pub(crate) unsafe fn deliver<'a, T: 'static>(
    run: *mut JitRun,
    refused: T,
    body: impl FnOnce() -> T + 'a,
) -> Option<T> {
    let delivery = wait::take_delivery();
    let progress = match delivery {
        Some(Delivery::Resume) => {
            // SAFETY: the caller's contract; the borrow ends here.
            let parked = unsafe { &mut *run }.parked.pop();
            let Some(parked) = parked else {
                return Some(refused);
            };
            parked.resume()
        }
        Some(Delivery::Start) if available() => {
            let body = move || {
                note_run(run);
                // SAFETY: as above.
                unsafe { &mut *run }.current.native_low = crate::stack_guard::native_stack_limit();
                body()
            };
            // SAFETY: the run keeps what parked, and ends it before it ends itself.
            match unsafe { start(body) } {
                Some(progress) => progress,
                None => return Some(refused),
            }
        }
        _ => {
            // The host's own frames are between this and the run, and cannot be parked.
            let _wait = wait::scope(false);
            return Some(body());
        }
    };
    // SAFETY: as above.
    let run = unsafe { &mut *run };
    run.current.native_low = crate::stack_guard::native_stack_limit();
    match progress {
        Progress::Finished(outcome) => Some(outcome),
        Progress::Parked(parked) => {
            run.parked.push(parked);
            wait::pause();
            None
        }
    }
}
