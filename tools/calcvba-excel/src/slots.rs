//! The XLL's worksheet function exports, `calcvba_udf_0` ... `calcvba_udf_1023` ([`SLOTS`]).
//!
//! Excel calls a registered function with as many arguments as its type text gives (each `Q`
//! an `XLOPER12*`), and the registrar ([`crate::udf::Registrar`]) chooses that width when
//! Excel registers it, so no export can declare its arguments in Rust: a function declared
//! with more parameters than its caller passes reads stack the caller never wrote (cvr1
//! finding 1). Each export is a small machine-code function instead, written for the
//! documented Windows x64 calling convention: the first four arguments arrive in RCX, RDX, R8
//! and R9, the caller always reserves 32 bytes of home space for them above the return
//! address, and every further argument follows that space on the stack. The export stores
//! the four registers into their home space, so the arguments it was called with form one
//! array at its entry stack pointer + 8, and calls the [`Handler`] with its slot index and
//! that array. The handler reads only as many as the slot's function was registered with,
//! which is what Excel passed. On Windows each export carries its unwind information (a
//! 40-byte stack allocation) and is exported unmangled; elsewhere the same code is reached
//! through [`ENTRIES`] and `extern "win64"` calls, so its behaviour is tested off Windows.

use std::sync::Mutex;

use crate::xloper::{XLERR_VALUE, XlValue, Xloper12};

/// What an export calls: worksheet function `index` called with `args`, the arguments Excel
/// passed in order. It reads no more of them than the function was registered with.
pub type Handler = unsafe fn(index: usize, args: *const *const Xloper12) -> *mut Xloper12;

static HANDLER: Mutex<Option<Handler>> = Mutex::new(None);

/// Sets what every export calls; before any is set an export's result is `#VALUE!`.
pub fn set_handler(handler: Handler) {
    *HANDLER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(handler);
}

/// The Rust side of every export: its slot index and the array of its arguments.
///
/// # Safety
/// `args` holds at least as many live argument pointers as the slot's function was
/// registered with.
unsafe extern "win64" fn entered(index: u32, args: *const *const Xloper12) -> *mut Xloper12 {
    let handler = *HANDLER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match handler {
        // SAFETY: per the caller.
        Some(handler) => unsafe { handler(index as usize, args) },
        None => XlValue::Err(XLERR_VALUE).into_result(),
    }
}

/// Export `$name`, slot `$index`: stores its register arguments into their home space and
/// calls [`entered`] with the slot index and the address of its first argument.
macro_rules! slot {
    ($name:ident, $index:literal) => {
        /// A worksheet function slot export: called by Excel with the arguments its function
        /// was registered with.
        ///
        /// # Safety
        /// Called through the Windows x64 calling convention with `XLOPER12*` arguments, as
        /// many as the slot's function was registered with.
        #[unsafe(naked)]
        #[cfg_attr(windows, unsafe(no_mangle))]
        pub unsafe extern "win64" fn $name() {
            #[cfg(windows)]
            core::arch::naked_asm!(
                concat!(".seh_proc ", stringify!($name)),
                "mov qword ptr [rsp + 8], rcx",
                "mov qword ptr [rsp + 16], rdx",
                "mov qword ptr [rsp + 24], r8",
                "mov qword ptr [rsp + 32], r9",
                "sub rsp, 40",
                ".seh_stackalloc 40",
                ".seh_endprologue",
                "lea rdx, [rsp + 48]",
                concat!("mov ecx, ", stringify!($index)),
                "call {entered}",
                "add rsp, 40",
                "ret",
                ".seh_endproc",
                entered = sym entered,
            );
            #[cfg(not(windows))]
            core::arch::naked_asm!(
                "mov qword ptr [rsp + 8], rcx",
                "mov qword ptr [rsp + 16], rdx",
                "mov qword ptr [rsp + 24], r8",
                "mov qword ptr [rsp + 32], r9",
                "sub rsp, 40",
                "lea rdx, [rsp + 48]",
                concat!("mov ecx, ", stringify!($index)),
                "call {entered}",
                "add rsp, 40",
                "ret",
                entered = sym entered,
            );
        }
    };
}

// The exports, `SLOTS` and `ENTRIES` (build.rs).
include!(concat!(env!("OUT_DIR"), "/udf_slots.rs"));

/// The export the registrar's width probe is registered to ([`crate::udf::Registrar::negotiate`]):
/// no function's slot. A call reaches the handler with an index past every slot.
pub const PROBE: &str = "calcvba_udf_probe";

slot!(calcvba_udf_probe, 4294967295);
