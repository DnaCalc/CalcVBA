//! dc-a7niy: Variant bugs claimed by the architecture review (dc-qgjfq).

use calcvba_automation::{Variant, WIRE_SIZE};

/// The wire form of a cell with `vt` and an 8-byte payload.
fn wire(vt: u16, payload: u64) -> [u8; WIRE_SIZE] {
    let mut bytes = [0u8; WIRE_SIZE];
    bytes[..2].copy_from_slice(&vt.to_le_bytes());
    bytes[8..16].copy_from_slice(&payload.to_le_bytes());
    bytes
}

#[test]
fn untrusted_wire_bytes_cannot_forge_a_byref_pointer() {
    // VT_BYREF | VT_I4 pointing at address 8: cloning the Variant would read from it.
    assert!(Variant::from_wire_bytes(wire(0x4003, 8)).is_err());
    // VT_BYREF | VT_ARRAY | VT_VARIANT
    assert!(Variant::from_wire_bytes(wire(0x6000 | 0x000C, 8)).is_err());
}

#[test]
fn plain_scalar_wire_bytes_still_decode() {
    let v = Variant::from_wire_bytes(wire(0x0003, 41)).unwrap();
    assert_eq!(v.clone().as_i32(), Some(41));
}

use calcvba_automation::safe_array::{SafeArray, SafeArrayBound};
use calcvba_automation::{
    VbaRecord, VbaRecordFieldKind as Kind, VbaRecordFieldSpec as Field, VbaRecordLayout,
};
use std::sync::Arc;

#[test]
fn record_field_refuses_an_array_of_a_different_udt() {
    let a = Arc::new(
        VbaRecordLayout::new(vec![
            Field::named("s", Kind::String),
            Field::named("d", Kind::Double),
        ])
        .unwrap(),
    );
    let b = Arc::new(VbaRecordLayout::new(vec![Field::named("x", Kind::Long)]).unwrap());
    let holder = Arc::new(
        VbaRecordLayout::new(vec![Field::named(
            "arr",
            Kind::DynamicArray {
                element: Box::new(Kind::Record(a)),
            },
        )])
        .unwrap(),
    );
    let mut record = VbaRecord::new_default(holder).unwrap();
    let wrong =
        SafeArray::from_default_records_nd(vec![SafeArrayBound { count: 2, lower: 0 }], b).unwrap();
    let result = record.write_field_variant(0, &Variant::from_safearray(wrong));
    if result.is_ok() {
        // The record now owns an array of the wrong layout: dropping it would free integer bytes
        // as BSTR pointers, so leak it rather than crash the test.
        std::mem::forget(record);
    }
    assert!(
        result.is_err(),
        "an array of UDT B was stored in an array-of-A field"
    );
}

#[test]
fn a_null_vt_unknown_cell_keeps_its_vt_through_clone() {
    // SAFETY: a null interface pointer owns nothing.
    let cell = unsafe { Variant::adopt_automation(wire(13, 0)) }.expect("VT_UNKNOWN adopts");
    assert_eq!(cell.raw_vt(), 13);
    assert_eq!(
        cell.clone().raw_vt(),
        13,
        "clone must not turn VT_UNKNOWN into VT_DISPATCH"
    );
}

mod fake_unknown {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicI32, Ordering};

    #[repr(C)]
    pub struct Vtbl {
        query_interface:
            unsafe extern "system" fn(*mut c_void, *const c_void, *mut *mut c_void) -> i32,
        add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
    }
    #[repr(C)]
    pub struct Object {
        vtbl: *const Vtbl,
        pub refs: AtomicI32,
    }
    unsafe extern "system" fn qi(_: *mut c_void, _: *const c_void, out: *mut *mut c_void) -> i32 {
        // SAFETY: the caller passes a writable out pointer.
        unsafe { *out = std::ptr::null_mut() };
        0x8000_4002u32 as i32
    }
    unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
        // SAFETY: `this` is an `Object`.
        (unsafe { &*this.cast::<Object>() }
            .refs
            .fetch_add(1, Ordering::SeqCst)
            + 1) as u32
    }
    unsafe extern "system" fn release(this: *mut c_void) -> u32 {
        // SAFETY: `this` is an `Object`.
        (unsafe { &*this.cast::<Object>() }
            .refs
            .fetch_sub(1, Ordering::SeqCst)
            - 1) as u32
    }
    static VTBL: Vtbl = Vtbl {
        query_interface: qi,
        add_ref,
        release,
    };
    pub fn new() -> Box<Object> {
        Box::new(Object {
            vtbl: &VTBL,
            refs: AtomicI32::new(1),
        })
    }
}

#[test]
fn a_live_vt_unknown_cell_keeps_its_vt_through_clone() {
    let object = fake_unknown::new();
    let pointer = &*object as *const fake_unknown::Object as u64;
    // SAFETY: the cell owns the one reference the fake object starts with.
    let cell = unsafe { Variant::adopt_automation(wire(13, pointer)) }.expect("VT_UNKNOWN adopts");
    assert_eq!(cell.raw_vt(), 13);
    let copy = cell.clone();
    assert_eq!(
        copy.raw_vt(),
        13,
        "clone must not turn VT_UNKNOWN into VT_DISPATCH"
    );
    drop(copy);
    drop(cell);
    assert_eq!(object.refs.load(std::sync::atomic::Ordering::SeqCst), 0);
}

fn null_unknown() -> Variant {
    // SAFETY: a null interface pointer owns nothing.
    unsafe { Variant::adopt_automation(wire(13, 0)) }.expect("VT_UNKNOWN adopts")
}

#[test]
fn a_null_vt_unknown_survives_trusted_cell_copy_and_safearray_decode() {
    let cell = null_unknown();
    // SAFETY: the core is a copy of a live cell that owns nothing.
    let copy = unsafe { Variant::from_trusted_cell(&cell.core()) }.unwrap();
    assert_eq!(copy.raw_vt(), 13, "trusted-cell copy");

    let array = SafeArray::from_typed_variants(13, vec![null_unknown()]).unwrap();
    let decoded = array.try_variant_elements().unwrap().unwrap();
    assert_eq!(decoded[0].raw_vt(), 13, "SafeArray decode");
}

#[test]
#[cfg_attr(target_family = "wasm", ignore = "needs a thread")]
fn concurrent_safearray_lock_and_unlock_do_not_lose_counts() {
    use calcvba_automation::safe_array::{is_locked_raw, lock_raw, unlock_raw};
    let array = SafeArray::from_typed_variants(3, vec![Variant::from_i32(1)]).unwrap();
    let raw = array.raw_safearray_ptr() as usize;
    // Hold one lock so unlocking never reaches zero (and frees nothing) while racing.
    // SAFETY: `array` is live for the whole test.
    unsafe { lock_raw(raw as *mut _) };
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(move || {
                for _ in 0..200_000 {
                    // SAFETY: `array` outlives the scope and is locked by the caller.
                    unsafe {
                        lock_raw(raw as *mut _);
                        unlock_raw(raw as *mut _);
                    }
                }
            });
        }
    });
    // SAFETY: still live; the one remaining lock is ours.
    assert!(unsafe { is_locked_raw(raw as *mut _) });
    // SAFETY: releases the one lock taken above.
    unsafe { unlock_raw(raw as *mut _) };
    // SAFETY: still live.
    let locked = unsafe { is_locked_raw(raw as *mut _) };
    assert!(!locked, "racing lock/unlock lost an update");
}
