//! The contract, signature and result of a synchronous AddressOf call.

use calcvba_bundle::ExternalCallDescriptor;
use calcvba_hal::HostPolicy;
use calcvba_ir::{CalcFunc, CalcTy};
use calcvba_runtime::{
    CallbackExecutor, CallbackRegistration, CallbackSignature, CallbackThunkError, CallbackType,
    Variant, register_callback_with_signature,
};
use std::ptr::NonNull;

/// Whether callbacks have the native types of their procedure, and a contract of the host for each.
pub const TYPED_THUNKS: bool = cfg!(any(
    all(target_os = "linux", target_arch = "x86_64"),
    target_os = "macos"
));

pub fn is_synchronous(
    policy: &HostPolicy,
    descriptor: &ExternalCallDescriptor,
    parameter: usize,
) -> bool {
    if TYPED_THUNKS && policy.any_native_callback {
        return true;
    }
    if descriptor.ordinal_alias {
        return false;
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if TYPED_THUNKS {
        let Some(library) = policy.native_library(&descriptor.library) else {
            return false;
        };
        return library.is_absolute()
            && policy.synchronous_native_callbacks.contains(&(
                library,
                descriptor.alias.clone(),
                parameter,
            ));
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let _ = policy;
    parameter == 0
        && (descriptor.library.eq_ignore_ascii_case("user32")
            || descriptor.library.eq_ignore_ascii_case("user32.dll"))
        && ["CallWindowProcW", "CallWindowProcA", "CallWindowProc"]
            .iter()
            .any(|name| descriptor.alias.eq_ignore_ascii_case(name))
}

/// One native call owns its registrations and executor. A nested call has its own executor
/// and cannot reuse a thunk for a procedure number from the enclosing call.
pub struct ScopedCallbacks<T> {
    registrations: Vec<CallbackRegistration>,
    /// A leaked box, freed in `Drop`. A `Box` would claim sole access again each time
    /// this value moves, while the registrations hold the same pointer.
    executor: NonNull<T>,
    owned: core::marker::PhantomData<T>,
}

impl<T> Drop for ScopedCallbacks<T> {
    fn drop(&mut self) {
        // First, so that no native caller can reach the executor any more.
        self.registrations.clear();
        // SAFETY: `new` made this box, and nothing else frees it.
        drop(unsafe { Box::from_raw(self.executor.as_ptr()) });
    }
}

impl<T: CallbackExecutor> ScopedCallbacks<T> {
    pub fn new(executor: T) -> Self {
        Self {
            registrations: Vec::new(),
            executor: NonNull::from(Box::leak(Box::new(executor))),
            owned: core::marker::PhantomData,
        }
    }

    pub fn executor_mut(&mut self) -> &mut T {
        // SAFETY: the owned box; the borrow of `self` keeps other access out, and no native
        // call runs meanwhile.
        unsafe { self.executor.as_mut() }
    }

    /// # Safety
    /// The native caller must use the matching signature and finish all calls to this address
    /// before the registrations are dropped. The executor's engine state must stay live.
    pub unsafe fn register(
        &mut self,
        proc: usize,
        signature: Option<&CallbackSignature>,
    ) -> Result<Variant, CallbackThunkError> {
        let executor = self.executor;
        // SAFETY: the executor's box outlives the registrations, and the caller supplies the
        // native call's lifetime and ABI contract.
        let registration = unsafe {
            register_callback_with_signature(executor.as_ptr() as usize, proc, executor, signature)?
        };
        let address = registration.address();
        self.registrations.push(registration);
        Ok(Variant::from_i64(address as i64))
    }
}

pub struct CallbackOutcome<E> {
    pub failure: Option<E>,
}

impl<E> Default for CallbackOutcome<E> {
    fn default() -> Self {
        Self { failure: None }
    }
}

impl<E> CallbackOutcome<E> {
    pub fn invoke(&mut self, call: impl FnOnce() -> Result<Variant, E>) -> isize {
        if self.failure.is_some() {
            return 0;
        }
        match call() {
            Ok(value) => callback_result(&value),
            Err(error) => {
                self.failure = Some(error);
                0
            }
        }
    }
}

pub fn argument(raw: isize, ty: &CalcTy) -> Variant {
    match ty {
        CalcTy::Byte => Variant::from_u8(raw as u8),
        CalcTy::Integer => Variant::from_i16(raw as i16),
        CalcTy::Long => Variant::from_i32(raw as i32),
        CalcTy::LongLong => Variant::from_i64(raw as i64),
        CalcTy::Bool => Variant::from_bool(raw as i16 != 0),
        _ => Variant::from_i64(raw as i64),
    }
}

fn callback_result(value: &Variant) -> isize {
    if let Some(value) = value.as_i64() {
        value as isize
    } else if let Some(value) = value.as_i32() {
        value as isize
    } else if let Some(value) = value.as_i16() {
        value as isize
    } else if let Some(value) = value.as_u8() {
        value as isize
    } else if let Some(value) = value.as_bool() {
        if value { -1 } else { 0 }
    } else {
        0
    }
}

fn integer_type(ty: &CalcTy) -> Option<CallbackType> {
    Some(match ty {
        CalcTy::Byte => CallbackType::Byte,
        CalcTy::Bool | CalcTy::Integer => CallbackType::Integer,
        CalcTy::Long => CallbackType::Long,
        CalcTy::LongLong => CallbackType::LongLong,
        _ => return None,
    })
}

/// Lower a callback's ByVal integer-based parameters and result to native ABI types.
pub fn signature(func: &CalcFunc) -> Option<CallbackSignature> {
    let arguments = func
        .locals
        .get(..func.param_count)?
        .iter()
        .map(|local| {
            let param = local.param.as_ref()?;
            if param.by_ref || param.variadic {
                return None;
            }
            integer_type(&local.ty)
        })
        .collect::<Option<_>>()?;
    let result = match func.return_local {
        Some(local) => Some(integer_type(&func.locals.get(local.0)?.ty)?),
        None => None,
    };
    Some(CallbackSignature { arguments, result })
}
