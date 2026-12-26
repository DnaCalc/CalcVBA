//! Same-thread context borrowing across a synchronous native call.
use crate::{Error, TypedContext, TypedFault};
use std::cell::{Cell, RefCell};
mod sync;
pub use sync::{NativeCallbackSync, with_native_callback_sync};
thread_local! {
    static CONTEXT: Cell<*mut TypedContext> = const { Cell::new(std::ptr::null_mut()) };
    static BORROWED: Cell<bool> = const { Cell::new(false) };
    static EVENT_FAULT: RefCell<Option<(usize, UnhandledEventFailure)>> = const { RefCell::new(None) };
}
/// Internal control result: an unhandled event aborts the triggering VBA call,
/// independently of that caller's On Error policy. It is never a VBA number.
pub const UNHANDLED_EVENT_ABORT: i32 = -2;

/// An event handler stopped with a VBA runtime fault or a deferred diagnostic.
pub enum UnhandledEventFailure {
    Runtime(TypedFault),
    Compile(String),
}

pub fn publish_unhandled_event_fault(context: &TypedContext, fault: TypedFault) {
    publish_unhandled_event_failure(context, UnhandledEventFailure::Runtime(fault));
}

pub fn publish_unhandled_event_failure(context: &TypedContext, failure: UnhandledEventFailure) {
    if CONTEXT.with(Cell::get) != std::ptr::from_ref(context).cast_mut() {
        return;
    }
    EVENT_FAULT.with(|slot| {
        if slot.borrow().is_none() {
            *slot.borrow_mut() = Some((std::ptr::from_ref(context).addr(), failure));
        }
    });
}
pub fn has_unhandled_event_fault(context: &TypedContext) -> bool {
    EVENT_FAULT.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|(key, _)| *key == std::ptr::from_ref(context).addr())
    })
}
pub fn take_unhandled_event_fault(context: &TypedContext) -> Option<TypedFault> {
    match take_event_failure_if(context, |failure| {
        matches!(failure, UnhandledEventFailure::Runtime(_))
    })? {
        UnhandledEventFailure::Runtime(fault) => Some(fault),
        UnhandledEventFailure::Compile(_) => None,
    }
}

pub fn take_unhandled_event_failure(context: &TypedContext) -> Option<UnhandledEventFailure> {
    take_event_failure_if(context, |_| true)
}

/// Drop a failure that nobody took, once no typed run is left on the thread. A later run's context
/// can have the same address, and would stop for it.
pub fn discard_unhandled_event_failure() {
    if CONTEXT.with(Cell::get).is_null() {
        EVENT_FAULT.with(|slot| slot.borrow_mut().take());
    }
}

fn take_event_failure_if(
    context: &TypedContext,
    accepts: impl FnOnce(&UnhandledEventFailure) -> bool,
) -> Option<UnhandledEventFailure> {
    EVENT_FAULT.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.as_ref().is_some_and(|(key, failure)| {
            *key == std::ptr::from_ref(context).addr() && accepts(failure)
        }) {
            slot.take().map(|(_, failure)| failure)
        } else {
            None
        }
    })
}
struct NativeScope {
    previous: *mut TypedContext,
    borrowed: bool,
}
impl Drop for NativeScope {
    fn drop(&mut self) {
        CONTEXT.with(|slot| slot.set(self.previous));
        BORROWED.with(|slot| slot.set(self.borrowed));
    }
}
/// Lend the current typed budget to same-thread callbacks during exactly this
/// synchronous native operation. The scope restores on return and unwinding.
/// Native callbacks cannot suspend the foreign call or retain a context reference.
pub fn with_native_call<R>(context: &mut TypedContext, call: impl FnOnce() -> R) -> R {
    let _synchronization_scope = sync::native_call_scope();
    let _scope = NativeScope {
        previous: CONTEXT.with(|slot| slot.replace(context)),
        borrowed: BORROWED.with(|slot| slot.replace(false)),
    };
    call()
}
/// Whether a VBA procedure of this thread waits for a native call and its context is free to take.
/// An engine that calls out without lending its context leaves the one of an earlier call taken.
pub(crate) fn waiting() -> bool {
    !CONTEXT.with(Cell::get).is_null() && !BORROWED.with(Cell::get)
}
struct CallbackBorrow;
impl Drop for CallbackBorrow {
    fn drop(&mut self) {
        BORROWED.with(|slot| slot.set(false));
    }
}
/// Reborrow the active native call's typed context for a synchronous host callback.
/// Missing scopes, other threads and overlapping borrows reject as Reentry.
/// Pass this context to SessionExt::call_typed_in_context or Session::call_values;
/// normal session generation, budget and recursion checks continue to apply.
pub fn with_native_callback_context<R>(
    callback: impl FnOnce(&mut TypedContext) -> R,
) -> Result<R, Error> {
    let pointer = CONTEXT.with(Cell::get);
    if pointer.is_null() || BORROWED.with(|slot| slot.replace(true)) {
        return Err(Error::Reentry);
    }
    let _borrow = CallbackBorrow;
    let synchronization = sync::begin_callback()?;
    // SAFETY: with_native_call retains the exclusive live input borrow until
    // its private scope drops. This same-thread flag excludes another mutable
    // borrower; nested native calls install their own scoped reborrow. The
    // callback's higher-ranked input cannot escape in R.
    let result = callback(unsafe { &mut *pointer });
    synchronization.finish()?;
    Ok(result)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unhandled_event_fault_is_scoped_to_the_exact_native_context() {
        let mut first = TypedContext {
            remaining_blocks: 50,
        };
        let mut other = TypedContext {
            remaining_blocks: 50,
        };
        let fault = || crate::TypedFault {
            number: 11,
            description: "Division by zero".into(),
            source: Some("Project".into()),
            help_file: None,
            help_context: None,
        };
        publish_unhandled_event_fault(&first, fault());
        assert!(!has_unhandled_event_fault(&first));
        with_native_call(&mut first, || {
            with_native_callback_context(|context| {
                publish_unhandled_event_fault(context, fault());
                assert!(has_unhandled_event_fault(context));
                with_native_call(&mut other, || {
                    with_native_callback_context(|context| {
                        assert!(!has_unhandled_event_fault(context));
                        assert!(take_unhandled_event_fault(context).is_none());
                    })
                    .unwrap()
                });
            })
            .unwrap();
        });
        assert_eq!(take_unhandled_event_fault(&first).unwrap().number, 11);
        assert!(!has_unhandled_event_fault(&first));
    }
    #[test]
    #[cfg_attr(target_family = "wasm", ignore = "needs a thread")]
    fn native_scopes_share_budget_reject_overlap_and_restore_after_nested_calls() {
        assert!(matches!(
            with_native_callback_context(|_| ()),
            Err(Error::Reentry)
        ));
        let mut context = TypedContext {
            remaining_blocks: 5,
        };
        with_native_call(&mut context, || {
            with_native_callback_context(|context| {
                context.step().unwrap();
                assert!(matches!(
                    with_native_callback_context(|_| ()),
                    Err(Error::Reentry)
                ));
                with_native_call(context, || {
                    with_native_callback_context(|inner| inner.step().unwrap()).unwrap()
                });
                assert_eq!(context.remaining_blocks, 3);
            })
            .unwrap();
            assert!(
                std::thread::spawn(|| matches!(
                    with_native_callback_context(|_| ()),
                    Err(Error::Reentry)
                ))
                .join()
                .unwrap()
            );
        });
        assert_eq!(context.remaining_blocks, 3);
        with_native_call(&mut context, || {
            with_native_callback_context(|context| {
                for _ in 0..3 {
                    context.step().unwrap();
                }
                assert_eq!(context.step(), Err(-1));
            })
            .unwrap()
        });
        assert_eq!(context.remaining_blocks, 0);
        assert!(matches!(
            with_native_callback_context(|_| ()),
            Err(Error::Reentry)
        ));
    }
    #[test]
    #[cfg_attr(target_family = "wasm", ignore = "catches a panic")]
    fn native_scope_and_borrow_restore_on_unwind() {
        let mut context = TypedContext {
            remaining_blocks: 5,
        };
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| with_native_call(
                &mut context,
                || with_native_callback_context::<()>(|_| panic!("fixture"))
            )))
            .is_err()
        );
        assert!(matches!(
            with_native_callback_context(|_| ()),
            Err(Error::Reentry)
        ));
        with_native_call(&mut context, || {
            with_native_callback_context(|context| context.step().unwrap()).unwrap()
        });
        assert_eq!(context.remaining_blocks, 4);
    }
}
