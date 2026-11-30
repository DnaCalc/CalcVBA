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
