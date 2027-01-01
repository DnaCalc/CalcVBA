//! Typed variables passed to `ByRef … As Variant` parameters, for a backend without `VT_BYREF`
//! cells (the native build).
//!
//! VBA hands such a parameter a reference to the variable's own storage: the callee reads a
//! value of the variable's type, and an assignment converts to that type where it stands, so
//! what does not convert is an error in the callee and leaves the variable as it was. The pass
//! gives each combination of passed types its own copy of the callee, in which the parameter has
//! the variable's type. An instruction that wants the Variant works on a temporary, filled
//! from the parameter before it and stored back, converted, after it.
use std::collections::HashMap;

use calcvba_bundle::ArrayElementType;

use crate::ids::{FuncId, LocalId, TempId};
use crate::inst::{CalcInst, CalcTerminator};
use crate::places::{PlaceUse, visit_places_mut};
use crate::program::{CalcFunc, CalcProgram};
use crate::ty::{ArrayShape, CalcTy, ObjClass};
use crate::value::{CalcArg, CalcCallArg, CalcConst, CalcNativeCallee, CalcOperand, CalcPlace};

/// The type each parameter of a call is passed as, where that is not the declared Variant.
type Passed = Vec<Option<CalcTy>>;

/// The copies [`specialize_byref_variants`] made.
#[derive(Debug, Clone, Default)]
pub struct ByRefCopies {
    copies: HashMap<(FuncId, Passed), FuncId>,
}

impl ByRefCopies {
    /// The procedure a late-bound call in `caller` runs when it reaches `procedure`, a class
    /// member whose first parameter is the instance.
    pub fn member(
        &self,
        program: &CalcProgram,
        caller: &CalcFunc,
        procedure: FuncId,
        args: &[CalcCallArg],
    ) -> FuncId {
        let passed = member_passed(program, caller, &program.funcs[procedure.0], args);
        self.copies
            .get(&(procedure, passed))
            .copied()
            .unwrap_or(procedure)
    }
}

/// Gives every call that passes a typed variable to a ByRef Variant parameter its copy of the
/// callee. Copies are added at the end of `program.funcs`. A callee that can't have one (it
/// takes the parameter's address) keeps its call, for the backend to refuse.
pub fn specialize_byref_variants(program: &mut CalcProgram) -> ByRefCopies {
    let mut copies = ByRefCopies::default();
    let mut caller = 0;
    // The list grows while it is walked: a copy may pass its parameter on.
    while caller < program.funcs.len() {
        let mut calls = Vec::new();
        let mut members = Vec::new();
        let func = &program.funcs[caller];
        for (block, code) in func.blocks.iter().enumerate() {
            for (index, inst) in code.instrs.iter().enumerate() {
                match inst {
                    CalcInst::CallProc { proc, args, .. } => {
                        if let Some(callee) = program.funcs.get(proc.0) {
                            let passed = passed_types(
                                program,
                                func,
                                callee,
                                0,
                                args.iter().map(|arg| match arg {
                                    CalcArg::ByRef(place) => Some(*place),
                                    _ => None,
                                }),
                            );
                            calls.push(((block, index), *proc, passed));
                        }
                    }
                    CalcInst::ComCallLate { args, .. } | CalcInst::CallByName { args, .. } => {
                        for proc in late_members(program, inst) {
                            let callee = &program.funcs[proc.0];
                            members.push((proc, member_passed(program, func, callee, args)));
                        }
                    }
                    _ => {}
                }
            }
        }
        for ((block, index), proc, passed) in calls {
            if let Some(copy) = copies.copy_of(program, proc, passed)
                && let CalcInst::CallProc { proc, .. } =
                    &mut program.funcs[caller].blocks[block].instrs[index]
            {
                *proc = copy;
            }
        }
        for (proc, passed) in members {
            copies.copy_of(program, proc, passed);
        }
        caller += 1;
    }
    copies
}

/// The class members a late-bound call may reach, by its name alone: which one it is shows only
/// at run time.
fn late_members(program: &CalcProgram, inst: &CalcInst) -> Vec<FuncId> {
    let (name, default) = match inst {
        CalcInst::ComCallLate {
            name,
            default_member,
            ..
        } => (name, *default_member),
        CalcInst::CallByName {
            name: CalcOperand::Const(CalcConst::Str(name)),
            ..
        } => (name, false),
        _ => return Vec::new(),
    };
    program
        .classes
        .iter()
        .flat_map(|class| &class.methods)
        .filter(|method| {
            (if default {
                method.is_default_member
            } else {
                method.name.eq_ignore_ascii_case(name)
            }) && method.proc.0 < program.funcs.len()
        })
        .map(|method| method.proc)
        .collect()
}

fn member_passed(
    program: &CalcProgram,
    caller: &CalcFunc,
    callee: &CalcFunc,
    args: &[CalcCallArg],
) -> Passed {
    passed_types(
        program,
        caller,
        callee,
        1,
        args.iter().map(|arg| match arg {
            CalcCallArg::ByRef(place) => Some(*place),
            _ => None,
        }),
    )
}

/// The types of the variables a call hands to the Variant parameters of `callee`, from its
/// parameter `first` on.
fn passed_types(
    program: &CalcProgram,
    caller: &CalcFunc,
    callee: &CalcFunc,
    first: usize,
    places: impl Iterator<Item = Option<CalcPlace>>,
) -> Passed {
    let mut passed = vec![None; callee.param_count];
    let parameters = callee.locals[..callee.param_count].iter().enumerate();
    for ((index, parameter), place) in parameters.skip(first).zip(places) {
        let by_ref = parameter
            .param
            .as_ref()
            .is_some_and(|param| param.by_ref && !param.variadic);
        let declared = place.and_then(|place| match place {
            CalcPlace::Local(id) => caller.locals.get(id.0).map(|local| &local.ty),
            CalcPlace::Global(id) => program.globals.get(id.0).map(|global| &global.ty),
            CalcPlace::Temp(id) => caller.temps.get(id.0),
        });
        if by_ref
            && parameter.ty == CalcTy::Variant
            && let Some(ty) = declared.filter(|ty| ty.is_byref_variant_reference())
        {
            passed[index] = Some(match ty {
                // Any object can be set through the parameter, whatever class the variable has.
                CalcTy::Object(_) => CalcTy::Object(ObjClass::Untyped),
                CalcTy::Array(element, _) => CalcTy::Array(element.clone(), ArrayShape::Dynamic),
                other => other.clone(),
            });
        }
    }
    passed
}

impl ByRefCopies {
    fn copy_of(
        &mut self,
        program: &mut CalcProgram,
        procedure: FuncId,
        passed: Passed,
    ) -> Option<FuncId> {
        if passed.iter().all(Option::is_none) {
            return None;
        }
        let key = (procedure, passed);
        if let Some(copy) = self.copies.get(&key) {
            return Some(*copy);
        }
        let copy = typed_copy(&program.funcs[procedure.0], &key.1)?;
        let id = FuncId(program.funcs.len());
        program.funcs.push(copy);
        self.copies.insert(key, id);
        Some(id)
    }
}

/// How an instruction of a copy gets at the parameter.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    /// The instruction doesn't name it, or takes the typed variable as it is.
    Direct,
    /// Through the Variant temporary: filled before the instruction, stored back after it.
    Temporary { fill: bool, store: bool },
    /// It takes the parameter's address, which is that of a Variant.
    Address,
}

fn access(inst: &CalcInst, parameter: CalcPlace, ty: &CalcTy) -> Access {
    let (mut reads, mut writes, mut references) = (false, false, false);
    // The walk is over places to change; this one only looks.
    visit_places_mut(&mut inst.clone(), &mut |place, usage| {
        if *place == parameter {
            match usage {
                PlaceUse::Read => reads = true,
                PlaceUse::Write => writes = true,
                PlaceUse::Reference => references = true,
            }
        }
    });
    if !(reads || writes || references) {
        return Access::Direct;
    }
    let text = *ty == CalcTy::Str;
    let array = matches!(ty, CalcTy::Array(..));
    match inst {
        CalcInst::AddrOf { .. } | CalcInst::MakeRef { .. } if references => Access::Address,
        // A ParamArray element is a typed variable like any other.
        CalcInst::ArrayLiteral { .. } => Access::Direct,
        // Passed on, the parameter is what it refers to.
        CalcInst::CallProc { .. }
        | CalcInst::ComCallLate { .. }
        | CalcInst::ComCallEarly { .. }
        | CalcInst::CallByName { .. }
            if references && !reads && !writes =>
        {
            Access::Direct
        }
        // The elements of a typed array are read and written where they are.
        CalcInst::ArrayGet { .. }
        | CalcInst::ArraySet { .. }
        | CalcInst::ArrayRedim { .. }
        | CalcInst::ArrayErase { .. }
        | CalcInst::Bound { .. }
        | CalcInst::ForEachInit { .. }
            if array =>
        {
            Access::Direct
        }
        // The end test of a For loop compares the counter with Variants.
        CalcInst::Compare {
            coercion: calcvba_bundle::ComparisonCoercion::Strict,
            ..
        } => Access::Temporary {
            fill: true,
            store: writes,
        },
        // A long text is not copied to be read.
        CalcInst::Concat { .. }
        | CalcInst::Compare { .. }
        | CalcInst::Coerce { .. }
        | CalcInst::Truthy { .. }
            if text && !writes =>
        {
            Access::Direct
        }
        CalcInst::CallNative {
            callee: CalcNativeCallee::Builtin(native),
            ..
        } if (text || array)
            && !writes
            && !references
            && *native != calcvba_bundle::NativeImplId::IsMissing =>
        {
            Access::Direct
        }
        CalcInst::Assign { .. } | CalcInst::Box { .. } => Access::Temporary {
            fill: reads,
            store: writes,
        },
        _ => Access::Temporary {
            fill: true,
            store: writes || references,
        },
    }
}

/// `callee` with the parameters in `passed` of those types; `None` where the code needs the
/// Variant itself.
fn typed_copy(callee: &CalcFunc, passed: &Passed) -> Option<CalcFunc> {
    let mut copy = callee.clone();
    for (index, ty) in passed.iter().enumerate() {
        let Some(ty) = ty else { continue };
        let parameter = CalcPlace::Local(LocalId(index));
        // Above all others, so that the end of the statement clears it.
        let temporary = CalcPlace::Temp(TempId(copy.temps.len()));
        copy.temps.push(CalcTy::Variant);
        copy.locals[index].ty = ty.clone();
        if let CalcTy::Array(element, _) = ty {
            copy.locals[index].array_element = Some(array_element(element)?);
        }
        let fill = CalcInst::Box {
            dst: temporary,
            src: CalcOperand::Use(parameter),
            from: ty.clone(),
        };
        let store = CalcInst::Unbox {
            dst: parameter,
            src: CalcOperand::Use(temporary),
            to: ty.clone(),
            checked: true,
        };
        for block in &mut copy.blocks {
            let mut out = Vec::with_capacity(block.instrs.len());
            for mut inst in std::mem::take(&mut block.instrs) {
                match access(&inst, parameter, ty) {
                    Access::Address => return None,
                    Access::Direct => {
                        if let (
                            CalcInst::ArrayRedim {
                                dst,
                                element,
                                explicit_element: false,
                                ..
                            }
                            | CalcInst::ArrayErase {
                                array: dst,
                                element,
                            },
                            CalcTy::Array(of, _),
                        ) = (&mut inst, ty)
                            && *dst == parameter
                        {
                            *element = array_element(of)?;
                        }
                        out.push(inst);
                    }
                    // `w = v` boxes the typed value.
                    Access::Temporary { store: false, .. }
                        if matches!(inst, CalcInst::Assign { .. }) =>
                    {
                        let CalcInst::Assign { dst, value } = inst else {
                            unreachable!("matched above")
                        };
                        out.push(CalcInst::Box {
                            dst,
                            src: value,
                            from: ty.clone(),
                        });
                    }
                    Access::Temporary {
                        fill: before,
                        store: after,
                    } => {
                        // The conversion may fail, and needs the block's error exit.
                        block.fault_target?;
                        visit_places_mut(&mut inst, &mut |place, _| {
                            if *place == parameter {
                                *place = temporary;
                            }
                        });
                        if before {
                            out.push(fill.clone());
                        }
                        out.push(inst);
                        if after {
                            out.push(store.clone());
                        }
                    }
                }
            }
            if terminator_uses(&mut block.terminator, parameter, temporary) {
                block.fault_target?;
                out.push(fill.clone());
            }
            block.instrs = out;
        }
    }
    Some(copy)
}

/// Turns the terminator's uses of `parameter` to `temporary`; whether there were any.
fn terminator_uses(
    terminator: &mut CalcTerminator,
    parameter: CalcPlace,
    temporary: CalcPlace,
) -> bool {
    let mut used = false;
    let mut turn = |operand: &mut CalcOperand| {
        if *operand == CalcOperand::Use(parameter) {
            *operand = CalcOperand::Use(temporary);
            used = true;
        }
    };
    match terminator {
        CalcTerminator::Branch { cond, .. } => turn(cond),
        CalcTerminator::Raise {
            number,
            source,
            description,
            help_file,
            help_context,
            ..
        } => {
            turn(number);
            for operand in [source, description, help_file, help_context] {
                operand.as_mut().map(&mut turn);
            }
        }
        _ => {}
    }
    used
}

/// The element layout of an array of `ty`; `None` for one the storage doesn't tell.
fn array_element(ty: &CalcTy) -> Option<ArrayElementType> {
    Some(match ty {
        CalcTy::Variant => ArrayElementType::Variant,
        CalcTy::Integer => ArrayElementType::Integer,
        CalcTy::Long => ArrayElementType::Long,
        CalcTy::LongLong => ArrayElementType::LongLong,
        CalcTy::Byte => ArrayElementType::Byte,
        CalcTy::Single => ArrayElementType::Single,
        CalcTy::Double => ArrayElementType::Double,
        CalcTy::Currency => ArrayElementType::Currency,
        CalcTy::Date => ArrayElementType::Date,
        CalcTy::Str => ArrayElementType::String,
        CalcTy::FixedStr(length) => ArrayElementType::FixedString(*length as usize),
        CalcTy::Bool => ArrayElementType::Boolean,
        CalcTy::Object(_) => ArrayElementType::Object,
        _ => return None,
    })
}
