//! Linux host services for native VBA code and its portable value operations.
use super::execution::Frame;
pub(super) use super::values::{read, write};
use calcvba_com::late_dispatch::Enumerator;
use calcvba_hal::{HalProfileId, HostPolicy, HostServices, adapters::builder::HostBuilder};
use calcvba_host_api::TypedContext;
use calcvba_rt_abi::{ExecState, native_export::Context};
use calcvba_runtime::{ObjectRef, ObjectRefExt, Variant, safe_array::SafeArray};
use std::{ffi::c_void, ptr, sync::Arc};

pub(super) struct Runtime {
    pub(super) exec: Box<ExecState<'static>>,
    _host: Arc<dyn HostServices>,
    pub(super) frames: Vec<Frame>,
    iterators: std::collections::HashMap<usize, NativeIterator>,
    pub(super) members: super::members::Calls,
    pub(super) classes: super::classes::Classes,
    pub(super) param_arrays: super::parameters::Arrays,
    /// The run is ending with `End`: the objects it destroys get no Class_Terminate (the End
    /// statement page). The export wrapper's reset drops this runtime, and the flag with it.
    pub(super) ending: bool,
}

impl Runtime {
    pub(super) fn end_frame(&mut self, depth: u32) {
        self.param_arrays.retain(|_, aliases| aliases.depth < depth);
    }
}

pub(super) unsafe fn runtime(context: *mut Context) -> *mut Runtime {
    // SAFETY: this context and the allocated Runtime stay on the owning thread.
    unsafe {
        if (*context).services.is_null() {
            let host = HostBuilder::new()
                .profile(HalProfileId::Linux)
                .policy(HostPolicy {
                    standard_streams: true,
                    ..HostPolicy::native()
                })
                .build();
            // The Arc allocation stays alive until after the borrowing exec is dropped.
            let mut exec = Box::new(ExecState::new(&*Arc::as_ptr(&host)));
            if !(*context).error_source.is_null() {
                exec.default_error_source = String::from_utf8_lossy(std::slice::from_raw_parts(
                    (*context).error_source,
                    (*context).error_source_len,
                ))
                .into_owned();
            }
            let runtime = Runtime {
                exec,
                _host: host,
                frames: Vec::new(),
                iterators: Default::default(),
                members: Default::default(),
                classes: Default::default(),
                param_arrays: Default::default(),
                ending: false,
            };
            (*context).services = Box::into_raw(Box::new(runtime)).cast();
        }
        (*context).services.cast()
    }
}

pub(super) unsafe fn shutdown(context: *mut Context) {
    // SAFETY: generated shutdown checked thread ownership and active depth.
    unsafe {
        let state = std::mem::replace(&mut (*context).services, ptr::null_mut());
        if !state.is_null() {
            drop(Box::from_raw(state.cast::<Runtime>()));
        }
    }
}

pub(super) unsafe fn host(context: *mut Context) -> Arc<dyn HostServices> {
    // SAFETY: only the owning thread can access services.
    unsafe { (*runtime(context))._host.clone() }
}

pub(super) unsafe fn foreign_type_matches(
    context: *mut Context,
    object: ObjectRef,
    name: &str,
    iid: Option<[u8; 16]>,
) -> Result<bool, i32> {
    // SAFETY: only the owning thread can access services.
    let host = unsafe { host(context) };
    calcvba_rt_abi::object_types::matches_type(host.as_ref(), &object, name, iid)
        .map_err(|fault| fault.code)
}

enum NativeIterator {
    Values(Vec<Variant>, usize),
    /// A locked array variable: each step reads the element as it is then.
    Array(*mut c_void, usize, usize),
    Foreign(Enumerator),
}

impl Drop for NativeIterator {
    fn drop(&mut self) {
        if let Self::Array(array, _, _) = self {
            // SAFETY: an Array entry owns one lock on this exact descriptor.
            unsafe { calcvba_runtime::safe_array::unlock_raw(*array) };
        }
    }
}

/// The SAFEARRAY descriptor an array-typed or Variant cell holds, if it holds an array.
unsafe fn array_of(cell: *const u8, kind: u32) -> Option<*mut c_void> {
    // SAFETY: the caller retains an initialized cell of this kind.
    unsafe {
        if kind == 12 {
            let tag = cell.cast::<u16>().read();
            (tag & 0x2000 != 0).then(|| cell.add(8).cast::<*mut c_void>().read())
        } else if kind & 0x2000 != 0 {
            Some(cell.cast::<*mut c_void>().read())
        } else {
            None
        }
    }
}

/// # Safety
/// key is a unique native iterator-cell address in the active frame; input
/// retains an initialized native cell of kind for the synchronous call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_iter_init(
    context: *mut Context,
    key: usize,
    input: *const u8,
    kind: u32,
) -> i32 {
    super::values::boundary(|| {
        // SAFETY: materialize the source before borrowing iterator state.
        unsafe {
            let variable = kind & 0x1000_0000 != 0;
            let kind = kind & !0x1000_0000;
            if kind == 12 && input.cast::<u16>().read() & 0x4000 != 0 {
                return Err(13);
            }
            let iterator = if variable && let Some(array) = array_of(input, kind) {
                let view = SafeArray::borrow_raw(array, None).ok_or(13)?;
                if matches!(view.element_vartype(), 0 | 14 | 36) {
                    return Err(13);
                }
                let count = view.len();
                calcvba_runtime::safe_array::lock_raw(array);
                NativeIterator::Array(array, count, 0)
            } else {
                let source = read(context, input, kind)?;
                if let Some(array) = source.as_safearray() {
                    NativeIterator::Values(array.enumeration_elements().unwrap_or_default(), 0)
                } else if let Some(object) = source.as_object_ref() {
                    if let Some(values) = object.native_collection_snapshot() {
                        NativeIterator::Values(values, 0)
                    } else if let Some(enumerator) =
                        super::members::own_enumerator(context, &object)
                    {
                        NativeIterator::Foreign(enumerator?)
                    } else {
                        let values = (*runtime(context))
                            ._host
                            .com()
                            .enumerate_object(object)
                            .map_err(|error| error.host_error_code.unwrap_or(13))?;
                        NativeIterator::Values(values, 0)
                    }
                } else {
                    return Err(13);
                }
            };
            (*runtime(context)).iterators.insert(key, iterator);
            Ok(())
        }
    })
}

/// # Safety
/// key belongs to this frame; item and has_value are initialized writable cells.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_iter_next(
    context: *mut Context,
    key: usize,
    item: *mut u8,
    kind: u32,
    has_value: *mut i16,
) -> i32 {
    super::values::boundary(|| {
        // SAFETY: the element is cloned before the item cell is written.
        unsafe {
            // A foreign Next can reenter VBA. Keep its iterator outside the map during the call.
            let mut iterator = (*runtime(context)).iterators.remove(&key).ok_or(5)?;
            let next = match &mut iterator {
                NativeIterator::Values(values, index) => {
                    let value = values.get(*index).cloned();
                    *index += usize::from(value.is_some());
                    value
                }
                NativeIterator::Array(array, count, index) => {
                    if *index >= *count {
                        None
                    } else {
                        let view = SafeArray::borrow_raw(*array, None).ok_or(13)?;
                        let value = view.variant_element(*index).map_err(|_| 13)?;
                        *index += 1;
                        Some(value)
                    }
                }
                NativeIterator::Foreign(enumerator) => enumerator
                    .next_item(&mut *context.cast::<TypedContext>())
                    .map_err(|fault| {
                        super::execution::typed_fault(context, fault)
                            .err()
                            .unwrap_or(5)
                    })?,
            };
            if let Some(value) = next {
                let result = write(context, item, kind, &value);
                if result.is_ok() || !matches!(iterator, NativeIterator::Foreign(_)) {
                    (*runtime(context)).iterators.insert(key, iterator);
                }
                result?;
                has_value.write(-1);
            } else {
                has_value.write(0);
            }
            Ok(())
        }
    })
}

/// # Safety
/// context and key belong to the exiting native frame on the owning thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_iter_clear(context: *mut Context, key: usize) -> i32 {
    super::values::boundary(|| {
        // SAFETY: release only the iterator owned by this exact frame cell.
        unsafe {
            if !(*context).services.is_null() {
                (*runtime(context)).iterators.remove(&key);
            }
        }
        Ok(())
    })
}

/// # Safety
/// The native activation owns context. For pop, out is a writable block index;
/// push records only a compiler-validated return block in the current frame.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_gosub(
    context: *mut Context,
    pop: u32,
    value: u32,
    out: *mut u32,
) -> i32 {
    super::values::boundary(|| {
        // SAFETY: no callback occurs while the active frame is borrowed.
        unsafe {
            let stack = &mut (*runtime(context)).frames.last_mut().ok_or(5)?.3;
            if pop == 0 {
                if stack.len() >= calcvba_rt_abi::stack_budget::GOSUB_LIMIT {
                    return Err(28);
                }
                stack.try_reserve(1).map_err(|_| 7)?;
                stack.push(value);
            } else {
                out.write(stack.pop().ok_or(3)?);
            }
            Ok(())
        }
    })
}

/// # Safety
/// Source retains an initialized native cell; intent and target are compiler IDs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_validate_assignment(
    context: *mut Context,
    source: *const u8,
    kind: u32,
    intent: u32,
    target: u32,
) -> i32 {
    super::values::boundary(|| {
        let variant_source = intent & 0x100 != 0;
        let intent = intent & 0xff;
        if kind == 36 {
            return if intent == 2 || target == 2 {
                Err(424)
            } else {
                Ok(())
            };
        }
        // SAFETY: the compiled caller retains source through this value read.
        let value = unsafe { read(context, source, kind)? };
        let object = value.vtype() == calcvba_runtime::VarType::Object;
        match (intent, target, object) {
            (2, _, false) => Err(if variant_source { 13 } else { 424 }),
            (1, 2, false) => Err(424),
            (1, 2, true) => Err(91),
            (1, 1, true) if value.as_object_ref().is_none() => Err(91),
            _ => Ok(()),
        }
    })
}

/// # Safety
/// cell is initialized native storage of kind, retained by the calling VBA frame.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_array_erase(_context: *mut Context, cell: *mut u8, kind: u32) -> i32 {
    super::values::boundary(|| {
        // SAFETY: the cell owns its descriptor. A fixed array keeps that allocation
        // while every element is reset to its typed default.
        unsafe {
            if kind == 12 && cell.cast::<u16>().read() & 0x4000 != 0 {
                return Err(13);
            }
            let Some(array) = array_of(cell, kind) else {
                let status = super::values::cvb_value_clear(cell, kind);
                return if status == 0 { Ok(()) } else { Err(status) };
            };
            if calcvba_runtime::safe_array::is_locked_raw(array) {
                return Err(10);
            }
            let fixed = SafeArray::borrow_raw(array, None).filter(|view| view.is_fixed_size());
            let Some(mut view) = fixed else {
                let status = super::values::cvb_value_clear(cell, kind);
                return if status == 0 { Ok(()) } else { Err(status) };
            };
            let element = view.element_vartype();
            let default = match element {
                8 => Variant::from_string(""),
                9 | 13 => Variant::nothing(),
                12 => Variant::empty(),
                _ => {
                    let mut bytes = Variant::empty().to_wire_bytes();
                    bytes[..2].copy_from_slice(&element.to_le_bytes());
                    Variant::from_wire_bytes(bytes).map_err(|_| 13)?
                }
            };
            for index in 0..view.len() {
                view.set_variant_element(index, &default).map_err(|_| 13)?;
            }
            Ok(())
        }
    })
}

/// # Safety
/// Name is compiler-retained UTF-8, and out is an initialized Object cell on
/// the image's owning thread. Activation occurs only while the cell is Nothing.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_com_ensure(
    context: *mut Context,
    name: *const u8,
    len: usize,
    out: *mut u8,
) -> i32 {
    super::values::boundary(|| {
        // SAFETY: all runtime borrows end before activation can reenter VBA.
        unsafe {
            if out.cast::<usize>().read() != 0 {
                return Ok(());
            }
            let name = std::str::from_utf8_unchecked(std::slice::from_raw_parts(name, len));
            let input = Variant::from_string(name);
            let mut result = Variant::empty();
            let native = calcvba_bundle::NativeImplId::ALL
                .iter()
                .position(|id| *id == calcvba_bundle::NativeImplId::CreateObject)
                .ok_or(5)? as u32;
            let state = &raw mut *(*runtime(context)).exec;
            let status = calcvba_rt_abi::rt_lib_invoke_with_policy(
                calcvba_rt_abi::exec_state_as_raw(&mut *state),
                native,
                &input,
                1,
                0,
                &mut result,
            );
            super::execution::finish(context, status)?;
            write(context, out, 9, &result)
        }
    })
}
