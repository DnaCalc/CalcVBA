#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use calcvba_com::call::{ComArg, ComFault};
use calcvba_com::{
    ComInterfaceIid, SourceTypeKind, TypeLibMemberInvokeKind, TypeLibMemberMetadata,
    TypeLibParamType,
};
use calcvba_runtime::com::{Guid, IUnknownVtbl};
use calcvba_runtime::{ObjectRef, RawRuntimeIUnknown, Variant};
use std::ffi::c_void;

const IID: Guid = Guid::new(0x91fd_a389, 0x20a0, 0x4cb4, [0xa3, 0x05, 1, 2, 3, 4, 5, 6]);

#[repr(C)]
struct Probe {
    interface: RawRuntimeIUnknown,
    references: u32,
}

#[repr(C)]
struct Vtable {
    unknown: IUnknownVtbl,
    dispatch_slots: [usize; 4],
    calculate: unsafe extern "system" fn(*mut c_void, f64, *mut i32, *mut f64) -> i32,
}

unsafe extern "system" fn query(this: *mut c_void, iid: *const Guid, out: *mut *mut c_void) -> i32 {
    // SAFETY: the client passes a live IID and an interface output slot.
    unsafe {
        if *iid == IID {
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

static VTABLE: Vtable = Vtable {
    unknown: IUnknownVtbl {
        query_interface: query,
        add_ref,
        release,
    },
    dispatch_slots: [0; 4],
    calculate,
};

#[test]
fn bound_sysv_slot_passes_a_double_and_preserves_the_long_alias() {
    let mut probe = Probe {
        interface: RawRuntimeIUnknown {
            vtbl: (&raw const VTABLE).cast(),
        },
        references: 1,
    };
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
        interface_iid: Some(ComInterfaceIid {
            data1: IID.data1,
            data2: IID.data2,
            data3: IID.data3,
            data4: IID.data4,
        }),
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
