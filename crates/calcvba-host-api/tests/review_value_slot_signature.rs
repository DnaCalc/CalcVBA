//! dc-a7niy review row 83: a value-slot signature identifies the exact parameter types, so
//! distinct carriers never share one (a collision lets raw bits be read as a BSTR/IUnknown).

use calcvba_host_api::{ValueType, value_slot_signature};

#[test]
fn distinct_parameter_carriers_have_distinct_signatures() {
    let carriers = [
        ValueType::Long,
        ValueType::Double,
        ValueType::Boolean,
        ValueType::HostObject,
        ValueType::String,
        ValueType::Variant,
        ValueType::Byte,
        ValueType::Integer,
        ValueType::LongLong,
        ValueType::Single,
        ValueType::Currency,
        ValueType::Date,
    ];
    let mut seen = std::collections::HashMap::new();
    for &a in &carriers {
        for &b in &carriers {
            let sig = value_slot_signature(&[a, b], ValueType::Void).expect("signature");
            if let Some(prev) = seen.insert(sig, (a, b)) {
                panic!("signature {sig:#x} shared by {prev:?} and {:?}", (a, b));
            }
        }
    }
}

#[test]
fn a_fault_for_another_context_is_not_destroyed_by_a_mismatched_take() {
    use calcvba_host_api::{TypedContext, TypedFault, take_typed_fault};
    let mut first = TypedContext {
        remaining_blocks: 1,
    };
    let second = TypedContext {
        remaining_blocks: 1,
    };
    let number = TypedFault {
        number: 13,
        description: "Type mismatch".into(),
        source: None,
        help_file: None,
        help_context: None,
    }
    .publish(&mut first);
    assert!(take_typed_fault(&raw const second, number).is_none());
    assert!(
        take_typed_fault(&raw const first, number).is_some(),
        "the mismatched take consumed the pending fault"
    );
}
