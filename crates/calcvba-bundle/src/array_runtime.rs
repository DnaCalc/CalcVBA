//! Pure `ArrayElementType` → runtime-value/layout helpers, shared by every executor.
//!
//! `ReDim`, array literals, and UDT construction need to (a) pick the SAFEARRAY element
//! vartype for a declared element type, (b) seed a freshly-`ReDim`-ed element with its typed
//! default, (c) build a [`SafeArray`] with the right element storage, and (d) project a UDT
//! field list into a native [`VbaRecordLayout`]. These are pure functions of
//! [`ArrayElementType`] (no VM state), so vm3 and the Cranelift backend share one
//! definition rather than mirroring it.

use std::sync::Arc;

use calcvba_runtime::Variant;
use calcvba_runtime::safe_array::{
    SafeArray, SafeArrayBound, VT_BOOL_VALUE, VT_BSTR_VALUE, VT_CY_VALUE, VT_DATE_VALUE,
    VT_DISPATCH_VALUE, VT_I2_VALUE, VT_I4_VALUE, VT_I8_VALUE, VT_R4_VALUE, VT_R8_VALUE,
    VT_RECORD_VALUE, VT_UI1_VALUE, VT_VARIANT_VALUE,
};
use calcvba_runtime::vba_record::{
    VbaRecord, VbaRecordFieldKind, VbaRecordFieldSpec, VbaRecordLayout,
};

use crate::ArrayElementType;

/// An unallocated UDT array still needs its declared record layout when a
/// native callee allocates its first SAFEARRAY: the cell carries it beside a
/// null SAFEARRAY*.
pub fn unallocated_typed_array(element: &ArrayElementType) -> Result<Variant, String> {
    if let ArrayElementType::Record(fields) = element {
        // Declaration itself does not allocate elements. Layouts outside the
        // runtime's record limits must still raise at ReDim, inside VBA's error
        // handling, rather than aborting activation before any statement runs.
        if let Ok(layout) = vba_record_layout_for_fields(fields) {
            return Ok(Variant::unallocated_record_array(layout));
        }
    }
    Ok(Variant::unallocated_array(safearray_vartype_for_element(
        element,
    )))
}

#[test]
fn unallocated_record_array_retains_layout_but_projects_a_null_native_pointer() {
    let element = ArrayElementType::Record(vec![
        ArrayElementType::Variant,
        ArrayElementType::FixedString(3),
    ]);
    let value = unallocated_typed_array(&element).unwrap();
    for value in [value.clone(), value] {
        assert!(value.safearray_bounds_len().is_none());
        assert!(value.try_as_safearray().unwrap().is_none());
        assert_eq!(
            value.record_array_layout().unwrap(),
            vba_record_layout_for_fields(match &element {
                ArrayElementType::Record(fields) => fields,
                _ => unreachable!(),
            })
            .unwrap()
        );
        let wire = value.to_wire_bytes();
        assert_eq!(&wire[..2], &0x2024u16.to_le_bytes());
        assert!(wire[2..].iter().all(|byte| *byte == 0));
    }
}
/// Choose the actual element type for ReDim. A Variant keeps its contained
/// array's type (and interface IID, for class-typed arrays) unless the source
/// explicitly supplies an As clause.
pub fn resolve_redim_element(
    current: &Variant,
    declared: &ArrayElementType,
    inherit_current: bool,
    preserve: bool,
) -> Result<ArrayElementType, i32> {
    let old = current.array_element_vartype();
    let old_iid = current.array_element_iid();
    let dispatch_iid = calcvba_runtime::com::IID_IDISPATCH.to_le_bytes();
    let element = if inherit_current {
        if let Some(vt) = old {
            let element = if vt == VT_DISPATCH_VALUE {
                match old_iid {
                    Some(iid) if iid != dispatch_iid => ArrayElementType::Interface(iid),
                    _ => ArrayElementType::Object,
                }
            } else if vt == VT_RECORD_VALUE {
                if matches!(declared, ArrayElementType::Record(_)) {
                    declared.clone()
                } else if let Some(layout) = current.record_array_layout() {
                    array_element_type_from_record_layout(&layout)
                } else {
                    return Err(13);
                }
            } else if vt == VT_BSTR_VALUE && matches!(declared, ArrayElementType::FixedString(_)) {
                // The array's type has no length; the declaration does.
                declared.clone()
            } else {
                array_element_type_for_vartype(vt)
            };
            if safearray_vartype_for_element(&element) != vt {
                return Err(13);
            }
            element
        } else {
            declared.clone()
        }
    } else {
        declared.clone()
    };
    if preserve {
        if old.is_some_and(|vt| vt != safearray_vartype_for_element(&element)) {
            return Err(13);
        }
        if old == Some(VT_DISPATCH_VALUE)
            && let Some(existing_iid) = old_iid
        {
            let target_iid = match &element {
                ArrayElementType::Interface(iid) => *iid,
                _ => dispatch_iid,
            };
            if existing_iid != target_iid {
                return Err(13);
            }
        }
    }
    Ok(element)
}

/// Build a [`SafeArray`] of UDT `elems` shaped by `bounds` using an explicit nominal
/// [`VbaRecordLayout`] (preserving its [`calcvba_runtime::VbaRecordIdentity`]).
pub fn redim_record_safearray_from_elements(
    bounds: Vec<SafeArrayBound>,
    layout: Arc<VbaRecordLayout>,
    elems: Vec<Variant>,
    fixed: bool,
) -> Result<SafeArray, String> {
    let records = elems
        .into_iter()
        .map(|value| {
            value
                .as_vba_record()
                .ok_or_else(|| "UDT array element default was not a VBA record".to_string())
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(SafeArray::from_vba_records_nd(bounds, layout, records)?.with_fixed_size(fixed))
}

/// Build a default UDT array element using an explicit nominal [`VbaRecordLayout`].
pub fn default_record_array_element(layout: &Arc<VbaRecordLayout>) -> Result<Variant, String> {
    let record = VbaRecord::new_default(Arc::clone(layout))?;
    Ok(Variant::from_vba_record(record))
}

/// Reconstruct an [`ArrayElementType::Record`] description from a sealed [`VbaRecordLayout`].
pub fn array_element_type_from_record_layout(layout: &VbaRecordLayout) -> ArrayElementType {
    fn from_kind(kind: &VbaRecordFieldKind) -> ArrayElementType {
        match kind {
            VbaRecordFieldKind::Variant => ArrayElementType::Variant,
            VbaRecordFieldKind::Integer => ArrayElementType::Integer,
            VbaRecordFieldKind::Long => ArrayElementType::Long,
            VbaRecordFieldKind::LongLong => ArrayElementType::LongLong,
            VbaRecordFieldKind::Byte => ArrayElementType::Byte,
            VbaRecordFieldKind::Single => ArrayElementType::Single,
            VbaRecordFieldKind::Double => ArrayElementType::Double,
            VbaRecordFieldKind::Currency => ArrayElementType::Currency,
            VbaRecordFieldKind::Date => ArrayElementType::Date,
            VbaRecordFieldKind::String => ArrayElementType::String,
            VbaRecordFieldKind::FixedString { len } => ArrayElementType::FixedString(*len),
            VbaRecordFieldKind::Boolean => ArrayElementType::Boolean,
            VbaRecordFieldKind::Object => ArrayElementType::Object,
            VbaRecordFieldKind::Record(nested) => array_element_type_from_record_layout(nested),
            VbaRecordFieldKind::FixedArray { element, bounds } => ArrayElementType::FixedArray {
                element: Box::new(from_kind(element)),
                bounds: bounds
                    .iter()
                    .map(|b| crate::FixedArrayBound {
                        lower: b.lower,
                        len: b.count as usize,
                    })
                    .collect(),
            },
            VbaRecordFieldKind::DynamicArray { element } => {
                ArrayElementType::DynamicArray(Box::new(from_kind(element)))
            }
        }
    }
    ArrayElementType::Record(
        layout
            .fields()
            .iter()
            .map(|f| from_kind(f.kind()))
            .collect(),
    )
}

/// Build a [`SafeArray`] of `elems` shaped by `bounds`, using the SAFEARRAY storage that
/// matches the declared `element_type`: a UDT element stores native VBA records; every other
/// element type stores a typed scalar / Variant element.
///
/// `fixed` carries the VBA fixed-vs-dynamic distinction onto the descriptor's
/// `FADF_FIXEDSIZE` bit: a fixed-size declarator (`Dim a(1 To 3)`) and a UDT
/// fixed-array field build `fixed = true` arrays (whose `Erase` resets elements),
/// while a user `ReDim` builds `fixed = false` (whose `Erase` deallocates).
pub fn redim_safearray_from_elements(
    bounds: Vec<SafeArrayBound>,
    element_type: &ArrayElementType,
    elems: Vec<Variant>,
    fixed: bool,
) -> Result<SafeArray, String> {
    if let ArrayElementType::Record(fields) = element_type {
        let layout = vba_record_layout_for_fields(fields)?;
        let records = elems
            .into_iter()
            .map(|value| {
                value
                    .as_vba_record()
                    .ok_or_else(|| "UDT array element default was not a VBA record".to_string())
            })
            .collect::<Result<Vec<_>, String>>()?;
        return Ok(SafeArray::from_vba_records_nd(bounds, layout, records)?.with_fixed_size(fixed));
    }
    let mut array = SafeArray::from_typed_variants_nd(
        bounds,
        safearray_vartype_for_element(element_type),
        elems,
    )?
    .with_fixed_size(fixed);
    if let ArrayElementType::Interface(iid) = element_type {
        array.set_iid(*iid);
    }
    Ok(array)
}

/// `ReDim Preserve` of `current`, whose element type [`resolve_redim_element`] has accepted, in
/// place. `false`, with nothing changed, when the new array has to be built element by element,
/// or an error raised.
pub fn redim_preserve_in_place(
    current: &mut Variant,
    element: &ArrayElementType,
    bounds: &[SafeArrayBound],
) -> bool {
    /// Larger arrays keep the path that refuses an allocation the machine cannot back.
    const LARGEST: u64 = 1 << 30;
    let defaults_to_zero = !matches!(
        element,
        ArrayElementType::Record(_)
            | ArrayElementType::FixedArray { .. }
            | ArrayElementType::DynamicArray(_)
            | ArrayElementType::FixedString(_)
    );
    let bytes = bounds.iter().fold(24u64, |bytes, bound| {
        bytes.saturating_mul(u64::from(bound.count))
    });
    defaults_to_zero && bytes <= LARGEST && current.resize_array_in_place(bounds)
}

/// The SAFEARRAY element vartype (`VT_*`) for a declared array element type.
pub fn safearray_vartype_for_element(element_type: &ArrayElementType) -> u16 {
    match element_type {
        ArrayElementType::Variant => VT_VARIANT_VALUE,
        ArrayElementType::Record(_) => VT_RECORD_VALUE,
        ArrayElementType::FixedArray { .. } => VT_VARIANT_VALUE,
        ArrayElementType::Integer => VT_I2_VALUE,
        ArrayElementType::Long => VT_I4_VALUE,
        ArrayElementType::LongLong => VT_I8_VALUE,
        ArrayElementType::Byte => VT_UI1_VALUE,
        ArrayElementType::Single => VT_R4_VALUE,
        ArrayElementType::Double => VT_R8_VALUE,
        ArrayElementType::Currency => VT_CY_VALUE,
        ArrayElementType::Date => VT_DATE_VALUE,
        ArrayElementType::String | ArrayElementType::FixedString(_) => VT_BSTR_VALUE,
        ArrayElementType::Boolean => VT_BOOL_VALUE,
        // Object and class arrays are `VT_DISPATCH` arrays, as VBA allocates them (`&H440`).
        ArrayElementType::Object | ArrayElementType::Interface(_) => VT_DISPATCH_VALUE,
        ArrayElementType::DynamicArray(_) => VT_VARIANT_VALUE,
    }
}

/// The declared array element type for a SAFEARRAY's runtime element vartype (`VT_*`) — the
/// inverse of [`safearray_vartype_for_element`] for the intrinsic scalar/string/Variant carriers.
/// Used by `Erase` of a fixed-size array to re-default each element to the array's OWN element
/// type (runtime truth) rather than a possibly-erased bind-site type (a fixed array held in a
/// `Variant` slot keeps its real element type). `VT_RECORD` and any object/unknown carrier fall
/// back to `Variant` — record arrays are handled separately via their stored layout, and a typed
/// object SAFEARRAY is stored as `VT_VARIANT` by this runtime, so neither reaches the fallback.
pub fn array_element_type_for_vartype(element_vt: u16) -> ArrayElementType {
    match element_vt {
        VT_I2_VALUE => ArrayElementType::Integer,
        VT_I4_VALUE => ArrayElementType::Long,
        VT_I8_VALUE => ArrayElementType::LongLong,
        VT_UI1_VALUE => ArrayElementType::Byte,
        VT_R4_VALUE => ArrayElementType::Single,
        VT_R8_VALUE => ArrayElementType::Double,
        VT_CY_VALUE => ArrayElementType::Currency,
        VT_DATE_VALUE => ArrayElementType::Date,
        VT_BOOL_VALUE => ArrayElementType::Boolean,
        VT_BSTR_VALUE => ArrayElementType::String,
        VT_DISPATCH_VALUE => ArrayElementType::Object,
        _ => ArrayElementType::Variant,
    }
}

/// The default value for a freshly-`ReDim`-ed array element. A UDT-record element is a native
/// VBA record with descriptor-backed field offsets, built recursively so nested scalar-UDT
/// subfields are themselves default records — mirroring the binder's `emit_udt_record_init` so
/// `Lines(i).Words(j).Rect.X` reads back. Scalar defaults are typed zero values so typed
/// SAFEARRAY storage can encode them directly instead of relying on a boundary-time Variant
/// projection.
pub fn default_array_element(element_type: &ArrayElementType) -> Result<Variant, String> {
    let value = match element_type {
        ArrayElementType::Variant => Variant::empty(),
        ArrayElementType::Integer => Variant::from_i16(0),
        ArrayElementType::Long => Variant::from_i32(0),
        ArrayElementType::LongLong => Variant::from_i64(0),
        ArrayElementType::Byte => Variant::from_u8(0),
        ArrayElementType::Single => Variant::from_f32(0.0),
        ArrayElementType::Double => Variant::from_f64(0.0),
        ArrayElementType::Currency => Variant::from_currency_scaled_i64(0),
        ArrayElementType::Date => Variant::from_date_f64(0.0),
        ArrayElementType::String => Variant::from_string(""),
        ArrayElementType::FixedString(len) => Variant::from_utf16_units(&vec![0; *len]),
        ArrayElementType::Boolean => Variant::from_bool(false),
        ArrayElementType::Object | ArrayElementType::Interface(_) => Variant::nothing(),
        ArrayElementType::DynamicArray(element) => {
            Variant::unallocated_array(safearray_vartype_for_element(element))
        }
        // A UDT-record element can fail to lay out or allocate for guest-legal
        // types (a record above the 64 KiB size limit, a zero-sized fixed-array
        // or string field, excessive nesting depth). These used to `expect()`
        // and abort the host on an ordinary `ReDim arr(..) As BigUdt`; return the
        // error so callers can seat a recoverable type mismatch (13), mirroring
        // the scalar `NewRecord` path.
        ArrayElementType::Record(fields) => {
            let layout = vba_record_layout_for_fields(fields)?;
            let record = VbaRecord::new_default(layout)?;
            Variant::from_vba_record(record)
        }
        ArrayElementType::FixedArray { .. } => Variant::empty(),
    };
    Ok(value)
}

/// Project a UDT field list into a native [`VbaRecordLayout`] (anonymous fields, in order).
pub fn vba_record_layout_for_fields(
    fields: &[ArrayElementType],
) -> Result<Arc<VbaRecordLayout>, String> {
    let specs = fields
        .iter()
        .map(|field| Ok(VbaRecordFieldSpec::anonymous(vba_record_field_kind(field)?)))
        .collect::<Result<Vec<_>, String>>()?;
    Ok(Arc::new(VbaRecordLayout::new(specs)?))
}

/// Map one UDT field's declared element type to its native record field kind (recursive for
/// nested records and fixed arrays).
pub fn vba_record_field_kind(
    element_type: &ArrayElementType,
) -> Result<VbaRecordFieldKind, String> {
    let kind = match element_type {
        ArrayElementType::Variant => VbaRecordFieldKind::Variant,
        ArrayElementType::Integer => VbaRecordFieldKind::Integer,
        ArrayElementType::Long => VbaRecordFieldKind::Long,
        ArrayElementType::LongLong => VbaRecordFieldKind::LongLong,
        ArrayElementType::Byte => VbaRecordFieldKind::Byte,
        ArrayElementType::Single => VbaRecordFieldKind::Single,
        ArrayElementType::Double => VbaRecordFieldKind::Double,
        ArrayElementType::Currency => VbaRecordFieldKind::Currency,
        ArrayElementType::Date => VbaRecordFieldKind::Date,
        ArrayElementType::String => VbaRecordFieldKind::String,
        ArrayElementType::FixedString(len) => VbaRecordFieldKind::FixedString { len: *len },
        ArrayElementType::Boolean => VbaRecordFieldKind::Boolean,
        ArrayElementType::Record(fields) => {
            VbaRecordFieldKind::Record(vba_record_layout_for_fields(fields)?)
        }
        ArrayElementType::FixedArray { element, bounds } => {
            let bounds = bounds
                .iter()
                .map(|bound| {
                    Ok(SafeArrayBound {
                        count: u32::try_from(bound.len).map_err(|_| {
                            "fixed-array record field length exceeds SAFEARRAY capacity".to_string()
                        })?,
                        lower: bound.lower,
                    })
                })
                .collect::<Result<Vec<_>, String>>()?;
            VbaRecordFieldKind::FixedArray {
                element: Box::new(vba_record_field_kind(element)?),
                bounds,
            }
        }
        ArrayElementType::Object | ArrayElementType::Interface(_) => VbaRecordFieldKind::Object,
        ArrayElementType::DynamicArray(element) => VbaRecordFieldKind::DynamicArray {
            element: Box::new(vba_record_field_kind(element)?),
        },
    };
    Ok(kind)
}

#[test]
fn redim_and_resolve_preserve_class_interface_iid() {
    let iid_a = calcvba_runtime::com::IID_VBA_COLLECTION.to_le_bytes();
    let iid_b = calcvba_runtime::com::Guid::deterministic("Demo", "IWidget").to_le_bytes();
    let array = redim_safearray_from_elements(
        vec![SafeArrayBound { count: 2, lower: 0 }],
        &ArrayElementType::Interface(iid_a),
        vec![Variant::nothing(), Variant::nothing()],
        false,
    )
    .unwrap();
    assert_eq!(array.element_vartype(), VT_DISPATCH_VALUE);
    assert_eq!(array.iid(), Some(iid_a));

    let cell = Variant::from_safearray(array);
    assert_eq!(
        resolve_redim_element(&cell, &ArrayElementType::Variant, true, true),
        Ok(ArrayElementType::Interface(iid_a))
    );
    assert_eq!(
        resolve_redim_element(&cell, &ArrayElementType::Interface(iid_a), false, true),
        Ok(ArrayElementType::Interface(iid_a))
    );
    assert_eq!(
        resolve_redim_element(&cell, &ArrayElementType::Interface(iid_b), false, true),
        Err(13)
    );
    assert_eq!(
        resolve_redim_element(&cell, &ArrayElementType::Object, false, true),
        Err(13)
    );
}
