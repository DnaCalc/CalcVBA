//! A late-bound call on a foreign object's own `IDispatch` where there is no system COM.
//!
//! A compiled image that a COM client calls in process (an in-process server on Linux) is
//! handed that client's objects and calls them as VBA calls any `Object`: one
//! `GetIDsOfNames` for the member and the named arguments, then one `Invoke`. The call is
//! built from the runtime cell, which is the Automation `VARIANT`, exactly as
//! `typed_slots::native_values::dynamic` builds it on Windows: a by-value argument is a bit
//! copy the callee must not clear, a ByRef argument is `VT_BYREF | VT_VARIANT` to a cell of
//! the call, a property put names its value `DISPID_PROPERTYPUT`, and a value lookup asks
//! for a method or a property in the one `Invoke`. What the callee leaves in the result and
//! in the ByRef cells moves into the runtime.
use calcvba_host_api::{
    HostObject, TypedContext, TypedFault,
    object::{DynamicMemberCall, DynamicMemberKind as Kind},
};
use calcvba_runtime::{
    ObjectRef, ObjectRefExt, VarType, Variant, WIRE_SIZE,
    bstr::BStr,
    com::{
        DISP_E_UNKNOWNNAME, DISPID_NEWENUM, DISPID_PROPERTYPUT, DISPID_VALUE, DispParams,
        ExcepInfo, Guid, HResult, IDispatchVtbl, IID_IDISPATCH, IID_NULL, IUnknownVtbl,
    },
};
use core::{ffi::c_void, mem::ManuallyDrop};

/// The locale VBA passes to `GetIDsOfNames` and `Invoke` (`LOCALE_USER_DEFAULT`).
const LOCALE_USER_DEFAULT: u32 = 0x0400;
const DISPATCH_METHOD: u16 = 1;
const DISPATCH_PROPERTYGET: u16 = 2;
const DISPATCH_PROPERTYPUT: u16 = 4;
const DISPATCH_PROPERTYPUTREF: u16 = 8;
const VT_BSTR: u16 = 0x0008;
const VT_VARIANT: u16 = 0x000C;
const VT_RECORD: u16 = 0x0024;
const VT_ARRAY: u16 = 0x2000;
const VT_BYREF: u16 = 0x4000;
const IID_IENUMVARIANT: Guid = Guid::new(0x0002_0404, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);

/// `IEnumVARIANT`.
#[repr(C)]
struct EnumVariantVtbl {
    unknown: IUnknownVtbl,
    next: unsafe extern "system" fn(
        this: *mut c_void,
        count: u32,
        items: *mut Variant,
        fetched: *mut u32,
    ) -> HResult,
    skip: unsafe extern "system" fn(this: *mut c_void, count: u32) -> HResult,
    reset: unsafe extern "system" fn(this: *mut c_void) -> HResult,
    clone: unsafe extern "system" fn(this: *mut c_void, out: *mut *mut c_void) -> HResult,
}

/// One `VARIANTARG` of the call.
#[repr(C, align(8))]
#[derive(Clone, Copy)]
struct Argument([u8; WIRE_SIZE]);

fn fault(number: i32) -> TypedFault {
    TypedFault {
        number,
        description: calcvba_runtime::default_error_message(number).into(),
        source: None,
        help_file: None,
        help_context: None,
    }
}

/// Whether `value` goes to a foreign callee as the cell it is: no cell only the engine
/// reads (a record without its `IRecordInfo`, a procedure reference), and every object in
/// it, at the top or in an array, a COM object with its own interfaces.
fn crosses(value: &Variant) -> bool {
    let tag = value.raw_vt();
    if tag == VarType::ProcRef as u16 || tag & 0x0FFF == VarType::Record as u16 {
        return false;
    }
    if value.vtype() == VarType::Object {
        return value.as_object_ref().is_none_or(|object| {
            object.is_nothing_placeholder()
                || HostObject::from_object_ref(&object).map_or_else(
                    || object.has_dual_dispatch_vtable() || !object.is_compat_object(),
                    |host| host.answers_members(),
                )
        });
    }
    match value.try_as_safearray() {
        Ok(Some(array)) if matches!(array.element_vartype(), 0x09 | 0x0C | 0x0D) => array
            .variant_elements()
            .is_none_or(|elements| elements.iter().all(crosses)),
        _ => true,
    }
}

/// The bits of a cell that say what it holds: its tag and its value or pointer.
fn bits(cell: &Variant) -> (u16, [u16; 3], [u8; 8]) {
    let core = cell.core();
    (
        core.raw_vt(),
        [core.reserved1(), core.reserved2(), core.reserved3()],
        core.data_bytes(),
    )
}

/// What a callee left in `cell`, moved into the runtime. A cell VBA does not take is
/// cleared and is error 458 (13 for a record).
///
/// # Safety
/// `cell` is an initialised `VARIANT` this call owns; the caller does not drop it afterwards.
unsafe fn adopt(cell: *mut Variant) -> Result<Variant, TypedFault> {
    // SAFETY: the cell is owned here and laid out as the runtime cell.
    match unsafe { Variant::adopt_automation_cell(cell.cast_const().cast()) } {
        Ok(value) => Ok(value),
        Err(vt) => {
            // SAFETY: still owned here; clearing releases what it holds.
            unsafe { calcvba_runtime::oleaut::variant_clear(cell.cast()) };
            Err(fault(i32::from(Variant::adoption_error_number(vt))))
        }
    }
}

/// An owned BSTR of an `EXCEPINFO`, taken once.
///
/// # Safety
/// `text` is null or a BSTR the callee handed over.
unsafe fn take(text: &mut *mut u16) -> Option<String> {
    let raw = core::mem::replace(text, core::ptr::null_mut());
    // SAFETY: the callee transferred this BSTR to the caller's EXCEPINFO.
    (!raw.is_null()).then(|| unsafe { BStr::from_raw_bstr(raw) }.to_string())
}

/// The interface `iid` of `object`, with the one reference `QueryInterface` gave. Error 438
/// when the object has none.
///
/// # Safety
/// `object` is a live COM object of this thread.
unsafe fn interface(object: &ObjectRef, iid: &Guid) -> Result<ObjectRef, TypedFault> {
    let mut pointer = core::ptr::null_mut();
    // SAFETY: a live object; QueryInterface is the first entry of every COM interface.
    let status = unsafe {
        ((*object.vtbl()).query_interface)(object.raw_iunknown().cast(), iid, &mut pointer)
    };
    if status < 0 || pointer.is_null() {
        return Err(fault(438));
    }
    // SAFETY: the reference QueryInterface added.
    unsafe { ObjectRef::from_raw_iunknown_owned(pointer.cast()) }.ok_or_else(|| fault(438))
}

/// One `Invoke` of member `dispid`: its result moved into the runtime, or its failure as the
/// VBA error it is, with the callee's own source and description.
///
/// # Safety
/// `dispatch` is a live `IDispatch` of this thread; `parameters` holds initialised cells that
/// outlive the call.
unsafe fn invoke_id(
    dispatch: &ObjectRef,
    dispid: i32,
    flags: u16,
    parameters: &mut DispParams,
    context: &mut TypedContext,
) -> Result<Variant, TypedFault> {
    let receiver = dispatch.raw_iunknown().cast::<c_void>();
    // SAFETY: an IDispatch pointer starts with the address of its seven-entry table.
    let table = unsafe { &*receiver.cast::<*const IDispatchVtbl>().read() };
    let mut output = ManuallyDrop::new(Variant::empty());
    let mut exception = ExcepInfo::default();
    let mut argument_error = u32::MAX;
    // The callee may call back into this thread's VBA while the call waits.
    let status = calcvba_host_api::with_native_call(context, || {
        // SAFETY: inherited, and an empty result cell the callee fills.
        unsafe {
            (table.invoke)(
                receiver,
                dispid,
                &IID_NULL,
                LOCALE_USER_DEFAULT,
                flags,
                core::ptr::from_mut(parameters).cast(),
                (&raw mut *output).cast(),
                (&raw mut exception).cast(),
                &mut argument_error,
            )
        }
    });
    if let Some(fill) = exception.pfn_deferred_fill_in {
        // SAFETY: the callee's own deferred fill of the EXCEPINFO it was given, called once.
        unsafe { fill(&mut exception) };
    }
    // SAFETY: each BSTR of the EXCEPINFO is the caller's, taken once.
    let (description, source, help_file) = unsafe {
        (
            take(&mut exception.bstr_description),
            take(&mut exception.bstr_source),
            take(&mut exception.bstr_help_file),
        )
    };
    if status >= 0 {
        // SAFETY: a successful Invoke hands the result cell over.
        return unsafe { adopt(&raw mut *output) };
    }
    // SAFETY: the result cell is still this call's; a failed callee leaves it empty.
    unsafe { calcvba_runtime::oleaut::variant_clear((&raw mut *output).cast()) };
    let mut failure = fault(crate::hresult::vba_number_from_dispatch_codes(
        Some(status as u32),
        Some(exception.scode),
        Some(exception.w_code),
    ));
    if let Some(description) = description {
        failure.description = description;
    }
    failure.source = source;
    failure.help_file = help_file;
    failure.help_context =
        (exception.dw_help_context != 0).then_some(exception.dw_help_context as i32);
    Err(failure)
}

/// A foreign object's `IEnumVARIANT`, retained on the owning VBA thread.
pub struct Enumerator(ObjectRef);

impl Enumerator {
    /// Ask `object` for its `_NewEnum`. An object without an enumerator is error 438.
    ///
    /// # Safety
    /// As [`invoke`]. The returned enumerator must be used on this thread.
    pub unsafe fn of(object: &ObjectRef, context: &mut TypedContext) -> Result<Self, TypedFault> {
        // SAFETY: inherited.
        let dispatch = unsafe { interface(object, &IID_IDISPATCH) }?;
        let mut parameters = DispParams {
            rgvarg: core::ptr::null_mut(),
            rgdispid_named_args: core::ptr::null_mut(),
            c_args: 0,
            c_named_args: 0,
        };
        let flags = DISPATCH_METHOD | DISPATCH_PROPERTYGET;
        // SAFETY: the retained IDispatch; the call has no arguments.
        let source =
            unsafe { invoke_id(&dispatch, DISPID_NEWENUM, flags, &mut parameters, context) }?;
        let source = source
            .as_object_ref()
            .filter(|object| !object.is_nothing_placeholder())
            .ok_or_else(|| fault(438))?;
        // SAFETY: the object `_NewEnum` answered, alive while this holds it.
        unsafe { interface(&source, &IID_IENUMVARIANT) }.map(Self)
    }

    pub fn next_item(&mut self, context: &mut TypedContext) -> Result<Option<Variant>, TypedFault> {
        let this = self.0.raw_iunknown().cast::<c_void>();
        // SAFETY: an IEnumVARIANT pointer starts with the address of its table.
        let table = unsafe { &*this.cast::<*const EnumVariantVtbl>().read() };
        let mut item = ManuallyDrop::new(Variant::empty());
        let mut fetched = 0;
        // The enumerator may call back into this thread's VBA too.
        let status = calcvba_host_api::with_native_call(context, || {
            // SAFETY: the retained IEnumVARIANT and one empty cell for the item.
            unsafe { (table.next)(this, 1, &raw mut *item, &mut fetched) }
        });
        if status < 0 || fetched == 0 {
            // SAFETY: the cell is still this call's; without an item it is empty.
            unsafe { calcvba_runtime::oleaut::variant_clear((&raw mut *item).cast()) };
            if status < 0 {
                return Err(fault(crate::hresult::map_com_hresult_vba_number(Some(
                    status as u32,
                ))));
            }
            return Ok(None);
        }
        // SAFETY: Next handed the item over.
        unsafe { adopt(&raw mut *item) }.map(Some)
    }
}

/// Read all items in the object's enumerator.
///
/// # Safety
/// As [`invoke`].
pub unsafe fn enumerate(
    object: &ObjectRef,
    context: &mut TypedContext,
) -> Result<Vec<Variant>, TypedFault> {
    // SAFETY: inherited.
    let mut enumerator = unsafe { Enumerator::of(object, context) }?;
    let mut items = Vec::new();
    while let Some(item) = enumerator.next_item(context)? {
        items.push(item);
    }
    Ok(items)
}

/// Call `call` on `object` with `values` in source order. A ByRef argument's value in
/// `values` is what the callee left for it, also when the call fails.
///
/// # Safety
/// `object` is a live COM object of this thread whose `IDispatch`, when it has one, follows
/// the Automation contract and allocates as this process's runtime does.
pub unsafe fn invoke(
    object: &ObjectRef,
    call: &DynamicMemberCall,
    values: &mut [Variant],
    context: &mut TypedContext,
) -> Result<Variant, TypedFault> {
    if call.arguments.len() != values.len() {
        return Err(fault(450));
    }
    for (index, argument) in call.arguments.iter().enumerate() {
        if argument.alias > index
            || call.arguments[argument.alias].alias != argument.alias
            || (argument.alias != index
                && (!argument.by_ref || !call.arguments[argument.alias].by_ref))
        {
            return Err(fault(13));
        }
    }
    if !values.iter().all(crosses) {
        return Err(fault(13));
    }
    // SAFETY: inherited; the reference is released when the call is over.
    let dispatch = unsafe { interface(object, &IID_IDISPATCH) }?;
    let receiver = dispatch.raw_iunknown().cast::<c_void>();
    // SAFETY: an IDispatch pointer starts with the address of its seven-entry table.
    let table = unsafe { &*receiver.cast::<*const IDispatchVtbl>().read() };

    let mut names = Vec::new();
    if let Some(name) = &call.name {
        names.push(name.as_str());
    }
    let named_indices: Vec<usize> = call
        .arguments
        .iter()
        .enumerate()
        .filter_map(|(index, argument)| {
            argument.name.as_deref().map(|name| {
                names.push(name);
                index
            })
        })
        .collect();
    if call.name.is_none() && !named_indices.is_empty() {
        return Err(fault(448));
    }
    let mut ids = vec![0; names.len()];
    if !names.is_empty() {
        let wide: Vec<Vec<u16>> = names
            .iter()
            .map(|name| name.encode_utf16().chain(Some(0)).collect())
            .collect();
        let pointers: Vec<*const u16> = wide.iter().map(|name| name.as_ptr()).collect();
        // SAFETY: the name and DISPID arrays are initialised and of one length.
        let status = unsafe {
            (table.get_ids_of_names)(
                receiver,
                &IID_NULL,
                pointers.as_ptr(),
                pointers.len() as u32,
                LOCALE_USER_DEFAULT,
                ids.as_mut_ptr(),
            )
        };
        if status < 0 {
            return Err(fault(if status == DISP_E_UNKNOWNNAME { 438 } else { 5 }));
        }
    }
    let dispid = if call.name.is_some() {
        ids[0]
    } else {
        DISPID_VALUE
    };
    let put = matches!(call.kind, Kind::Let | Kind::Set);
    if put && values.is_empty() {
        return Err(fault(450));
    }
    // rgvarg order: the put value, then the named arguments, then the positional ones last
    // to first.
    let mut order = Vec::with_capacity(values.len());
    let mut named = Vec::new();
    if put {
        order.push(values.len() - 1);
        named.push(DISPID_PROPERTYPUT);
    }
    for (position, &index) in named_indices.iter().enumerate() {
        if put && index == values.len() - 1 {
            return Err(fault(448));
        }
        order.push(index);
        named.push(ids[position + 1]);
    }
    for index in (0..values.len()).rev() {
        if !order.contains(&index) {
            order.push(index);
        }
    }
    // The call's own cells: the callee reads them, and writes the ones it has by reference.
    // One address per cell, so a variable passed twice ByRef is one cell to the callee.
    let mut cells = values.to_vec();
    let before: Vec<_> = cells.iter().map(bits).collect();
    let base = cells.as_mut_ptr();
    let mut arguments = Vec::with_capacity(order.len());
    for index in order {
        let argument = &call.arguments[index];
        arguments.push(if argument.by_ref {
            let mut reference = Argument([0; WIRE_SIZE]);
            reference.0[..2].copy_from_slice(&(VT_BYREF | VT_VARIANT).to_le_bytes());
            // SAFETY: within the cells, which stay where they are until the call is over.
            let target = unsafe { base.add(argument.alias) };
            reference.0[8..8 + size_of::<usize>()]
                .copy_from_slice(&target.expose_provenance().to_le_bytes());
            reference
        } else {
            // SAFETY: a live cell of the call; the copy is borrowed from it.
            Argument(unsafe { &*base.add(index) }.to_wire_bytes())
        });
    }
    let flags = match call.kind {
        // An untyped value lookup may denote a property or a Function: VBA gives both
        // flags in the one Invoke.
        Kind::Method | Kind::Get => DISPATCH_METHOD | DISPATCH_PROPERTYGET,
        Kind::Let => DISPATCH_PROPERTYPUT,
        Kind::Set => DISPATCH_PROPERTYPUTREF,
    };
    let mut parameters = DispParams {
        // Null when there are none, as Automation's own callers pass it.
        rgvarg: if arguments.is_empty() {
            core::ptr::null_mut()
        } else {
            arguments.as_mut_ptr().cast()
        },
        rgdispid_named_args: if named.is_empty() {
            core::ptr::null_mut()
        } else {
            named.as_mut_ptr()
        },
        c_args: arguments.len() as u32,
        c_named_args: named.len() as u32,
    };
    // SAFETY: the retained IDispatch and initialised argument cells that outlive the call.
    let result = unsafe { invoke_id(&dispatch, dispid, flags, &mut parameters, context) };
    // What the callee stored through a reference is the argument's value now.
    let mut refused = None;
    for (index, argument) in call.arguments.iter().enumerate() {
        if !argument.by_ref || argument.alias != index {
            continue;
        }
        // SAFETY: a cell of the call, which nothing else reads now the call is over; once
        // its contents have moved out or been cleared it is left empty for the drop below.
        unsafe {
            let cell = base.add(index);
            // The same address can hold a new text or array: the callee freed the old one
            // and its allocator gave the block again. So those are always taken.
            let vt = (*cell).core().raw_vt();
            let owned = vt == VT_BSTR || (vt & VT_ARRAY != 0 && vt & 0x0FFF != VT_RECORD);
            if !owned && bits(&*cell) == before[index] {
                continue;
            }
            match adopt(cell) {
                Ok(value) => values[index] = value,
                Err(error) => {
                    refused.get_or_insert(error);
                }
            }
            cell.write(Variant::empty());
        }
    }
    drop(cells);
    match refused {
        Some(error) => Err(error),
        None => result,
    }
}

#[cfg(test)]
mod host_objects;
#[cfg(test)]
#[allow(clippy::undocumented_unsafe_blocks)]
mod tests {
    use super::*;
    use calcvba_host_api::object::DynamicArgument;
    use calcvba_runtime::com::IID_IUNKNOWN;
    use core::cell::{Cell, RefCell};

    /// A foreign object with its own `IDispatch`: it records what each `Invoke` was given.
    #[repr(C)]
    struct Probe {
        table: *const IDispatchVtbl,
        references: Cell<u32>,
        seen: RefCell<Vec<String>>,
        /// What `_NewEnum` answers: nothing (no such member), an enumerator, or a number.
        enumeration: Cell<Enumeration>,
        /// The enumerators handed out that are still alive.
        enumerators: Cell<i32>,
    }

    #[derive(Clone, Copy)]
    enum Enumeration {
        None,
        Items,
        Number,
    }

    /// The probe's `IEnumVARIANT` over a Long, a String and the probe itself; its last
    /// `Release` frees it.
    #[repr(C)]
    struct Items {
        table: *const EnumVariantVtbl,
        references: Cell<u32>,
        owner: *const Probe,
        at: Cell<u32>,
    }

    unsafe extern "system" fn items_query(
        this: *mut c_void,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HResult {
        unsafe {
            if *iid == IID_IENUMVARIANT || *iid == IID_IUNKNOWN {
                items_add(this);
                out.write(this);
                0
            } else {
                out.write(core::ptr::null_mut());
                E_NOINTERFACE
            }
        }
    }
    unsafe extern "system" fn items_add(this: *mut c_void) -> u32 {
        let items = unsafe { &*this.cast::<Items>() };
        items.references.set(items.references.get() + 1);
        items.references.get()
    }
    unsafe extern "system" fn items_release(this: *mut c_void) -> u32 {
        unsafe {
            let items = this.cast::<Items>();
            let left = (*items).references.get() - 1;
            (*items).references.set(left);
            if left == 0 {
                let owner = &*(*items).owner;
                owner.enumerators.set(owner.enumerators.get() - 1);
                drop(Box::from_raw(items));
            }
            left
        }
    }
    unsafe extern "system" fn items_next(
        this: *mut c_void,
        count: u32,
        out: *mut Variant,
        fetched: *mut u32,
    ) -> HResult {
        unsafe {
            let items = &*this.cast::<Items>();
            assert_eq!(count, 1, "VBA asks for one item at a time");
            let item = match items.at.get() {
                0 => Variant::from_i32(7),
                1 => Variant::from_string("seven"),
                2 => Variant::from_object_ref(
                    ObjectRef::from_raw_iunknown_addref(items.owner.cast_mut().cast()).unwrap(),
                ),
                _ => {
                    fetched.write(0);
                    return 1;
                }
            };
            items.at.set(items.at.get() + 1);
            out.write(item);
            fetched.write(1);
            0
        }
    }
    unsafe extern "system" fn items_skip(_: *mut c_void, _: u32) -> HResult {
        E_NOTIMPL
    }
    unsafe extern "system" fn items_reset(_: *mut c_void) -> HResult {
        E_NOTIMPL
    }
    unsafe extern "system" fn items_clone(_: *mut c_void, _: *mut *mut c_void) -> HResult {
        E_NOTIMPL
    }
    static ITEMS: EnumVariantVtbl = EnumVariantVtbl {
        unknown: IUnknownVtbl {
            query_interface: items_query,
            add_ref: items_add,
            release: items_release,
        },
        next: items_next,
        skip: items_skip,
        reset: items_reset,
        clone: items_clone,
    };

    const E_NOINTERFACE: HResult = 0x8000_4002u32 as i32;
    const E_NOTIMPL: HResult = 0x8000_4001u32 as i32;
    const DISP_E_MEMBERNOTFOUND: HResult = 0x8002_0003u32 as i32;
    const DISP_E_EXCEPTION: HResult = 0x8002_0009u32 as i32;
    const DISP_E_BADPARAMCOUNT: HResult = 0x8002_000Eu32 as i32;
    const DISP_E_NOTACOLLECTION: HResult = 0x8002_0011u32 as i32;

    unsafe extern "system" fn query(
        this: *mut c_void,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HResult {
        unsafe {
            if *iid == IID_IDISPATCH || *iid == IID_IUNKNOWN {
                add(this);
                out.write(this);
                0
            } else {
                out.write(core::ptr::null_mut());
                E_NOINTERFACE
            }
        }
    }
    unsafe extern "system" fn add(this: *mut c_void) -> u32 {
        let probe = unsafe { &*this.cast::<Probe>() };
        probe.references.set(probe.references.get() + 1);
        probe.references.get()
    }
    unsafe extern "system" fn release(this: *mut c_void) -> u32 {
        let probe = unsafe { &*this.cast::<Probe>() };
        probe.references.set(probe.references.get() - 1);
        probe.references.get()
    }
    unsafe extern "system" fn count(_: *mut c_void, count: *mut u32) -> HResult {
        unsafe { count.write(0) };
        0
    }
    unsafe extern "system" fn info(
        _: *mut c_void,
        _: u32,
        _: u32,
        out: *mut *mut c_void,
    ) -> HResult {
        unsafe { out.write(core::ptr::null_mut()) };
        E_NOTIMPL
    }
    /// `Sum(left, right)` is member 1 with parameters 0 and 1; `Text` is 2, `Fail` 3, `Swap` 4
    /// and `Odd` 5.
    unsafe extern "system" fn ids(
        _: *mut c_void,
        _: *const Guid,
        names: *const *const u16,
        count: u32,
        lcid: u32,
        ids: *mut i32,
    ) -> HResult {
        assert_eq!(lcid, LOCALE_USER_DEFAULT);
        let mut status = 0;
        for index in 0..count as usize {
            let mut name = String::new();
            unsafe {
                let mut at = names.add(index).read();
                while *at != 0 {
                    name.push(char::from_u32(u32::from(*at)).unwrap());
                    at = at.add(1);
                }
            }
            let id = match (index, name.to_lowercase().as_str()) {
                (0, "sum") => 1,
                (0, "text") => 2,
                (0, "fail") => 3,
                (0, "swap") => 4,
                (0, "odd") => 5,
                (1.., "left") => 0,
                (1.., "right") => 1,
                _ => {
                    status = DISP_E_UNKNOWNNAME;
                    -1
                }
            };
            unsafe { ids.add(index).write(id) };
        }
        status
    }
    #[allow(clippy::too_many_arguments)]
    unsafe extern "system" fn invoke_member(
        this: *mut c_void,
        dispid: i32,
        _: *const Guid,
        _: u32,
        flags: u16,
        params: *mut c_void,
        result: *mut c_void,
        exception: *mut c_void,
        _: *mut u32,
    ) -> HResult {
        unsafe {
            let probe = &*this.cast::<Probe>();
            let params = &*params.cast::<DispParams>();
            // A call without arguments may give null arrays.
            let cells = match params.c_args {
                0 => &[][..],
                count => core::slice::from_raw_parts(
                    params.rgvarg.cast::<Argument>().cast_const(),
                    count as usize,
                ),
            };
            let named = match params.c_named_args {
                0 => &[][..],
                count => core::slice::from_raw_parts(
                    params.rgdispid_named_args.cast_const(),
                    count as usize,
                ),
            };
            let tags: Vec<u16> = cells
                .iter()
                .map(|cell| u16::from_le_bytes([cell.0[0], cell.0[1]]))
                .collect();
            probe.seen.borrow_mut().push(format!(
                "id={dispid} flags={flags} tags={tags:x?} named={named:?}"
            ));
            let long = |cell: &Argument| i32::from_le_bytes(cell.0[8..12].try_into().unwrap());
            let target = |cell: &Argument| {
                core::ptr::with_exposed_provenance_mut::<Variant>(usize::from_le_bytes(
                    cell.0[8..16].try_into().unwrap(),
                ))
            };
            let result = result.cast::<Variant>();
            match dispid {
                // Sum(left, right): the named arguments come first, each with its DISPID; the
                // positional ones follow, last first.
                1 if cells.len() == 2 => {
                    let mut pair = [0; 2];
                    for (position, cell) in cells.iter().enumerate() {
                        let parameter = match named.get(position) {
                            Some(&id) => id as usize,
                            None => cells.len() - 1 - position,
                        };
                        pair[parameter] = long(cell);
                    }
                    result.write(Variant::from_i32(pair[0] * 10 + pair[1]));
                    0
                }
                1 => DISP_E_BADPARAMCOUNT,
                // Text: a property; the put keeps nothing, the get answers a String.
                2 if flags & (DISPATCH_PROPERTYPUT | DISPATCH_PROPERTYPUTREF) != 0 => 0,
                2 if !cells.is_empty() => DISP_E_NOTACOLLECTION,
                2 => {
                    result.write(Variant::from_string("answer"));
                    0
                }
                3 => {
                    let exception = &mut *exception.cast::<ExcepInfo>();
                    exception.scode = 0x800A_0201u32 as i32;
                    exception.bstr_description = BStr::from("probe failed").into_raw_bstr();
                    exception.bstr_source = BStr::from("Probe").into_raw_bstr();
                    DISP_E_EXCEPTION
                }
                // Swap(ByRef a, ByRef b): both are references to Variants.
                4 => {
                    let (a, b) = (target(&cells[1]), target(&cells[0]));
                    if a == b {
                        a.replace(Variant::from_i32(99));
                    } else {
                        core::ptr::swap(a, b);
                    }
                    0
                }
                // Odd(ByRef a): answers, and leaves in `a`, a cell VBA does not take.
                5 => {
                    let mut odd = Argument([0; WIRE_SIZE]);
                    odd.0[..2].copy_from_slice(&(VT_BYREF | 3).to_le_bytes());
                    match cells.first() {
                        Some(cell) => {
                            target(cell).replace(Variant::empty());
                            target(cell).cast::<Argument>().write(odd);
                        }
                        None => result.cast::<Argument>().write(odd),
                    }
                    0
                }
                // `_NewEnum`: an enumerator as an IUnknown, a number, or no such member.
                DISPID_NEWENUM => match probe.enumeration.get() {
                    Enumeration::None => DISP_E_MEMBERNOTFOUND,
                    Enumeration::Number => {
                        result.write(Variant::from_i32(5));
                        0
                    }
                    Enumeration::Items => {
                        let items = Box::into_raw(Box::new(Items {
                            table: &ITEMS,
                            references: Cell::new(1),
                            owner: probe,
                            at: Cell::new(0),
                        }));
                        probe.enumerators.set(probe.enumerators.get() + 1);
                        let mut unknown = Argument([0; WIRE_SIZE]);
                        unknown.0[..2].copy_from_slice(&13u16.to_le_bytes());
                        unknown.0[8..16].copy_from_slice(&items.expose_provenance().to_le_bytes());
                        result.cast::<Argument>().write(unknown);
                        0
                    }
                },
                _ => DISP_E_MEMBERNOTFOUND,
            }
        }
    }

    static TABLE: IDispatchVtbl = IDispatchVtbl {
        unknown: IUnknownVtbl {
            query_interface: query,
            add_ref: add,
            release,
        },
        get_type_info_count: count,
        get_type_info: info,
        get_ids_of_names: ids,
        invoke: invoke_member,
    };

    fn argument(name: Option<&str>, by_ref: bool, alias: usize) -> DynamicArgument {
        DynamicArgument {
            name: name.map(str::to_string),
            by_ref,
            alias,
        }
    }
    fn text(value: &Variant) -> String {
        value.as_bstr().expect("a String").to_string()
    }

    #[test]
    fn a_late_bound_call_is_one_name_lookup_and_one_invoke_as_vba_makes_them() {
        let probe = Probe {
            table: &TABLE,
            references: Cell::new(1),
            seen: RefCell::new(Vec::new()),
            enumeration: Cell::new(Enumeration::None),
            enumerators: Cell::new(0),
        };
        let object = unsafe {
            ObjectRef::from_raw_iunknown_addref(core::ptr::from_ref(&probe).cast_mut().cast())
        }
        .unwrap();
        let mut context = TypedContext {
            remaining_blocks: 1000,
        };
        let mut call = |name: Option<&str>, kind, arguments, values: &mut [Variant]| {
            let call = DynamicMemberCall {
                name: name.map(str::to_string),
                kind,
                arguments,
            };
            unsafe { invoke(&object, &call, values, &mut context) }
        };
        let positional = |count: usize| (0..count).map(|i| argument(None, false, i)).collect();

        // Positional arguments reach the callee last first; a value lookup asks for both a
        // method and a property.
        let mut pair = [Variant::from_i32(4), Variant::from_i32(2)];
        let sum = call(Some("Sum"), Kind::Get, positional(2), &mut pair).unwrap();
        assert_eq!(sum.as_i32(), Some(42));
        // Named arguments come first in rgvarg, each with the DISPID its name has.
        let named = vec![argument(None, false, 0), argument(Some("right"), false, 1)];
        let sum = call(Some("Sum"), Kind::Method, named, &mut pair).unwrap();
        assert_eq!(sum.as_i32(), Some(42));
        let named = vec![
            argument(Some("right"), false, 0),
            argument(Some("left"), false, 1),
        ];
        let sum = call(Some("Sum"), Kind::Method, named, &mut pair).unwrap();
        assert_eq!(sum.as_i32(), Some(24));
        // A property put names its value DISPID_PROPERTYPUT; a put by reference has its flag.
        let mut word = [Variant::from_string("x")];
        call(Some("Text"), Kind::Let, positional(1), &mut word).unwrap();
        call(Some("Text"), Kind::Set, positional(1), &mut word).unwrap();
        assert_eq!(
            text(&word[0]),
            "x",
            "a by-value argument stays the caller's"
        );
        let answer = call(Some("Text"), Kind::Get, vec![], &mut []).unwrap();
        assert_eq!(text(&answer), "answer");
        // No name is the default member.
        assert_eq!(
            call(None, Kind::Get, vec![], &mut []).unwrap_err().number,
            438
        );
        assert_eq!(
            *probe.seen.borrow(),
            [
                "id=1 flags=3 tags=[3, 3] named=[]",
                "id=1 flags=3 tags=[3, 3] named=[1]",
                "id=1 flags=3 tags=[3, 3] named=[1, 0]",
                "id=2 flags=4 tags=[8] named=[-3]",
                "id=2 flags=8 tags=[8] named=[-3]",
                "id=2 flags=3 tags=[] named=[]",
                "id=0 flags=3 tags=[] named=[]",
            ]
        );

        // A ByRef argument is a reference to a Variant; what the callee stores is the
        // argument's value afterwards, and a variable passed twice is one cell.
        let by_ref = |alias: usize| argument(None, true, alias);
        let mut swapped = [Variant::from_i32(1), Variant::from_string("two")];
        call(
            Some("Swap"),
            Kind::Method,
            vec![by_ref(0), by_ref(1)],
            &mut swapped,
        )
        .unwrap();
        assert_eq!(text(&swapped[0]), "two");
        assert_eq!(swapped[1].as_i32(), Some(1));
        let mut same = [Variant::from_i32(1), Variant::from_i32(1)];
        call(
            Some("Swap"),
            Kind::Method,
            vec![by_ref(0), by_ref(0)],
            &mut same,
        )
        .unwrap();
        assert_eq!(same[0].as_i32(), Some(99));
        assert_eq!(
            probe.seen.borrow().last().unwrap(),
            "id=4 flags=3 tags=[400c, 400c] named=[]"
        );

        // Failures are VBA errors: an unknown member, the callee's exception, its HRESULT.
        assert_eq!(
            call(Some("Missing"), Kind::Method, vec![], &mut [])
                .unwrap_err()
                .number,
            438
        );
        let failure = call(Some("Fail"), Kind::Method, vec![], &mut []).unwrap_err();
        assert_eq!(
            (
                failure.number,
                failure.description.as_str(),
                failure.source.as_deref()
            ),
            (513, "probe failed", Some("Probe"))
        );
        let mut one = [Variant::from_i32(1)];
        assert_eq!(
            call(Some("Sum"), Kind::Method, positional(1), &mut one)
                .unwrap_err()
                .number,
            450,
            "DISP_E_BADPARAMCOUNT"
        );
        // An argument of a member that takes none and returns no object to index: Excel's 451 on
        // `d.Keys(0)` of a late-bound Dictionary (16.0.20625, dc-z44a0).
        assert_eq!(
            call(Some("Text"), Kind::Get, positional(1), &mut one)
                .unwrap_err()
                .number,
            451,
            "DISP_E_NOTACOLLECTION"
        );
        // A cell VBA does not take, as the result or left in a ByRef argument, is error 458
        // and the argument keeps its value.
        assert_eq!(
            call(Some("Odd"), Kind::Method, vec![], &mut [])
                .unwrap_err()
                .number,
            458
        );
        let mut kept = [Variant::from_string("kept")];
        assert_eq!(
            call(Some("Odd"), Kind::Method, vec![by_ref(0)], &mut kept)
                .unwrap_err()
                .number,
            458
        );
        assert_eq!(text(&kept[0]), "kept");
        // A call whose arguments do not match its values is not made.
        let mut two = [Variant::from_i32(1), Variant::from_i32(2)];
        assert_eq!(
            call(Some("Sum"), Kind::Method, positional(1), &mut two)
                .unwrap_err()
                .number,
            450
        );
        drop(object);
        assert_eq!(probe.references.get(), 1, "every reference was given back");
    }

    #[test]
    fn for_each_reads_the_objects_enumerator_one_item_at_a_time_to_its_end() {
        let probe = Probe {
            table: &TABLE,
            references: Cell::new(1),
            seen: RefCell::new(Vec::new()),
            enumeration: Cell::new(Enumeration::Items),
            enumerators: Cell::new(0),
        };
        let object = unsafe {
            ObjectRef::from_raw_iunknown_addref(core::ptr::from_ref(&probe).cast_mut().cast())
        }
        .unwrap();
        let mut context = TypedContext {
            remaining_blocks: 1000,
        };
        let items = unsafe { enumerate(&object, &mut context) }.unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].as_i32(), Some(7));
        assert_eq!(text(&items[1]), "seven");
        assert_eq!(
            items[2].as_object_ref().unwrap().raw_iunknown(),
            object.raw_iunknown(),
            "an object item is the object"
        );
        // `_NewEnum` is asked as a value, with no arguments.
        assert_eq!(*probe.seen.borrow(), ["id=-4 flags=3 tags=[] named=[]"]);
        assert_eq!(probe.enumerators.get(), 0, "the enumerator was released");
        drop(items);

        // An object with no enumerator, or one that answers something else, is error 438.
        probe.enumeration.set(Enumeration::None);
        assert_eq!(
            unsafe { enumerate(&object, &mut context) }
                .unwrap_err()
                .number,
            438
        );
        probe.enumeration.set(Enumeration::Number);
        assert_eq!(
            unsafe { enumerate(&object, &mut context) }
                .unwrap_err()
                .number,
            438
        );
        drop(object);
        assert_eq!(probe.references.get(), 1, "every reference was given back");
    }
}
