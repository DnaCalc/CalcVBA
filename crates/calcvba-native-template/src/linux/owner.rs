use calcvba_rt_abi::native_export::WRONG_THREAD;
use std::{
    cell::Cell,
    sync::atomic::{AtomicBool, Ordering},
};

static CLAIMED: AtomicBool = AtomicBool::new(false);
thread_local! {
    static IS_OWNER: Cell<bool> = const { Cell::new(false) };
}

#[unsafe(no_mangle)]
pub extern "C" fn cvb_enter_scalar() -> i32 {
    let saved = super::thread::last_error();
    // A TLS flag has the lifetime of the actual thread. A later thread
    // with a recycled pthread ID cannot inherit it.
    if IS_OWNER.with(|owner| {
        if owner.get() {
            return true;
        }
        if CLAIMED.swap(true, Ordering::AcqRel) {
            return false;
        }
        owner.set(true);
        true
    }) {
        super::thread::set_last_error(saved);
        0
    } else {
        super::thread::LAST_ERROR.store(WRONG_THREAD, Ordering::Release);
        WRONG_THREAD
    }
}

/// Whether this thread is the image's owning thread. Unlike [`cvb_enter_scalar`] it claims
/// nothing and records no error.
pub(super) fn is_owner() -> bool {
    IS_OWNER.with(Cell::get)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foreign_thread_rejection_is_stored_for_get_last_error() {
        // Review row 76: the rejection must reach the shared last-error code.
        super::super::thread::LAST_ERROR.store(0, Ordering::Release);
        let claimed = std::thread::spawn(|| cvb_enter_scalar()).join().unwrap();
        let foreign = std::thread::spawn(|| cvb_enter_scalar()).join().unwrap();
        assert!(claimed == 0 || claimed == WRONG_THREAD);
        assert_eq!(foreign, WRONG_THREAD);
        assert_eq!(
            super::super::thread::LAST_ERROR.load(Ordering::Acquire),
            WRONG_THREAD
        );
    }
}
