//! Canonical CalcVBA IR normalization passes.

use calcvba_bundle::NumericCoerceTarget;

use crate::ids::TempId;
use crate::inst::CalcInst;
use crate::program::CalcProgram;
use crate::ty::{CalcTy, ObjClass};
use crate::value::{CalcCoerceTarget, CalcConst, CalcOperand, CalcPlace};

/// Normalize `Assign` so representation-changing/value-changing copies go through
/// explicit `Box`/`Unbox`/`Coerce` instructions before the final representation-preserving
/// assignment.
pub fn normalize_assigns(program: &mut CalcProgram) {
    let global_tys = program
        .globals
        .iter()
        .map(|global| global.ty.clone())
        .collect::<Vec<_>>();
    for func in &mut program.funcs {
        let local_tys = func
            .locals
            .iter()
            .map(|local| local.ty.clone())
            .collect::<Vec<_>>();
        let mut temps = std::mem::take(&mut func.temps);
        for block in &mut func.blocks {
            let mut out = Vec::with_capacity(block.instrs.len());
            for inst in std::mem::take(&mut block.instrs) {
                match inst {
                    CalcInst::Assign { dst, value } => {
                        let dst_ty = place_ty(&dst, &local_tys, &global_tys, &temps);
                        let src_ty = operand_ty(&value, &local_tys, &global_tys, &temps);
                        normalize_assign_inst(&mut out, &mut temps, dst, value, dst_ty, src_ty);
                    }
                    other => out.push(other),
                }
            }
            block.instrs = out;
        }
        func.temps = temps;
    }
}

fn normalize_assign_inst(
    out: &mut Vec<CalcInst>,
    temps: &mut Vec<CalcTy>,
    dst: CalcPlace,
    value: CalcOperand,
    dst_ty: Option<CalcTy>,
    src_ty: Option<CalcTy>,
) {
    // The lowerer uses raw `Empty` stores as VM-visible reset/finalization sentinels
    // (notably `For Each` exhaustion). Preserve them; normal user coercions should arrive as
    // explicit `Coerce`.
    if matches!(value, CalcOperand::Const(CalcConst::Empty)) {
        out.push(CalcInst::Assign { dst, value });
        return;
    }
    let (Some(dst_ty), Some(src_ty)) = (dst_ty, src_ty) else {
        out.push(CalcInst::Assign { dst, value });
        return;
    };
    if assign_repr_preserving(&dst_ty, &src_ty) {
        out.push(CalcInst::Assign { dst, value });
        return;
    }
    // A number or a text goes into a Variant variable without a stop in a temporary.
    if dst_ty.is_variant() && (numeric_target(&src_ty).is_some() || src_ty == CalcTy::Str) {
        out.push(CalcInst::Box {
            dst,
            src: value,
            from: src_ty,
        });
        return;
    }
    let tmp = fresh_temp(temps, dst_ty.clone());
    let Some(convert) = conversion_for_target(tmp, value.clone(), &dst_ty, &src_ty) else {
        out.push(CalcInst::Assign { dst, value });
        return;
    };
    out.push(convert);
    out.push(CalcInst::Assign {
        dst,
        value: CalcOperand::Use(tmp),
    });
}

fn fresh_temp(temps: &mut Vec<CalcTy>, ty: CalcTy) -> CalcPlace {
    let id = TempId(temps.len());
    temps.push(ty);
    CalcPlace::Temp(id)
}

fn conversion_for_target(
    dst: CalcPlace,
    src: CalcOperand,
    dst_ty: &CalcTy,
    src_ty: &CalcTy,
) -> Option<CalcInst> {
    if dst_ty.is_variant() && !src_ty.is_variant() {
        return Some(CalcInst::Box {
            dst,
            src,
            from: src_ty.clone(),
        });
    }
    if let Some(target) = numeric_target(dst_ty) {
        return Some(CalcInst::Coerce {
            dst,
            src,
            target: CalcCoerceTarget::Numeric(target),
        });
    }
    match dst_ty {
        CalcTy::Str => Some(CalcInst::Coerce {
            dst,
            src,
            target: CalcCoerceTarget::Str,
        }),
        CalcTy::FixedStr(n) => Some(CalcInst::Coerce {
            dst,
            src,
            target: CalcCoerceTarget::FixedStr(*n),
        }),
        _ if src_ty.is_variant() => Some(CalcInst::Unbox {
            dst,
            src,
            to: dst_ty.clone(),
            checked: true,
        }),
        _ => None,
    }
}

pub(crate) fn assign_repr_preserving(dst_ty: &CalcTy, src_ty: &CalcTy) -> bool {
    if dst_ty == src_ty {
        return true;
    }
    match (dst_ty, src_ty) {
        (CalcTy::Object(_), CalcTy::Object(_)) => true,
        // A fixed array assigned to a dynamic array (a typed dynamic-array function result,
        // a dynamic local) is the same SAFEARRAY representation; the executors copy it.
        (CalcTy::Array(dst_el, _), CalcTy::Array(src_el, _)) => dst_el == src_el,
        _ => false,
    }
}

pub(crate) fn place_ty(
    place: &CalcPlace,
    locals: &[CalcTy],
    globals: &[CalcTy],
    temps: &[CalcTy],
) -> Option<CalcTy> {
    match place {
        CalcPlace::Local(id) => locals.get(id.0).cloned(),
        CalcPlace::Global(id) => globals.get(id.0).cloned(),
        CalcPlace::Temp(id) => temps.get(id.0).cloned(),
    }
}

pub(crate) fn operand_ty(
    operand: &CalcOperand,
    locals: &[CalcTy],
    globals: &[CalcTy],
    temps: &[CalcTy],
) -> Option<CalcTy> {
    match operand {
        CalcOperand::Const(c) => Some(const_ty(c)),
        CalcOperand::Use(place) => place_ty(place, locals, globals, temps),
    }
}

fn const_ty(c: &CalcConst) -> CalcTy {
    match c {
        CalcConst::Empty | CalcConst::Null | CalcConst::Missing => CalcTy::Variant,
        CalcConst::Nothing => CalcTy::Object(ObjClass::Untyped),
        CalcConst::Bool(_) => CalcTy::Bool,
        CalcConst::I16(_) => CalcTy::Integer,
        CalcConst::I32(_) => CalcTy::Long,
        CalcConst::I64(_) => CalcTy::LongLong,
        CalcConst::F32(_) => CalcTy::Single,
        CalcConst::F64(_) => CalcTy::Double,
        CalcConst::Currency(_) => CalcTy::Currency,
        CalcConst::Date(_) => CalcTy::Date,
        CalcConst::Str(_) | CalcConst::NullStr => CalcTy::Str,
    }
}

/// The checked numeric coercion a store into a slot of type `ty` applies (`None` for String,
/// Variant, object, record and array types).
pub fn numeric_target(ty: &CalcTy) -> Option<NumericCoerceTarget> {
    match ty {
        CalcTy::Bool => Some(NumericCoerceTarget::Boolean),
        CalcTy::Byte => Some(NumericCoerceTarget::Byte),
        CalcTy::Integer => Some(NumericCoerceTarget::Integer),
        CalcTy::Long => Some(NumericCoerceTarget::Long),
        CalcTy::LongLong => Some(NumericCoerceTarget::LongLong),
        CalcTy::Single => Some(NumericCoerceTarget::Single),
        CalcTy::Double => Some(NumericCoerceTarget::Double),
        CalcTy::Currency => Some(NumericCoerceTarget::Currency),
        CalcTy::Date => Some(NumericCoerceTarget::Date),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use calcvba_bundle::ProcedureKind;

    use crate::ids::{BlockId, LocalId};
    use crate::inst::{CalcBlock, CalcTerminator};
    use crate::program::{CalcFunc, CalcLocal};

    fn local(name: &str, ty: CalcTy) -> CalcLocal {
        CalcLocal {
            name: name.into(),
            ty,
            array_element: None,
            param: None,
            escaped: false,
        }
    }

    #[test]
    fn object_untyped_from_variant_is_not_repr_preserving() {
        assert!(!assign_repr_preserving(
            &CalcTy::Object(ObjClass::Untyped),
            &CalcTy::Variant
        ));
    }

    #[test]
    fn normalize_assigns_boxes_typed_to_variant() {
        let mut program = CalcProgram {
            funcs: vec![CalcFunc {
                lines: Default::default(),
                name: "Main".into(),
                kind: ProcedureKind::Sub,
                locals: vec![local("x", CalcTy::Variant), local("y", CalcTy::Long)],
                temps: Vec::new(),
                param_count: 0,
                return_local: None,
                blocks: vec![CalcBlock {
                    id: BlockId(0),
                    instrs: vec![CalcInst::Assign {
                        dst: CalcPlace::Local(LocalId(0)),
                        value: CalcOperand::Use(CalcPlace::Local(LocalId(1))),
                    }],
                    fault_target: None,
                    terminator: CalcTerminator::Return,
                }],
                entry: BlockId(0),
            }],
            ..CalcProgram::default()
        };
        normalize_assigns(&mut program);
        let [
            CalcInst::Box {
                dst: CalcPlace::Local(LocalId(0)),
                src: CalcOperand::Use(CalcPlace::Local(LocalId(1))),
                from: CalcTy::Long,
            },
        ] = &program.funcs[0].blocks[0].instrs[..]
        else {
            panic!("one Box into the variable");
        };
        assert!(program.funcs[0].temps.is_empty());
    }

    #[test]
    fn normalize_assigns_coerces_numeric_to_destination_type() {
        let mut program = CalcProgram {
            funcs: vec![CalcFunc {
                lines: Default::default(),
                name: "Main".into(),
                kind: ProcedureKind::Sub,
                locals: vec![local("x", CalcTy::Integer)],
                temps: Vec::new(),
                param_count: 0,
                return_local: None,
                blocks: vec![CalcBlock {
                    id: BlockId(0),
                    instrs: vec![CalcInst::Assign {
                        dst: CalcPlace::Local(LocalId(0)),
                        value: CalcOperand::Const(CalcConst::I32(7)),
                    }],
                    fault_target: None,
                    terminator: CalcTerminator::Return,
                }],
                entry: BlockId(0),
            }],
            ..CalcProgram::default()
        };
        normalize_assigns(&mut program);
        let instrs = &program.funcs[0].blocks[0].instrs;
        assert!(matches!(
            instrs[0],
            CalcInst::Coerce {
                target: CalcCoerceTarget::Numeric(NumericCoerceTarget::Integer),
                ..
            }
        ));
        assert!(matches!(instrs[1], CalcInst::Assign { .. }));
        assert_eq!(program.funcs[0].temps, vec![CalcTy::Integer]);
    }
}
