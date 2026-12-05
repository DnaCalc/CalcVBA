//! Lowering the binder's static type lattice (`VarTypeRef`) into CalcVBA IR's [`OxTy`].
//!
//! The scalar / string / array cases map directly; object and UDT cases are
//! *name-based* and resolved through a [`NameResolver`] the elaboration pass supplies
//! (it owns the project-class, interface, and record-layout tables the name indexes
//! into). Resolution is **name-driven, not tag-driven**: a `VarTypeRef::Object(name)`
//! that actually denotes a UDT or an `Enum` resolves correctly regardless of the tag,
//! so it does not matter that the binder records some declared types in raw
//! (un-normalized) form (the 3-B note).

use calcvba_bundle::coreir::CoreLongPtrWidth;
use calcvba_bundle::{BuiltinType, VarTypeRef};

use crate::ty::{ArrayShape, CalcTy, ClassId, IfaceId, ObjClass, RecordLayoutId};

/// What a declared type *name* (folded) resolves to. The elaboration pass classifies
/// each `Object`/`Udt` name against the tables it has built.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedTypeName {
    /// A project class instance.
    Class(ClassId),
    /// A project `Implements` interface.
    ProjectIface(IfaceId),
    /// A referenced COM interface.
    ComIface(IfaceId),
    /// A user-defined `Type` (UDT) record.
    Record(RecordLayoutId),
    /// An `Enum` type — a `Long` at runtime.
    Enum,
    /// A bare `Object` / `IDispatch`, or an unresolvable name → an untyped
    /// (late-bound) object reference ([`ObjClass::Untyped`]).
    Untyped,
}

/// Resolves a declared type *name* (folded) to its classified identity. The
/// elaboration pass implements this over the project class / interface / record
/// tables it builds; tests use a small fixed map.
pub trait NameResolver {
    fn resolve_type_name(&self, name: &str) -> ResolvedTypeName;
}

/// Lower a [`VarTypeRef`] to an [`OxTy`] with an explicit `LongPtr` target width.
pub fn lower_var_type_with_longptr_width(
    ty: &VarTypeRef,
    r: &impl NameResolver,
    long_ptr_width: CoreLongPtrWidth,
) -> CalcTy {
    match ty {
        VarTypeRef::Builtin(b) => lower_builtin(*b, long_ptr_width),
        VarTypeRef::FixedString(n) => CalcTy::FixedStr(*n),
        VarTypeRef::Variant => CalcTy::Variant,
        VarTypeRef::Array(elem) => {
            // `VarTypeRef` carries no rank/bounds, so the shape is the conservative
            // dynamic (ReDim-able) form; a fixed-rank refinement needs the
            // declaration's bounds, recovered later from the binding's array metadata.
            CalcTy::Array(
                Box::new(lower_var_type_with_longptr_width(elem, r, long_ptr_width)),
                ArrayShape::Dynamic,
            )
        }
        // A UDT fixed-array field is **inline record payload**, not a SAFEARRAY, so it
        // is *not* `OxTy::Array` (a `*mut SAFEARRAY`). Its precise shape is owned by
        // `ArrayElementType::FixedArray` inside the enclosing record layout; there is
        // intentionally no standalone slot `OxTy` for that inline field payload.
        VarTypeRef::FixedArray { .. } => CalcTy::Variant,
        // Name-driven (tag-agnostic): an `Object(name)` may denote a class, a COM or
        // project interface, a UDT, or an Enum — `Udt(name)` is the already-normalized
        // form of the same.
        VarTypeRef::Object(name) | VarTypeRef::Udt(name) => lower_named(name, r),
    }
}

/// Lower a declared variable/parameter/global type.
///
/// [`VarTypeRef::FixedArray`] is ambiguous in the bundle layer: for UDT fields it
/// denotes inline record payload, while for ordinary declarations it denotes a
/// fixed-size SAFEARRAY slot initialized from the declaration bounds. This helper is
/// for the latter path, where the static rank is part of the CalcVBA IR slot type.
pub fn lower_declared_var_type_with_longptr_width(
    ty: &VarTypeRef,
    r: &impl NameResolver,
    long_ptr_width: CoreLongPtrWidth,
) -> CalcTy {
    match ty {
        VarTypeRef::FixedArray { element, bounds } => CalcTy::Array(
            Box::new(lower_var_type_with_longptr_width(
                element,
                r,
                long_ptr_width,
            )),
            ArrayShape::Fixed {
                rank: fixed_array_rank(bounds.len()),
            },
        ),
        other => lower_var_type_with_longptr_width(other, r, long_ptr_width),
    }
}

fn fixed_array_rank(rank: usize) -> u8 {
    u8::try_from(rank).unwrap_or(u8::MAX)
}

fn lower_builtin(b: BuiltinType, long_ptr_width: CoreLongPtrWidth) -> CalcTy {
    match b {
        BuiltinType::Boolean => CalcTy::Bool,
        BuiltinType::Byte => CalcTy::Byte,
        BuiltinType::Integer => CalcTy::Integer,
        BuiltinType::Long => CalcTy::Long,
        BuiltinType::LongLong => CalcTy::LongLong,
        BuiltinType::LongPtr => match long_ptr_width {
            CoreLongPtrWidth::Bits32 => CalcTy::Long,
            CoreLongPtrWidth::Bits64 => CalcTy::LongLong,
        },
        BuiltinType::Single => CalcTy::Single,
        BuiltinType::Double => CalcTy::Double,
        BuiltinType::Currency => CalcTy::Currency,
        BuiltinType::Date => CalcTy::Date,
        BuiltinType::String => CalcTy::Str,
    }
}

fn lower_named(name: &str, r: &impl NameResolver) -> CalcTy {
    match r.resolve_type_name(name) {
        ResolvedTypeName::Class(id) => CalcTy::Object(ObjClass::Class(id)),
        ResolvedTypeName::ProjectIface(id) => CalcTy::Object(ObjClass::Iface(id)),
        ResolvedTypeName::ComIface(id) => CalcTy::Object(ObjClass::ComIface(id)),
        ResolvedTypeName::Record(id) => CalcTy::Record(id),
        ResolvedTypeName::Enum => CalcTy::Long,
        ResolvedTypeName::Untyped => CalcTy::Object(ObjClass::Untyped),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// A fixed-map resolver for tests: any name not in the map resolves to `Object`.
    struct MapResolver(HashMap<&'static str, ResolvedTypeName>);

    impl NameResolver for MapResolver {
        fn resolve_type_name(&self, name: &str) -> ResolvedTypeName {
            self.0
                .get(name)
                .copied()
                .unwrap_or(ResolvedTypeName::Untyped)
        }
    }

    fn resolver() -> MapResolver {
        MapResolver(HashMap::from([
            ("widget", ResolvedTypeName::Class(ClassId(2))),
            ("ishape", ResolvedTypeName::ProjectIface(IfaceId(1))),
            ("excel.range", ResolvedTypeName::ComIface(IfaceId(5))),
            ("point", ResolvedTypeName::Record(RecordLayoutId(3))),
            ("color", ResolvedTypeName::Enum),
        ]))
    }

    fn lower_var_type_win64(ty: &VarTypeRef, r: &impl NameResolver) -> CalcTy {
        lower_var_type_with_longptr_width(ty, r, CoreLongPtrWidth::Bits64)
    }

    fn lower_declared_var_type_win64(ty: &VarTypeRef, r: &impl NameResolver) -> CalcTy {
        lower_declared_var_type_with_longptr_width(ty, r, CoreLongPtrWidth::Bits64)
    }

    #[test]
    fn scalars_and_strings_map_directly() {
        let r = resolver();
        assert_eq!(
            lower_var_type_win64(&VarTypeRef::Builtin(BuiltinType::Long), &r),
            CalcTy::Long
        );
        assert_eq!(
            lower_var_type_win64(&VarTypeRef::Builtin(BuiltinType::Boolean), &r),
            CalcTy::Bool
        );
        assert_eq!(
            lower_var_type_win64(&VarTypeRef::Builtin(BuiltinType::String), &r),
            CalcTy::Str
        );
        assert_eq!(
            lower_var_type_win64(&VarTypeRef::FixedString(16), &r),
            CalcTy::FixedStr(16)
        );
        assert_eq!(
            lower_var_type_win64(&VarTypeRef::Variant, &r),
            CalcTy::Variant
        );
    }

    #[test]
    fn longptr_lowers_to_target_width_integer() {
        let r = resolver();
        let ty = VarTypeRef::Builtin(BuiltinType::LongPtr);
        assert_eq!(
            lower_var_type_with_longptr_width(&ty, &r, CoreLongPtrWidth::Bits32),
            CalcTy::Long
        );
        assert_eq!(
            lower_var_type_with_longptr_width(&ty, &r, CoreLongPtrWidth::Bits64),
            CalcTy::LongLong
        );
    }

    #[test]
    fn objects_resolve_by_name() {
        let r = resolver();
        assert_eq!(
            lower_var_type_win64(&VarTypeRef::Object("widget".into()), &r),
            CalcTy::Object(ObjClass::Class(ClassId(2)))
        );
        assert_eq!(
            lower_var_type_win64(&VarTypeRef::Object("ishape".into()), &r),
            CalcTy::Object(ObjClass::Iface(IfaceId(1)))
        );
        assert_eq!(
            lower_var_type_win64(&VarTypeRef::Object("excel.range".into()), &r),
            CalcTy::Object(ObjClass::ComIface(IfaceId(5)))
        );
        // An unresolvable / bare object name → untyped (late-bound).
        assert_eq!(
            lower_var_type_win64(&VarTypeRef::Object("object".into()), &r),
            CalcTy::Object(ObjClass::Untyped)
        );
    }

    #[test]
    fn udt_and_enum_resolve_by_name_regardless_of_tag() {
        let r = resolver();
        // A UDT named via either tag lowers to the same record type.
        assert_eq!(
            lower_var_type_win64(&VarTypeRef::Udt("point".into()), &r),
            CalcTy::Record(RecordLayoutId(3))
        );
        assert_eq!(
            lower_var_type_win64(&VarTypeRef::Object("point".into()), &r),
            CalcTy::Record(RecordLayoutId(3))
        );
        // An Enum lowers to Long whether tagged Object or already a Builtin.
        assert_eq!(
            lower_var_type_win64(&VarTypeRef::Object("color".into()), &r),
            CalcTy::Long
        );
    }

    #[test]
    fn arrays_lower_elementwise_to_dynamic_shape() {
        let r = resolver();
        let ty = VarTypeRef::Array(Box::new(VarTypeRef::Builtin(BuiltinType::Double)));
        assert_eq!(
            lower_var_type_win64(&ty, &r),
            CalcTy::Array(Box::new(CalcTy::Double), ArrayShape::Dynamic)
        );
        // Array of a typed object.
        let ty = VarTypeRef::Array(Box::new(VarTypeRef::Object("widget".into())));
        assert_eq!(
            lower_var_type_win64(&ty, &r),
            CalcTy::Array(
                Box::new(CalcTy::Object(ObjClass::Class(ClassId(2)))),
                ArrayShape::Dynamic
            )
        );
    }

    #[test]
    fn udt_fixed_array_field_is_conservatively_variant() {
        // A UDT inline fixed-array field is record payload, not a SAFEARRAY, so it is
        // *not* `OxTy::Array`. Its shape belongs to the enclosing record layout, so
        // there is no standalone slot `OxTy` for this payload.
        let r = resolver();
        let ty = VarTypeRef::FixedArray {
            element: Box::new(VarTypeRef::Builtin(BuiltinType::Long)),
            bounds: vec![calcvba_bundle::FixedArrayBound { lower: 0, len: 4 }],
        };
        assert_eq!(lower_var_type_win64(&ty, &r), CalcTy::Variant);
    }

    #[test]
    fn declared_fixed_array_lowers_to_fixed_rank_safearray() {
        let r = resolver();
        let ty = VarTypeRef::FixedArray {
            element: Box::new(VarTypeRef::Builtin(BuiltinType::Long)),
            bounds: vec![
                calcvba_bundle::FixedArrayBound { lower: 1, len: 4 },
                calcvba_bundle::FixedArrayBound { lower: 0, len: 2 },
            ],
        };
        assert_eq!(
            lower_declared_var_type_win64(&ty, &r),
            CalcTy::Array(Box::new(CalcTy::Long), ArrayShape::Fixed { rank: 2 })
        );
    }
}
