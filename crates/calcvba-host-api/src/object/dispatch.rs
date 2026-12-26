//! A host object's `IDispatch`, for the COM objects of other programs that are handed one.
//!
//! A cell holding a host object goes to an outside object as `VT_DISPATCH`, and that object may
//! call it at once: `Scripting.Dictionary` reads the default member of what is put into it. The
//! table here is a whole `IDispatch`, so each such call reaches the object's own
//! [`HostObjectServices`](super::HostObjectServices).
//!
//! A host object says no more about its members than whether it has one of a name. So
//! `GetIDsOfNames` numbers each name, of a member or of an argument, once for the thread, and
//! `Invoke` turns the number back into the name. A number not given out here is a member id of the
//! object's own library, and 0 its default member.
use super::{
    DynamicArgument, DynamicMemberCall, DynamicMemberKind as Kind, EarlyMemberCall, HostEnumerator,
    HostObject, add_ref, discard_panic, query_unknown, release,
};
use crate::{TypedContext, TypedFault, native_callback, with_native_callback_context};
use calcvba_runtime::{
    IUnknownVtbl, ObjectRef, RUNTIME_GUID_IUNKNOWN, Variant,
    class_dispatch::{
        current_thread_id, read_dispatch_argument, read_wide_text, same_dispatch_target,
        vba_error_to_hresult, write_back_dispatch_argument, write_excep_info,
    },
    com::{
        DISP_E_BADINDEX, DISP_E_EXCEPTION, DISP_E_MEMBERNOTFOUND, DISP_E_PARAMNOTFOUND,
        DISP_E_UNKNOWNINTERFACE, DISP_E_UNKNOWNNAME, DISPATCH_METHOD, DISPATCH_PROPERTYGET,
        DISPATCH_PROPERTYPUT, DISPATCH_PROPERTYPUTREF, DISPID_NEWENUM, DISPID_PROPERTYPUT,
        DISPID_UNKNOWN, DispParams, E_FAIL, E_INVALIDARG, E_NOTIMPL, E_POINTER, ExcepInfo, Guid,
        HResult, IDispatchVtbl, IID_NULL, RPC_E_WRONG_THREAD, S_OK,
    },
    events::MemberFault,
};
use core::ffi::c_void;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    panic::{AssertUnwindSafe, catch_unwind},
};

const S_FALSE: HResult = 1;
const E_NOINTERFACE: HResult = 0x8000_4002u32 as i32;
const IID_IENUMVARIANT: Guid = Guid::new(0x0002_0404, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
/// The steps a call may take that no running procedure of ours made.
const OUTSIDE_CALL_BUDGET: u64 = u64::MAX;
/// Names are numbered from here, far above the member ids of a library.
const FIRST_NAME: i32 = 0x4D00_0000;

pub(super) static DISPATCH_VTABLE: IDispatchVtbl = IDispatchVtbl {
    unknown: IUnknownVtbl {
        query_interface: query_unknown,
        add_ref,
        release,
    },
    get_type_info_count,
    get_type_info,
    get_ids_of_names,
    invoke,
};

#[derive(Default)]
struct Names {
    numbers: HashMap<String, i32>,
    texts: Vec<String>,
}
thread_local! {
    static NAMES: RefCell<Names> = RefCell::default();
}
fn number_of(name: &str) -> i32 {
    NAMES.with_borrow_mut(|names| {
        let folded = name.to_lowercase();
        if let Some(number) = names.numbers.get(&folded) {
            return *number;
        }
        let number = FIRST_NAME + names.texts.len() as i32;
        names.texts.push(name.to_owned());
        names.numbers.insert(folded, number);
        number
    })
}
fn name_of(number: i32) -> Option<String> {
    let index = usize::try_from(number.checked_sub(FIRST_NAME)?).ok()?;
    NAMES.with_borrow(|names| names.texts.get(index).cloned())
}

/// The object behind an interface pointer, retained for the call: a call may release the caller's
/// own reference.
///
/// # Safety
/// `this` is a live host object, as its table's callers hold it.
unsafe fn receiver(this: *mut c_void) -> Result<HostObject, HResult> {
    if this.is_null() {
        return Err(E_POINTER);
    }
    // SAFETY: inherited; the thread is written once, before the pointer leaves the factory.
    if unsafe { (*this.cast::<super::ObjectStorage>()).thread } != current_thread_id() {
        return Err(RPC_E_WRONG_THREAD);
    }
    // SAFETY: inherited, and this is the thread that made the object.
    Ok(unsafe { HostObject::retain_header(this.cast_const().cast()) })
}

/// Run `call` with the budget of the VBA procedure whose call to the outside object is waiting, or
/// with one of its own where none lends its budget.
fn with_context<R>(call: impl FnOnce(&mut TypedContext) -> R) -> Result<R, TypedFault> {
    if native_callback::waiting() {
        with_native_callback_context(call).map_err(|_| fault(5))
    } else {
        Ok(call(&mut TypedContext {
            remaining_blocks: OUTSIDE_CALL_BUDGET,
        }))
    }
}

fn fault(number: i32) -> TypedFault {
    TypedFault {
        number,
        description: calcvba_runtime::default_error_message(number).into(),
        source: None,
        help_file: None,
        help_context: None,
    }
}

/// No panic of the host may unwind into the caller's code.
fn guarded(call: impl FnOnce() -> HResult) -> HResult {
    catch_unwind(AssertUnwindSafe(call)).unwrap_or_else(|payload| {
        discard_panic(payload);
        E_FAIL
    })
}

unsafe extern "system" fn get_type_info_count(_this: *mut c_void, count: *mut u32) -> HResult {
    if count.is_null() {
        return E_POINTER;
    }
    // SAFETY: the caller's writable cell.
    unsafe { count.write(0) };
    S_OK
}

unsafe extern "system" fn get_type_info(
    _this: *mut c_void,
    _index: u32,
    _lcid: u32,
    info: *mut *mut c_void,
) -> HResult {
    if info.is_null() {
        return E_POINTER;
    }
    // SAFETY: the caller's writable cell.
    unsafe { info.write(core::ptr::null_mut()) };
    DISP_E_BADINDEX
}

unsafe extern "system" fn get_ids_of_names(
    this: *mut c_void,
    riid: *const Guid,
    names: *const *const u16,
    count: u32,
    _lcid: u32,
    dispids: *mut i32,
) -> HResult {
    // SAFETY: a non-null REFIID points at the caller's GUID for the duration of the call.
    if !riid.is_null() && unsafe { riid.read() } != IID_NULL {
        return DISP_E_UNKNOWNINTERFACE;
    }
    if names.is_null() || dispids.is_null() {
        return E_POINTER;
    }
    if count == 0 {
        return E_INVALIDARG;
    }
    guarded(|| {
        // SAFETY: inherited COM call contract.
        let object = match unsafe { receiver(this) } {
            Ok(object) => object,
            Err(status) => return status,
        };
        let mut status = S_OK;
        for index in 0..count as usize {
            // SAFETY: `names` and `dispids` have `count` entries, and each name ends in a zero.
            let name = unsafe { read_wide_text(names.add(index).read()) };
            let number = match name {
                Some(name) if index == 0 && name.eq_ignore_ascii_case("_NewEnum") => DISPID_NEWENUM,
                Some(name) if index > 0 || object.has_member(&name) => number_of(&name),
                _ => {
                    status = DISP_E_UNKNOWNNAME;
                    DISPID_UNKNOWN
                }
            };
            // SAFETY: as above.
            unsafe { dispids.add(index).write(number) };
        }
        status
    })
}

/// What the caller asks for. A value lookup asks for a method or a property at once.
fn kind_of(flags: u16, value: Option<&Variant>) -> Option<Kind> {
    if flags & DISPATCH_PROPERTYGET != 0 {
        Some(Kind::Get)
    } else if flags & DISPATCH_METHOD != 0 {
        Some(Kind::Method)
    } else if flags & DISPATCH_PROPERTYPUTREF != 0
        && (flags & DISPATCH_PROPERTYPUT == 0
            || value.is_some_and(|value| value.as_object_ref().is_some()))
    {
        Some(Kind::Set)
    } else if flags & DISPATCH_PROPERTYPUT != 0 {
        Some(Kind::Let)
    } else {
        None
    }
}

unsafe extern "system" fn invoke(
    this: *mut c_void,
    dispid: i32,
    riid: *const Guid,
    _lcid: u32,
    flags: u16,
    params: *mut c_void,
    result: *mut c_void,
    exception: *mut c_void,
    argument_error: *mut u32,
) -> HResult {
    // SAFETY: a non-null REFIID points at the caller's GUID for the duration of the call.
    if !riid.is_null() && unsafe { riid.read() } != IID_NULL {
        return DISP_E_UNKNOWNINTERFACE;
    }
    if !result.is_null() {
        // SAFETY: the caller's result cell, which it does not expect to be read.
        unsafe { result.cast::<Variant>().write(Variant::empty()) };
    }
    guarded(|| {
        // SAFETY: inherited `IDispatch::Invoke` contract.
        let object = match unsafe { receiver(this) } {
            Ok(object) => object,
            Err(status) => return status,
        };
        // SAFETY: the caller's DISPPARAMS, or none for a call without arguments.
        let params = unsafe { params.cast::<DispParams>().as_ref() }
            .copied()
            .unwrap_or_default();
        // SAFETY: the parameters describe the caller's live cells.
        let (status, position) = match unsafe { call(&object, dispid, flags, &params) } {
            Ok(value) => {
                if result.is_null() {
                    return S_OK;
                }
                // SAFETY: the caller's result cell, emptied above.
                let written = unsafe {
                    calcvba_runtime::automation_record::write_runtime_variant_to_automation_cell(
                        result, &value,
                    )
                };
                return written.map_or_else(|status| status, |()| S_OK);
            }
            Err(Failure::Refused(status, position)) => (status, position),
            Err(Failure::Fault(failure)) => {
                let failure = MemberFault {
                    number: failure.number,
                    description: failure.description.into(),
                    source: failure.source.unwrap_or_default().into(),
                    help_file: failure.help_file.unwrap_or_default().into(),
                    help_context: failure.help_context.unwrap_or(0),
                    compile: false,
                };
                if exception.is_null() {
                    return vba_error_to_hresult(failure.number);
                }
                // SAFETY: the caller's EXCEPINFO, whose texts become the caller's.
                unsafe { write_excep_info(exception.cast::<ExcepInfo>(), &failure) };
                return DISP_E_EXCEPTION;
            }
        };
        if !argument_error.is_null() {
            // SAFETY: the caller's writable cell.
            unsafe { argument_error.write(position) };
        }
        status
    })
}

enum Failure {
    /// The call never reached the member: a status and the place of the argument at fault.
    Refused(HResult, u32),
    Fault(TypedFault),
}

/// # Safety
/// `params` describes live cells of the caller, which stay for the call.
unsafe fn call(
    object: &HostObject,
    dispid: i32,
    flags: u16,
    params: &DispParams,
) -> Result<Variant, Failure> {
    let (count, named) = (params.c_args as usize, params.c_named_args as usize);
    if named > count
        || (count > 0 && params.rgvarg.is_null())
        || (named > 0 && params.rgdispid_named_args.is_null())
    {
        return Err(Failure::Refused(E_POINTER, 0));
    }
    let put = flags & (DISPATCH_PROPERTYPUT | DISPATCH_PROPERTYPUTREF) != 0;
    // The caller's cells, positional ones first and in the order they were written; the cells
    // stand from last to first, with the named ones at the front, the assigned value among them.
    let mut order: Vec<(usize, Option<String>)> =
        (named..count).rev().map(|index| (index, None)).collect();
    let mut value = None;
    for index in 0..named {
        // SAFETY: `named` ids belong to the call.
        let id = unsafe { params.rgdispid_named_args.add(index).read() };
        if id == DISPID_PROPERTYPUT && put {
            value = Some(index);
        } else {
            let name = name_of(id).ok_or(Failure::Refused(DISP_E_PARAMNOTFOUND, index as u32))?;
            order.push((index, Some(name)));
        }
    }
    order.extend(value.map(|index| (index, None)));

    let writes = object.changes_arguments();
    // SAFETY: each index is below `count`.
    let cell = |index: usize| unsafe { params.rgvarg.add(index) };
    let mut values = Vec::with_capacity(count);
    let mut arguments: Vec<DynamicArgument> = Vec::with_capacity(count);
    for (at, (index, name)) in order.iter().enumerate() {
        // SAFETY: a live cell of the caller.
        let read = unsafe { read_dispatch_argument(cell(*index)) };
        values.push(read.map_err(|status| Failure::Refused(status, *index as u32))?);
        // SAFETY: as above.
        let by_ref = writes && unsafe { (*cell(*index)).raw_vt() } & 0x4000 != 0;
        let shares = |(other, (place, _)): (usize, &(usize, Option<String>))| {
            by_ref
                && arguments[other].by_ref
                // SAFETY: as above.
                && unsafe { same_dispatch_target(cell(*place), cell(*index)) }
        };
        let alias = order[..at]
            .iter()
            .enumerate()
            .position(shares)
            .unwrap_or(at);
        arguments.push(DynamicArgument {
            name: name.clone(),
            by_ref,
            alias,
        });
    }
    if dispid == DISPID_NEWENUM && !put {
        return enumerator(object).map_err(Failure::Fault);
    }
    let kind = kind_of(flags, values.last()).ok_or(Failure::Refused(E_INVALIDARG, 0))?;
    let name = name_of(dispid);
    if name.is_none() && dispid < 0 {
        return Err(Failure::Refused(DISP_E_MEMBERNOTFOUND, 0));
    }
    let outcome = with_context(|context| {
        if name.is_some() || dispid == 0 {
            let member = DynamicMemberCall {
                name,
                kind,
                arguments,
            };
            object.invoke_dynamic(&member, &mut values, context)
        } else {
            let member = EarlyMemberCall {
                interface: object.header().iid,
                member_id: dispid,
                vtable_slot: None,
                name: "",
                kind,
                arguments: &arguments,
            };
            object.invoke_early(&member, &mut values, context)
        }
    });
    if writes {
        for ((index, _), value) in order.iter().zip(&values) {
            // SAFETY: a live cell of the caller, and what it refers to.
            let written = unsafe { write_back_dispatch_argument(cell(*index), value) };
            if matches!(outcome, Ok(Ok(_))) {
                written.map_err(|status| Failure::Refused(status, *index as u32))?;
            }
        }
    }
    outcome.and_then(|result| result).map_err(Failure::Fault)
}

/// `IEnumVARIANT`.
#[repr(C)]
struct EnumVariantVtbl {
    unknown: IUnknownVtbl,
    next: unsafe extern "system" fn(*mut c_void, u32, *mut Variant, *mut u32) -> HResult,
    skip: unsafe extern "system" fn(*mut c_void, u32) -> HResult,
    reset: unsafe extern "system" fn(*mut c_void) -> HResult,
    clone: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HResult,
}
/// One walk over a host collection, for an outside caller.
#[repr(C)]
struct Items {
    vtbl: *const EnumVariantVtbl,
    references: Cell<u32>,
    thread: u64,
    walk: RefCell<HostEnumerator>,
    _collection: HostObject,
}
static ITEMS_VTABLE: EnumVariantVtbl = EnumVariantVtbl {
    unknown: IUnknownVtbl {
        query_interface: items_query,
        add_ref: items_add_ref,
        release: items_release,
    },
    next: items_next,
    skip: items_skip,
    reset: items_reset,
    clone: items_clone,
};

fn enumerator(object: &HostObject) -> Result<Variant, TypedFault> {
    let walk = with_context(|context| {
        object.enumerator(context).map_err(|number| {
            crate::take_typed_fault(context, number).unwrap_or_else(|| fault(number))
        })
    })??;
    let items = Box::new(Items {
        vtbl: &ITEMS_VTABLE,
        references: Cell::new(1),
        thread: current_thread_id(),
        walk: RefCell::new(walk),
        _collection: object.clone(),
    });
    // SAFETY: a whole COM object with the one reference it was made with.
    unsafe { ObjectRef::from_raw_iunknown_owned(Box::into_raw(items).cast()) }
        .map(Variant::from_unknown_ref)
        .ok_or_else(|| fault(7))
}

unsafe extern "system" fn items_query(
    this: *mut c_void,
    riid: *const Guid,
    output: *mut *mut c_void,
) -> HResult {
    if output.is_null() || riid.is_null() {
        return E_POINTER;
    }
    // SAFETY: the caller's GUID and writable cell, and a live object it holds.
    unsafe {
        let wanted = riid.read();
        if wanted != RUNTIME_GUID_IUNKNOWN && wanted != IID_IENUMVARIANT {
            output.write(core::ptr::null_mut());
            return E_NOINTERFACE;
        }
        items_add_ref(this);
        output.write(this);
    }
    S_OK
}
unsafe extern "system" fn items_add_ref(this: *mut c_void) -> u32 {
    // SAFETY: the caller holds a reference.
    let references = unsafe { &(*this.cast::<Items>()).references };
    references.set(references.get() + 1);
    references.get()
}
unsafe extern "system" fn items_release(this: *mut c_void) -> u32 {
    // SAFETY: the caller gives back a reference it holds.
    let references = unsafe { &(*this.cast::<Items>()).references };
    let left = references.get() - 1;
    references.set(left);
    if left == 0 {
        // SAFETY: that was the last one, and `enumerator` made the box.
        let items = unsafe { Box::from_raw(this.cast::<Items>()) };
        if let Err(payload) = catch_unwind(AssertUnwindSafe(|| drop(items))) {
            discard_panic(payload);
        }
    }
    left
}
/// The next item, or `None` past the last.
///
/// # Safety
/// `this` is a live [`Items`].
unsafe fn items_step(this: *mut c_void) -> Result<Option<Variant>, HResult> {
    // SAFETY: inherited.
    let items = unsafe { &*this.cast::<Items>() };
    if items.thread != current_thread_id() {
        return Err(RPC_E_WRONG_THREAD);
    }
    let mut walk = items.walk.try_borrow_mut().map_err(|_| E_FAIL)?;
    with_context(|context| walk.advance(context))
        .unwrap_or_else(|failure| Err(failure.number))
        .map(|item| item.map(Variant::from))
        .map_err(vba_error_to_hresult)
}
unsafe extern "system" fn items_next(
    this: *mut c_void,
    count: u32,
    output: *mut Variant,
    fetched: *mut u32,
) -> HResult {
    if output.is_null() || (fetched.is_null() && count != 1) {
        return E_POINTER;
    }
    guarded(|| {
        let mut given = 0;
        let mut status = S_OK;
        while given < count {
            // SAFETY: a live enumerator, and `count` cells of the caller to fill.
            match unsafe { items_step(this) } {
                Ok(Some(item)) => {
                    // SAFETY: as above.
                    unsafe { output.add(given as usize).write(item) };
                    given += 1;
                }
                Ok(None) => {
                    status = S_FALSE;
                    break;
                }
                Err(failure) => {
                    status = failure;
                    break;
                }
            }
        }
        if !fetched.is_null() {
            // SAFETY: the caller's writable cell.
            unsafe { fetched.write(given) };
        }
        status
    })
}
unsafe extern "system" fn items_skip(this: *mut c_void, count: u32) -> HResult {
    guarded(|| {
        for _ in 0..count {
            // SAFETY: a live enumerator.
            match unsafe { items_step(this) } {
                Ok(Some(_)) => {}
                Ok(None) => return S_FALSE,
                Err(status) => return status,
            }
        }
        S_OK
    })
}
/// A host walk goes forward once. An outside caller asks the collection for another.
unsafe extern "system" fn items_reset(_this: *mut c_void) -> HResult {
    E_NOTIMPL
}
unsafe extern "system" fn items_clone(_this: *mut c_void, output: *mut *mut c_void) -> HResult {
    if output.is_null() {
        return E_POINTER;
    }
    // SAFETY: the caller's writable cell.
    unsafe { output.write(core::ptr::null_mut()) };
    E_NOTIMPL
}

#[cfg(test)]
mod tests;
