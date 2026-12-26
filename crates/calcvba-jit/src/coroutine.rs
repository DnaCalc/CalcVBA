//! A stack of its own for a run that may park ([`crate::waiting`]).
//!
//! WebAssembly has the same in [`calcvba_wasm_code::coroutine`].

use corosensei::stack::{DefaultStack, Stack};
use corosensei::{CoroutineResult, Yielder};
use std::cell::Cell;
use std::mem::ManuallyDrop;

/// As much as the main thread of a program usually has. Only what is used takes memory.
const STACK_BYTES: usize = 8 << 20;

thread_local! {
    static CURRENT: Cell<Current> = const { Cell::new(Current { yielder: std::ptr::null(), low: 0 }) };
}

#[derive(Clone, Copy)]
struct Current {
    yielder: *const Yielder<(), ()>,
    /// The lowest address of the stack; 0 outside a coroutine.
    low: usize,
}

pub(crate) struct Coroutine {
    stack: ManuallyDrop<corosensei::Coroutine<(), (), (), DefaultStack>>,
}

/// Whether a coroutine can start here.
pub(crate) fn available() -> bool {
    true
}

/// The lowest address of the stack of the coroutine that runs, if one does.
pub(crate) fn stack_low() -> Option<usize> {
    Some(CURRENT.get().low).filter(|&low| low != 0)
}

impl Coroutine {
    /// `None` when there is no memory for its stack.
    pub(crate) fn new(body: Box<dyn FnOnce()>) -> Option<Self> {
        let stack = DefaultStack::new(STACK_BYTES).ok()?;
        let low = stack.limit().get();
        let stack = corosensei::Coroutine::with_stack(stack, move |yielder, ()| {
            CURRENT.set(Current { yielder, low });
            body();
        });
        Some(Self {
            stack: ManuallyDrop::new(stack),
        })
    }

    /// Run it until it parks (`false`) or ends (`true`). It must not have ended before.
    pub(crate) fn resume(&mut self) -> bool {
        struct Back(Current);
        impl Drop for Back {
            fn drop(&mut self) {
                CURRENT.set(self.0);
            }
        }
        let _back = Back(CURRENT.get());
        matches!(self.stack.resume(()), CoroutineResult::Return(()))
    }
}

impl Drop for Coroutine {
    fn drop(&mut self) {
        // Compiled code cannot be unwound, so `waiting` ends a run before it lets go of it,
        // except while the thread ends. Then the stack is kept for good: the run's state refers
        // to places on it, and nothing on it was let go.
        if !self.stack.started() || self.stack.done() {
            // SAFETY: this is the one place that drops it.
            unsafe { ManuallyDrop::drop(&mut self.stack) };
        }
    }
}

/// Park the coroutine that runs until it is resumed.
pub(crate) fn park() {
    let current = CURRENT.get();
    // SAFETY: it is set while the body runs, which the yielder outlives.
    let yielder = unsafe { current.yielder.as_ref() }.expect("only a coroutine parks");
    yielder.suspend(());
    CURRENT.set(current);
}
