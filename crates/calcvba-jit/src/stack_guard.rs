//! Native stack headroom for JIT-to-JIT calls.
//!
//! A VBA call is a native call, so deep recursion consumes the host thread's own stack. The
//! logical VBA stack budget alone does not stop a thread with a small stack (the
//! 2 MiB default of a spawned Rust thread, 1 MiB of a Windows thread) from overflowing it, which
//! aborts the process. VBA raises error 28, "Out of stack space", instead, so a call also stops
//! when the thread's stack is nearly used up.

#[cfg(not(target_family = "wasm"))]
use std::cell::Cell;

/// Native stack kept free for the runtime helpers a call may still enter (and a handler's own
/// frames) after the last permitted JIT frame.
#[cfg(not(target_family = "wasm"))]
const RESERVE_BYTES: usize = 256 * 1024;

#[cfg(not(target_family = "wasm"))]
thread_local! {
    /// The lowest address of the thread's stack, found on first use; 0 when unknown.
    static STACK_LOW: Cell<Option<usize>> = const { Cell::new(None) };
}

/// Compiled WebAssembly keeps its own stack ([`calcvba_wasm_code::stack_bounds`]).
#[cfg(target_family = "wasm")]
fn here() -> usize {
    calcvba_wasm_code::stack_bounds().1
}

#[cfg(not(target_family = "wasm"))]
#[inline(always)]
fn here() -> usize {
    let marker = 0u8;
    std::ptr::addr_of!(marker) as usize
}

/// True when fewer than [`RESERVE_BYTES`] of the current thread's native stack remain.
pub(crate) fn native_stack_nearly_exhausted() -> bool {
    here() < native_stack_limit()
}

/// Whether a frame of `bytes` would still leave [`RESERVE_BYTES`] of the current thread's stack.
pub(crate) fn native_stack_has(bytes: usize) -> bool {
    here().saturating_sub(bytes) >= native_stack_limit()
}

/// The address below which the stack of compiled code is nearly used up. It depends on how much
/// Rust takes of the engine's stack at this moment.
#[cfg(target_family = "wasm")]
pub(crate) fn native_stack_limit() -> usize {
    calcvba_wasm_code::stack_bounds().0
}

/// The address below which the current thread's native stack is nearly used up; 0 when unknown.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn native_stack_limit() -> usize {
    if let Some(low) = crate::coroutine::stack_low() {
        return low + RESERVE_BYTES;
    }
    let low = STACK_LOW.with(|cell| match cell.get() {
        Some(low) => low,
        None => {
            let low = thread_stack_low().unwrap_or(0);
            cell.set(Some(low));
            low
        }
    });
    if low == 0 { 0 } else { low + RESERVE_BYTES }
}

#[cfg(target_os = "linux")]
fn thread_stack_low() -> Option<usize> {
    use std::ffi::c_void;
    // `pthread_attr_t` is 56 bytes on 64-bit Linux and 36 on 32-bit; 64 bytes of 8-aligned
    // storage holds either.
    #[repr(C, align(8))]
    struct Attr([u8; 64]);
    unsafe extern "C" {
        fn pthread_self() -> usize;
        fn pthread_getattr_np(thread: usize, attr: *mut Attr) -> i32;
        fn pthread_attr_getstack(
            attr: *const Attr,
            addr: *mut *mut c_void,
            size: *mut usize,
        ) -> i32;
        fn pthread_attr_destroy(attr: *mut Attr) -> i32;
    }
    let mut attr = Attr([0; 64]);
    let mut addr: *mut c_void = std::ptr::null_mut();
    let mut size = 0usize;
    // SAFETY: `attr` is writable storage large enough for a `pthread_attr_t`, initialised by
    // `pthread_getattr_np` before it is read and destroyed afterwards; the out-pointers are live.
    unsafe {
        if pthread_getattr_np(pthread_self(), &mut attr) != 0 {
            return None;
        }
        let status = pthread_attr_getstack(&attr, &mut addr, &mut size);
        pthread_attr_destroy(&mut attr);
        (status == 0 && !addr.is_null()).then_some(addr as usize)
    }
}

#[cfg(target_os = "windows")]
fn thread_stack_low() -> Option<usize> {
    unsafe extern "system" {
        fn GetCurrentThreadStackLimits(low: *mut usize, high: *mut usize);
    }
    let (mut low, mut high) = (0usize, 0usize);
    // SAFETY: both out-pointers are live locals.
    unsafe { GetCurrentThreadStackLimits(&mut low, &mut high) };
    (low != 0).then_some(low)
}

#[cfg(target_os = "macos")]
fn thread_stack_low() -> Option<usize> {
    use std::ffi::c_void;
    unsafe extern "C" {
        fn pthread_self() -> usize;
        fn pthread_get_stackaddr_np(thread: usize) -> *mut c_void;
        fn pthread_get_stacksize_np(thread: usize) -> usize;
    }
    // SAFETY: queries about the calling thread.
    unsafe {
        let thread = pthread_self();
        let high = pthread_get_stackaddr_np(thread) as usize;
        let size = pthread_get_stacksize_np(thread);
        high.checked_sub(size)
    }
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "windows",
    target_os = "macos",
    target_family = "wasm"
)))]
fn thread_stack_low() -> Option<usize> {
    None
}
