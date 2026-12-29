//! A walk over the places an instruction names, for passes that rewrite them.
use crate::inst::CalcInst;
use crate::value::{CalcAddrBase, CalcAddrStep, CalcArg, CalcCallArg, CalcOperand, CalcPlace};

/// What an instruction does with a place it names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaceUse {
    /// Reads its value.
    Read,
    /// Writes it, or reads and writes it in place (an array, a record, a `For Each` cursor).
    Write,
    /// Hands over the storage itself: a ByRef argument, an alias, an address.
    Reference,
}

fn place(place: &mut CalcPlace, f: &mut dyn FnMut(&mut CalcPlace, PlaceUse)) {
    f(place, PlaceUse::Write);
}
fn operand(op: &mut CalcOperand, f: &mut dyn FnMut(&mut CalcPlace, PlaceUse)) {
    if let CalcOperand::Use(p) = op {
        f(p, PlaceUse::Read);
    }
}
fn args(args: &mut [CalcArg], f: &mut dyn FnMut(&mut CalcPlace, PlaceUse)) {
    for arg in args {
        match arg {
            CalcArg::ByVal(op) => operand(op, f),
            CalcArg::ByRef(p) => f(p, PlaceUse::Reference),
            CalcArg::Omitted => {}
        }
    }
}
fn call_args(args: &mut [CalcCallArg], f: &mut dyn FnMut(&mut CalcPlace, PlaceUse)) {
    for arg in args {
        match arg {
            // The value of a named argument passed ByRef is its place too.
            CalcCallArg::Operand(op)
            | CalcCallArg::ByValOverride(op)
            | CalcCallArg::Named { value: op, .. } => operand(op, f),
            CalcCallArg::ByRef(p) => f(p, PlaceUse::Reference),
            CalcCallArg::Omitted | CalcCallArg::Const(_) => {}
        }
    }
}

/// Calls `f` with every place `inst` names. Exhaustive on purpose: a new instruction must
/// account for each of its operands, aliases and writebacks. The operands of a block's
/// terminator are not part of it.
pub fn visit_places_mut(inst: &mut CalcInst, f: &mut dyn FnMut(&mut CalcPlace, PlaceUse)) {
    use CalcInst::*;
    match inst {
        AsNew { place: p, .. } => place(p, f),
        Assign { dst, value: src }
        | Box { dst, src, .. }
        | Unbox { dst, src, .. }
        | Coerce { dst, src, .. }
        | Truthy { dst, src }
        | Neg { dst, src, .. }
        | Not { dst, src } => {
            place(dst, f);
            operand(src, f);
        }
        ReleaseRef { src } | ForEachEnd { iter: src } => place(src, f),
        AddrOf {
            dst,
            base: address,
            path,
            ..
        }
        | MakeRef {
            dst,
            base: address,
            path,
        } => {
            place(dst, f);
            match address {
                CalcAddrBase::Place(p) => f(p, PlaceUse::Reference),
                CalcAddrBase::ObjectField { object, .. } => operand(object, f),
                CalcAddrBase::ExternGlobal(_) => {}
            }
            for step in path {
                if let CalcAddrStep::Index(indices) = step {
                    for index in indices {
                        operand(index, f);
                    }
                }
            }
        }
        Arith { dst, lhs, rhs, .. }
        | Div { dst, lhs, rhs }
        | Pow { dst, lhs, rhs }
        | Concat { dst, lhs, rhs }
        | Compare { dst, lhs, rhs, .. }
        | CompareObjectIs { dst, lhs, rhs }
        | Logical { dst, lhs, rhs, .. }
        | VariantChanged {
            dst,
            current: lhs,
            original: rhs,
        } => {
            place(dst, f);
            operand(lhs, f);
            operand(rhs, f);
        }
        RaiseNumber { number } => operand(number, f),
        Real {
            dst,
            operands,
            failed,
            ..
        } => {
            place(dst, f);
            if let Some(failed) = failed {
                place(failed, f);
            }
            for op in operands {
                operand(op, f);
            }
        }
        ValidateAssignment { src, .. } | ErrFieldSet { src, .. } => operand(src, f),
        LoadProcRef { dst, .. }
        | NewObject { dst, .. }
        | NewExtern { dst, .. }
        | Predeclared { dst, .. }
        | PredeclaredExtern { dst, .. }
        | ExternGlobalGet { dst, .. }
        | NewRecord { dst, .. }
        | ErrFieldGet { dst, .. }
        | ErlGet { dst }
        | WithEventsNextOwner { dst } => place(dst, f),
        PredeclaredSet { value, .. }
        | PredeclaredExternSet { value, .. }
        | ExternGlobalSet { value, .. } => operand(value, f),
        TypeOfIs { dst, object, .. }
        | FieldGet { dst, object, .. }
        | WithEventsGet {
            dst, owner: object, ..
        }
        | WithEventsClearOwner { dst, owner: object }
        | WithEventsFirstOwner {
            dst,
            source: object,
            ..
        } => {
            place(dst, f);
            operand(object, f);
        }
        CallProc { dst, args: a, .. } | CallExtern { dst, args: a, .. } => {
            if let Some(dst) = dst {
                place(dst, f);
            }
            args(a, f);
        }
        CallProcRef {
            dst,
            target,
            args: a,
        } => {
            if let Some(dst) = dst {
                place(dst, f);
            }
            operand(target, f);
            args(a, f);
        }
        CallNative { dst, args, .. } => {
            if let Some(dst) = dst {
                place(dst, f);
            }
            call_args(args, f);
        }
        CallByName {
            dst,
            object,
            name,
            calltype,
            args,
        } => {
            if let Some(dst) = dst {
                place(dst, f);
            }
            operand(object, f);
            operand(name, f);
            operand(calltype, f);
            call_args(args, f);
        }
        ComCallEarly {
            dst, recv, args, ..
        }
        | ComCallLate {
            dst, recv, args, ..
        } => {
            if let Some(dst) = dst {
                place(dst, f);
            }
            operand(recv, f);
            call_args(args, f);
        }
        FieldSet { object, value, .. } => {
            operand(object, f);
            operand(value, f);
        }
        RecordGet { dst, record, .. } => {
            place(dst, f);
            operand(record, f);
        }
        RecordSet { record, value, .. } | RecordLSet { record, value } => {
            place(record, f);
            operand(value, f);
        }
        RecordArrayGet {
            dst,
            record: array,
            indices,
            ..
        }
        | ArrayGet {
            dst,
            array,
            indices,
        }
        | FieldArrayGet {
            dst,
            object: array,
            indices,
            ..
        } => {
            place(dst, f);
            operand(array, f);
            for i in indices {
                operand(i, f);
            }
        }
        RecordArraySet {
            record: array,
            indices,
            value,
            ..
        }
        | ArraySet {
            array,
            indices,
            value,
        } => {
            place(array, f);
            for i in indices {
                operand(i, f);
            }
            operand(value, f);
        }
        FieldArraySet {
            object,
            indices,
            value,
            ..
        } => {
            operand(object, f);
            for i in indices {
                operand(i, f);
            }
            operand(value, f);
        }
        ArrayLiteral {
            dst,
            values,
            aliases,
            ..
        } => {
            place(dst, f);
            for v in values {
                operand(v, f);
            }
            for a in aliases.iter_mut().flatten() {
                f(a, PlaceUse::Reference);
            }
        }
        ArrayAppend { dst, array, item } => {
            place(dst, f);
            operand(array, f);
            operand(item, f);
        }
        ArrayRedim {
            dst,
            upper_bounds,
            lower_bounds,
            ..
        } => {
            place(dst, f);
            for v in upper_bounds.iter_mut().chain(lower_bounds) {
                operand(v, f);
            }
        }
        ArrayErase { array, .. } => place(array, f),
        Bound {
            dst,
            array,
            dimension,
            ..
        } => {
            place(dst, f);
            operand(array, f);
            if let Some(d) = dimension {
                operand(d, f);
            }
        }
        ForEachInit { iter, source } => {
            place(iter, f);
            operand(source, f);
        }
        ForEachNext {
            iter,
            item,
            has_value,
        } => {
            place(iter, f);
            place(item, f);
            place(has_value, f);
        }
        WithEventsSet {
            dst, owner, value, ..
        } => {
            place(dst, f);
            operand(owner, f);
            operand(value, f);
        }
        RaiseEvent {
            source, args: a, ..
        } => {
            operand(source, f);
            args(a, f);
        }
        AddRef { object } | Release { object, .. } => operand(object, f),
        SetErrorHandler(_)
        | ClearErr
        | ClearErrOnExit
        | StmtBoundary { .. }
        | SetLineNumber { .. }
        | DrainTerminations => {}
    }
}
