//! One descriptor-planned native member operation, using the JIT's COM cells.
use calcvba_host_api::{
    TypedContext, TypedFault,
    object::{DynamicArgument, DynamicMemberCall, DynamicMemberKind},
};
#[cfg(windows)]
use calcvba_host_api::{
    Value,
    object::planned_slots::{CallerSyncPhase, MemberArguments},
};
#[cfg(windows)]
use calcvba_rt_abi::host_entry::value::{from_variant, to_variant};
use calcvba_rt_abi::native_export::{Context, NativeMemberBinding, NativeMemberCall};
use calcvba_runtime::ObjectRefExt;
use calcvba_runtime::{ObjectRef, Variant};
use std::{collections::HashMap, rc::Rc};

pub(super) type Calls = HashMap<usize, Rc<NativeMemberCall>>;

fn fault(number: i32) -> TypedFault {
    TypedFault {
        number,
        description: calcvba_runtime::default_error_message(number).into(),
        source: None,
        help_file: None,
        help_context: None,
    }
}

/// An object this image's runtime did not make and the host does not stand for: a COM object
/// of the image's client.
#[cfg(not(windows))]
fn foreign(object: &ObjectRef) -> bool {
    !object.is_compat_object() && calcvba_host_api::HostObject::from_object_ref(object).is_none()
}

/// A class that the host stands in for where there is no system COM, such as
/// `Scripting.FileSystemObject`: the host itself takes its calls.
#[cfg(not(windows))]
fn portable(object: &ObjectRef) -> bool {
    object.is_compat_object()
        && !object.is_project_instance()
        && !object.is_nothing_placeholder()
        && object.native_collection_snapshot().is_none()
        && calcvba_hal::host_objects::host_object(object).is_none()
}

/// A late-bound call of a [`portable`] class, by the route the engines take.
#[cfg(not(windows))]
fn portable_dispatch(
    host: &dyn calcvba_hal::HostServices,
    receiver: &ObjectRef,
    call: &DynamicMemberCall,
    values: &mut [Variant],
) -> Result<Variant, TypedFault> {
    use calcvba_com::call::{ComArg, ComArgValue, ComCallKind, ComMember};
    let missing = Variant::from_error_code(0x80020004u32 as i32);
    // A callee writes a ByRef argument through its reference, into `values`.
    let references: Vec<_> = values
        .iter_mut()
        .zip(&call.arguments)
        .map(|(value, argument)| {
            // SAFETY: `values` outlives the call and isn't used until it is over.
            (argument.by_ref && *value != missing)
                .then(|| unsafe { Variant::by_ref(0x0C, (&raw mut *value).cast()) })
        })
        .collect();
    let arguments: Vec<_> = values
        .iter()
        .zip(&references)
        .zip(&call.arguments)
        .map(|((value, reference), argument)| ComArg {
            value: match reference {
                Some(reference) => ComArgValue::Reference(reference),
                None if *value == missing => ComArgValue::Missing,
                None => ComArgValue::Value(value),
            },
            name: argument.name.as_deref(),
        })
        .collect();
    let member = match call.name.as_deref() {
        Some(name) => ComMember::Name(name),
        None => ComMember::Id(0),
    };
    let kind = match call.kind {
        DynamicMemberKind::Method => ComCallKind::Method,
        DynamicMemberKind::Get => ComCallKind::Get,
        DynamicMemberKind::Let => ComCallKind::Let,
        DynamicMemberKind::Set => ComCallKind::Set,
    };
    calcvba_hal::host_objects::call_late(host, receiver, member, kind, &arguments).map_err(
        |error| {
            let fault = calcvba_rt_abi::Fault::from_hal(error);
            TypedFault {
                number: fault.code,
                description: fault.message.to_string(),
                source: fault.source.map(|text| text.to_string()),
                help_file: fault.help_file.map(|text| text.to_string()),
                help_context: fault.help_context,
            }
        },
    )
}

/// Where there is no system COM, a client's object takes a late-bound call on its own
/// `IDispatch`, and the host takes that of a class it stands in for. `None` for a host object.
///
/// # Safety
/// Receiver is a live COM object of this thread.
#[cfg(not(windows))]
unsafe fn own_dispatch(
    host: &dyn calcvba_hal::HostServices,
    receiver: &ObjectRef,
    call: &DynamicMemberCall,
    values: &mut [Variant],
    context: &mut TypedContext,
) -> Option<Result<Variant, TypedFault>> {
    if portable(receiver) {
        return Some(portable_dispatch(host, receiver, call, values));
    }
    foreign(receiver)
        // SAFETY: inherited; the object is a client's own COM object.
        .then(|| unsafe { calcvba_com::late_dispatch::invoke(receiver, call, values, context) })
}

/// Windows COM takes every late-bound call on a foreign object.
#[cfg(windows)]
unsafe fn own_dispatch(
    _: &dyn calcvba_hal::HostServices,
    _: &ObjectRef,
    _: &DynamicMemberCall,
    _: &mut [Variant],
    _: &mut TypedContext,
) -> Option<Result<Variant, TypedFault>> {
    None
}

/// Where there is no system COM, `For Each` over a client's object reads that object's own
/// enumerator: `None` when the host enumerates it.
///
/// # Safety
/// Context is the active frame's; object is a live COM object of this thread.
#[cfg(not(windows))]
pub(super) unsafe fn own_enumerator(
    context: *mut Context,
    object: &ObjectRef,
) -> Option<Result<calcvba_com::late_dispatch::Enumerator, i32>> {
    foreign(object).then(|| {
        // SAFETY: inherited; a failure is published as the frame's error.
        unsafe {
            calcvba_com::late_dispatch::Enumerator::of(object, &mut *context.cast::<TypedContext>())
                .map_err(|fault| {
                    super::execution::typed_fault(context, fault)
                        .err()
                        .unwrap_or(5)
                })
        }
    })
}

/// What a client's object is worth where a value is wanted (an operator's operand, a library
/// function's argument): its default member, read with no arguments until the answer is no
/// such object, as VM3 and the JIT read it. Every other value comes back as it is.
///
/// # Safety
/// Context is the active frame's; an object in `value` is a live COM object of this thread.
#[cfg(not(windows))]
pub(super) unsafe fn own_value(context: *mut Context, mut value: Variant) -> Result<Variant, i32> {
    for _ in 0..64 {
        let Some(object) = value
            .as_object_ref()
            .filter(|object| foreign(object) || portable(object))
        else {
            return Ok(value);
        };
        let call = DynamicMemberCall {
            name: None,
            kind: DynamicMemberKind::Get,
            arguments: Vec::new(),
        };
        // SAFETY: inherited; a failure is published as the frame's error.
        value = unsafe {
            own_dispatch(
                super::services::host(context).as_ref(),
                &object,
                &call,
                &mut [],
                &mut *context.cast::<TypedContext>(),
            )
            .unwrap_or_else(|| Err(fault(438)))
            .map_err(|fault| {
                super::execution::typed_fault(context, fault)
                    .err()
                    .unwrap_or(5)
            })?
        };
    }
    Err(28)
}

/// On Windows the host's COM stands for every object of a client.
///
/// # Safety
/// None: the value is handed back.
#[cfg(windows)]
pub(super) unsafe fn own_value(_: *mut Context, value: Variant) -> Result<Variant, i32> {
    Ok(value)
}

/// # Safety
/// Array owns an initialized Variant; kinds/indices span rank native cells. Value is an
/// initialized native cell of kind, writable for a get and borrowed for a store.
#[cfg(windows)]
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)] // Explicit native cell/vector ABI.
pub unsafe extern "C" fn cvb_variant_index(
    context: *mut Context,
    array: *mut u8,
    kinds: *const u32,
    indices: *const *const u8,
    rank: u32,
    cell: *mut u8,
    kind: u32,
    store: u32,
) -> i32 {
    let result = (|| -> Result<(), TypedFault> {
        // SAFETY: all cells are retained by the active compiled frame; no state
        // borrow spans the host call or owning result conversion.
        unsafe {
            let native = super::values::borrowed(array, 12);
            let tag = native.Anonymous.Anonymous.vt;
            let mut actuals = (0..rank as usize)
                .map(|index| value(context, indices.add(index).read(), kinds.add(index).read()))
                .collect::<Result<Vec<_>, _>>()?;
            if tag & 0x2000 != 0 {
                let indices = actuals
                    .iter()
                    .map(|index| {
                        calcvba_eval::arith::int(index)
                            .map_err(|error| fault(error.code))
                            .and_then(|index| i32::try_from(index).map_err(|_| fault(6)))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let pointer = native.Anonymous.Anonymous.Anonymous.parray;
                let element = u32::from(tag & 0x0fff);
                let status = if store == 0 {
                    super::values::cvb_array_get(
                        &pointer,
                        indices.as_ptr(),
                        rank,
                        element,
                        cell,
                        kind,
                    )
                } else {
                    super::values::cvb_array_set(
                        &pointer,
                        indices.as_ptr(),
                        rank,
                        element,
                        cell,
                        kind,
                    )
                };
                return if status == 0 {
                    Ok(())
                } else {
                    Err(fault(status))
                };
            }
            if !matches!(tag, 9 | 13) {
                return Err(fault(13));
            }
            let receiver = object(array, 12)?;
            let member_kind = if store == 0 {
                DynamicMemberKind::Get
            } else {
                let input = value(context, cell, kind)?;
                let member_kind = if input.vtype() == calcvba_runtime::VarType::Object {
                    DynamicMemberKind::Set
                } else {
                    DynamicMemberKind::Let
                };
                actuals.push(input);
                member_kind
            };
            let arguments = (0..actuals.len())
                .map(|alias| DynamicArgument {
                    name: None,
                    by_ref: false,
                    alias,
                })
                .collect();
            let call = DynamicMemberCall {
                name: None,
                kind: member_kind,
                arguments,
            };
            let result = if receiver.native_collection_snapshot().is_some() {
                calcvba_rt_abi::host_entry::collection::invoke(
                    &receiver,
                    "Item",
                    &actuals,
                    &call.arguments,
                )
                .map_err(fault)?
            } else if receiver.is_project_instance() {
                return Err(fault(438));
            } else {
                let host = super::services::host(context);
                let prepared = host
                    .com()
                    .prepare_dynamic_object(receiver)
                    .map_err(|error| TypedFault {
                        number: error.host_error_code.unwrap_or(13),
                        description: error.message,
                        source: None,
                        help_file: None,
                        help_context: None,
                    })?;
                prepared.invoke_dynamic(
                    &call,
                    &mut actuals,
                    &mut *context.cast::<TypedContext>(),
                )?
            };
            if store == 0 {
                super::services::write(context, cell, kind, &result).map_err(fault)?;
            }
            Ok(())
        }
    })();
    match result {
        Ok(()) => 0,
        // SAFETY: only the active owning frame's error state is updated.
        Err(error) => unsafe {
            super::execution::typed_fault(context, error)
                .err()
                .unwrap_or(5)
        },
    }
}

/// # Safety
/// Array owns an initialized Variant; kinds/indices span rank native cells. Value is an
/// initialized native cell of kind, writable for a get and borrowed for a store.
#[cfg(not(windows))]
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)] // Explicit native cell/vector ABI.
pub unsafe extern "C" fn cvb_variant_index(
    context: *mut Context,
    array: *mut u8,
    kinds: *const u32,
    indices: *const *const u8,
    rank: u32,
    cell: *mut u8,
    kind: u32,
    store: u32,
) -> i32 {
    let result = (|| -> Result<(), TypedFault> {
        // SAFETY: all cells are retained by the active compiled frame; no state
        // borrow spans the host call or owning result conversion.
        unsafe {
            let tag = array.cast::<u16>().read();
            let mut actuals = (0..rank as usize)
                .map(|index| value(context, indices.add(index).read(), kinds.add(index).read()))
                .collect::<Result<Vec<_>, _>>()?;
            if tag & 0x4000 != 0 {
                return Err(fault(13));
            }
            if tag & 0x2000 != 0 {
                let indices = actuals
                    .iter()
                    .map(|index| {
                        calcvba_eval::arith::int(index)
                            .map_err(|error| fault(error.code))
                            .and_then(|index| i32::try_from(index).map_err(|_| fault(6)))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let pointer = array.add(8).cast::<*mut std::ffi::c_void>().read();
                let element = u32::from(tag & 0x0fff);
                let status = if store == 0 {
                    super::values::cvb_array_get(
                        &pointer,
                        indices.as_ptr(),
                        rank,
                        element,
                        cell,
                        kind,
                    )
                } else {
                    super::values::cvb_array_set(
                        &pointer,
                        indices.as_ptr(),
                        rank,
                        element,
                        cell,
                        kind,
                    )
                };
                return if status == 0 {
                    Ok(())
                } else {
                    Err(fault(status))
                };
            }
            if !matches!(tag, 9 | 13) {
                return Err(fault(13));
            }
            let receiver = object(array, 12)?;
            let member_kind = if store == 0 {
                DynamicMemberKind::Get
            } else {
                let input = value(context, cell, kind)?;
                let member_kind = if input.vtype() == calcvba_runtime::VarType::Object {
                    DynamicMemberKind::Set
                } else {
                    DynamicMemberKind::Let
                };
                actuals.push(input);
                member_kind
            };
            let arguments = (0..actuals.len())
                .map(|alias| DynamicArgument {
                    name: None,
                    by_ref: false,
                    alias,
                })
                .collect();
            let call = DynamicMemberCall {
                name: None,
                kind: member_kind,
                arguments,
            };
            let result = if receiver.native_collection_snapshot().is_some() {
                calcvba_rt_abi::host_entry::collection::invoke(
                    &receiver,
                    "Item",
                    &actuals,
                    &call.arguments,
                )
                .map_err(fault)?
            } else if receiver.is_project_instance() {
                return Err(fault(438));
            } else if let Some(result) = own_dispatch(
                super::services::host(context).as_ref(),
                &receiver,
                &call,
                &mut actuals,
                &mut *context.cast::<TypedContext>(),
            ) {
                result?
            } else {
                let host = super::services::host(context);
                let prepared = host
                    .com()
                    .prepare_dynamic_object(receiver)
                    .map_err(|error| TypedFault {
                        number: error.host_error_code.unwrap_or(13),
                        description: error.message,
                        source: None,
                        help_file: None,
                        help_context: None,
                    })?;
                prepared.invoke_dynamic(
                    &call,
                    &mut actuals,
                    &mut *context.cast::<TypedContext>(),
                )?
            };
            if store == 0 {
                super::services::write(context, cell, kind, &result).map_err(fault)?;
            }
            Ok(())
        }
    })();
    match result {
        Ok(()) => 0,
        // SAFETY: only the active owning frame's error state is updated.
        Err(error) => unsafe {
            super::execution::typed_fault(context, error)
                .err()
                .unwrap_or(5)
        },
    }
}

/// `ReDim` of a Variant: `ReDim Preserve` resizes the array it holds, keeping its element
/// type; otherwise the Variant receives a new array of `kind` elements.
///
/// # Safety
/// cell is an initialized Variant; pairs spans rank lower/upper pairs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_variant_redim(
    cell: *mut u8,
    kind: u32,
    rank: u32,
    pairs: *const i32,
    preserve: u32,
    context: *const Context,
) -> i32 {
    super::values::boundary(|| {
        // SAFETY: the active frame owns the Variant; a replacement array is complete
        // before the previous value is released.
        unsafe {
            let tag = cell.cast::<u16>().read();
            if tag & 0x4000 != 0 {
                return Err(13);
            }
            let held = cell.add(8).cast::<*mut std::ffi::c_void>();
            if tag & 0x2000 != 0 && preserve != 0 && !held.read().is_null() {
                let status = super::values::cvb_array_redim_encoded(
                    held.cast(),
                    u32::from(tag & 0x0fff),
                    rank,
                    pairs,
                    1,
                    0,
                    context,
                );
                return if status == 0 { Ok(()) } else { Err(status) };
            }
            if tag & 0x2000 != 0 && calcvba_runtime::safe_array::is_locked_raw(held.read().cast()) {
                return Err(10);
            }
            let mut fresh = std::ptr::null_mut();
            let status = super::values::cvb_array_redim_encoded(
                &mut fresh, kind, rank, pairs, 0, 0, context,
            );
            if status != 0 {
                return Err(status);
            }
            *cell.cast::<Variant>() = Variant::empty();
            cell.cast::<u16>().write(0x2000 | kind as u16);
            held.write(fresh.cast());
        }
        Ok(())
    })
}

/// Index the array a project object holds in field `field`, in place.
///
/// # Safety
/// Object is a retained project instance or null; the remaining arguments are those of
/// `cvb_variant_index`.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)] // Explicit native cell/vector ABI.
pub unsafe extern "C" fn cvb_class_field_index(
    context: *mut Context,
    object: *mut calcvba_runtime::object_ref::RawRuntimeIUnknown,
    field: i32,
    kinds: *const u32,
    indices: *const *const u8,
    rank: u32,
    cell: *mut u8,
    kind: u32,
    store: u32,
) -> i32 {
    // SAFETY: the retained object keeps its field storage alive for this call. The
    // array element paths of cvb_variant_index run no VBA code while the field is borrowed.
    unsafe {
        let located = match ObjectRef::from_raw_iunknown_addref(object) {
            None => Err(91),
            Some(object) if !object.is_project_instance() => Err(13),
            Some(object) => object
                .project_field_cell(field)
                .map(|field| (object, field))
                .ok_or(438),
        };
        match located {
            Ok((_object, field)) => cvb_variant_index(
                context,
                field.cast(),
                kinds,
                indices,
                rank,
                cell,
                kind,
                store,
            ),
            Err(number) => super::execution::typed_fault(context, fault(number))
                .err()
                .unwrap_or(5),
        }
    }
}

/// # Safety
/// Receiver has its declared native kind and out is a writable class index.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_member_route(
    _context: *mut Context,
    cell: *const u8,
    kind: u32,
    out: *mut i32,
) -> i32 {
    super::values::boundary(|| {
        // SAFETY: the caller retains the receiver through the temporary owner.
        unsafe {
            if kind == 12 && !matches!(cell.cast::<u16>().read(), 9 | 13) {
                out.write(-1);
                return Ok(());
            }
            let reference = object(cell, kind).map_err(|fault| fault.number)?;
            out.write(if reference.is_project_instance() {
                reference.route_key()
            } else {
                -1
            });
        }
        Ok(())
    })
}

#[cfg(windows)]
fn snapshot(value: &Value) -> Result<Variant, TypedFault> {
    let Some(slot) = value.borrow_slot() else {
        return Ok(Variant::empty());
    };
    // SAFETY: the Value retains this exact carrier through the independent copy.
    unsafe { calcvba_host_api::value::retain_bits(slot.ty(), slot.bits()) }
        .map(to_variant)
        .map_err(fault)
}

#[cfg(windows)]
unsafe fn object(cell: *const u8, kind: u32) -> Result<ObjectRef, TypedFault> {
    // SAFETY: the generated caller retains an exact native cell. QI/retention
    // needs only IUnknown, including for interfaces that have no IDispatch.
    unsafe {
        let native = super::values::borrowed(cell, kind);
        let tag = native.Anonymous.Anonymous.vt;
        if !matches!(tag, 9 | 13) {
            return Err(fault(424));
        }
        ObjectRef::from_raw_iunknown_addref(native.Anonymous.Anonymous.Anonymous.punkVal.cast())
            .ok_or_else(|| fault(91))
    }
}

#[cfg(windows)]
unsafe fn value(context: *mut Context, cell: *const u8, kind: u32) -> Result<Variant, TypedFault> {
    // SAFETY: only object cells bypass Automation decoding, to preserve a raw
    // IUnknown-only interface until its imported IID has selected the view.
    unsafe {
        let native = super::values::borrowed(cell, kind);
        if matches!(native.Anonymous.Anonymous.vt, 9 | 13) {
            let pointer = native.Anonymous.Anonymous.Anonymous.punkVal;
            return Ok(ObjectRef::from_raw_iunknown_addref(pointer.cast())
                .map_or_else(Variant::nothing, Variant::from_object_ref));
        }
        super::services::read(context, cell, kind).map_err(fault)
    }
}

#[cfg(not(windows))]
unsafe fn object(cell: *const u8, kind: u32) -> Result<ObjectRef, TypedFault> {
    // SAFETY: the generated caller retains the receiver through this read.
    let value = unsafe { value(std::ptr::null_mut(), cell, kind)? };
    if value.vtype() != calcvba_runtime::VarType::Object {
        return Err(fault(424));
    }
    value.as_object_ref().ok_or_else(|| fault(91))
}

#[cfg(not(windows))]
unsafe fn value(context: *mut Context, cell: *const u8, kind: u32) -> Result<Variant, TypedFault> {
    // SAFETY: the generated caller retains an exact native cell.
    unsafe { super::services::read(context, cell, kind).map_err(fault) }
}

fn prepared_value(
    host: &dyn calcvba_hal::HostServices,
    value: Variant,
    interface: Option<[u8; 16]>,
    interfaces: &[calcvba_com::TypeLibInterfaceMetadata],
) -> Result<Variant, TypedFault> {
    if let Some(object) = value.as_object_ref() {
        if object.is_project_instance() {
            return Ok(value);
        }
        if object.native_collection_snapshot().is_some() {
            return Err(fault(13));
        }
        if calcvba_host_api::HostObject::from_object_ref(&object).is_some() {
            return Ok(value);
        }
        let nominal = interface.and_then(|iid| {
            interfaces.iter().find(|meta| {
                meta.iid.is_some_and(|wanted| {
                    let mut bytes = [0; 16];
                    bytes[..4].copy_from_slice(&wanted.data1.to_le_bytes());
                    bytes[4..6].copy_from_slice(&wanted.data2.to_le_bytes());
                    bytes[6..8].copy_from_slice(&wanted.data3.to_le_bytes());
                    bytes[8..].copy_from_slice(&wanted.data4);
                    bytes == iid
                })
            })
        });
        let prepared = if let Some(nominal) = nominal {
            let members: Vec<_> = nominal
                .members
                .iter()
                .filter(|m| calcvba_com::typed_slots::plan::validate(m))
                .cloned()
                .collect();
            // SAFETY: unchanged imported interface and native ABI descriptors.
            unsafe {
                host.com()
                    .prepare_typed_object_with_interfaces(object, &members, interfaces)
            }
        } else {
            host.com().prepare_dynamic_object(object)
        }
        .map_err(|error| TypedFault {
            number: error.host_error_code.unwrap_or(13),
            description: error.message,
            source: None,
            help_file: None,
            help_context: None,
        })?;
        return Ok(Variant::from_object_ref(prepared.object_ref()));
    }
    if let Some(array) = value.as_safearray() {
        let bounds = array.bounds().ok_or_else(|| fault(13))?;
        let elements = array
            .variant_elements()
            .ok_or_else(|| fault(13))?
            .into_iter()
            .map(|v| prepared_value(host, v, None, interfaces))
            .collect::<Result<Vec<_>, _>>()?;
        return calcvba_runtime::safe_array::SafeArray::from_typed_variants_nd(
            bounds,
            value.array_element_vartype().unwrap_or(12),
            elements,
        )
        .map(Variant::from_safearray)
        .map_err(|_| fault(13));
    }
    Ok(value)
}

/// A late-bound read or write of a project object's public variable. The calls of its procedures
/// are compiled, so any other member that gets here is one the object doesn't have (438).
/// Arguments of a read index the object that the variable holds; see [`indexed_field`].
fn field_member(
    receiver: &ObjectRef,
    call: &DynamicMemberCall,
    values: &[Variant],
) -> Result<Variant, TypedFault> {
    use calcvba_runtime::{RuntimeMemberBacking, RuntimeMemberInvokeKind, RuntimeValueType};
    let standard = |error: calcvba_rt_abi::Fault| fault(error.code);
    let kind = match call.kind {
        DynamicMemberKind::Method => RuntimeMemberInvokeKind::Method,
        DynamicMemberKind::Get => RuntimeMemberInvokeKind::PropertyGet,
        DynamicMemberKind::Let => RuntimeMemberInvokeKind::PropertyLet,
        DynamicMemberKind::Set => RuntimeMemberInvokeKind::PropertySet,
    };
    let descriptor = receiver.class_descriptor();
    let member = match call.name.as_deref() {
        Some(name) => calcvba_rt_abi::resolve_project_member_for_call(
            &mut calcvba_runtime::RuntimeDispatchPlanCache::default(),
            descriptor,
            None,
            name,
            kind,
            values.is_empty(),
            calcvba_rt_abi::MemberAccess::of_call(false, true),
        ),
        None => calcvba_rt_abi::resolve_project_default_member(
            descriptor,
            kind,
            values.is_empty(),
            true,
        ),
    }
    .map_err(standard)?;
    let RuntimeMemberBacking::Field(field) = member.backing else {
        return Err(fault(438));
    };
    match (kind, values) {
        (RuntimeMemberInvokeKind::Method | RuntimeMemberInvokeKind::PropertyGet, []) => {
            let value = receiver
                .project_field_get(field)
                .unwrap_or_else(Variant::empty);
            let target = member.return_type.unwrap_or(RuntimeValueType::Variant);
            calcvba_rt_abi::coerce_value_for_runtime_type(&value, target).map_err(standard)
        }
        (RuntimeMemberInvokeKind::PropertyLet, [value]) => {
            if value.vtype() == calcvba_runtime::VarType::Object {
                return Err(fault(438));
            }
            let target = member
                .params
                .last()
                .map_or(RuntimeValueType::Variant, |parameter| parameter.value_type);
            let value =
                calcvba_rt_abi::coerce_value_for_runtime_type(value, target).map_err(standard)?;
            receiver.project_field_set(field, value);
            Ok(Variant::empty())
        }
        (RuntimeMemberInvokeKind::PropertySet, [value]) => {
            if value.vtype() != calcvba_runtime::VarType::Object {
                return Err(fault(424));
            }
            receiver.project_field_set(field, value.clone());
            Ok(Variant::empty())
        }
        _ => Err(fault(450)),
    }
}

/// The object that the arguments of a late-bound read index, as in `bag.Things(1)`, where
/// `Things` is a public variable: its default member takes them.
fn indexed_field(
    receiver: &ObjectRef,
    call: &DynamicMemberCall,
) -> Option<Result<ObjectRef, TypedFault>> {
    let reads = matches!(
        call.kind,
        DynamicMemberKind::Method | DynamicMemberKind::Get
    );
    if !reads
        || call.arguments.is_empty()
        || !receiver.is_project_instance()
        || receiver.native_collection_snapshot().is_some()
    {
        return None;
    }
    let read = DynamicMemberCall {
        name: call.name.clone(),
        kind: DynamicMemberKind::Get,
        arguments: Vec::new(),
    };
    Some(field_member(receiver, &read, &[]).and_then(|value| {
        let value = calcvba_rt_abi::indexed_object(value).map_err(|error| fault(error.code))?;
        value.as_object_ref().ok_or_else(|| fault(91))
    }))
}

fn dynamic_kind(kind: calcvba_com::TypeLibMemberInvokeKind) -> DynamicMemberKind {
    use calcvba_com::TypeLibMemberInvokeKind as Kind;
    match kind {
        Kind::Method => DynamicMemberKind::Method,
        Kind::PropertyGet => DynamicMemberKind::Get,
        Kind::PropertyPut => DynamicMemberKind::Let,
        Kind::PropertyPutRef => DynamicMemberKind::Set,
    }
}

unsafe fn invoke(
    context: *mut Context,
    metadata: *const u8,
    receiver: *const u8,
    arguments: *const *mut u8,
    out: *mut u8,
) -> Result<(), TypedFault> {
    // SAFETY: compiler metadata and exact cells are retained throughout the call.
    unsafe {
        let runtime = super::services::runtime(context);
        let call = if let Some(call) = (*runtime).members.get(&metadata.addr()) {
            call.clone()
        } else {
            let len = metadata.cast::<u32>().read_unaligned() as usize;
            let call: NativeMemberCall =
                serde_json::from_slice(std::slice::from_raw_parts(metadata.add(4), len))
                    .map_err(|_| fault(5))?;
            let call = Rc::new(call);
            (*runtime).members.insert(metadata.addr(), call.clone());
            call
        };
        let receiver = object(receiver, call.receiver_kind)?;
        let host = super::services::host(context);
        let mut values = Vec::with_capacity(call.arguments.len());
        let mut specifications = Vec::with_capacity(call.arguments.len());
        let mut addresses = Vec::with_capacity(call.arguments.len());
        for (index, argument) in call.arguments.iter().enumerate() {
            let cell = arguments.add(index).read();
            let alias = if argument.by_ref {
                addresses
                    .iter()
                    .position(|old| *old == Some(cell))
                    .unwrap_or(index)
            } else {
                index
            };
            addresses.push(argument.by_ref.then_some(cell));
            specifications.push(DynamicArgument {
                name: argument.name.clone(),
                by_ref: argument.by_ref,
                alias,
            });
            values.push(if argument.omitted {
                Variant::from_error_code(0x80020004u32 as i32)
            } else {
                value(context, cell, argument.kind)?
            });
        }
        let typed_context = &mut *context.cast::<TypedContext>();
        let result = match &call.binding {
            #[cfg(not(windows))]
            NativeMemberBinding::Early { .. } => return Err(fault(430)),
            #[cfg(windows)]
            NativeMemberBinding::Early { member, interfaces }
                if calcvba_hal::host_objects::answering(&receiver).is_none() =>
            {
                let (parameters, _) =
                    calcvba_com::typed_slots::plan::visible_signature(member, values.len())
                        .ok_or_else(|| fault(450))?;
                // SAFETY: the compiler retained the exact selected member and
                // complete imported interfaces. This never retries IDispatch.
                let prepared = host
                    .com()
                    .prepare_typed_object_with_interfaces(
                        receiver,
                        std::slice::from_ref(member.as_ref()),
                        interfaces,
                    )
                    .map_err(|error| TypedFault {
                        number: error.host_error_code.unwrap_or(13),
                        description: error.message,
                        source: None,
                        help_file: None,
                        help_context: None,
                    })?;
                let indices = calcvba_com::typed_slots::plan::visible_indices(member);
                let mut typed = Vec::new();
                for (index, parameter) in parameters.iter().take(values.len()).enumerate() {
                    let input = if call.arguments[index].omitted {
                        calcvba_com::typed_slots::plan::default_value(member, indices[index])
                            .ok_or_else(|| fault(450))?
                    } else {
                        std::mem::replace(&mut values[index], Variant::empty())
                    };
                    let input =
                        prepared_value(host.as_ref(), input, parameter.interface(), interfaces)?;
                    typed.push(from_variant(parameter.carrier(), input).map_err(fault)?);
                }
                let aliases: Vec<_> = specifications.iter().map(|s| s.alias).collect();
                let mut synchronize = |phase, inputs: &mut [Value]| -> Result<(), i32> {
                    for (index, argument) in call.arguments.iter().enumerate() {
                        if !argument.by_ref
                            || aliases[index] != index
                            || !calcvba_com::typed_slots::plan::is_by_ref(member, indices[index])
                        {
                            continue;
                        }
                        if !matches!(
                            parameters[index].carrier(),
                            calcvba_host_api::ValueType::Long
                                | calcvba_host_api::ValueType::Double
                                | calcvba_host_api::ValueType::Boolean
                        ) {
                            continue;
                        }
                        let cell = arguments.add(index).read();
                        match phase {
                            CallerSyncPhase::WriteCaller => super::services::write(
                                context,
                                cell,
                                argument.kind,
                                &snapshot(&inputs[index]).map_err(|fault| fault.number)?,
                            )?,
                            CallerSyncPhase::ReadCaller => {
                                let input = value(context, cell, argument.kind)
                                    .map_err(|fault| fault.number)?;
                                inputs[index] = from_variant(parameters[index].carrier(), input)?;
                            }
                        }
                    }
                    Ok(())
                };
                let mut inputs = MemberArguments::new(&mut typed, &aliases)
                    .map_err(fault)?
                    .with_caller_sync(&mut synchronize);
                let result = calcvba_com::typed_slots::invoke_prepared_native_member(
                    &prepared,
                    member,
                    &mut inputs,
                    typed_context,
                );
                let mut copyback = None;
                for (index, argument) in call.arguments.iter().enumerate() {
                    if !argument.by_ref
                        || aliases[index] != index
                        || !calcvba_com::typed_slots::plan::is_by_ref(member, indices[index])
                    {
                        continue;
                    }
                    let input = snapshot(inputs.get(index).ok_or_else(|| fault(5))?)?;
                    if let Err(number) = super::services::write(
                        context,
                        arguments.add(index).read(),
                        argument.kind,
                        &input,
                    ) {
                        copyback.get_or_insert(number);
                    }
                }
                let result = result?;
                if let Some(number) = copyback {
                    return Err(fault(number));
                }
                to_variant(result)
            }
            binding => {
                let (name, kind, base) = match binding {
                    // The engine's own object in place of a class that can't be created here.
                    #[cfg(windows)]
                    NativeMemberBinding::Early { member, .. } => (
                        Some(member.name.clone()),
                        dynamic_kind(member.invoke_kind),
                        0,
                    ),
                    NativeMemberBinding::Late { name, kind } => {
                        (name.clone(), dynamic_kind(*kind), 0)
                    }
                    NativeMemberBinding::CallByName => {
                        let name = calcvba_eval::arith::coerce_string(
                            values.first().ok_or_else(|| fault(5))?,
                        )
                        .map_err(|error| fault(error.code))?
                        .as_bstr()
                        .ok_or_else(|| fault(13))?
                        .to_string();
                        let kind = calcvba_eval::arith::coerce_numeric(
                            values.get(1).ok_or_else(|| fault(5))?,
                            calcvba_bundle::NumericCoerceTarget::Long,
                        )
                        .map_err(|error| fault(error.code))?
                        .as_i32()
                        .ok_or_else(|| fault(13))?;
                        let kind = match kind {
                            1 => DynamicMemberKind::Method,
                            2 => DynamicMemberKind::Get,
                            4 => DynamicMemberKind::Let,
                            8 => DynamicMemberKind::Set,
                            _ => return Err(fault(5)),
                        };
                        (Some(name), kind, 2)
                    }
                    #[cfg(not(windows))]
                    _ => unreachable!(),
                };
                let mut specs = specifications.split_off(base);
                for specification in &mut specs {
                    specification.alias = specification.alias.saturating_sub(base);
                }
                // `CallByName` with `VbLet` or `VbSet`: the last argument is the property's new
                // value (`CalcCallArg::of_call_by_name`).
                if matches!(binding, NativeMemberBinding::CallByName)
                    && matches!(kind, DynamicMemberKind::Let | DynamicMemberKind::Set)
                    && let Some(value) = specs.last_mut()
                {
                    value.by_ref = false;
                }
                let mut dynamic = DynamicMemberCall {
                    name,
                    kind,
                    arguments: specs,
                };
                let receiver = match indexed_field(&receiver, &dynamic) {
                    Some(object) => {
                        dynamic.name = None;
                        dynamic.kind = DynamicMemberKind::Get;
                        object?
                    }
                    None => receiver,
                };
                let actuals = &mut values[base..];
                let result = if receiver.native_collection_snapshot().is_some() {
                    if matches!(binding, NativeMemberBinding::CallByName)
                        && !matches!(dynamic.kind, DynamicMemberKind::Method)
                    {
                        return Err(fault(438));
                    }
                    calcvba_rt_abi::host_entry::collection::invoke(
                        &receiver,
                        dynamic.name.as_deref().unwrap_or("Item"),
                        actuals,
                        &dynamic.arguments,
                    )
                    .map_err(fault)
                } else if receiver.is_project_instance() {
                    field_member(&receiver, &dynamic, actuals)
                } else if let Some(result) =
                    own_dispatch(host.as_ref(), &receiver, &dynamic, actuals, typed_context)
                {
                    result
                } else {
                    let prepared =
                        host.com()
                            .prepare_dynamic_object(receiver)
                            .map_err(|error| TypedFault {
                                number: error.host_error_code.unwrap_or(13),
                                description: error.message,
                                source: None,
                                help_file: None,
                                help_context: None,
                            })?;
                    for input in actuals.iter_mut() {
                        *input = prepared_value(
                            host.as_ref(),
                            std::mem::replace(input, Variant::empty()),
                            None,
                            &[],
                        )?;
                    }
                    prepared.invoke_dynamic(&dynamic, actuals, typed_context)
                };
                let mut copyback = None;
                for (index, argument) in call.arguments[base..].iter().enumerate() {
                    if argument.by_ref
                        && dynamic.arguments[index].by_ref
                        && dynamic.arguments[index].alias == index
                        && let Err(number) = super::services::write(
                            context,
                            arguments.add(base + index).read(),
                            argument.kind,
                            &actuals[index],
                        )
                    {
                        copyback.get_or_insert(number);
                    }
                }
                let result = result?;
                if let Some(number) = copyback {
                    return Err(fault(number));
                }
                result
            }
        };
        super::services::write(context, out, call.result_kind, &result).map_err(fault)
    }
}

/// # Safety
/// Descriptor is retained compiler metadata; receiver, arguments and output
/// use its exact native kinds. Execution stays on the DLL's owning thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_member(
    context: *mut Context,
    descriptor: *const u8,
    receiver: *const u8,
    arguments: *const *mut u8,
    out: *mut u8,
) -> i32 {
    super::values::boundary(|| {
        // SAFETY: forward the generated frame/schema lease; publish rich faults
        // only after all temporary member argument owners have been released.
        unsafe {
            invoke(context, descriptor, receiver, arguments, out)
                .or_else(|fault| super::execution::typed_fault(context, fault))
        }
    })
}
