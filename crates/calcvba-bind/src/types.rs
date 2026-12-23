//! VBA type lattice + coercion (binder side). Pure functions mapping the symbol
//! model's `VarTypeRef` into the coreir coercion / array / target-kind vocabulary,
//! plus the operator result lattice and the `coerce`-node insertion the
//! expression binder uses.
//!
//! Type inference here is deliberately a *safe over-approximation*: when in doubt
//! the result is `Variant`. The VM computes the real value; the binder only uses
//! the inferred type to decide which coercion node (if any) to insert. Inferring
//! `Variant` therefore never produces a wrong result — at worst a redundant
//! `Coerce` on assignment to a typed variable.

use calcvba_bundle::coreir::{CoerceTarget, CoreArg, CoreBinOp, CoreCallee, CoreConst, CoreValue};
use calcvba_bundle::native::NativeImplId;
use calcvba_bundle::{ArrayElementType, AssignmentTargetKind, NumericCoerceTarget, NumericMode};
use calcvba_symbol::cond_comp::{ConditionalCompilationPointerWidth, ConditionalCompilationTarget};
use calcvba_symbol::signature::{BuiltinType, VarTypeRef};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TypeContext {
    long_ptr_width: ConditionalCompilationPointerWidth,
}

impl TypeContext {
    pub(crate) fn from_target(target: ConditionalCompilationTarget) -> Self {
        Self {
            long_ptr_width: target.pointer_width,
        }
    }

    pub(crate) fn longptr_is_64(self) -> bool {
        self.long_ptr_width == ConditionalCompilationPointerWidth::Bits64
    }
}

impl Default for TypeContext {
    fn default() -> Self {
        Self::from_target(ConditionalCompilationTarget::default())
    }
}

// ── Type → coreir mappings (frame builder + ReDim) ──────────────────────────

/// The coreir array element type for a declared element type.
pub(crate) fn array_element_of_with(ctx: TypeContext, elem: &VarTypeRef) -> ArrayElementType {
    match elem {
        VarTypeRef::Builtin(b) => builtin_element(ctx, *b),
        VarTypeRef::FixedString(len) => ArrayElementType::FixedString(*len as usize),
        VarTypeRef::FixedArray { element, bounds } => ArrayElementType::FixedArray {
            element: Box::new(array_element_of_with(ctx, element)),
            bounds: bounds.clone(),
        },
        // Object and class arrays are `VT_DISPATCH` arrays, as VBA allocates them (`&H440`).
        VarTypeRef::Object(_) => ArrayElementType::Object,
        VarTypeRef::Udt(_) | VarTypeRef::Variant | VarTypeRef::Array(_) => {
            ArrayElementType::Variant
        }
    }
}

fn builtin_element(ctx: TypeContext, b: BuiltinType) -> ArrayElementType {
    match b {
        BuiltinType::Boolean => ArrayElementType::Boolean,
        BuiltinType::Byte => ArrayElementType::Byte,
        BuiltinType::Integer => ArrayElementType::Integer,
        BuiltinType::Long => ArrayElementType::Long,
        BuiltinType::LongLong => ArrayElementType::LongLong,
        BuiltinType::LongPtr if ctx.longptr_is_64() => ArrayElementType::LongLong,
        BuiltinType::LongPtr => ArrayElementType::Long,
        BuiltinType::Single => ArrayElementType::Single,
        BuiltinType::Double => ArrayElementType::Double,
        BuiltinType::Currency => ArrayElementType::Currency,
        BuiltinType::Date => ArrayElementType::Date,
        BuiltinType::String => ArrayElementType::String,
    }
}

/// The static assignment-target kind (drives Let/Set legality + `ValidateAssignment`).
pub fn assignment_target_kind(ty: &VarTypeRef) -> AssignmentTargetKind {
    match ty {
        VarTypeRef::Object(_) => AssignmentTargetKind::Object,
        VarTypeRef::Variant => AssignmentTargetKind::Variant,
        // A UDT is a value aggregate: `q = p` is a `Let` (value copy of the record),
        // never `Set`.
        VarTypeRef::Builtin(_)
        | VarTypeRef::Udt(_)
        | VarTypeRef::Array(_)
        | VarTypeRef::FixedArray { .. }
        | VarTypeRef::FixedString(_) => AssignmentTargetKind::Scalar,
    }
}

/// A display name for a declared type (for `ValidateAssignment` diagnostics).
pub fn type_name(ty: &VarTypeRef) -> String {
    match ty {
        VarTypeRef::Builtin(b) => format!("{b:?}"),
        VarTypeRef::Object(name) | VarTypeRef::Udt(name) => name.clone(),
        VarTypeRef::Variant => "Variant".into(),
        VarTypeRef::Array(inner) => format!("{}()", type_name(inner)),
        VarTypeRef::FixedArray { element, bounds } => {
            format!(
                "{}({})",
                type_name(element),
                fixed_array_bounds_name(bounds)
            )
        }
        VarTypeRef::FixedString(_) => "String".into(),
    }
}

fn fixed_array_bounds_name(bounds: &[calcvba_bundle::FixedArrayBound]) -> String {
    bounds
        .iter()
        .map(|bound| {
            let upper = i64::from(bound.lower)
                + i64::try_from(bound.len.saturating_sub(1)).unwrap_or(i64::MAX);
            format!("{} To {}", bound.lower, upper)
        })
        .collect::<Vec<_>>()
        .join(", ")
}

// ── Coercion insertion ──────────────────────────────────────────────────────

/// The coercion target when storing into a declared scalar type, or `None` when
/// the VM's store coercion suffices (`Variant`/`Object`/array).
pub(crate) fn coerce_target_with(ctx: TypeContext, to: &VarTypeRef) -> Option<CoerceTarget> {
    match to {
        VarTypeRef::Builtin(BuiltinType::String) => Some(CoerceTarget::String),
        VarTypeRef::Builtin(b) => numeric_target(ctx, *b).map(CoerceTarget::Numeric),
        // Assigning to a fixed-length string pads/truncates to its length.
        VarTypeRef::FixedString(len) => Some(CoerceTarget::FixedString(*len as usize)),
        _ => None,
    }
}

fn numeric_target(ctx: TypeContext, b: BuiltinType) -> Option<NumericCoerceTarget> {
    Some(match b {
        // Storing into a `Boolean` is `CBool`: non-zero → `True`, zero → `False`.
        BuiltinType::Boolean => NumericCoerceTarget::Boolean,
        BuiltinType::Byte => NumericCoerceTarget::Byte,
        BuiltinType::Integer => NumericCoerceTarget::Integer,
        BuiltinType::Long => NumericCoerceTarget::Long,
        BuiltinType::LongPtr if !ctx.longptr_is_64() => NumericCoerceTarget::Long,
        BuiltinType::LongPtr | BuiltinType::LongLong => NumericCoerceTarget::LongLong,
        BuiltinType::Single => NumericCoerceTarget::Single,
        BuiltinType::Double => NumericCoerceTarget::Double,
        BuiltinType::Currency => NumericCoerceTarget::Currency,
        BuiltinType::Date => NumericCoerceTarget::Date,
        BuiltinType::String => return None,
    })
}

/// The [`NumericMode`] for an arithmetic op (`+`/`-`/`*`/`\`/`Mod`/unary `-`) whose
/// static result type is `ty`: `Checked(target)` when the operands promote to a fixed
/// numeric type (so the VM computes in it and raises Overflow on out-of-range), else
/// `Widening` (a `Variant` operand, or the `Double` ceiling — the VBA widening regime).
/// VBA's overflow-vs-widen choice is *static* (identical run-time tags can mean either),
/// so the binder picks it here and stamps it on the op; the VM and JIT read it back.
/// `Boolean`/`String`/`Date`/`Variant` results map to `Widening` (non-arithmetic or
/// already-widest), as does `Double`.
pub(crate) fn numeric_mode_with(ctx: TypeContext, ty: &VarTypeRef) -> NumericMode {
    let VarTypeRef::Builtin(b) = ty else {
        return NumericMode::Widening;
    };
    match b {
        BuiltinType::Double | BuiltinType::Boolean | BuiltinType::String => NumericMode::Widening,
        // A typed Date result is range-checked: `dd + 1` past 31 December 9999 is Overflow.
        BuiltinType::Date => NumericMode::Checked(NumericCoerceTarget::Date),
        other => numeric_target(ctx, *other).map_or(NumericMode::Widening, NumericMode::Checked),
    }
}

/// Coerce a value being **stored** into a declared scalar target to that target's
/// type — unconditionally (unlike [`coerce`], which trusts the source's static type
/// and skips identity conversions). A declared variable must hold its declared type
/// at run time regardless of the value's runtime tag (for example, a small
/// unsuffixed literal carries `Integer`, while a declared `Long` target stores
/// `Long`). No-op for
/// `Object`/`Variant`/array targets (their store needs no scalar coercion). Skips
/// re-wrapping a value already coerced to the same target.
pub(crate) fn coerce_store_with(ctx: TypeContext, value: CoreValue, to: &VarTypeRef) -> CoreValue {
    let Some(target) = coerce_target_with(ctx, to) else {
        return value;
    };
    if let CoreValue::Coerce { to: existing, .. } = &value
        && *existing == target
    {
        return value;
    }
    CoreValue::Coerce {
        value: Box::new(value),
        to: target,
    }
}

/// Coerce `value` (of type `from`) to type `to`, wrapping in a `Coerce` node only
/// when a scalar conversion is actually needed (skips identity conversions).
fn is_string_into_byte_array(from: &VarTypeRef, to: &VarTypeRef) -> bool {
    matches!(
        from,
        VarTypeRef::Builtin(BuiltinType::String) | VarTypeRef::Variant
    ) && is_byte_array(to)
}

fn is_byte_array(ty: &VarTypeRef) -> bool {
    matches!(ty, VarTypeRef::Array(inner) if matches!(**inner, VarTypeRef::Builtin(BuiltinType::Byte)))
}

/// `bytes = "text"` (a String, or a Variant holding one, stored into a Byte array) copies the
/// string's UTF-16LE bytes, as VBA does; lowered to StrConv with the internal UTF-16 mode, which
/// passes an array through unchanged. Any other pairing is unchanged.
pub(crate) fn string_into_byte_array(
    value: CoreValue,
    from: &VarTypeRef,
    to: &VarTypeRef,
) -> CoreValue {
    if !is_string_into_byte_array(from, to) {
        return value;
    }
    CoreValue::Call {
        callee: CoreCallee::Native(NativeImplId::StrConv),
        args: vec![
            CoreArg::ByVal(value),
            CoreArg::ByVal(CoreValue::Const(CoreConst::I32(
                calcvba_bundle::STRCONV_UTF16_BYTES,
            ))),
        ],
    }
}

pub(crate) fn coerce_with(
    ctx: TypeContext,
    value: CoreValue,
    from: &VarTypeRef,
    to: &VarTypeRef,
) -> CoreValue {
    if from == to {
        return value;
    }
    if is_string_into_byte_array(from, to) {
        return string_into_byte_array(value, from, to);
    }
    // An array value is never numerically coercible — passing an array argument to a
    // parameter (`f(arr)`) copies the array, it does not coerce its elements. Without
    // this guard a `Dim a() As Byte` passed by value (or to a scalar-typed slot) would
    // emit a `CoerceNumeric` on the whole array and fault at run time.
    if matches!(from, VarTypeRef::Array(_)) {
        return value;
    }
    let value = variant_into_date(value, from, to);
    match coerce_target_with(ctx, to) {
        Some(target) => CoreValue::Coerce {
            value: Box::new(value),
            to: target,
        },
        None => value,
    }
}

/// A Variant converted to a Date reads as CDate of a Variant does: a number past the Date
/// range is a type mismatch (13) and a NaN a NaN Date (Excel, vra1's conv-edges LetDate rows:
/// `d = v` with v holding 1E+300 raises 13), where a typed number past the range is Overflow (6;
/// Excel: `d = 3000000`). An operator's result is typed in VBA even where its type here is
/// Variant (Excel: with t As Date and s As String, `t = t - s` past the range raises 6), so it
/// keeps the typed conversion.
pub(crate) fn variant_into_date(value: CoreValue, from: &VarTypeRef, to: &VarTypeRef) -> CoreValue {
    if !matches!(from, VarTypeRef::Variant)
        || !matches!(to, VarTypeRef::Builtin(BuiltinType::Date))
        || is_operator_value(&value)
    {
        return value;
    }
    CoreValue::Call {
        callee: CoreCallee::Native(NativeImplId::CDate),
        args: vec![CoreArg::ByVal(value)],
    }
}

/// An operator expression (`a - b`, `-a`, `Not a`), whose VBA type is fixed by its operands.
pub(crate) fn is_operator_value(value: &CoreValue) -> bool {
    match value {
        CoreValue::Unary { .. } | CoreValue::Binary { .. } | CoreValue::Real { .. } => true,
        CoreValue::Coerce { value, .. } | CoreValue::LetValue(value) => is_operator_value(value),
        _ => false,
    }
}

pub(crate) fn is_longlong_with(ctx: TypeContext, ty: &VarTypeRef) -> bool {
    matches!(ty, VarTypeRef::Builtin(BuiltinType::LongLong))
        || (matches!(ty, VarTypeRef::Builtin(BuiltinType::LongPtr)) && ctx.longptr_is_64())
}

/// Office rejects an implicit `LongLong` -> `Byte`/`Integer`/`Long`/`Currency` conversion in a
/// store, argument or return at compile time (type mismatch); `Single` and `Double` accept it.
pub(crate) fn is_rejected_longlong_narrowing(
    ctx: TypeContext,
    from: &VarTypeRef,
    to: &VarTypeRef,
) -> bool {
    matches!(from, VarTypeRef::Builtin(BuiltinType::LongLong))
        && matches!(
            typed_numeric(ctx, to),
            Some(
                BuiltinType::Byte
                    | BuiltinType::Integer
                    | BuiltinType::Long
                    | BuiltinType::Currency
            )
        )
}

/// The integer type a logical operator answers in for a typed operand (as `arith::logic_width`):
/// Byte, Integer (also Boolean), LongLong, else Long.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum LogicType {
    Byte,
    Integer,
    Long,
    LongLong,
}

impl LogicType {
    fn max_by(self, other: Self) -> VarTypeRef {
        builtin(match self.max(other) {
            LogicType::Byte => BuiltinType::Byte,
            LogicType::Integer => BuiltinType::Integer,
            LogicType::Long => BuiltinType::Long,
            LogicType::LongLong => BuiltinType::LongLong,
        })
    }
}

pub(crate) fn logic_result_type(ctx: TypeContext, ty: &VarTypeRef) -> LogicType {
    match ty {
        VarTypeRef::Builtin(BuiltinType::Byte) => LogicType::Byte,
        VarTypeRef::Builtin(BuiltinType::Integer | BuiltinType::Boolean) => LogicType::Integer,
        _ if is_longlong_with(ctx, ty) => LogicType::LongLong,
        _ => LogicType::Long,
    }
}

// ── Operator result lattice ─────────────────────────────────────────────────

/// `&` over a declared array (`Dim bb() As Byte: x = bb & "!"`) is a compile-time Type
/// mismatch in VBE.
pub(crate) fn is_rejected_array_operand(op: CoreBinOp, lhs: &VarTypeRef, rhs: &VarTypeRef) -> bool {
    let array =
        |ty: &VarTypeRef| matches!(ty, VarTypeRef::Array(_) | VarTypeRef::FixedArray { .. });
    op == CoreBinOp::Concat && (array(lhs) || array(rhs))
}

/// The (over-approximated) result type of a binary operator.
pub(crate) fn result_type_with(
    ctx: TypeContext,
    op: CoreBinOp,
    lhs: &VarTypeRef,
    rhs: &VarTypeRef,
) -> VarTypeRef {
    use CoreBinOp::*;
    match op {
        Eq | Ne | Lt | Le | Gt | Ge | Is | Like => builtin(BuiltinType::Boolean),
        Concat => builtin(BuiltinType::String),
        And | Or | Xor | Eqv | Imp => {
            if is_boolean(lhs) && is_boolean(rhs) {
                builtin(BuiltinType::Boolean)
            } else if is_variant(lhs) || is_variant(rhs) {
                VarTypeRef::Variant
            } else {
                logic_result_type(ctx, lhs).max_by(logic_result_type(ctx, rhs))
            }
        }
        IntDiv | Mod => int_div_result(ctx, lhs, rhs),
        Div => div_result(ctx, lhs, rhs),
        Pow => {
            if is_variant(lhs) || is_variant(rhs) {
                VarTypeRef::Variant
            } else {
                builtin(BuiltinType::Double)
            }
        }
        Add | Sub | Mul => arith_result(ctx, op, lhs, rhs),
    }
}

/// The numeric builtin behind a typed operand, if it is one of the seven VBA numeric types.
fn typed_numeric(ctx: TypeContext, ty: &VarTypeRef) -> Option<BuiltinType> {
    match ty {
        VarTypeRef::Builtin(b) => match b {
            BuiltinType::Byte
            | BuiltinType::Integer
            | BuiltinType::Long
            | BuiltinType::LongLong
            | BuiltinType::Single
            | BuiltinType::Double
            | BuiltinType::Currency => Some(*b),
            BuiltinType::LongPtr => Some(if ctx.longptr_is_64() {
                BuiltinType::LongLong
            } else {
                BuiltinType::Long
            }),
            _ => None,
        },
        _ => None,
    }
}

fn is_integer_builtin(b: BuiltinType) -> bool {
    matches!(
        b,
        BuiltinType::Byte | BuiltinType::Integer | BuiltinType::Long | BuiltinType::LongLong
    )
}

/// Result type of typed `+`, `-` and `*` as measured against Excel VBA (16.0 build 20527,
/// conformance/excel-measurements/numeric-mode-matrix.excel.txt): the wider integer type; a
/// `Double` operand gives `Double` (but `Currency` for `+`/`-` with `Currency`); `Currency` wins
/// over the other types except that `Currency * Single` is `Double`; `Single` with `Long` or
/// `LongLong` is `Double`, otherwise `Single`. A non-numeric operand makes the result `Variant`.
fn arith_result(ctx: TypeContext, op: CoreBinOp, lhs: &VarTypeRef, rhs: &VarTypeRef) -> VarTypeRef {
    use BuiltinType::*;
    if let Some(real) = mixed_real_result(ctx, op, lhs, rhs) {
        return builtin(real);
    }
    // A declared Date with a number, or two Dates added, is a Date; `Date - Date` is a Double.
    let date = |ty: &VarTypeRef| matches!(ty, VarTypeRef::Builtin(Date));
    let date_or_number = |ty: &VarTypeRef| date(ty) || typed_numeric(ctx, ty).is_some();
    if (date(lhs) || date(rhs)) && date_or_number(lhs) && date_or_number(rhs) {
        return match op {
            CoreBinOp::Add => builtin(Date),
            CoreBinOp::Sub if date(lhs) && date(rhs) => builtin(Double),
            CoreBinOp::Sub => builtin(Date),
            _ => VarTypeRef::Variant,
        };
    }
    let (Some(l), Some(r)) = (typed_numeric(ctx, lhs), typed_numeric(ctx, rhs)) else {
        return VarTypeRef::Variant;
    };
    let either = |t: BuiltinType| l == t || r == t;
    let additive = matches!(op, CoreBinOp::Add | CoreBinOp::Sub);
    let result = if either(Double) {
        if either(Currency) && additive {
            Currency
        } else {
            Double
        }
    } else if either(Currency) {
        if either(Single) && !additive {
            Double
        } else {
            Currency
        }
    } else if either(Single) {
        if either(Long) || either(LongLong) {
            Double
        } else {
            Single
        }
    } else {
        rank_to_builtin(rank_of_integer(l).max(rank_of_integer(r)))
    };
    builtin(result)
}

fn rank_of_integer(b: BuiltinType) -> u8 {
    match b {
        BuiltinType::Byte => 0,
        BuiltinType::Integer => 1,
        BuiltinType::Long => 2,
        _ => 3,
    }
}

/// The floating result of `+ - * /` with a declared String, Boolean or Date operand, where the
/// operation is typed (Excel's order questions, `Rest.*`): a String reads as a Double and a
/// Boolean as an Integer, and only `+` and `-` keep a Date.
fn mixed_real_result(
    ctx: TypeContext,
    op: CoreBinOp,
    lhs: &VarTypeRef,
    rhs: &VarTypeRef,
) -> Option<BuiltinType> {
    use BuiltinType::*;
    let additive = matches!(op, CoreBinOp::Add | CoreBinOp::Sub);
    let number = |ty: &VarTypeRef| typed_numeric(ctx, ty);
    let is = |ty: &VarTypeRef, b: BuiltinType| *ty == builtin(b);
    match (is_text(lhs), is_text(rhs)) {
        // `+` of two Strings joins them.
        (true, true) => return (op != CoreBinOp::Add).then_some(Double),
        (false, false) => {}
        (text, _) => {
            let other = number(if text { rhs } else { lhs })?;
            return (other != Currency || op == CoreBinOp::Div).then_some(Double);
        }
    }
    if is(lhs, Date) || is(rhs, Date) {
        let factor =
            |ty: &VarTypeRef| is(ty, Date) || number(ty).is_some_and(|other| other != Currency);
        return (!additive && factor(lhs) && factor(rhs)).then_some(Double);
    }
    if !is_boolean(lhs) && !is_boolean(rhs) {
        return None;
    }
    let as_number = |ty: &VarTypeRef| {
        if is_boolean(ty) {
            Some(Integer)
        } else {
            number(ty)
        }
    };
    let (l, r) = (as_number(lhs)?, as_number(rhs)?);
    if op == CoreBinOp::Div {
        let VarTypeRef::Builtin(quotient) = div_result(ctx, &builtin(l), &builtin(r)) else {
            return None;
        };
        return Some(quotient);
    }
    [Double, Single]
        .into_iter()
        .find(|float| [l, r].contains(float))
}

pub(crate) fn is_text(ty: &VarTypeRef) -> bool {
    matches!(
        ty,
        VarTypeRef::Builtin(BuiltinType::String) | VarTypeRef::FixedString(_)
    )
}

/// Whether arithmetic of this result type keeps 64 significant bits until it is stored.
pub(crate) fn is_real(ty: &VarTypeRef) -> bool {
    matches!(
        ty,
        VarTypeRef::Builtin(BuiltinType::Single | BuiltinType::Double | BuiltinType::Date)
    )
}

/// The declared result type of a VBA library function whose result takes part in typed
/// arithmetic (the library's public type information).
pub(crate) fn library_result(member: &str) -> Option<BuiltinType> {
    Some(match member.to_ascii_lowercase().as_str() {
        "cbool" => BuiltinType::Boolean,
        "cbyte" => BuiltinType::Byte,
        "cint" => BuiltinType::Integer,
        "clng" => BuiltinType::Long,
        "clnglng" => BuiltinType::LongLong,
        "clngptr" => BuiltinType::LongPtr,
        "ccur" => BuiltinType::Currency,
        "cdate" => BuiltinType::Date,
        "csng" | "rnd" | "timer" => BuiltinType::Single,
        "cdbl" | "sqr" | "sin" | "cos" | "tan" | "atn" | "exp" | "log" | "val" | "ddb" | "fv"
        | "ipmt" | "irr" | "mirr" | "nper" | "npv" | "pmt" | "ppmt" | "pv" | "rate" | "sln"
        | "syd" => BuiltinType::Double,
        _ => return None,
    })
}

/// The integer type a VBA library function declares for its argument `index` (from 0).
pub(crate) fn library_integer_argument(member: &str, index: usize) -> Option<BuiltinType> {
    let member = member.trim_end_matches('$').to_ascii_lowercase();
    Some(match (member.as_str(), index) {
        ("left" | "leftb" | "right" | "rightb" | "mid" | "midb" | "round" | "weekdayname", 1)
        | ("space" | "string" | "chr" | "chrb" | "chrw" | "monthname", 0)
        | ("instrrev" | "split", 2)
        | ("replace", 3 | 4) => BuiltinType::Long,
        ("dateserial" | "timeserial" | "rgb", 0..=2) | ("qbcolor", 0) => BuiltinType::Integer,
        _ => return None,
    })
}

/// `/`: `Double`, except `Single` when both operands are `Byte`, `Integer` or `Single` and at
/// least one is `Single`.
fn div_result(ctx: TypeContext, lhs: &VarTypeRef, rhs: &VarTypeRef) -> VarTypeRef {
    use BuiltinType::*;
    if let Some(real) = mixed_real_result(ctx, CoreBinOp::Div, lhs, rhs) {
        return builtin(real);
    }
    let (Some(l), Some(r)) = (typed_numeric(ctx, lhs), typed_numeric(ctx, rhs)) else {
        return VarTypeRef::Variant;
    };
    let small = |t: BuiltinType| matches!(t, Byte | Integer | Single);
    if small(l) && small(r) && (l == Single || r == Single) {
        builtin(Single)
    } else {
        builtin(Double)
    }
}

/// `\` and `Mod`: the wider of the two integer operand types, where a `Single`, `Double` or
/// `Currency` operand counts as `Long` and a `Boolean` as `Integer`, so `Byte \ Byte` is `Byte`
/// and `Byte \ Integer` is `Integer`. Other operands keep the engine's long-standing `Long`
/// answer (Excel gives `Boolean \ String` a Boolean; dc-759hh.4).
fn int_div_result(ctx: TypeContext, lhs: &VarTypeRef, rhs: &VarTypeRef) -> VarTypeRef {
    if is_longlong_with(ctx, lhs) || is_longlong_with(ctx, rhs) {
        return builtin(BuiltinType::LongLong);
    }
    // A Variant operand decides the result subtype at run time.
    if is_variant(lhs) || is_variant(rhs) {
        return VarTypeRef::Variant;
    }
    // A Boolean counts as an Integer (Excel: True \ True is the Integer 1).
    let operand = |ty: &VarTypeRef| {
        if is_boolean(ty) {
            Some(BuiltinType::Integer)
        } else {
            typed_numeric(ctx, ty)
        }
    };
    let (Some(l), Some(r)) = (operand(lhs), operand(rhs)) else {
        return builtin(BuiltinType::Long);
    };
    let rank = |t: BuiltinType| {
        if is_integer_builtin(t) {
            rank_of_integer(t)
        } else {
            2
        }
    };
    builtin(rank_to_builtin(rank(l).max(rank(r))))
}

fn rank_to_builtin(rank: u8) -> BuiltinType {
    match rank {
        0 => BuiltinType::Byte,
        1 => BuiltinType::Integer,
        2 => BuiltinType::Long,
        _ => BuiltinType::LongLong,
    }
}

fn builtin(b: BuiltinType) -> VarTypeRef {
    VarTypeRef::Builtin(b)
}

pub fn is_variant(ty: &VarTypeRef) -> bool {
    matches!(ty, VarTypeRef::Variant)
}

pub fn is_boolean(ty: &VarTypeRef) -> bool {
    matches!(ty, VarTypeRef::Builtin(BuiltinType::Boolean))
}

/// Consumed by the objects/COM phase (early/late dispatch by receiver type).
#[allow(dead_code)]
pub fn is_object(ty: &VarTypeRef) -> bool {
    matches!(ty, VarTypeRef::Object(_))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn long() -> VarTypeRef {
        builtin(BuiltinType::Long)
    }

    fn ctx() -> TypeContext {
        TypeContext::default()
    }

    #[test]
    fn widening_picks_the_wider_type() {
        assert_eq!(
            result_type_with(
                ctx(),
                CoreBinOp::Add,
                &builtin(BuiltinType::Integer),
                &builtin(BuiltinType::Double)
            ),
            builtin(BuiltinType::Double)
        );
        assert_eq!(
            result_type_with(ctx(), CoreBinOp::Mul, &long(), &long()),
            long()
        );
    }

    /// `\` and `Mod` of two Booleans are Integer (Excel, vra1's typed-shape \:BB and Mod:BB:
    /// True \ True is the Integer 1).
    #[test]
    fn boolean_integer_division_is_integer() {
        let b = builtin(BuiltinType::Boolean);
        for op in [CoreBinOp::IntDiv, CoreBinOp::Mod] {
            assert_eq!(
                result_type_with(ctx(), op, &b, &b),
                builtin(BuiltinType::Integer)
            );
            assert_eq!(
                result_type_with(ctx(), op, &b, &builtin(BuiltinType::Byte)),
                builtin(BuiltinType::Integer)
            );
            assert_eq!(result_type_with(ctx(), op, &b, &long()), long());
        }
    }

    #[test]
    fn comparisons_and_concat_have_fixed_result() {
        assert_eq!(
            result_type_with(ctx(), CoreBinOp::Lt, &long(), &long()),
            builtin(BuiltinType::Boolean)
        );
        assert_eq!(
            result_type_with(
                ctx(),
                CoreBinOp::Concat,
                &long(),
                &builtin(BuiltinType::String)
            ),
            builtin(BuiltinType::String)
        );
    }

    #[test]
    fn variant_operand_propagates() {
        assert_eq!(
            result_type_with(ctx(), CoreBinOp::Add, &VarTypeRef::Variant, &long()),
            VarTypeRef::Variant
        );
    }

    #[test]
    fn coerce_skips_identity_and_wraps_narrowing() {
        let v = CoreValue::Const(calcvba_bundle::coreir::CoreConst::I32(5));
        // Long → Long: no node.
        assert!(matches!(
            coerce_with(ctx(), v.clone(), &long(), &long()),
            CoreValue::Const(_)
        ));
        // Long → Integer: a Coerce node.
        assert!(matches!(
            coerce_with(ctx(), v, &long(), &builtin(BuiltinType::Integer)),
            CoreValue::Coerce { .. }
        ));
        assert!(matches!(
            coerce_target_with(ctx(), &builtin(BuiltinType::String)),
            Some(CoerceTarget::String)
        ));
        // Currency target: now expressible.
        assert!(coerce_target_with(ctx(), &builtin(BuiltinType::Currency)).is_some());
    }
}
