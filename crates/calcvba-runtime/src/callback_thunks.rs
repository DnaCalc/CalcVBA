//! Thread-local native callback thunks for `AddressOf` procedure references.
//!
//! The runtime owns only the ABI trampoline table and an opaque executor trait.
//! The VM supplies the executor implementation and decides how a proc token maps
//! to executable VBA code.

#[cfg(any(
    all(target_os = "windows", target_arch = "x86_64"),
    all(target_os = "linux", target_arch = "x86_64"),
    target_os = "macos"
))]
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::{cell::RefCell, fmt, marker::PhantomData, ptr::NonNull, rc::Rc};

#[cfg(any(all(target_os = "linux", target_arch = "x86_64"), target_os = "macos"))]
mod unix;

const MAX_CALLBACK_SLOTS: usize = 32;

/// Executes a registered VBA callback token.
pub trait CallbackExecutor {
    /// Invoke `proc_token` with the raw pointer-sized callback arguments.
    ///
    /// The caller has already crossed the native ABI boundary; implementations
    /// must not panic across this call.
    fn invoke_callback(&mut self, proc_token: usize, args: &[isize]) -> isize;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallbackThunkError {
    UnsupportedPlatform,
    UnsupportedSignature,
    Exhausted,
}

impl fmt::Display for CallbackThunkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CallbackThunkError::UnsupportedPlatform => {
                write!(f, "native callback thunks are unsupported on this platform")
            }
            CallbackThunkError::UnsupportedSignature => {
                write!(f, "native callback signature is unsupported")
            }
            CallbackThunkError::Exhausted => write!(f, "native callback thunk table exhausted"),
        }
    }
}

/// Supported integer-width callback parameters and results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallbackType {
    Byte,
    Integer,
    Long,
    LongLong,
}

/// Native types of a synchronous callback, as determined by the compiled procedure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallbackSignature {
    pub arguments: Vec<CallbackType>,
    pub result: Option<CallbackType>,
}

struct CallbackSlot {
    owner: usize,
    proc_token: usize,
    #[cfg_attr(
        not(any(
            all(target_os = "windows", target_arch = "x86_64"),
            all(target_os = "linux", target_arch = "x86_64"),
            target_os = "macos"
        )),
        expect(
            dead_code,
            reason = "Only supported native callbacks invoke the stored executor."
        )
    )]
    executor: NonNull<()>,
    #[cfg_attr(
        not(any(
            all(target_os = "windows", target_arch = "x86_64"),
            all(target_os = "linux", target_arch = "x86_64"),
            target_os = "macos"
        )),
        expect(
            dead_code,
            reason = "Only supported native callbacks invoke the stored executor."
        )
    )]
    invoke: unsafe fn(NonNull<()>, usize, &[isize]) -> isize,
    ref_count: u32,
    address: usize,
    signature: Option<CallbackSignature>,
    #[cfg(any(all(target_os = "linux", target_arch = "x86_64"), target_os = "macos"))]
    _thunk: unix::Thunk,
}

thread_local! {
    static CALLBACK_SLOTS: RefCell<[Option<CallbackSlot>; MAX_CALLBACK_SLOTS]> =
        const { RefCell::new([const { None }; MAX_CALLBACK_SLOTS]) };
}

/// A scoped native callback registration. Dropping it releases its thunk slot.
#[derive(Debug)]
pub struct CallbackRegistration {
    slot: usize,
    owner: usize,
    proc_token: usize,
    address: usize,
    _owning_thread: PhantomData<Rc<()>>,
}

impl CallbackRegistration {
    pub fn address(&self) -> usize {
        self.address
    }
}

impl Drop for CallbackRegistration {
    fn drop(&mut self) {
        // While the thread ends its slots may be gone already.
        let _ = CALLBACK_SLOTS.try_with(|slots| {
            let mut slots = slots.borrow_mut();
            let Some(entry) = &mut slots[self.slot] else {
                return;
            };
            if entry.owner != self.owner || entry.proc_token != self.proc_token {
                return;
            }
            entry.ref_count = entry.ref_count.saturating_sub(1);
            if entry.ref_count == 0 {
                slots[self.slot] = None;
            }
        });
    }
}

/// Register a callback executor for a single `AddressOf` proc token.
///
/// # Safety
/// `executor` must remain valid, uniquely mutable for callback execution, and on
/// the same thread until every returned [`CallbackRegistration`] has been
/// dropped. This mirrors the synchronous VBA callback contract used by
/// `CallWindowProc`-style probes.
pub unsafe fn register_callback<T: CallbackExecutor>(
    owner: usize,
    proc_token: usize,
    executor: NonNull<T>,
) -> Result<CallbackRegistration, CallbackThunkError> {
    // SAFETY: this entry forwards the executor lifetime and thread contract unchanged.
    unsafe { register_callback_with_signature(owner, proc_token, executor, None) }
}

/// Register a synchronous callback with the procedure's ABI types on Linux and macOS.
///
/// # Safety
/// The executor follows the same contract as [register_callback]. The supplied signature must
/// match the native caller, which may call the address only while its registration is live.
pub unsafe fn register_callback_with_signature<T: CallbackExecutor>(
    owner: usize,
    proc_token: usize,
    executor: NonNull<T>,
    signature: Option<&CallbackSignature>,
) -> Result<CallbackRegistration, CallbackThunkError> {
    unsafe fn invoke_executor<T: CallbackExecutor>(
        executor: NonNull<()>,
        proc_token: usize,
        args: &[isize],
    ) -> isize {
        // SAFETY: register_callback's caller guarantees the executor pointer remains
        // valid and uniquely mutable while the scoped registration is alive.
        unsafe {
            executor
                .cast::<T>()
                .as_mut()
                .invoke_callback(proc_token, args)
        }
    }

    let (slot, address) = CALLBACK_SLOTS
        .with(|slots| {
            let mut slots = slots.borrow_mut();
            for (index, entry) in slots.iter_mut().enumerate() {
                if let Some(entry) = entry
                    && entry.owner == owner
                    && entry.proc_token == proc_token
                    && entry.executor == executor.cast()
                    && entry.signature.as_ref() == signature
                {
                    entry.ref_count = entry.ref_count.saturating_add(1);
                    return Ok(Some((index, entry.address)));
                }
            }
            for (index, entry) in slots.iter_mut().enumerate() {
                if entry.is_none() {
                    #[cfg(any(
                        all(target_os = "linux", target_arch = "x86_64"),
                        target_os = "macos"
                    ))]
                    let thunk = unix::Thunk::new(
                        index,
                        signature.ok_or(CallbackThunkError::UnsupportedPlatform)?,
                    )?;
                    #[cfg(any(
                        all(target_os = "linux", target_arch = "x86_64"),
                        target_os = "macos"
                    ))]
                    let address = thunk.address();
                    #[cfg(not(any(
                        all(target_os = "linux", target_arch = "x86_64"),
                        target_os = "macos"
                    )))]
                    let address = callback_address(index)?;
                    *entry = Some(CallbackSlot {
                        owner,
                        proc_token,
                        executor: executor.cast(),
                        invoke: invoke_executor::<T>,
                        ref_count: 1,
                        address,
                        signature: signature.cloned(),
                        #[cfg(any(
                            all(target_os = "linux", target_arch = "x86_64"),
                            target_os = "macos"
                        ))]
                        _thunk: thunk,
                    });
                    return Ok(Some((index, address)));
                }
            }
            Ok(None)
        })?
        .ok_or(CallbackThunkError::Exhausted)?;
    Ok(CallbackRegistration {
        slot,
        owner,
        proc_token,
        address,
        _owning_thread: PhantomData,
    })
}

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
fn callback_address(slot: usize) -> Result<usize, CallbackThunkError> {
    THUNKS
        .get(slot)
        .map(|thunk| *thunk as usize)
        .ok_or(CallbackThunkError::Exhausted)
}

#[cfg(not(any(
    all(target_os = "windows", target_arch = "x86_64"),
    all(target_os = "linux", target_arch = "x86_64"),
    target_os = "macos"
)))]
fn callback_address(_slot: usize) -> Result<usize, CallbackThunkError> {
    Err(CallbackThunkError::UnsupportedPlatform)
}

#[cfg(any(
    all(target_os = "windows", target_arch = "x86_64"),
    all(target_os = "linux", target_arch = "x86_64"),
    target_os = "macos"
))]
fn invoke_slot(slot: usize, args: &[isize]) -> isize {
    // Native code may call while the thread ends or a slot is being taken: then nothing runs.
    let entry = CALLBACK_SLOTS
        .try_with(|slots| {
            slots
                .try_borrow()
                .ok()?
                .get(slot)?
                .as_ref()
                .map(|entry| (entry.executor, entry.proc_token, entry.invoke))
        })
        .ok()
        .flatten();
    let Some((executor, proc_token, invoke)) = entry else {
        return 0;
    };
    let result = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: register_callback's caller guarantees the executor remains
        // valid and uniquely mutable while the scoped registration is alive.
        unsafe { invoke(executor, proc_token, args) }
    }));
    result.unwrap_or(0)
}

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
macro_rules! define_callback_thunks {
    ($($name:ident => $slot:expr),+ $(,)?) => {
        $(
            // Whole registers: only the VBA type of a parameter says how much of one is meant.
            extern "system" fn $name(a0: isize, a1: isize, a2: isize, a3: isize) -> isize {
                invoke_slot($slot, &[a0, a1, a2, a3])
            }
        )+

        type CallbackThunk = extern "system" fn(isize, isize, isize, isize) -> isize;

        const THUNKS: [CallbackThunk; MAX_CALLBACK_SLOTS] = [
            $($name),+
        ];
    };
}

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
define_callback_thunks! {
    thunk_00 => 0, thunk_01 => 1, thunk_02 => 2, thunk_03 => 3,
    thunk_04 => 4, thunk_05 => 5, thunk_06 => 6, thunk_07 => 7,
    thunk_08 => 8, thunk_09 => 9, thunk_10 => 10, thunk_11 => 11,
    thunk_12 => 12, thunk_13 => 13, thunk_14 => 14, thunk_15 => 15,
    thunk_16 => 16, thunk_17 => 17, thunk_18 => 18, thunk_19 => 19,
    thunk_20 => 20, thunk_21 => 21, thunk_22 => 22, thunk_23 => 23,
    thunk_24 => 24, thunk_25 => 25, thunk_26 => 26, thunk_27 => 27,
    thunk_28 => 28, thunk_29 => 29, thunk_30 => 30, thunk_31 => 31,
}
