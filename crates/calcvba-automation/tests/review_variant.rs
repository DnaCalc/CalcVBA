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
