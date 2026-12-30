//! A synchronous `AddressOf` entry using the procedure's native integer ABI.

use super::{CallbackSignature, CallbackThunkError, CallbackType, invoke_slot};
use core::{ffi::c_void, ptr::NonNull};
use libffi::{low, middle::Cif, raw};
use std::thread::{self, ThreadId};

struct Context {
    slot: usize,
    thread: ThreadId,
    signature: CallbackSignature,
}

pub(super) struct Thunk {
    allocation: NonNull<raw::ffi_closure>,
    cif: Box<Cif>,
    context: Box<Context>,
    address: low::CodePtr,
}

impl Thunk {
    pub(super) fn new(
        slot: usize,
        signature: &CallbackSignature,
    ) -> Result<Self, CallbackThunkError> {
        let cif = Cif::try_new(
            signature.arguments.iter().copied().map(CallbackType::ffi),
            signature
                .result
                .map_or_else(libffi::middle::Type::void, CallbackType::ffi),
        )
        .map_err(|_| CallbackThunkError::UnsupportedSignature)?;
        let (allocation, address) =
            low::try_closure_alloc().ok_or(CallbackThunkError::Exhausted)?;
        let mut thunk = Self {
            allocation: NonNull::new(allocation).ok_or(CallbackThunkError::Exhausted)?,
            cif: Box::new(cif),
            context: Box::new(Context {
                slot,
                thread: thread::current().id(),
                signature: signature.clone(),
            }),
            address,
        };
        // SAFETY: the CIF and its user data stay in their boxes until the closure is freed.
        let status = unsafe {
            raw::ffi_prep_closure_loc(
                thunk.allocation.as_ptr(),
                thunk.cif.as_raw_ptr(),
                Some(callback),
                (&raw mut *thunk.context).cast(),
                thunk.address.0,
            )
        };
        if status != raw::ffi_status_FFI_OK {
            return Err(CallbackThunkError::UnsupportedSignature);
        }
        Ok(thunk)
    }

    pub(super) fn address(&self) -> usize {
        self.address.0.expose_provenance()
    }
}

impl Drop for Thunk {
    fn drop(&mut self) {
        // SAFETY: this thunk owns the allocation; its synchronous caller has returned.
        unsafe { low::closure_free(self.allocation.as_ptr()) };
    }
}

impl CallbackType {
    fn ffi(self) -> libffi::middle::Type {
        use libffi::middle::Type;
        match self {
            Self::Byte => Type::u8(),
            Self::Integer => Type::i16(),
            Self::Long => Type::i32(),
            Self::LongLong => Type::i64(),
        }
    }

    unsafe fn read(self, argument: *mut c_void) -> isize {
        // SAFETY: libffi gives an aligned argument cell of this CIF type.
        unsafe {
            match self {
                Self::Byte => isize::from(argument.cast::<u8>().read()),
                Self::Integer => isize::from(argument.cast::<i16>().read()),
                Self::Long => argument.cast::<i32>().read() as isize,
                Self::LongLong => argument.cast::<i64>().read() as isize,
            }
        }
    }

    unsafe fn write(self, result: *mut c_void, value: isize) {
        // SAFETY: libffi gives writable result storage of a whole register: a closure writes a
        // narrower integer widened to `ffi_arg` (unsigned) or `ffi_sarg` (signed).
        unsafe {
            match self {
                Self::Byte => result
                    .cast::<raw::ffi_arg>()
                    .write(raw::ffi_arg::from(value as u8)),
                Self::Integer => result
                    .cast::<raw::ffi_sarg>()
                    .write(raw::ffi_sarg::from(value as i16)),
                Self::Long => result
                    .cast::<raw::ffi_sarg>()
                    .write(raw::ffi_sarg::from(value as i32)),
                Self::LongLong => result.cast::<i64>().write(value as i64),
            }
        }
    }
}

unsafe extern "C" fn callback(
    _cif: *mut raw::ffi_cif,
    result: *mut c_void,
    arguments: *mut *mut c_void,
    userdata: *mut c_void,
) {
    // SAFETY: this closure owns an immutable, live Context throughout its invocation.
    let context = unsafe { &*userdata.cast::<Context>() };
    let value = if context.thread == thread::current().id() {
        let arguments: Vec<_> = context
            .signature
            .arguments
            .iter()
            .enumerate()
            .map(|(index, ty)| {
                // SAFETY: the CIF has this argument count and each cell has its declared type.
                unsafe { ty.read(arguments.add(index).read()) }
            })
            .collect();
        invoke_slot(context.slot, &arguments)
    } else {
        0
    };
    if let Some(ty) = context.signature.result {
        // SAFETY: the CIF declares a result of this type.
        unsafe { ty.write(result, value) };
    }
}
