//! Descriptor-bound calls into in-process Automation vtables on Linux x86-64.

use crate::call::{ComArg, ComArgValue, ComFault};
pub use crate::early_args::Coerce;
use crate::early_args::{
    VT_ARRAY, VT_BOOL, VT_BSTR, VT_CY, VT_DATE, VT_DISPATCH, VT_I2, VT_I4, VT_I8, VT_R4, VT_R8,
    VT_RECORD, VT_UI1, VT_VARIANT, arrange, coerce_argument, omitted_argument, param_vt, rules,
    wire_type, write_back,
};
use crate::typelib::{
    ComInterfaceIid, OptionalParamDefault, SourceTypeKind, TypeLibMemberMetadata, TypeLibParamType,
    TypeLibWireType,
};
use crate::windows_ffi_bridge::{FfiParamType, FfiReturnType, PreparedNativeCall};
use calcvba_runtime::com::IID_IDISPATCH;
use calcvba_runtime::safe_array::SafeArray;
use calcvba_runtime::{Guid, ObjectRef, ObjectRefExt, VarType, Variant, VariantCore};
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::ptr;

/// Takes the native result cell and its HRESULT, producing a CalcVBA-owned result.
pub type ResultConsumer<'a> = &'a dyn Fn(VariantCore, i32) -> Result<Variant, ComFault>;

/// Call a registered dual-interface slot using the System V ABI and its declared Automation types.
///
/// # Safety
/// The host must supply the member descriptor for the receiver's actual System V interface,
/// including the vtable bound and native signature. Reference arguments must point to live writable
/// cells throughout the call. A callee that transfers or frees a BSTR or another owning Automation
/// payload must use the CalcVBA Automation allocator for that payload. Invoke on the owning thread
/// and apply host policy before calling.
pub unsafe fn invoke(
    object: &ObjectRef,
    member: &TypeLibMemberMetadata,
    args: &[ComArg<'_>],
    coerce: Coerce<'_>,
) -> Result<Variant, ComFault> {
    // SAFETY: the caller guarantees the signature, cell lifetimes and allocator.
    unsafe { invoke_slot(object, member, args, coerce, None) }
}

/// Call a slot whose return payload uses the host's Automation allocator. The consumer
/// is called once when the signature has a return slot, including on a failed HRESULT.
///
/// # Safety
/// Supply the actual interface, signature, bound and reference cells as for [`invoke`].
/// The consumer must account for every owned payload in the returned cell and use the callee's
/// allocator to release it, including when conversion fails. The returned Variant uses CalcVBA
/// ownership. Borrowed payload arguments remain alive for the call. Invoke on the owning thread
/// and apply host policy before calling.
pub unsafe fn invoke_with_result(
    object: &ObjectRef,
    member: &TypeLibMemberMetadata,
    args: &[ComArg<'_>],
    coerce: Coerce<'_>,
    consume_result: ResultConsumer<'_>,
) -> Result<Variant, ComFault> {
    // SAFETY: the caller guarantees the slot signature, cell lifetimes and result consumer.
    unsafe { invoke_slot(object, member, args, coerce, Some(consume_result)) }
}

unsafe fn invoke_slot(
    object: &ObjectRef,
    member: &TypeLibMemberMetadata,
    args: &[ComArg<'_>],
    coerce: Coerce<'_>,
    consume_result: Option<ResultConsumer<'_>>,
) -> Result<Variant, ComFault> {
    crate::authorize_native_com("com.invoke", &member.name).map_err(|description| ComFault {
        description: Some(description.into()),
        ..ComFault::number(70)
    })?;
    let slot = member
        .vtable_slot
        .filter(|&slot| slot >= 7 && member.vtable_slot_bound.is_some_and(|bound| slot < bound))
        .ok_or_else(unsupported)?;
    let iid = member
        .interface_iid
        .filter(|iid| !iid.is_null())
        .ok_or_else(unsupported)?;
    if !member.is_dual
        || member.source_typekind != Some(SourceTypeKind::Interface)
        || member
            .parameter_optional_defaults
            .iter()
            .any(|rule| matches!(rule, OptionalParamDefault::ParamArray))
        || (!member.parameter_wire_types.is_empty()
            && member.parameter_wire_types.len() != member.parameter_types.len())
    {
        return Err(unsupported());
    }

    let positional = arrange(member, args)?;
    let mut arguments = Vec::with_capacity(member.parameter_types.len());
    for (index, (value, rule)) in positional.into_iter().zip(rules(member)).enumerate() {
        let ty = member.parameter_types[index];
        let wire = wire_type(member, index);
        let iid = member
            .parameter_iids
            .get(index)
            .copied()
            .flatten()
            .filter(|iid| !iid.is_null())
            .map(guid);
        if !supports_wire(&wire, ty)
            || (matches!(wire, TypeLibWireType::InterfacePointer { .. }) && iid.is_none())
        {
            return Err(unsupported());
        }
        let (vt, by_ref) = param_vt(ty, &wire);
        if by_ref
            && (vt == VT_DISPATCH
                || (consume_result.is_some() && matches!(vt, VT_BSTR | VT_VARIANT)))
        {
            return Err(unsupported());
        }
        // SAFETY: forwarded from the caller for each live reference cell.
        arguments.push(unsafe { Argument::new(vt, by_ref, iid, value, rule, coerce) }?);
    }
    let result = member
        .return_type
        .map(|ty| {
            let fallback = TypeLibWireType::Automation(ty);
            let wire = member.return_wire_type.as_ref().unwrap_or(&fallback);
            if !supports_wire(wire, ty) {
                return Err(unsupported());
            }
            let (vt, by_ref) = param_vt(ty, wire);
            if by_ref {
                return Err(unsupported());
            }
            let (kind, _) = abi(vt)?;
            let value = if kind == VarType::ArrayVariant {
                Variant::unallocated_array(vt & !VT_ARRAY)
            } else {
                Variant::zeroed(kind)
            };
            Ok((vt, value))
        })
        .transpose()?;

    let interface = query_interface(object, guid(iid))?;
    // SAFETY: the host supplies the actual signature and bound of this retained interface.
    let address = unsafe { *interface.vtbl().cast::<usize>().add(usize::from(slot)) };
    if address == 0 {
        return Err(unsupported());
    }

    let mut receiver = interface.raw_iunknown();
    let pointer_arg = FfiParamType::Scalar(FfiReturnType::LongPtr);
    let mut types = vec![pointer_arg];
    let mut cells = vec![(&raw mut receiver).cast::<c_void>()];
    for arg in &mut arguments {
        types.push(if arg.by_ref { pointer_arg } else { arg.abi });
        cells.push(arg.ffi_cell());
    }
    let (result_vt, result) = result.unwrap_or_else(|| (VT_VARIANT, Variant::empty()));
    let mut result = ManuallyDrop::new(result);
    let mut output = cell_ptr(&mut result, result_vt);
    if member.return_type.is_some() {
        types.push(pointer_arg);
        cells.push((&raw mut output).cast());
    }

    let call = PreparedNativeCall::new_with_params(address, &types, FfiReturnType::Long);
    let mut hr = 0i64;
    // SAFETY: the retained interface supplies the validated slot, and the argument
    // cells, aliases and result remain live and aligned for the entire call.
    unsafe { call.invoke_cells(&mut cells, (&raw mut hr).cast()) };
    let hr = hr as i32;
    let result = match consume_result {
        Some(consume) if member.return_type.is_some() => consume(result.core(), hr),
        _ => Ok(ManuallyDrop::into_inner(result)),
    };
    let mut write_back_fault = None;
    for arg in &arguments {
        if let Some(reference) = arg.write_back
            && let Err(fault) = write_back(reference, &arg.value, coerce)
        {
            write_back_fault.get_or_insert(fault);
        }
    }
    if hr < 0 {
        let number = if hr as u32 & 0xffff_0000 == 0x800a_0000 {
            hr & 0xffff
        } else {
            hr
        };
        return Err(ComFault {
            hresult: Some(hr),
            ..ComFault::number(number)
        });
    }
    if let Some(fault) = write_back_fault {
        return Err(fault);
    }
    let result = result?;
    if result_vt == VT_DISPATCH
        && let Some(object) = result.as_object_ref()
    {
        return Ok(match query_interface(&object, IID_IDISPATCH) {
            Ok(dispatch) => Variant::from_object_ref(dispatch),
            Err(_) => Variant::from_unknown_ref(object),
        });
    }
    Ok(result)
}

fn supports_wire(wire: &TypeLibWireType, ty: TypeLibParamType) -> bool {
    match wire {
        TypeLibWireType::Automation(wire_type) => *wire_type == ty,
        TypeLibWireType::InterfacePointer { .. } => ty == TypeLibParamType::Object,
        TypeLibWireType::SafeArrayVariant => ty == TypeLibParamType::Variant,
        TypeLibWireType::SafeArray {
            element_vt,
            record_info: None,
        } => {
            ty == TypeLibParamType::Variant
                && SafeArray::supports_intrinsic_element_vartype(*element_vt)
        }
        _ => false,
    }
}

fn guid(iid: ComInterfaceIid) -> Guid {
    Guid::new(iid.data1, iid.data2, iid.data3, iid.data4)
}

fn query_interface(object: &ObjectRef, iid: Guid) -> Result<ObjectRef, ComFault> {
    let mut interface = ptr::null_mut();
    // SAFETY: ObjectRef retains the receiver and its IUnknown vtable on this thread.
    let hr = unsafe {
        ((*object.vtbl()).query_interface)(object.raw_iunknown().cast(), &iid, &mut interface)
    };
    if hr < 0 {
        return Err(ComFault {
            hresult: Some(hr),
            ..ComFault::number(430)
        });
    }
    // SAFETY: QueryInterface returned one owned reference to the requested interface.
    unsafe { ObjectRef::from_raw_iunknown_owned(interface.cast()) }
        .ok_or_else(|| ComFault::number(430))
}

fn object_argument(value: &Variant, iid: Option<Guid>) -> Result<Variant, ComFault> {
    if value.vtype() != VarType::Object {
        return Err(ComFault::number(13));
    }
    let Some(object) = value
        .as_object_ref()
        .filter(|object| !object.is_nothing_placeholder())
    else {
        return Ok(Variant::nothing());
    };
    if iid.is_none() && value.raw_vt() == VT_DISPATCH {
        return Ok(value.clone());
    }
    query_interface(&object, iid.unwrap_or(IID_IDISPATCH))
        .map(Variant::from_object_ref)
        .map_err(|_| ComFault::number(13))
}

struct Argument<'a> {
    value: Variant,
    pointer: *mut u8,
    by_ref: bool,
    vt: u16,
    abi: FfiParamType,
    write_back: Option<&'a Variant>,
}

impl<'a> Argument<'a> {
    // The caller supplies any reference cell and guarantees its pointee's lifetime.
    unsafe fn new(
        vt: u16,
        by_ref: bool,
        iid: Option<Guid>,
        arg: Option<ComArg<'a>>,
        rule: Option<&OptionalParamDefault>,
        coerce: Coerce<'_>,
    ) -> Result<Self, ComFault> {
        let (_, abi) = abi(vt)?;
        let convert = |value: &Variant| {
            if vt == VT_DISPATCH {
                object_argument(value, iid)
            } else {
                coerce_argument(value, vt, coerce)
            }
        };
        let (value, pointer, write_back) = match arg.map(|arg| arg.value) {
            None | Some(ComArgValue::Missing) => {
                (omitted_argument(rule, vt, coerce)?, ptr::null_mut(), None)
            }
            Some(ComArgValue::Value(value) | ComArgValue::ByValOverride(value)) => {
                (convert(value)?, ptr::null_mut(), None)
            }
            Some(ComArgValue::Reference(reference)) => {
                let (target, pointer) = reference
                    .byref_target()
                    .filter(|(_, pointer)| !pointer.is_null())
                    .ok_or_else(|| ComFault::number(13))?;
                if by_ref && target == vt {
                    if vt == VT_VARIANT {
                        // SAFETY: the caller supplies a live Variant behind the alias.
                        check_variant(unsafe { &*pointer.cast::<Variant>() })?;
                    }
                    return Ok(Self {
                        value: Variant::empty(),
                        pointer,
                        by_ref,
                        vt,
                        abi,
                        write_back: None,
                    });
                }
                if by_ref && vt == VT_VARIANT {
                    (reference.clone_reference(), ptr::null_mut(), None)
                } else {
                    let current = reference.try_clone().map_err(|_| ComFault::number(13))?;
                    (
                        convert(&current)?,
                        ptr::null_mut(),
                        by_ref.then_some(reference),
                    )
                }
            }
        };
        if vt == VT_VARIANT {
            check_variant(&value)?;
        } else if value.raw_vt() != vt {
            return Err(ComFault::number(13));
        }
        Ok(Self {
            value,
            pointer,
            by_ref,
            vt,
            abi,
            write_back,
        })
    }

    fn ffi_cell(&mut self) -> *mut c_void {
        let cell = cell_ptr(&mut self.value, self.vt);
        if self.by_ref {
            if self.pointer.is_null() {
                self.pointer = cell;
            }
            (&raw mut self.pointer).cast()
        } else {
            cell.cast()
        }
    }
}

fn cell_ptr(value: &mut Variant, vt: u16) -> *mut u8 {
    let cell = &raw mut *value;
    if vt == VT_VARIANT {
        cell.cast()
    } else {
        Variant::payload_ptr(cell)
    }
}

fn check_variant(value: &Variant) -> Result<(), ComFault> {
    if value.vtype() == VarType::Record || value.array_element_vartype() == Some(VT_RECORD) {
        Err(unsupported())
    } else {
        Ok(())
    }
}

fn abi(vt: u16) -> Result<(VarType, FfiParamType), ComFault> {
    use FfiReturnType as F;
    let (kind, ffi) = match vt {
        VT_I2 => (VarType::Integer, F::Integer),
        VT_I4 => (VarType::Long, F::Long),
        VT_I8 => (VarType::LongLong, F::LongLong),
        VT_R4 => (VarType::Single, F::Single),
        VT_R8 => (VarType::Double, F::Double),
        VT_CY => (VarType::Currency, F::LongLong),
        VT_DATE => (VarType::Date, F::Double),
        VT_BOOL => (VarType::Boolean, F::Boolean),
        VT_UI1 => (VarType::Byte, F::Byte),
        VT_BSTR => (VarType::String, F::LongPtr),
        VT_DISPATCH => (VarType::Object, F::LongPtr),
        VT_VARIANT => return Ok((VarType::Empty, FfiParamType::Variant)),
        vt if vt & VT_ARRAY != 0 => (VarType::ArrayVariant, F::LongPtr),
        _ => return Err(unsupported()),
    };
    Ok((kind, FfiParamType::Scalar(ffi)))
}

fn unsupported() -> ComFault {
    ComFault::number(438)
}
