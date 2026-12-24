//! A host call whose answer comes later (a MsgBox on a page): the host asks here whether the
//! running procedure can wait, and the engine parks the run at the call instead of raising its
//! error. Resuming makes the same call again, and the host then answers it.
//!
//! A call made by the procedures of a run that the host started as resumable can wait, also in a
//! method called through `As Object`, in a handler of the project's own `RaiseEvent` and in
//! `Class_Initialize`, but not in `Class_Terminate` or a default member. So can one in an event handler, or in
//! a procedure of the same project (`Application.Run`), that the host delivers with [`deliver`].
//! When such a handler parks, the host call that raised the event parks its own run in turn, and
//! delivers the handler again with [`Delivery::Resume`] when that call is made again. Every other
//! nested entry (a worksheet function, another project's macro) runs on the host's own stack, which
//! cannot be parked, so it enters with waiting refused.
//!
//! A host can also have a run park between two instructions after a number of steps ([`slices`]), to
//! look for a person who wants to stop it. Resuming then makes no call again.

use std::cell::Cell;

thread_local! {
    static ALLOWED: Cell<bool> = const { Cell::new(false) };
    static PARKING: Cell<Option<Parking>> = const { Cell::new(None) };
    static REQUESTED: Cell<bool> = const { Cell::new(false) };
    static REPEATED: Cell<bool> = const { Cell::new(false) };
    static DELIVERY: Cell<Option<Delivery>> = const { Cell::new(None) };
    static PAUSED: Cell<bool> = const { Cell::new(false) };
    static SLICES: Cell<Option<Slices>> = const { Cell::new(None) };
    static SLICED: Cell<bool> = const { Cell::new(false) };
    static INTERRUPTED: Cell<bool> = const { Cell::new(false) };
}

/// An event handler or a nested procedure that may park.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    Start,
    /// Go on with the outermost handler that is parked.
    Resume,
}

/// Withdraws a delivery that reached no handler.
#[must_use]
pub struct DeliveryScope(());

impl Drop for DeliveryScope {
    fn drop(&mut self) {
        DELIVERY.set(None);
    }
}

/// Hosts: the event raised until the scope drops may park its handler, which [`take_paused`]
/// then tells. From a host call of a running procedure, only where [`allowed`].
pub fn deliver(delivery: Delivery) -> DeliveryScope {
    PAUSED.set(false);
    DELIVERY.set(Some(delivery));
    DeliveryScope(())
}

/// Engines: how the handler being entered was delivered, if it may park.
pub fn delivery() -> Option<Delivery> {
    DELIVERY.get()
}

/// Engines: [`delivery`], by the handler that is entered. What it calls is not that delivery's.
pub fn take_delivery() -> Option<Delivery> {
    DELIVERY.take()
}

/// Engines: the handler that was delivered is parked, and the error it returns is no failure.
pub fn pause() {
    PAUSED.set(true);
}

/// Engines: whether the handler that just returned is parked.
pub fn paused() -> bool {
    PAUSED.get()
}

/// Hosts: whether the handler that just returned is parked.
pub fn take_paused() -> bool {
    PAUSED.take()
}

/// How an engine that keeps a waiting run on its stack parks it.
#[derive(Clone, Copy)]
pub struct Parking {
    /// Leaves the stack. Returns when the run goes on, or `false` when it was given up.
    pub park: fn() -> bool,
    /// How many of the run's handlers and nested procedures are parked.
    pub nested: fn() -> usize,
    /// Gives up those parked since there were so many.
    pub give_up_nested: fn(usize),
}

/// Restores what the enclosing entry allowed.
#[must_use]
pub struct WaitScope {
    allowed: bool,
    parking: Option<Parking>,
    repeated: bool,
}

impl Drop for WaitScope {
    fn drop(&mut self) {
        ALLOWED.set(self.allowed);
        PARKING.set(self.parking);
        REPEATED.set(self.repeated);
    }
}

/// Engines: whether host calls until the scope drops may wait.
pub fn scope(allowed: bool) -> WaitScope {
    REQUESTED.set(false);
    WaitScope {
        allowed: ALLOWED.replace(allowed),
        parking: PARKING.take(),
        repeated: REPEATED.take(),
    }
}

/// [`scope`] of an engine that parks a run by leaving its stack: host calls until the scope drops
/// may wait, and [`until_answered`] parks them.
pub fn parking_scope(parking: Parking) -> WaitScope {
    let scope = scope(true);
    PARKING.set(Some(parking));
    scope
}

/// What the host calls of a run that parks were allowed.
pub struct Parked(bool, Option<Parking>);

/// Engines: the run is about to leave its stack, on which its scopes stay entered.
pub fn parked() -> Parked {
    Parked(ALLOWED.get(), PARKING.get())
}

impl Parked {
    /// The run is back on its stack.
    pub fn attach(self) {
        REQUESTED.set(false);
        ALLOWED.set(self.0);
        PARKING.set(self.1);
    }
}

/// The run was given up while it waited: none of its code runs any more.
pub struct GivenUp;

/// Engines with a [`parking_scope`]: make a host call, and make it again after each wait it asks
/// for. What the host delivered in it and left parked can never go on once the call has returned
/// for good, so it is given up then.
pub fn until_answered<T, E>(
    mut call: impl FnMut() -> Result<T, E>,
) -> Result<Result<T, E>, GivenUp> {
    let Some(parking) = PARKING.get() else {
        return Ok(call());
    };
    let nested = (parking.nested)();
    let answered = loop {
        let result = call();
        REPEATED.set(false);
        if result.is_ok() || !take_request() {
            break Ok(result);
        }
        if !(parking.park)() {
            break Err(GivenUp);
        }
        repeat();
    };
    if (parking.nested)() > nested {
        (parking.give_up_nested)(nested);
    }
    answered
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

#[derive(Clone, Copy)]
struct Slices {
    steps: u64,
    /// What code that cannot be parked may still use.
    unparked: u64,
}

/// Restores the slices of the enclosing run.
#[must_use]
pub struct SliceScope {
    slices: Option<Slices>,
    sliced: bool,
    interrupted: bool,
}

impl Drop for SliceScope {
    fn drop(&mut self) {
        SLICES.set(self.slices);
        SLICED.set(self.sliced);
        INTERRUPTED.set(self.interrupted);
    }
}

/// Hosts: a run started or resumed until the scope drops parks whenever its budget is used up,
/// and has `steps` more when it goes on. Code that cannot be parked goes on for up to `unparked`
/// steps, and then ends the run as without slices.
pub fn slices(steps: u64, unparked: u64) -> SliceScope {
    SliceScope {
        slices: SLICES.replace(Some(Slices { steps, unparked })),
        sliced: SLICED.replace(false),
        interrupted: INTERRUPTED.replace(false),
    }
}

/// Hosts, inside [`slices`]: whether the run is parked between two instructions, and asks nothing.
pub fn take_sliced() -> bool {
    SLICED.take()
}

/// Hosts, inside [`slices`]: the parked run that is resumed next raises error 18 at the start of a
/// statement, as at a person's Ctrl+Break.
pub fn interrupt() {
    INTERRUPTED.set(true);
}

/// Engines: whether [`interrupt`] waits for a statement.
pub fn interrupted() -> bool {
    INTERRUPTED.get()
}

/// Engines: [`interrupted`], by the statement that raises the error.
pub fn take_interrupted() -> bool {
    INTERRUPTED.take()
}

/// Engines: the steps of the next slice, when the run that used up its budget parks here.
pub fn end_slice() -> Option<u64> {
    let slices = SLICES.get().filter(|_| ALLOWED.get())?;
    SLICED.set(true);
    Some(slices.steps)
}

/// Engines: more steps for a run that used up its budget where it cannot park.
pub fn more_steps() -> Option<u64> {
    let mut slices = SLICES.get()?;
    let steps = slices.steps.min(slices.unparked);
    slices.unparked -= steps;
    SLICES.set(Some(slices));
    (steps > 0).then_some(steps)
}

/// Engines: the budget of a run that may park and is limited only by its slices, if it has any.
pub fn next_slice() -> Option<u64> {
    SLICES.get().map(|slices| slices.steps)
}

/// Engines that do not park between instructions: the budget of a whole run whose first slice is
/// `steps`.
pub fn unsliced(steps: u64) -> u64 {
    SLICES
        .get()
        .map_or(steps, |slices| steps.saturating_add(slices.unparked))
}
