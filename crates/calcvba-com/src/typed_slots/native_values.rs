//! Native cells and Automation wrappers for retained typed COM call plans.
//! Procedure storage keeps its actual carriers independently of this boundary.
use super::{
    factory::{NativeReceiver, make_native_object},
    native::map_hresult,
    plan, *,
};
use crate::{
    windows_client::OwnedComInterface,
    windows_ffi_bridge::{FfiArg, FfiReturnType, call_via_libffi},
};
use calcvba_host_api::{HostObject, TypedFault, Value, object::planned_slots::MemberArguments};
use calcvba_runtime::ObjectRefExt;
use calcvba_runtime::{VarType, Variant};
use std::ffi::c_void;
use windows_sys::Win32::{
    Foundation::SysFreeString,
    System::Variant::{VARIANT, VT_ARRAY, VT_VARIANT, VariantClear},
};
mod dynamic;
mod enumeration;
mod long_sync;
pub(super) use dynamic::invoke as invoke_dynamic;
pub(super) use enumeration::prepare as prepare_enumerator;

fn fault(number: i32) -> TypedFault {
    TypedFault {
        number,
        description: calcvba_runtime::default_error_message(number).into(),
        source: None,
        help_file: None,
        help_context: None,
    }
}
// Windows x64 requires 16-byte-aligned caller storage for indirect by-value
// aggregate arguments. The native cell is the runtime cell, which is the Automation VARIANT
// (design doc, step 8): no conversion layer sits between them.
#[repr(C, align(16))]
struct NativeVariant(Variant);
impl NativeVariant {
    fn empty() -> Self {
        Self(Variant::empty())
    }
    /// An unallocated array of `element` (a null `parray` the native call fills).
    fn array_output(element: u16) -> Self {
        Self(Variant::unallocated_array(element))
    }
    /// The argument cell for `value`: the runtime cell itself, with each prepared host object in
    /// it (at the top or inside an array) crossing as its native `IDispatch`.
    fn input(value: &Variant) -> Result<Self, TypedFault> {
        let crossed = map_objects(value.clone(), &mut |object| {
            let Some(portable) = HostObject::from_object_ref(&object) else {
                if object.has_dual_dispatch_vtable() || !object.is_compat_object() {
                    // Project and foreign objects already carry their own native interface.
                    return Ok(Variant::from_object_ref(object));
                }
                return Err(fault(13));
            };
            let native = portable
                .payload()
                .and_then(|v| v.downcast_ref::<NativeReceiver>());
            let Some(native) = native else {
                // An object of the host's own library is itself an IDispatch.
                return if portable.answers_members() {
                    Ok(Variant::from_object_ref(object))
                } else {
                    Err(fault(13))
                };
            };
            // A prepared nominal interface need not itself be IDispatch.
            // SAFETY: the wrapper retains its same-apartment native interface; a successful
            // QueryInterface hands one reference, which the ObjectRef takes over.
            unsafe {
                let pointer = crate::query_interface_pointer(
                    native.pointer.as_ptr(),
                    &crate::windows_client::IID_IDISPATCH,
                )
                .map_err(|_| fault(13))?;
                calcvba_runtime::ObjectRef::from_raw_iunknown_owned(pointer.cast())
            }
            .map(Variant::from_object_ref)
            .ok_or_else(|| fault(13))
        })?;
        Ok(Self(crossed))
    }
    /// The cell as the `VARIANT*` a native call reads or writes.
    fn as_mut_ptr(&mut self) -> *mut VARIANT {
        self.0.as_variant_cell_mut_ptr().cast()
    }
    /// The pointer in the cell's payload (an interface, BSTR or `SAFEARRAY*`), borrowed.
    fn payload_pointer(&self) -> *mut c_void {
        self.0.core().pointer()
    }
    /// The cell's raw `vt`.
    fn tag(&self) -> u16 {
        let bytes = self.0.to_wire_bytes();
        u16::from_le_bytes([bytes[0], bytes[1]])
    }
    /// A borrowed bit copy for an `rgvarg` entry; never cleared.
    fn view(&self) -> VARIANT {
        // SAFETY: the runtime cell has the VARIANT layout; the copy owns nothing.
        unsafe { std::ptr::read(self.0.as_variant_cell_ptr().cast::<VARIANT>()) }
    }
    fn value(&mut self, owner: &NativeReceiver) -> Result<Variant, TypedFault> {
        self.value_with_interface(owner, None)
    }
    /// What a native call left in the cell, as the typed host holds it: the value the callee
    /// wrote moves into the runtime, and each object in it (at the top or inside an array)
    /// becomes a prepared host object.
    fn value_with_interface(
        &mut self,
        owner: &NativeReceiver,
        interface: Option<usize>,
    ) -> Result<Variant, TypedFault> {
        // The callee may have replaced what the cell held: take it as it is now.
        let taken = core::mem::ManuallyDrop::new(std::mem::replace(&mut self.0, Variant::empty()));
        // SAFETY: the cell's contents are owned here (the callee's output or our own input,
        // possibly replaced by it), and nothing else frees them.
        let value = match unsafe { Variant::adopt_automation_cell((&raw const *taken).cast()) } {
            Ok(value) => value,
            Err(vt) => {
                let mut cell = core::mem::ManuallyDrop::into_inner(taken);
                // SAFETY: the cell is a VARIANT this frame owns; clearing releases what it holds.
                unsafe { VariantClear((&raw mut cell).cast()) };
                core::mem::forget(cell);
                return Err(fault(i32::from(Variant::adoption_error_number(vt))));
            }
        };
        map_objects(value, &mut |object| {
            if object.is_nothing_placeholder() {
                return Ok(Variant::nothing());
            }
            if object.has_dual_dispatch_vtable() {
                return Ok(Variant::from_object_ref(object));
            }
            // SAFETY: the ObjectRef retains a live same-apartment native object; the factory QIs
            // and retains its declared interface independently.
            let prepared = unsafe {
                make_native_object(
                    owner.bridge.clone(),
                    object.raw_iunknown().cast(),
                    interface,
                    owner.library.clone(),
                )
            }
            .map_err(|_| fault(13))?;
            Ok(Variant::from_object_ref(prepared.object_ref()))
        })
    }
}

/// `value` with each object in it (at the top, or an element of an object or Variant array,
/// recursively) replaced by `map`'s result.
fn map_objects(
    value: Variant,
    map: &mut dyn FnMut(calcvba_runtime::ObjectRef) -> Result<Variant, TypedFault>,
) -> Result<Variant, TypedFault> {
    if value.vtype() == VarType::Object {
        return match value.as_object_ref() {
            Some(object) if !object.is_nothing_placeholder() => map(object),
            _ => Ok(value),
        };
    }
    let Ok(Some(array)) = value.try_as_safearray() else {
        return Ok(value);
    };
    if !matches!(array.element_vartype(), 0x09 | 0x0C | 0x0D) {
        return Ok(value);
    }
    let Some(elements) = array.variant_elements() else {
        return Ok(value);
    };
    let mut changed = false;
    let mut mapped = Vec::with_capacity(elements.len());
    for element in elements {
        let holds_object = element.vtype() == VarType::Object || element.holds_array();
        let next = map_objects(element, map)?;
        changed |= holds_object;
        mapped.push(next);
    }
    if !changed {
        return Ok(value);
    }
    array
        .replace_variant_elements(mapped)
        .map(Variant::from_safearray)
        .map_err(|_| fault(13))
}
struct NativePointer {
    raw: *mut c_void,
}
impl Drop for NativePointer {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: this initialized cell owns one same-apartment interface.
            unsafe {
                crate::release_unknown(self.raw);
            }
        }
    }
}
struct NativeBstr {
    raw: *mut u16,
}
impl Drop for NativeBstr {
    fn drop(&mut self) {
        // SAFETY: the cell owns this BSTR; null is an allowed empty BSTR.
        unsafe {
            SysFreeString(self.raw);
        }
    }
}
enum Cell {
    Empty,
    Long(i32),
    Double(f64),
    Boolean(i16),
    String(NativeBstr),
    Variant(NativeVariant),
    Array(NativeVariant),
    Object(NativePointer),
}
impl Cell {
    fn output(ty: Option<P>, wire: Option<&W>) -> Result<Self, TypedFault> {
        let carrier = match ty {
            Some(ty) => Some(plan::carrier(ty).ok_or_else(|| fault(13))?),
            None => None,
        };
        Ok(match carrier {
            None => Self::Empty,
            Some(T::Long) => Self::Long(0),
            Some(T::Double) => Self::Double(0.0),
            Some(T::Boolean) => Self::Boolean(0),
            Some(T::String) => Self::String(NativeBstr {
                raw: std::ptr::null_mut(),
            }),
            Some(T::HostObject) => Self::Object(NativePointer {
                raw: std::ptr::null_mut(),
            }),
            Some(T::Variant) => {
                if let Some(element) = array_element(wire) {
                    // A null parray is a valid empty output until the native call writes it.
                    Self::Array(NativeVariant::array_output(element))
                } else {
                    Self::Variant(NativeVariant::empty())
                }
            }
            _ => return Err(fault(13)),
        })
    }
    fn input(
        value: &Value,
        ty: P,
        wire: &W,
        iid: Option<crate::ComInterfaceIid>,
    ) -> Result<Self, TypedFault> {
        Ok(match value {
            Value::Long(v) if plan::carrier(ty) == Some(T::Long) => Self::Long(*v),
            Value::Double(v) if plan::carrier(ty) == Some(T::Double) => Self::Double(*v),
            Value::Boolean(v) if plan::carrier(ty) == Some(T::Boolean) => {
                Self::Boolean(if *v { -1 } else { 0 })
            }
            Value::String(v) if plan::carrier(ty) == Some(T::String) => Self::String(NativeBstr {
                raw: v.clone_raw_bstr().map_err(|_| fault(7))?,
            }),
            Value::Variant(v) if plan::carrier(ty) == Some(T::Variant) => {
                let cell = NativeVariant::input(v)?;
                if let Some(element) = array_element(Some(wire)) {
                    if cell.tag() != (VT_ARRAY | element) {
                        return Err(fault(13));
                    }
                    Self::Array(cell)
                } else {
                    Self::Variant(cell)
                }
            }
            Value::Object(value) if plan::carrier(ty) == Some(T::HostObject) => {
                let pointer = if let Some(object) = value {
                    let native = object
                        .payload()
                        .and_then(|v| v.downcast_ref::<NativeReceiver>())
                        .ok_or_else(|| fault(13))?;
                    // SAFETY: retained exact native interface; QI adds one ref.
                    unsafe {
                        crate::query_interface_pointer(
                            native.pointer.as_ptr(),
                            &iid.map(|i| i.to_guid())
                                .unwrap_or(crate::windows_client::IID_IDISPATCH),
                        )
                    }
                    .map_err(|_| fault(13))?
                } else {
                    std::ptr::null_mut()
                };
                Self::Object(NativePointer { raw: pointer })
            }
            _ => return Err(fault(13)),
        })
    }
    fn pointer(&mut self) -> *mut c_void {
        match self {
            Self::Empty => std::ptr::null_mut(),
            Self::Long(v) => std::ptr::from_mut(v).cast(),
            Self::Double(v) => std::ptr::from_mut(v).cast(),
            Self::Boolean(v) => std::ptr::from_mut(v).cast(),
            Self::String(v) => std::ptr::addr_of_mut!(v.raw).cast(),
            Self::Object(v) => std::ptr::addr_of_mut!(v.raw).cast(),
            Self::Variant(v) => v.as_mut_ptr().cast(),
            Self::Array(v) => {
                // The parray slot is the payload, 8 bytes into the cell.
                // SAFETY: inside the 16-byte cell.
                unsafe { v.as_mut_ptr().cast::<u8>().add(8).cast() }
            }
        }
    }
    fn argument(&mut self, by_ref: bool) -> FfiArg {
        if by_ref {
            return FfiArg::Pointer(self.pointer());
        }
        match self {
            Self::Long(v) => FfiArg::Long(*v),
            Self::Double(v) => FfiArg::Double(*v),
            Self::Boolean(v) => FfiArg::Boolean(*v),
            Self::String(v) => FfiArg::Pointer(v.raw.cast()),
            Self::Object(v) => FfiArg::Pointer(v.raw),
            // Native x64 VARIANT by-value transport is an indirect struct copy.
            Self::Variant(v) => FfiArg::Pointer(v.as_mut_ptr().cast()),
            Self::Array(v) => FfiArg::Pointer(v.0.raw_safearray_ptr()),
            Self::Empty => unreachable!("admitted native input"),
        }
    }
    /// A borrowed Automation view; native cells, rather than these wrappers,
    /// own BSTR/array/interface storage. Never VariantClear a returned wrapper.
    fn dispatch_argument(&mut self, by_ref: bool) -> VARIANT {
        use windows_sys::Win32::System::Variant::*;
        // SAFETY: the all-zero VARIANT is VT_EMPTY.
        let mut argument: VARIANT = unsafe { std::mem::zeroed() };
        if by_ref {
            let tag = match self {
                Self::Long(_) => VT_I4,
                Self::Double(_) => VT_R8,
                Self::Boolean(_) => VT_BOOL,
                Self::String(_) => VT_BSTR,
                Self::Object(_) => VT_DISPATCH,
                Self::Variant(_) => VT_VARIANT,
                Self::Array(value) => value.tag(),
                Self::Empty => unreachable!("admitted dispatch argument"),
            };
            argument.Anonymous.Anonymous.vt = tag | VT_BYREF;
            argument.Anonymous.Anonymous.Anonymous.byref = self.pointer();
        } else {
            match self {
                Self::Long(value) => {
                    argument.Anonymous.Anonymous.vt = VT_I4;
                    argument.Anonymous.Anonymous.Anonymous.lVal = *value;
                }
                Self::Double(value) => {
                    argument.Anonymous.Anonymous.vt = VT_R8;
                    argument.Anonymous.Anonymous.Anonymous.dblVal = *value;
                }
                Self::Boolean(value) => {
                    argument.Anonymous.Anonymous.vt = VT_BOOL;
                    argument.Anonymous.Anonymous.Anonymous.boolVal = *value;
                }
                Self::String(value) => {
                    argument.Anonymous.Anonymous.vt = VT_BSTR;
                    argument.Anonymous.Anonymous.Anonymous.bstrVal = value.raw;
                }
                Self::Object(value) => {
                    argument.Anonymous.Anonymous.vt = VT_DISPATCH;
                    argument.Anonymous.Anonymous.Anonymous.pdispVal = value.raw;
                }
                Self::Variant(value) | Self::Array(value) => {
                    // A shallow borrowed view; only the cell owns its contents.
                    argument = value.view();
                }
                Self::Empty => unreachable!("admitted dispatch argument"),
            }
        }
        argument
    }
    fn value(
        &mut self,
        owner: &NativeReceiver,
        interface: Option<usize>,
    ) -> Result<Value, TypedFault> {
        Ok(match self {
            Self::Empty => Value::Empty,
            Self::Long(v) => Value::Long(*v),
            Self::Double(v) => Value::Double(*v),
            Self::Boolean(v) => Value::Boolean(*v != 0),
            Self::String(v) => {
                let raw = std::mem::replace(&mut v.raw, std::ptr::null_mut());
                // SAFETY: transfer exactly this native BSTR owner into Value.
                Value::String(unsafe { calcvba_host_api::BStr::from_raw_bstr(raw) })
            }
            Self::Variant(v) | Self::Array(v) => Value::Variant(v.value(owner)?),
            Self::Object(v) => {
                if v.raw.is_null() {
                    Value::Object(None)
                } else {
                    // SAFETY: output owns one native interface until this returns;
                    // factory QIs and retains the declared interface independently.
                    Value::Object(Some(
                        unsafe {
                            make_native_object(
                                owner.bridge.clone(),
                                v.raw,
                                interface,
                                owner.library.clone(),
                            )
                        }
                        .map_err(|_| fault(13))?,
                    ))
                }
            }
        })
    }
}
fn array_element(wire: Option<&W>) -> Option<u16> {
    match wire {
        Some(W::SafeArray { element_vt, .. } | W::ByRefSafeArray { element_vt, .. }) => {
            Some(*element_vt)
        }
        Some(W::SafeArrayVariant | W::ByRefSafeArrayVariant) => Some(VT_VARIANT),
        _ => None,
    }
}
fn default_input(member: &TypeLibMemberMetadata, index: usize) -> Result<Value, TypedFault> {
    let value = plan::default_value(member, index).ok_or_else(|| fault(450))?;
    Ok(
        match plan::carrier(member.parameter_types[index]).ok_or_else(|| fault(13))? {
            T::Variant => Value::Variant(value),
            T::Long => Value::Long(
                value
                    .as_i32()
                    .or_else(|| value.as_i64().and_then(|v| i32::try_from(v).ok()))
                    .ok_or_else(|| fault(13))?,
            ),
            T::Double => Value::Double(
                value
                    .as_f64()
                    .or_else(|| value.as_i32().map(f64::from))
                    .or_else(|| value.as_i64().map(|v| v as f64))
                    .ok_or_else(|| fault(13))?,
            ),
            T::Boolean => Value::Boolean(value.as_bool().ok_or_else(|| fault(13))?),
            T::String => Value::String(value.as_bstr().ok_or_else(|| fault(13))?),
            T::HostObject
                if value.vtype() == VarType::Object && value.as_object_ref().is_none() =>
            {
                Value::Object(None)
            }
            _ => return Err(fault(13)),
        },
    )
}
/// # Safety
/// owner retains the QI'd exact interface and authoritative member metadata;
/// the complete native signature and slot bound were validated before entry.
pub(super) unsafe fn invoke(
    owner: &NativeReceiver,
    prepared: &super::library::NativeMemberPlan,
    arguments: &mut MemberArguments<'_>,
) -> Result<Value, TypedFault> {
    let member = &prepared.member;
    let dispatch = plan::is_dispatch(member);
    let (parameters, _) =
        plan::visible_signature(member, arguments.len()).ok_or_else(|| fault(450))?;
    if parameters
        .iter()
        .enumerate()
        .any(|(i, ty)| arguments.get(i).is_none_or(|v| v.ty() != ty.carrier()))
    {
        return Err(fault(13));
    }
    let indices = plan::visible_indices(member);
    let mut cells: [Cell; plan::MAX_NATIVE_PARAMETERS] = std::array::from_fn(|_| Cell::Empty);
    let mut source = [None; plan::MAX_NATIVE_PARAMETERS];
    let mut canonical = [0; plan::MAX_NATIVE_PARAMETERS];
    for index in 0..member.parameter_types.len() {
        canonical[index] = index;
        let visible = indices.iter().position(|i| *i == index);
        source[index] = visible.filter(|i| *i < arguments.len());
        if let Some(i) = source[index]
            && plan::is_by_ref(member, index)
        {
            let alias = arguments.alias(i).ok_or_else(|| fault(13))?;
            if alias != i {
                let previous = indices[alias];
                if !plan::is_by_ref(member, previous)
                    || member.parameter_types[previous] != member.parameter_types[index]
                    || member.parameter_wire_types[previous] != member.parameter_wire_types[index]
                    || member.parameter_iids.get(previous) != member.parameter_iids.get(index)
                {
                    return Err(fault(13));
                }
                canonical[index] = previous;
                continue;
            }
        }
        let default;
        let value = if let Some(i) = source[index] {
            arguments.get(i).ok_or_else(|| fault(13))?
        } else {
            default = if member.parameter_optional_defaults[index] == D::Lcid {
                Value::Long(owner.library.locale_id.unwrap_or(0) as i32)
            } else {
                default_input(member, index)?
            };
            &default
        };
        cells[index] = Cell::input(
            value,
            member.parameter_types[index],
            &member.parameter_wire_types[index],
            member.parameter_iids.get(index).copied().flatten(),
        )?;
        if dispatch
            && let Cell::Object(pointer) = &mut cells[index]
            && !pointer.raw.is_null()
        {
            // A declared object parameter is checked against its nominal IID
            // above, but an Automation VT_DISPATCH must carry IDispatch itself.
            // SAFETY: the native input cell retains its same-apartment interface.
            let raw = unsafe {
                crate::query_interface_pointer(pointer.raw, &crate::windows_client::IID_IDISPATCH)
            }
            .map_err(|_| fault(13))?;
            let old = std::mem::replace(pointer, NativePointer { raw });
            drop(old);
        }
    }
    let mut output = Cell::output(member.return_type, member.return_wire_type.as_ref())?;
    let mut dispatch_output = NativeVariant::empty();
    let mut ffi = Vec::with_capacity(if dispatch {
        0
    } else {
        member.parameter_types.len() + 2
    });
    let mut views = Vec::<VARIANT>::with_capacity(if dispatch { arguments.len() } else { 0 });
    let mut bindings = Vec::new();
    if !dispatch {
        ffi.push(FfiArg::Pointer(owner.pointer.as_ptr()));
    }
    // Project each canonical native authority once. Everything below retains
    // these exact pointers; no containing Cell is reborrowed until return.
    let cells_pointer = std::ptr::addr_of_mut!(cells).cast::<Cell>();
    for index in 0..member.parameter_types.len() {
        if dispatch && source[index].is_none() {
            continue;
        }
        let pointer = if dispatch {
            let argument = if canonical[index] != index {
                let previous = indices
                    .iter()
                    .position(|i| *i == canonical[index])
                    .expect("admitted earlier alias");
                // SAFETY: a borrowed Automation wrapper owns no native storage.
                unsafe { std::ptr::read(&views[previous]) }
            } else {
                // SAFETY: sole projection of a disjoint, stable initialized cell.
                unsafe {
                    (&mut *cells_pointer.add(index))
                        .dispatch_argument(plan::is_by_ref(member, index))
                }
            };
            let pointer = if plan::is_by_ref(member, index) {
                // SAFETY: dispatch_argument initialized exactly VT_BYREF here.
                unsafe { argument.Anonymous.Anonymous.Anonymous.byref }
            } else {
                std::ptr::null_mut()
            };
            views.push(argument);
            pointer
        } else {
            let argument = if canonical[index] != index {
                ffi[canonical[index] + 1].clone()
            } else {
                // SAFETY: sole projection of a disjoint, stable initialized cell.
                unsafe { (&mut *cells_pointer.add(index)).argument(plan::is_by_ref(member, index)) }
            };
            let pointer = match &argument {
                FfiArg::Pointer(pointer) if plan::is_by_ref(member, index) => *pointer,
                _ => std::ptr::null_mut(),
            };
            ffi.push(argument);
            pointer
        };
        if canonical[index] == index
            && let Some(source) = source[index]
        {
            let pointer = match member.parameter_types[index] {
                P::ByRefLong => long_sync::Pointer::Long(pointer.cast()),
                P::ByRefDouble => long_sync::Pointer::Double(pointer.cast()),
                P::ByRefBoolean => long_sync::Pointer::Boolean(pointer.cast()),
                _ => continue,
            };
            bindings.push(long_sync::Binding { source, pointer });
        }
    }
    if !dispatch && member.return_type.is_some() {
        ffi.push(FfiArg::Pointer(output.pointer()));
    }
    let mut native_failure = None;
    // SAFETY: original canonical scalar pointers and caller owners span the
    // synchronous operation. Hooks use no reference across callback execution.
    let synchronization_failure = unsafe {
        long_sync::with_sync(arguments, &bindings, || {
            native_failure = if dispatch {
                // SAFETY: exact compiler-selected DISPID/accessor and prepared
                // native wrappers. One Invoke, no metadata lookup or retry.
                invoke_dispatch(owner, member, views, &mut dispatch_output)
            } else {
                // SAFETY: exact retained IID, checked slot and full native ABI.
                let entry = *(*(owner.pointer.as_ptr().cast::<*const *const c_void>()))
                    .add(member.vtable_slot.unwrap() as usize);
                crate::windows_vtable::clear_thread_error_info();
                let hr = call_via_libffi(entry as usize, &ffi, FfiReturnType::Long) as i32;
                // Preserve IErrorInfo before any decoding/QI/cleanup operation.
                let failure = (hr < 0).then(|| map_hresult(hr));
                owner.bridge.record_typed_vtable_call();
                failure
            };
        })
    }
    .err();
    let failure = native_failure.or(synchronization_failure);
    let mut writeback_failure = None;
    for index in 0..member.parameter_types.len() {
        if canonical[index] != index || !plan::is_by_ref(member, index) {
            continue;
        }
        if let Some(i) = source[index] {
            let decoded = cells[index]
                .value(owner, prepared.parameter_interfaces[index])
                .and_then(|value| arguments.set(i, value).map_err(fault));
            if let Err(error) = decoded {
                writeback_failure.get_or_insert(error);
            }
        }
    }
    if let Some(error) = failure.or(writeback_failure) {
        return Err(error);
    }
    if dispatch {
        dispatch_result(
            &mut dispatch_output,
            owner,
            member.return_type,
            prepared.result_interface,
        )
    } else {
        output.value(owner, prepared.result_interface)
    }
}

/// # Safety
/// The receiver is a retained exact dispinterface. Every argument borrows an
/// initialized stable native cell until the single synchronous Invoke returns.
unsafe fn invoke_dispatch(
    owner: &NativeReceiver,
    member: &TypeLibMemberMetadata,
    views: Vec<VARIANT>,
    output: &mut NativeVariant,
) -> Option<TypedFault> {
    use crate::TypeLibMemberInvokeKind as K;
    use windows_sys::Win32::System::Com::*;
    let mut arguments = Vec::with_capacity(views.len());
    // IDispatch receives the reversed source argument list. Omitted optional
    // tails do not occupy native positions, unlike vtable parameters.
    arguments.extend(views.into_iter().rev());
    let put = matches!(member.invoke_kind, K::PropertyPut | K::PropertyPutRef);
    let flags = match member.invoke_kind {
        K::Method => DISPATCH_METHOD,
        K::PropertyGet => DISPATCH_PROPERTYGET,
        K::PropertyPut => DISPATCH_PROPERTYPUT,
        K::PropertyPutRef => DISPATCH_PROPERTYPUTREF,
    };
    let mut named = crate::COM_DISPID_PROPERTYPUT;
    // SAFETY: receiver retains its exact IDispatch interface; views contain
    // initialized borrowed wrappers in the required Automation order.
    unsafe {
        invoke_dispatch_arguments(
            owner,
            owner.pointer.as_ptr().cast(),
            member.token,
            flags,
            arguments,
            if put {
                std::slice::from_mut(&mut named)
            } else {
                &mut []
            },
            output,
        )
    }
}

/// # Safety
/// receiver retains IDispatch, and arguments/named own initialized bounded
/// Automation wrappers throughout the single Invoke and exception collection.
unsafe fn invoke_dispatch_arguments(
    owner: &NativeReceiver,
    receiver: *mut crate::RawIDispatch,
    dispid: i32,
    flags: u16,
    mut arguments: Vec<VARIANT>,
    named: &mut [i32],
    output: &mut NativeVariant,
) -> Option<TypedFault> {
    use windows_sys::Win32::System::Com::*;
    let mut params = DISPPARAMS {
        rgvarg: if arguments.is_empty() {
            core::ptr::null_mut()
        } else {
            arguments.as_mut_ptr()
        },
        rgdispidNamedArgs: if named.is_empty() {
            core::ptr::null_mut()
        } else {
            named.as_mut_ptr()
        },
        cArgs: arguments.len() as u32,
        cNamedArgs: named.len() as u32,
    };
    // SAFETY: zero is the documented empty EXCEPINFO state.
    let mut exception: EXCEPINFO = unsafe { std::mem::zeroed() };
    let mut argument_error = u32::MAX;
    crate::windows_vtable::clear_thread_error_info();
    // SAFETY: exact QI'd dispinterface has the standard seven-entry IDispatch
    // prefix; initialized input/output/exception cells span the call.
    let hr = unsafe {
        ((*(*receiver).vtbl).invoke)(
            receiver.cast(),
            dispid,
            &crate::windows_client::IID_NULL,
            owner.library.locale_id.unwrap_or(0x0400),
            flags,
            &mut params,
            output.as_mut_ptr(),
            &mut exception,
            &mut argument_error,
        )
    };
    // IErrorInfo must be captured before deferred EXCEPINFO fill or cleanup.
    let fallback = (hr < 0).then(|| map_hresult(hr));
    if let Some(fill) = exception.pfnDeferredFillIn {
        // SAFETY: COM supplies this deferred fill function and its own live
        // EXCEPINFO. It is called exactly once before consuming owned BSTRs.
        unsafe {
            fill(&mut exception);
        }
    }
    // SAFETY: Invoke/deferred fill transfers each non-null BSTR exactly once.
    let exception = unsafe { crate::windows_invoke::take_excepinfo(&mut exception) };
    owner.bridge.record_typed_dispatch_call();
    fallback.map(|mut fault| {
        let failure = crate::windows_invoke::ComInvokeFailure {
            label: "typed-prebound",
            dispid,
            hr: Some(hr),
            arg_err: (argument_error != u32::MAX).then_some(argument_error),
            excep: exception,
            detail: None,
        };
        fault.number = failure.vba_error_number();
        if let Some(info) = failure.excep {
            fault.description = info
                .description
                .map(|s| s.to_string_lossy())
                .unwrap_or(fault.description);
            fault.source = info.source.map(|s| s.to_string_lossy()).or(fault.source);
            fault.help_file = info
                .help_file
                .map(|s| s.to_string_lossy())
                .or(fault.help_file);
            fault.help_context = info.help_context.map(|v| v as i32).or(fault.help_context);
        }
        fault
    })
}

fn dispatch_result(
    output: &mut NativeVariant,
    owner: &NativeReceiver,
    ty: Option<P>,
    interface: Option<usize>,
) -> Result<Value, TypedFault> {
    if ty.is_none() {
        return Ok(Value::Empty);
    }
    let value = output.value_with_interface(owner, interface)?;
    Ok(match plan::carrier(ty.unwrap()).ok_or_else(|| fault(13))? {
        T::Variant => Value::Variant(value),
        T::Long => Value::Long(value.as_i32().ok_or_else(|| fault(13))?),
        T::Double => Value::Double(value.as_f64().ok_or_else(|| fault(13))?),
        T::Boolean => Value::Boolean(value.as_bool().ok_or_else(|| fault(13))?),
        T::String => Value::String(value.as_bstr().ok_or_else(|| fault(13))?),
        T::HostObject if value.vtype() == VarType::Object => Value::Object(
            value
                .as_object_ref()
                .map(|object| HostObject::from_object_ref(&object).ok_or_else(|| fault(13)))
                .transpose()?,
        ),
        _ => return Err(fault(13)),
    })
}
