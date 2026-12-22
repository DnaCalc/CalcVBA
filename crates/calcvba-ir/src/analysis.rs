//! Shared CalcVBA IR analyses used by both verification and backends.

use crate::inst::CalcInst;
use crate::program::CalcFunc;
use crate::value::{CalcAddrBase, CalcAddrStep, CalcArg, CalcCallArg, CalcOperand, CalcPlace};

/// Addressability facts for locals and compiler temporaries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EscapeFacts {
    /// Locals whose address or alias can escape the current instruction.
    pub locals: Vec<bool>,
    /// Temporaries whose address or alias can escape the current instruction.
    pub temps: Vec<bool>,
}

/// Compute the M4-1 address-escape facts for a function.
pub fn escape_facts(func: &CalcFunc) -> EscapeFacts {
    let mut facts = EscapeFacts {
        locals: vec![false; func.locals.len()],
        temps: vec![false; func.temps.len()],
    };
    for block in &func.blocks {
        for inst in &block.instrs {
            mark_inst(inst, &mut facts);
        }
    }
    facts
}

/// Refresh [`crate::program::OxLocal::escaped`] flags from the shared escape analysis.
pub fn apply_escape_analysis(func: &mut CalcFunc) {
    let facts = escape_facts(func);
    for (local, escaped) in func.locals.iter_mut().zip(facts.locals) {
        local.escaped = escaped;
    }
}

fn mark_inst(inst: &CalcInst, facts: &mut EscapeFacts) {
    match inst {
        CalcInst::AsNew { place, .. } => mark_place(place, facts),
        CalcInst::CallProc { args, .. }
        | CalcInst::CallProcRef { args, .. }
        | CalcInst::CallExtern { args, .. }
        | CalcInst::RaiseEvent { args, .. } => {
            for arg in args {
                mark_proc_arg(arg, facts);
            }
        }
        CalcInst::CallNative { args, .. } => {
            for arg in args {
                mark_call_arg(arg, facts);
            }
        }
        CalcInst::CallByName { args, .. }
        | CalcInst::ComCallEarly { args, .. }
        | CalcInst::ComCallLate { args, .. } => {
            for arg in args {
                mark_call_arg(arg, facts);
            }
        }
        CalcInst::ArrayLiteral { aliases, .. } => {
            for place in aliases.iter().flatten() {
                mark_place(place, facts);
            }
        }
        CalcInst::ForEachInit { iter, .. }
        | CalcInst::ForEachNext { iter, .. }
        | CalcInst::ForEachEnd { iter } => {
            mark_place(iter, facts);
        }
        CalcInst::AddrOf { base, path, .. } | CalcInst::MakeRef { base, path, .. } => {
            match base {
                CalcAddrBase::Place(place) => mark_place(place, facts),
                CalcAddrBase::ObjectField { object, .. } => mark_operand(object, facts),
                CalcAddrBase::ExternGlobal(_) => {}
            }
            for step in path {
                if let CalcAddrStep::Index(indices) = step {
                    for index in indices {
                        mark_operand(index, facts);
                    }
                }
            }
        }
        _ => {}
    }
}

fn mark_proc_arg(arg: &CalcArg, facts: &mut EscapeFacts) {
    if let CalcArg::ByRef(place) = arg {
        mark_place(place, facts);
    }
}

fn mark_call_arg(arg: &CalcCallArg, facts: &mut EscapeFacts) {
    if let CalcCallArg::ByRef(place)
    | CalcCallArg::Named {
        by_ref: Some(place),
        ..
    } = arg
    {
        mark_place(place, facts);
    }
}

fn mark_operand(operand: &CalcOperand, facts: &mut EscapeFacts) {
    if let CalcOperand::Use(place) = operand {
        mark_place(place, facts);
    }
}

fn mark_place(place: &CalcPlace, facts: &mut EscapeFacts) {
    match place {
        CalcPlace::Local(local) => {
            if let Some(escaped) = facts.locals.get_mut(local.0) {
                *escaped = true;
            }
        }
        CalcPlace::Temp(temp) => {
            if let Some(escaped) = facts.temps.get_mut(temp.0) {
                *escaped = true;
            }
        }
        CalcPlace::Global(_) => {}
    }
}

/// Every operand `inst` reads as a value. A place passed ByRef, or read and written in place
/// (a record, an array, a `For Each` cursor), is a [`written_places`] entry instead.
pub fn operands(inst: &CalcInst) -> Vec<&CalcOperand> {
    fn proc_args(args: &[CalcArg]) -> impl Iterator<Item = &CalcOperand> {
        args.iter().filter_map(|arg| match arg {
            CalcArg::ByVal(operand) => Some(operand),
            CalcArg::ByRef(_) | CalcArg::Omitted => None,
        })
    }
    fn call_args(args: &[CalcCallArg]) -> impl Iterator<Item = &CalcOperand> {
        args.iter().filter_map(|arg| match arg {
            CalcCallArg::Operand(operand)
            | CalcCallArg::ByValOverride(operand)
            | CalcCallArg::Named { value: operand, .. } => Some(operand),
            CalcCallArg::ByRef(_) | CalcCallArg::Omitted | CalcCallArg::Const(_) => None,
        })
    }
    match inst {
        CalcInst::AsNew { .. }
        | CalcInst::LoadProcRef { .. }
        | CalcInst::NewObject { .. }
        | CalcInst::NewExtern { .. }
        | CalcInst::Predeclared { .. }
        | CalcInst::PredeclaredExtern { .. }
        | CalcInst::NewRecord { .. }
        | CalcInst::ExternGlobalGet { .. }
        | CalcInst::ArrayErase { .. }
        | CalcInst::ForEachNext { .. }
        | CalcInst::ForEachEnd { .. }
        | CalcInst::ReleaseRef { .. }
        | CalcInst::WithEventsNextOwner { .. }
        | CalcInst::ErrFieldGet { .. }
        | CalcInst::ErlGet { .. }
        | CalcInst::SetErrorHandler(_)
        | CalcInst::ClearErr
        | CalcInst::ClearErrOnExit
        | CalcInst::StmtBoundary { .. }
        | CalcInst::SetLineNumber { .. }
        | CalcInst::DrainTerminations => Vec::new(),
        CalcInst::Assign { value: src, .. }
        | CalcInst::Box { src, .. }
        | CalcInst::Unbox { src, .. }
        | CalcInst::Coerce { src, .. }
        | CalcInst::Truthy { src, .. }
        | CalcInst::ValidateAssignment { src, .. }
        | CalcInst::Neg { src, .. }
        | CalcInst::Not { src, .. }
        | CalcInst::TypeOfIs { object: src, .. }
        | CalcInst::PredeclaredSet { value: src, .. }
        | CalcInst::PredeclaredExternSet { value: src, .. }
        | CalcInst::ExternGlobalSet { value: src, .. }
        | CalcInst::FieldGet { object: src, .. }
        | CalcInst::RecordGet { record: src, .. }
        | CalcInst::RecordSet { value: src, .. }
        | CalcInst::RecordLSet { value: src, .. }
        | CalcInst::ForEachInit { source: src, .. }
        | CalcInst::WithEventsGet { owner: src, .. }
        | CalcInst::WithEventsClearOwner { owner: src, .. }
        | CalcInst::WithEventsFirstOwner { source: src, .. }
        | CalcInst::ErrFieldSet { src, .. }
        | CalcInst::AddRef { object: src }
        | CalcInst::Release { object: src, .. } => vec![src],
        CalcInst::VariantChanged {
            current: lhs,
            original: rhs,
            ..
        }
        | CalcInst::Arith { lhs, rhs, .. }
        | CalcInst::Div { lhs, rhs, .. }
        | CalcInst::Pow { lhs, rhs, .. }
        | CalcInst::Concat { lhs, rhs, .. }
        | CalcInst::Compare { lhs, rhs, .. }
        | CalcInst::CompareObjectIs { lhs, rhs, .. }
        | CalcInst::Logical { lhs, rhs, .. }
        | CalcInst::FieldSet {
            object: lhs,
            value: rhs,
            ..
        }
        | CalcInst::ArrayAppend {
            array: lhs,
            item: rhs,
            ..
        }
        | CalcInst::WithEventsSet {
            owner: lhs,
            value: rhs,
            ..
        } => vec![lhs, rhs],
        CalcInst::CallProc { args, .. } | CalcInst::CallExtern { args, .. } => {
            proc_args(args).collect()
        }
        CalcInst::CallProcRef {
            target: first,
            args,
            ..
        }
        | CalcInst::RaiseEvent {
            source: first,
            args,
            ..
        } => std::iter::once(first).chain(proc_args(args)).collect(),
        CalcInst::CallNative { args, .. } => call_args(args).collect(),
        CalcInst::CallByName {
            object,
            name,
            calltype,
            args,
            ..
        } => [object, name, calltype]
            .into_iter()
            .chain(call_args(args))
            .collect(),
        CalcInst::ComCallEarly { recv, args, .. } | CalcInst::ComCallLate { recv, args, .. } => {
            std::iter::once(recv).chain(call_args(args)).collect()
        }
        CalcInst::RecordArrayGet {
            record: first,
            indices,
            ..
        }
        | CalcInst::RecordArraySet {
            value: first,
            indices,
            ..
        }
        | CalcInst::ArrayGet {
            array: first,
            indices,
            ..
        }
        | CalcInst::ArraySet {
            value: first,
            indices,
            ..
        }
        | CalcInst::FieldArrayGet {
            object: first,
            indices,
            ..
        } => std::iter::once(first).chain(indices).collect(),
        CalcInst::FieldArraySet {
            object,
            indices,
            value,
            ..
        } => [object, value].into_iter().chain(indices).collect(),
        CalcInst::ArrayLiteral { values, .. } => values.iter().collect(),
        CalcInst::Real { operands, .. } => operands.iter().collect(),
        CalcInst::RaiseNumber { number } => vec![number],
        CalcInst::ArrayRedim {
            upper_bounds,
            lower_bounds,
            ..
        } => upper_bounds.iter().chain(lower_bounds).collect(),
        CalcInst::Bound {
            array, dimension, ..
        } => std::iter::once(array).chain(dimension).collect(),
        CalcInst::AddrOf { base, path, .. } | CalcInst::MakeRef { base, path, .. } => {
            let mut found = Vec::new();
            if let CalcAddrBase::ObjectField { object, .. } = base {
                found.push(object);
            }
            for step in path {
                if let CalcAddrStep::Index(indices) = step {
                    found.extend(indices);
                }
            }
            found
        }
    }
}

/// Every place `inst` writes, may write through an alias it hands out, or updates in place.
pub fn written_places(inst: &CalcInst) -> Vec<CalcPlace> {
    fn proc_args(args: &[CalcArg]) -> impl Iterator<Item = CalcPlace> + '_ {
        args.iter().filter_map(|arg| match arg {
            CalcArg::ByRef(place) => Some(*place),
            CalcArg::ByVal(_) | CalcArg::Omitted => None,
        })
    }
    fn call_args(args: &[CalcCallArg]) -> impl Iterator<Item = CalcPlace> + '_ {
        args.iter().filter_map(|arg| match arg {
            CalcCallArg::ByRef(place) => Some(*place),
            CalcCallArg::Named { by_ref, .. } => *by_ref,
            CalcCallArg::Operand(_)
            | CalcCallArg::ByValOverride(_)
            | CalcCallArg::Omitted
            | CalcCallArg::Const(_) => None,
        })
    }
    match inst {
        CalcInst::ValidateAssignment { .. }
        | CalcInst::PredeclaredSet { .. }
        | CalcInst::PredeclaredExternSet { .. }
        | CalcInst::ExternGlobalSet { .. }
        | CalcInst::FieldSet { .. }
        | CalcInst::FieldArraySet { .. }
        | CalcInst::ErrFieldSet { .. }
        | CalcInst::RaiseNumber { .. }
        | CalcInst::SetErrorHandler(_)
        | CalcInst::ClearErr
        | CalcInst::ClearErrOnExit
        | CalcInst::AddRef { .. }
        | CalcInst::Release { .. }
        | CalcInst::StmtBoundary { .. }
        | CalcInst::SetLineNumber { .. }
        | CalcInst::DrainTerminations => Vec::new(),
        CalcInst::AsNew { place: dst, .. }
        | CalcInst::Assign { dst, .. }
        | CalcInst::Box { dst, .. }
        | CalcInst::Unbox { dst, .. }
        | CalcInst::Coerce { dst, .. }
        | CalcInst::Truthy { dst, .. }
        | CalcInst::LoadProcRef { dst, .. }
        | CalcInst::VariantChanged { dst, .. }
        | CalcInst::Arith { dst, .. }
        | CalcInst::Div { dst, .. }
        | CalcInst::Pow { dst, .. }
        | CalcInst::Neg { dst, .. }
        | CalcInst::Concat { dst, .. }
        | CalcInst::Compare { dst, .. }
        | CalcInst::CompareObjectIs { dst, .. }
        | CalcInst::Logical { dst, .. }
        | CalcInst::Not { dst, .. }
        | CalcInst::TypeOfIs { dst, .. }
        | CalcInst::NewObject { dst, .. }
        | CalcInst::NewExtern { dst, .. }
        | CalcInst::Predeclared { dst, .. }
        | CalcInst::PredeclaredExtern { dst, .. }
        | CalcInst::NewRecord { dst, .. }
        | CalcInst::ExternGlobalGet { dst, .. }
        | CalcInst::FieldGet { dst, .. }
        | CalcInst::RecordGet { dst, .. }
        | CalcInst::RecordSet { record: dst, .. }
        | CalcInst::RecordLSet { record: dst, .. }
        | CalcInst::RecordArrayGet { dst, .. }
        | CalcInst::RecordArraySet { record: dst, .. }
        | CalcInst::ArrayAppend { dst, .. }
        | CalcInst::ArrayRedim { dst, .. }
        | CalcInst::ArrayGet { dst, .. }
        | CalcInst::ArraySet { array: dst, .. }
        | CalcInst::FieldArrayGet { dst, .. }
        | CalcInst::ArrayErase { array: dst, .. }
        | CalcInst::Bound { dst, .. }
        | CalcInst::ForEachInit { iter: dst, .. }
        | CalcInst::ForEachEnd { iter: dst }
        | CalcInst::WithEventsGet { dst, .. }
        | CalcInst::WithEventsSet { dst, .. }
        | CalcInst::WithEventsClearOwner { dst, .. }
        | CalcInst::WithEventsFirstOwner { dst, .. }
        | CalcInst::WithEventsNextOwner { dst }
        | CalcInst::ReleaseRef { src: dst }
        | CalcInst::ErrFieldGet { dst, .. }
        | CalcInst::ErlGet { dst } => vec![*dst],
        CalcInst::Real { dst, failed, .. } => std::iter::once(*dst).chain(*failed).collect(),
        CalcInst::ForEachNext {
            iter,
            item,
            has_value,
        } => vec![*iter, *item, *has_value],
        CalcInst::CallProc { dst, args, .. }
        | CalcInst::CallProcRef { dst, args, .. }
        | CalcInst::CallExtern { dst, args, .. } => {
            dst.iter().copied().chain(proc_args(args)).collect()
        }
        CalcInst::RaiseEvent { args, .. } => proc_args(args).collect(),
        CalcInst::CallNative { dst, args, .. }
        | CalcInst::CallByName { dst, args, .. }
        | CalcInst::ComCallEarly { dst, args, .. }
        | CalcInst::ComCallLate { dst, args, .. } => {
            dst.iter().copied().chain(call_args(args)).collect()
        }
        CalcInst::ArrayLiteral { dst, aliases, .. } => std::iter::once(*dst)
            .chain(aliases.iter().flatten().copied())
            .collect(),
        CalcInst::AddrOf { dst, base, .. } | CalcInst::MakeRef { dst, base, .. } => {
            let mut found = vec![*dst];
            if let CalcAddrBase::Place(place) = base {
                found.push(*place);
            }
            found
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use calcvba_bundle::ProcedureKind;

    use crate::ids::{BlockId, FuncId, LocalId, TempId};
    use crate::inst::{CalcAsNew, CalcBlock, CalcInst, CalcTerminator};
    use crate::program::{CalcFunc, CalcLocal};
    use crate::ty::{CalcTy, ClassId};
    use crate::value::{
        CalcAddrBase, CalcArg, CalcCallArg, CalcConst, CalcNativeCallee, CalcOperand, CalcPlace,
        PtrKind,
    };

    fn local(name: &str) -> CalcLocal {
        CalcLocal {
            name: name.into(),
            ty: CalcTy::Long,
            array_element: None,
            param: None,
            escaped: false,
        }
    }

    fn func(instrs: Vec<CalcInst>) -> CalcFunc {
        CalcFunc {
            lines: Default::default(),
            name: "F".into(),
            kind: ProcedureKind::Sub,
            locals: vec![local("a"), local("b")],
            temps: vec![CalcTy::Long, CalcTy::Long],
            param_count: 0,
            return_local: None,
            blocks: vec![CalcBlock {
                id: BlockId(0),
                instrs,
                fault_target: None,
                terminator: CalcTerminator::Return,
            }],
            entry: BlockId(0),
        }
    }

    #[test]
    fn local_escape_rules_are_recomputed_from_ir() {
        let facts = escape_facts(&func(vec![
            CalcInst::CallProc {
                dst: None,
                proc: FuncId(0),
                args: vec![CalcArg::ByRef(CalcPlace::Local(LocalId(0)))],
            },
            CalcInst::AddrOf {
                dst: CalcPlace::Temp(TempId(0)),
                kind: PtrKind::Var,
                base: CalcAddrBase::Place(CalcPlace::Local(LocalId(1))),
                path: Vec::new(),
            },
            CalcInst::ArrayLiteral {
                dst: CalcPlace::Temp(TempId(0)),
                values: vec![CalcOperand::Const(CalcConst::I32(1))],
                aliases: vec![Some(CalcPlace::Local(LocalId(1)))],
                lower_bound: 0,
            },
            CalcInst::ForEachInit {
                iter: CalcPlace::Local(LocalId(0)),
                source: CalcOperand::Use(CalcPlace::Local(LocalId(1))),
            },
            CalcInst::AsNew {
                place: CalcPlace::Local(LocalId(1)),
                binding: CalcAsNew::ProjectClass { class: ClassId(0) },
            },
        ]));
        assert_eq!(facts.locals, vec![true, true]);
    }

    #[test]
    fn temp_escape_rules_are_analysis_only() {
        let facts = escape_facts(&func(vec![
            CalcInst::CallNative {
                dst: None,
                callee: CalcNativeCallee::Declare { descriptor_id: 0 },
                args: vec![CalcCallArg::ByRef(CalcPlace::Temp(TempId(0)))],
            },
            CalcInst::AddrOf {
                dst: CalcPlace::Local(LocalId(0)),
                kind: PtrKind::Var,
                base: CalcAddrBase::Place(CalcPlace::Temp(TempId(1))),
                path: Vec::new(),
            },
            CalcInst::ForEachNext {
                iter: CalcPlace::Temp(TempId(0)),
                item: CalcPlace::Local(LocalId(0)),
                has_value: CalcPlace::Local(LocalId(1)),
            },
        ]));
        assert_eq!(facts.locals, vec![false, false]);
        assert_eq!(facts.temps, vec![true, true]);
    }
}
