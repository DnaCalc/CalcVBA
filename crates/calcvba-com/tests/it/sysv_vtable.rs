#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use calcvba_com::call::{ComArg, ComFault};
use calcvba_com::{
    ComInterfaceIid, SourceTypeKind, TypeLibMemberInvokeKind, TypeLibMemberMetadata,
    TypeLibParamType, TypeLibWireType,
};
use calcvba_runtime::com::{Guid, IID_IDISPATCH, IID_IUNKNOWN, IUnknownVtbl};
use calcvba_runtime::safe_array::SafeArray;
use calcvba_runtime::{ObjectRef, RawRuntimeIUnknown, Variant, VariantCore};
use std::cell::Cell;
use std::ffi::c_void;

const IID: Guid = Guid::new(0x91fd_a389, 0x20a0, 0x4cb4, [0xa3, 0x05, 1, 2, 3, 4, 5, 6]);

#[repr(C)]
struct Probe {
    interface: RawRuntimeIUnknown,
    references: u32,
    typed_queries: u32,
    has_dispatch: bool,
}

#[repr(C)]
struct Vtable {
    unknown: IUnknownVtbl,
    dispatch_slots: [usize; 4],
    calculate: unsafe extern "system" fn(*mut c_void, f64, *mut i32, *mut f64) -> i32,
    identity: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> i32,
    text: unsafe extern "system" fn(*mut c_void, i16, *mut *mut u16) -> i32,
    arrays:
        unsafe extern "system" fn(*mut c_void, VariantCore, *mut c_void, *mut *mut c_void) -> i32,
    by_ref_array: extern "system" fn(*mut c_void, *mut *mut c_void, *mut i32) -> i32,
}

unsafe extern "system" fn query(this: *mut c_void, iid: *const Guid, out: *mut *mut c_void) -> i32 {
    // SAFETY: the client passes a live IID and an interface output slot.
    unsafe {
        let probe = &mut *this.cast::<Probe>();
        if *iid == IID {
            probe.typed_queries += 1;
        }
        if *iid == IID || *iid == IID_IUNKNOWN || (*iid == IID_IDISPATCH && probe.has_dispatch) {
            *out = this;
            add_ref(this);
            0
        } else {
            *out = std::ptr::null_mut();
            0x8000_4002u32 as i32
        }
    }
}

unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
    // SAFETY: the interface is the first field of the live, same-thread Probe.
    let probe = unsafe { &mut *this.cast::<Probe>() };
    probe.references += 1;
    probe.references
}

unsafe extern "system" fn release(this: *mut c_void) -> u32 {
    // SAFETY: the interface is the first field of the live, same-thread Probe.
    let probe = unsafe { &mut *this.cast::<Probe>() };
    probe.references -= 1;
    probe.references
}

unsafe extern "system" fn calculate(
    _this: *mut c_void,
    input: f64,
    count: *mut i32,
    result: *mut f64,
) -> i32 {
    // SAFETY: the method's signature supplies a writable Long alias and Double result slot.
    unsafe {
        *count += 1;
        *result = input + f64::from(*count);
    }
    0
}

unsafe extern "system" fn identity(
    _this: *mut c_void,
    object: *mut c_void,
    result: *mut *mut c_void,
) -> i32 {
    // SAFETY: an input interface stays live for the call. The result takes a new reference.
    unsafe {
        if !object.is_null() {
            add_ref(object);
        }
        *result = object;
    }
    0
}

static VTABLE: Vtable = Vtable {
    unknown: IUnknownVtbl {
        query_interface: query,
        add_ref,
        release,
    },
    dispatch_slots: [0; 4],
    calculate,
    identity,
    text,
    arrays,
    by_ref_array,
};

extern "system" fn by_ref_array(_this: *mut c_void, _: *mut *mut c_void, _: *mut i32) -> i32 {
    0
}

unsafe extern "system" fn arrays(
    _this: *mut c_void,
    variant: VariantCore,
    array: *mut c_void,
    result: *mut *mut c_void,
) -> i32 {
    const MISMATCH: i32 = 0x800a_000du32 as i32;
    if variant.raw_vt() != 0x200c {
        return MISMATCH;
    }
    // SAFETY: both arguments borrow live SAFEARRAY(VARIANT) descriptors throughout the call.
    let (left, right) = unsafe {
        (
            SafeArray::raw_safearray_variant_element(variant.pointer(), None, 0),
            SafeArray::raw_safearray_variant_element(array, None, 0),
        )
    };
    let (Ok(left), Ok(right)) = (left, right) else {
        return MISMATCH;
    };
    let output = SafeArray::from_variants(vec![left, right]).into_raw_safearray_ptr();
    // SAFETY: the result slot takes ownership of this fresh CalcVBA allocation.
    unsafe { *result = output };
    0
}

#[repr(C)]
struct ForeignBstr {
    allocator_header: [u32; 2],
    byte_len: u32,
    units: [u16; 3],
}

unsafe extern "system" fn text(_this: *mut c_void, fail: i16, result: *mut *mut u16) -> i32 {
    let allocation = Box::into_raw(Box::new(ForeignBstr {
        allocator_header: [0; 2],
        byte_len: 4,
        units: [0xd800, 0x00e9, 0],
    }));
    // SAFETY: the returned BSTR points inside this native owner's distinct allocation.
    unsafe { *result = (&raw mut (*allocation).units).cast() };
    if fail == 0 { 0 } else { 0x800a_005bu32 as i32 }
}

fn probe(has_dispatch: bool) -> Probe {
    Probe {
        interface: RawRuntimeIUnknown {
            vtbl: (&raw const VTABLE).cast(),
        },
        references: 1,
        typed_queries: 0,
        has_dispatch,
    }
}

fn interface_iid() -> ComInterfaceIid {
    ComInterfaceIid {
        data1: IID.data1,
        data2: IID.data2,
        data3: IID.data3,
        data4: IID.data4,
    }
}

#[test]
fn bound_sysv_slot_passes_a_double_and_preserves_the_long_alias() {
    let mut probe = probe(true);
    // SAFETY: the Probe outlives the owned reference, which remains on this thread.
    let object = unsafe { ObjectRef::from_raw_iunknown_owned((&raw mut probe).cast()) }.unwrap();
    let mut member = TypeLibMemberMetadata {
        name: "Calculate".into(),
        token: 1,
        vtable_slot: Some(7),
        requires_argument: true,
        invoke_kind: TypeLibMemberInvokeKind::Method,
        parameter_names: vec!["input".into(), "count".into()],
        parameter_optional: vec![false, false],
        parameter_optional_defaults: vec![],
        is_default_member: false,
        parameter_types: vec![TypeLibParamType::Double, TypeLibParamType::ByRefLong],
        parameter_wire_types: vec![],
        parameter_iids: vec![],
        return_type: Some(TypeLibParamType::Double),
        return_wire_type: None,
        callconv_is_stdcall: true,
        is_dual: true,
        interface_iid: Some(interface_iid()),
        source_typekind: Some(SourceTypeKind::Interface),
        vtable_slot_bound: Some(8),
    };
    let input = Variant::from_f64(1.25);
    let mut count = 4i32;
    // SAFETY: the Long storage remains live and unborrowed for this call.
    let alias = unsafe { Variant::by_ref(3, (&raw mut count).cast()) };
    let arguments = [
        ComArg {
            name: Some("count"),
            ..ComArg::reference(&alias)
        },
        ComArg {
            name: Some("INPUT"),
            ..ComArg::value(&input)
        },
    ];
    let denied = calcvba_com::ComPolicyScope::enter(|_, _| Err("foreign dispatch denied".into()));
    // SAFETY: the same live receiver and Long alias as in the allowed call below.
    let fault = unsafe {
        calcvba_com::sysv::invoke(&object, &member, &arguments, &|_, _| {
            Err(ComFault::number(13))
        })
    }
    .unwrap_err();
    assert_eq!(fault.number, 70);
    assert_eq!(count, 4);
    assert_eq!(probe.references, 1);
    drop(denied);

    // SAFETY: the retained interface and the descriptor both describe VTABLE.calculate.
    let result = unsafe {
        calcvba_com::sysv::invoke(&object, &member, &arguments, &|_, _| {
            Err(ComFault::number(13))
        })
    }
    .unwrap();
    assert_eq!(result.as_f64(), Some(6.25));
    assert_eq!(count, 5);

    member.vtable_slot = None;
    // SAFETY: a descriptor without a slot cannot enter the raw call.
    let fault = unsafe { calcvba_com::sysv::invoke(&object, &member, &[], &|_, _| unreachable!()) }
        .unwrap_err();
    assert_eq!(fault.number, 438);
    drop(object);
    assert_eq!(probe.references, 0);
}

#[test]
fn bound_sysv_slot_queries_typed_arguments_and_owns_interface_results() {
    let mut receiver = probe(true);
    let mut input = probe(false);
    let member = TypeLibMemberMetadata {
        name: "Identity".into(),
        token: 2,
        vtable_slot: Some(8),
        requires_argument: true,
        invoke_kind: TypeLibMemberInvokeKind::Method,
        parameter_names: vec!["object".into()],
        parameter_optional: vec![false],
        parameter_optional_defaults: vec![],
        is_default_member: false,
        parameter_types: vec![TypeLibParamType::Object],
        parameter_wire_types: vec![TypeLibWireType::InterfacePointer {
            name: "IProbe".into(),
        }],
        parameter_iids: vec![Some(interface_iid())],
        return_type: Some(TypeLibParamType::Object),
        return_wire_type: Some(TypeLibWireType::InterfacePointer {
            name: "IProbe".into(),
        }),
        callconv_is_stdcall: true,
        is_dual: true,
        interface_iid: Some(interface_iid()),
        source_typekind: Some(SourceTypeKind::Interface),
        vtable_slot_bound: Some(9),
    };
    // SAFETY: both probes stay live on this thread until the retained references are dropped.
    let object = unsafe { ObjectRef::from_raw_iunknown_owned((&raw mut receiver).cast()) }.unwrap();
    let input_pointer: *mut RawRuntimeIUnknown = (&raw mut input).cast();
    // SAFETY: transfer the input probe's initial owned reference to the argument.
    let value = Variant::from_object_ref(
        unsafe { ObjectRef::from_raw_iunknown_owned(input_pointer) }.unwrap(),
    );
    // SAFETY: the member's slot and signature match VTABLE.identity.
    let result = unsafe {
        calcvba_com::sysv::invoke(&object, &member, &[ComArg::value(&value)], &|_, _| {
            unreachable!("an object argument uses QueryInterface")
        })
    }
    .unwrap();
    assert_eq!(input.typed_queries, 1);
    assert_eq!(result.raw_vt(), 13);
    assert_eq!(
        result.as_object_ref().unwrap().raw_iunknown(),
        input_pointer
    );
    assert_eq!(input.references, 2);
    drop(value);
    drop(result);
    assert_eq!(input.references, 0);

    // SAFETY: Nothing is passed as a null interface using the same slot and signature.
    let result = unsafe {
        calcvba_com::sysv::invoke(
            &object,
            &member,
            &[ComArg::value(&Variant::nothing())],
            &|_, _| unreachable!("Nothing is a null interface"),
        )
    }
    .unwrap();
    assert_eq!(result, Variant::nothing());
    drop(object);
    assert_eq!(receiver.references, 0);
}

#[test]
fn foreign_result_owner_copies_and_releases_text_on_success_and_failure() {
    let mut receiver = probe(true);
    // SAFETY: the receiver stays live on this thread until its owned reference is dropped.
    let object = unsafe { ObjectRef::from_raw_iunknown_owned((&raw mut receiver).cast()) }.unwrap();
    let member = TypeLibMemberMetadata {
        name: "Text".into(),
        token: 3,
        vtable_slot: Some(9),
        requires_argument: true,
        invoke_kind: TypeLibMemberInvokeKind::Method,
        parameter_names: vec!["fail".into()],
        parameter_optional: vec![false],
        parameter_optional_defaults: vec![],
        is_default_member: false,
        parameter_types: vec![TypeLibParamType::Boolean],
        parameter_wire_types: vec![],
        parameter_iids: vec![],
        return_type: Some(TypeLibParamType::String),
        return_wire_type: None,
        callconv_is_stdcall: true,
        is_dual: true,
        interface_iid: Some(interface_iid()),
        source_typekind: Some(SourceTypeKind::Interface),
        vtable_slot_bound: Some(10),
    };
    let released = Cell::new(0);
    let consume = |cell: VariantCore, hresult: i32| {
        assert_eq!(cell.raw_vt(), 8);
        let text = cell.pointer().cast::<u8>();
        assert!(!text.is_null());
        // SAFETY: VTABLE.text transfers the Box containing the returned BSTR.
        let owner = unsafe {
            Box::from_raw(
                text.sub(std::mem::offset_of!(ForeignBstr, units))
                    .cast::<ForeignBstr>(),
            )
        };
        let copy = if hresult >= 0 {
            // SAFETY: owner keeps the foreign BSTR live so the trusted read copies its bytes.
            unsafe { Variant::from_trusted_cell(&cell) }.map_err(|_| ComFault::number(13))?
        } else {
            Variant::empty()
        };
        drop(owner);
        released.set(released.get() + 1);
        Ok(copy)
    };

    for fail in [false, true] {
        // SAFETY: the descriptor matches VTABLE.text and consume releases its allocation once.
        let result = unsafe {
            calcvba_com::sysv::invoke_with_result(
                &object,
                &member,
                &[ComArg::value(&Variant::from_bool(fail))],
                &|_, _| unreachable!("the argument is already Boolean"),
                &consume,
            )
        };
        if fail {
            assert_eq!(result.unwrap_err().number, 91);
        } else {
            assert_eq!(result.unwrap().string_units(), Some(vec![0xd800, 0x00e9]));
        }
    }
    assert_eq!(released.get(), 2);
    drop(object);
    assert_eq!(receiver.references, 0);
}

#[test]
fn bound_sysv_slot_passes_variant_and_typed_arrays_and_adopts_the_result() {
    let mut receiver = probe(true);
    // SAFETY: the receiver stays live on this thread until its owned reference is dropped.
    let object = unsafe { ObjectRef::from_raw_iunknown_owned((&raw mut receiver).cast()) }.unwrap();
    let member = TypeLibMemberMetadata {
        name: "Arrays".into(),
        token: 4,
        vtable_slot: Some(10),
        requires_argument: true,
        invoke_kind: TypeLibMemberInvokeKind::Method,
        parameter_names: vec!["variant".into(), "array".into()],
        parameter_optional: vec![false, false],
        parameter_optional_defaults: vec![],
        is_default_member: false,
        parameter_types: vec![TypeLibParamType::Variant; 2],
        parameter_wire_types: vec![
            TypeLibWireType::Automation(TypeLibParamType::Variant),
            TypeLibWireType::SafeArrayVariant,
        ],
        parameter_iids: vec![],
        return_type: Some(TypeLibParamType::Variant),
        return_wire_type: Some(TypeLibWireType::SafeArrayVariant),
        callconv_is_stdcall: true,
        is_dual: true,
        interface_iid: Some(interface_iid()),
        source_typekind: Some(SourceTypeKind::Interface),
        vtable_slot_bound: Some(11),
    };
    let number = Variant::from_safearray(SafeArray::from_variants(vec![Variant::from_i32(12)]));
    let text = Variant::from_safearray(SafeArray::from_variants(vec![Variant::from_string("two")]));
    // SAFETY: the member matches VTABLE.arrays and the callee allocates the result in CalcVBA.
    let result = unsafe {
        calcvba_com::sysv::invoke(
            &object,
            &member,
            &[ComArg::value(&number), ComArg::value(&text)],
            &|_, _| unreachable!("both arguments already hold Variant arrays"),
        )
    }
    .unwrap();
    drop(number);
    drop(text);
    assert_eq!(result.raw_vt(), 0x200c);
    assert_eq!(
        result.safearray_element(0).unwrap().unwrap().as_i32(),
        Some(12)
    );
    assert_eq!(
        result.safearray_element(1).unwrap().unwrap(),
        Variant::from_string("two")
    );
    drop(result);
    drop(object);
    assert_eq!(receiver.references, 0);
}

#[test]
fn foreign_result_owner_refuses_byref_safearray_arguments_before_querying_interface() {
    let mut receiver = probe(true);
    // SAFETY: the receiver stays live on this thread until its owned reference is dropped.
    let object = unsafe { ObjectRef::from_raw_iunknown_owned((&raw mut receiver).cast()) }.unwrap();
    let mut member = TypeLibMemberMetadata {
        name: "ByRefArray".into(),
        token: 5,
        vtable_slot: Some(11),
        requires_argument: true,
        invoke_kind: TypeLibMemberInvokeKind::Method,
        parameter_names: vec!["array".into()],
        parameter_optional: vec![false],
        parameter_optional_defaults: vec![],
        is_default_member: false,
        parameter_types: vec![TypeLibParamType::Variant],
        parameter_wire_types: vec![TypeLibWireType::ByRefSafeArrayVariant],
        parameter_iids: vec![],
        return_type: Some(TypeLibParamType::Long),
        return_wire_type: None,
        callconv_is_stdcall: true,
        is_dual: true,
        interface_iid: Some(interface_iid()),
        source_typekind: Some(SourceTypeKind::Interface),
        vtable_slot_bound: Some(12),
    };
    for (vt, wire) in [
        (0x200c, TypeLibWireType::ByRefSafeArrayVariant),
        (
            0x2003,
            TypeLibWireType::ByRefSafeArray {
                element_vt: 3,
                record_info: None,
            },
        ),
    ] {
        member.parameter_wire_types[0] = wire;
        let mut array = std::ptr::null_mut::<c_void>();
        // SAFETY: the unallocated SAFEARRAY pointer slot remains live for the call.
        let reference = unsafe { Variant::by_ref(vt, (&raw mut array).cast()) };
        // SAFETY: this descriptor matches VTABLE.by_ref_array, which transfers no payload.
        let fault = unsafe {
            calcvba_com::sysv::invoke_with_result(
                &object,
                &member,
                &[ComArg::reference(&reference)],
                &|_, _| unreachable!("the argument is an exact SAFEARRAY alias"),
                &|_, _| Ok(Variant::empty()),
            )
        }
        .unwrap_err();
        assert_eq!(fault.number, 438);
        assert_eq!(receiver.typed_queries, 0);
    }
}
