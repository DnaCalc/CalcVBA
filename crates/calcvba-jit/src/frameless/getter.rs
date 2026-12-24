//! A member that copies one field or a constant into its result. The receiver is borrowed until
//! the copy is made. Only the caller acquires a reference, and the field keeps its own.

use super::*;
use calcvba_runtime::ObjectRefExt;

pub(crate) struct Getter {
    input: Input,
    result: ResultKind,
    steps: u64,
}

enum Input {
    Field(i32),
    Constant(Variant),
}

enum ResultKind {
    Text,
    Value,
    Set(SetTarget),
}

impl Getter {
    /// Follow the successful path from entry to return, counting even the empty blocks.
    /// The only branch admitted is the compiler's IsObject test for Let into a Variant.
    /// We take its false edge and require a plain value at run time.
    pub(crate) fn find(program: &CalcProgram, func: &CalcFunc) -> Option<Self> {
        use CalcInst::*;
        use CalcOperand::{Const, Use};
        use CalcPlace::{Local, Temp};
        let ret = func.return_local?;
        let ty = &func.locals.get(ret.0)?.ty;
        if func.param_count != 1
            || func.locals.len() != 2
            || hidden_me_receiver_param_count(func) != 1
        {
            return None;
        }
        let mut at = func.entry;
        let mut input = None;
        let mut value = None;
        let mut result = None;
        for steps in 1..=func.blocks.len() {
            let block = func.blocks.get(at.0)?;
            let mut insts = block.instrs.as_slice();
            if let [StmtBoundary { .. }, rest @ ..] = insts {
                insts = rest;
            }
            let mut test = None;
            match insts {
                [] => {}
                // Interface dispatch may select a constant implementation that
                // no single callee was known for at the call site.
                [
                    Assign {
                        dst: Local(id),
                        value: Const(c),
                    },
                ] if input.is_none()
                    && *id == ret
                    && crate::plan::const_lane(c).is_some()
                    && crate::plan::const_lane(c) == crate::plan::Lane::of(ty) =>
                {
                    input = Some(Input::Constant(calcvba_rt_abi::ox_const_variant(c)));
                    result = Some(ResultKind::Value);
                }
                [
                    Assign {
                        dst: Local(id),
                        value: Const(CalcConst::NullStr),
                    },
                ] if input.is_none() && *id == ret && *ty == CalcTy::Str => {}
                [
                    ValidateAssignment {
                        src: Const(CalcConst::Nothing),
                        intent: AssignmentIntent::Set,
                        ..
                    },
                    Assign {
                        dst: Local(id),
                        value: Const(CalcConst::Nothing),
                    },
                ] if input.is_none() && *id == ret && matches!(ty, CalcTy::Object(_)) => {}
                [
                    FieldGet {
                        dst: from @ Temp(_),
                        object,
                        field: token,
                    },
                    rest @ ..,
                ] if input.is_none() => {
                    crate::refine::own_field(program, func, object, *token)?;
                    input = Some(Input::Field(*token));
                    match rest {
                        [
                            ValidateAssignment {
                                src: Use(src),
                                intent: AssignmentIntent::Set,
                                target_type_name,
                                ..
                            },
                            Assign {
                                dst: Local(id),
                                value: Use(copy),
                            },
                        ] if src == from
                            && copy == from
                            && *id == ret
                            && matches!(ty, CalcTy::Object(_) | CalcTy::Variant) =>
                        {
                            result = Some(ResultKind::Set(SetTarget::new(target_type_name)));
                        }
                        [
                            Coerce {
                                dst: tmp @ Temp(_),
                                src: Use(src),
                                target: CalcCoerceTarget::Str,
                            },
                            Assign {
                                dst: Local(id),
                                value: Use(copy),
                            },
                        ] if src == from && copy == tmp && *id == ret && *ty == CalcTy::Str => {
                            result = Some(ResultKind::Text);
                        }
                        [
                            Assign {
                                dst: tmp @ Temp(_),
                                value: Use(src),
                            },
                            CallNative {
                                dst: Some(flag @ Temp(_)),
                                callee: CalcNativeCallee::Builtin(NativeImplId::IsObject),
                                args,
                            },
                            Truthy {
                                dst: cond @ Temp(_),
                                src: Use(check),
                            },
                        ] if src == from
                            && check == flag
                            && *ty == CalcTy::Variant
                            && tmp != flag
                            && tmp != cond
                            && matches!(args.as_slice(), [CalcCallArg::Operand(Use(arg))] if arg == tmp) =>
                        {
                            value = Some(*tmp);
                            test = Some(*cond);
                        }
                        [
                            Assign {
                                dst: Local(id),
                                value: Use(src),
                            },
                        ] if src == from && *id == ret && *ty == CalcTy::Variant => {
                            result = Some(ResultKind::Value)
                        }
                        _ => return None,
                    }
                }
                [
                    Assign {
                        dst,
                        value: Use(src),
                    },
                ] if value == Some(*src) => match dst {
                    Temp(_) => value = Some(*dst),
                    Local(id) if *id == ret => result = Some(ResultKind::Value),
                    _ => return None,
                },
                _ => return None,
            }
            at = match &block.terminator {
                CalcTerminator::Jump(next) if test.is_none() => *next,
                CalcTerminator::Branch {
                    cond: Use(cond),
                    else_blk,
                    ..
                } if test == Some(*cond) => *else_blk,
                CalcTerminator::Return if test.is_none() => {
                    return Some(Self {
                        input: input?,
                        result: result?,
                        steps: steps as u64,
                    });
                }
                _ => return None,
            };
        }
        None
    }

    /// Leave the ordinary compiled call to run from the start if it could need a
    /// callback, an error handler, or more steps. No budget is spent on a miss.
    pub(crate) fn read(&self, exec: &mut ExecState<'_>, receiver: &Variant) -> Option<Variant> {
        if !crate::slices::can_spend(exec.steps, self.steps) {
            return None;
        }
        let value = match &self.input {
            Input::Field(token) => {
                calcvba_runtime::object_ref::borrow_project_field_get_plain(receiver, *token)?
            }
            Input::Constant(value) => value.clone(),
        };
        match &self.result {
            ResultKind::Text if value.raw_vt() == VarType::String as u16 => {}
            ResultKind::Value if crate::plain::is_plain(&value) => {}
            ResultKind::Set(target) if value.raw_vt() == VarType::Object as u16 => {
                if !value.core().pointer().is_null() {
                    match target.cached(&value) {
                        Some(false) => {}
                        Some(true) => return None,
                        None => {
                            let object = value.as_object_ref()?;
                            if !object.is_project_instance() || target.mismatch(exec, &object)? {
                                return None;
                            }
                        }
                    }
                }
            }
            _ => return None,
        }
        exec.consume_execution_steps(self.steps).then_some(value)
    }
}
