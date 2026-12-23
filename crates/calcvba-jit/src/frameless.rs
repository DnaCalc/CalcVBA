//! The frameless form of procedures that only compute with numbers.
//!
//! An ordinary call fills a frame of cells, saves the error state and undoes both. A Function
//! whose variables are all numbers or Booleans, that writes nothing its caller can see and calls
//! only others like it needs none of that: its second form takes its arguments and gives its
//! result in registers. It reads the module-level variables and own fields it uses at the start
//! and writes them at the end. So it has no effect until it returns, and whatever it cannot finish - an
//! error, the end of the step budget or of the stack - it leaves undone. It then answers that it
//! gave up, and the caller runs the ordinary form from the start, which raises the error or stops
//! where it should. The calls that makes are ordinary too, so no work is done more than twice.
//!
//! The body goes through the same lowering as the ordinary one. That has no frame to use here:
//! the addresses it would start from are placeholders, and a body that still names one, or calls
//! anything but another frameless procedure or the arithmetic of a floating expression
//! ([`LowerFunc::allow_call`]), has no frameless form ([`LowerFunc::uses_frame`]).

use super::*;
use crate::inline::{Inline, trusted};
use crate::plan::{Lane, Plan, used_globals};
use crate::refine::Refined;
use calcvba_ir::analysis::written_places;
use calcvba_rt_abi::stack_budget::{STACK_BUDGET, frame_cost};
use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::Mutex;

/// What the lowering of a frameless body adds to [`Inline`].
pub(crate) struct Frameless {
    /// Stand for the addresses a frameless body does not have.
    placeholders: Vec<Value>,
    run: Value,
    /// What is left of VBA's stack after this activation.
    stack_left: Value,
    /// The calls of other frameless procedures.
    calls: RefCell<HashSet<ir::Inst>>,
}

/// Where compiled code finds the entries of a program's procedures.
#[derive(Clone, Copy)]
pub(crate) struct Tables {
    pub(crate) entries: usize,
    /// By procedure, null until the frameless form has machine code.
    pub(crate) frameless: usize,
}

/// The procedures of a program that may have a frameless form, each decided when first asked for:
/// most programs hold many that never run.
pub(crate) struct Candidates<'p> {
    program: &'p CalcProgram,
    known: Mutex<HashMap<usize, Known>>,
}

/// Whether a procedure may have a frameless form, and whether it reads and writes module-level
/// variables, itself or through one it calls.
#[derive(Clone, Copy, Default)]
struct Known {
    fits: bool,
    reads: bool,
    writes: bool,
}

impl<'p> Candidates<'p> {
    pub(crate) fn new(program: &'p CalcProgram) -> Self {
        Self {
            program,
            known: Mutex::default(),
        }
    }

    pub(crate) fn contains(&self, proc: usize) -> bool {
        let mut known = self
            .known
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(known) = known.get(&proc) {
            return known.fits;
        }
        // Decide it together with every procedure it can reach.
        let mut asked = vec![proc];
        let mut open = Vec::new();
        while let Some(index) = asked.pop() {
            let Some(func) = self.program.funcs.get(index) else {
                continue;
            };
            if known.contains_key(&index) {
                continue;
            }
            let own = only_computes(self.program, func).unwrap_or_default();
            known.insert(index, own);
            if own.fits {
                asked.extend(callees(func));
                open.push(index);
            }
        }
        loop {
            let mut changed = false;
            for &index in &open {
                let mut own = known[&index];
                if !own.fits {
                    continue;
                }
                // Until a procedure returns, the variables it writes are only in its registers:
                // it cannot call one that uses any. And what a callee wrote could not be undone.
                for callee in callees(&self.program.funcs[index]) {
                    let callee = known.get(&callee).copied().unwrap_or_default();
                    own.fits &= callee.fits && !callee.writes && !(own.writes && callee.reads);
                    changed |= callee.reads && !own.reads;
                    own.reads |= callee.reads;
                }
                changed |= !own.fits;
                known.insert(index, own);
            }
            if !changed {
                return known.get(&proc).is_some_and(|known| known.fits);
            }
        }
    }
}

/// The procedures a frameless body calls.
pub(crate) fn callees(func: &CalcFunc) -> impl Iterator<Item = usize> + '_ {
    func.blocks
        .iter()
        .flat_map(|block| &block.instrs)
        .filter_map(|inst| match inst {
            CalcInst::CallProc { proc, .. } => Some(proc.0),
            _ => None,
        })
}

/// What a procedure uses of the module-level variables, if it only computes with numbers.
fn only_computes(program: &CalcProgram, func: &CalcFunc) -> Option<Known> {
    let numbers = func
        .locals
        .iter()
        .skip(hidden_me_receiver_param_count(func))
        .all(|local| {
            Lane::of(&local.ty).is_some() && !local.param.as_ref().is_some_and(|info| info.variadic)
        });
    let own = |place: &CalcPlace| match place {
        // A ByRef parameter names the caller's variable.
        CalcPlace::Local(id) => !func.locals[id.0]
            .param
            .as_ref()
            .is_some_and(|info| info.by_ref),
        CalcPlace::Temp(_) => true,
        CalcPlace::Global(id) => Lane::of(&program.globals[id.0].ty).is_some(),
    };
    if !numbers {
        return None;
    }
    let computes = |block: &calcvba_ir::CalcBlock| {
        matches!(
                block.terminator,
                CalcTerminator::Jump(_)
                    | CalcTerminator::Branch { .. }
                    | CalcTerminator::Return
                    | CalcTerminator::FaultDispatch { .. }
                    | CalcTerminator::Unreachable
            ) && block.instrs.iter().all(|inst| {
                let computes = match inst {
                    CalcInst::Assign { .. }
                    | CalcInst::Box { .. }
                    | CalcInst::Coerce { .. }
                    | CalcInst::Truthy { .. }
                    | CalcInst::Arith { .. }
                    | CalcInst::Div { .. }
                    | CalcInst::Real { .. }
                    | CalcInst::RaiseNumber { .. }
                    | CalcInst::Neg { .. }
                    | CalcInst::Compare { .. }
                    | CalcInst::Logical { .. }
                    | CalcInst::Not { .. }
                    | CalcInst::CallNative { .. }
                    | CalcInst::StmtBoundary { .. } => true,
                    CalcInst::CallExtern { import, .. } => {
                        resolve_vba_library_import(program, *import).is_ok_and(|(_, id, _)| {
                            id == NativeImplId::Sqr || crate::refine::conversion(id).is_some()
                        })
                    }
                    CalcInst::FieldGet { object, field, .. }
                    | CalcInst::FieldSet { object, field, .. } => {
                        crate::refine::own_field(program, func, object, *field)
                            .is_some_and(|field| Lane::of(&field.ty).is_some())
                    }
                    CalcInst::CallProc { args, .. } => args
                        .iter()
                        .all(|arg| matches!(arg, CalcArg::ByVal(_) | CalcArg::ByRef(_))),
                    _ => false,
                };
                // A frameless callee only reads its ByRef parameters.
                let writes = match inst {
                    CalcInst::CallProc { dst, .. } => dst.iter().copied().collect(),
                    _ => written_places(inst),
                };
                let other_global = |place: &CalcPlace| matches!(place, CalcPlace::Global(id)
                    if Lane::of(&program.globals[id.0].ty).is_none());
                let reads_other = calcvba_ir::analysis::operands(inst).into_iter().any(
                    |operand| matches!(operand, CalcOperand::Use(place) if other_global(place)),
                );
                let gives_other = matches!(inst, CalcInst::CallProc { args, .. }
                    if args.iter().any(|arg| matches!(arg, CalcArg::ByRef(place) if other_global(place))));
                computes && !reads_other && !gives_other && writes.iter().all(own)
            })
    };
    let every_block = func.blocks.iter().all(computes);
    if !every_block && !func.blocks.get(func.entry.0).is_some_and(computes) {
        return None;
    }
    // A block no path reaches may hold anything, such as the default member of a number.
    let refined = if every_block && used_globals(func, &Refined::default()).is_empty() {
        Refined::default()
    } else {
        Plan::new(program, func, true).refined
    };
    let mut reached = (func.blocks.iter()).filter(|block| !refined.is_dead(block.id));
    if !every_block && !reached.all(computes) {
        return None;
    }
    let used = used_globals(func, &refined);
    let writes = used.values().any(|written| *written);
    // A ByRef parameter may name one of the module-level variables.
    let by_ref =
        (func.locals.iter()).any(|local| local.param.as_ref().is_some_and(|info| info.by_ref));
    (!(by_ref && writes)).then_some(Known {
        fits: true,
        reads: !used.is_empty(),
        writes,
    })
}

/// The step count of a procedure that gave up. One that finishes was charged at least one step,
/// so even an unlimited budget, which counts down from the same bits, is then below it.
pub(crate) const GAVE_UP: i64 = -1;

/// `(run, steps, stack left, arguments...)` to `(steps, result)`, or to `(steps)` for a Sub. The first argument of a class member
/// is the address of its object.
fn signature(func: &CalcFunc) -> Result<ir::Signature, JitError> {
    let me = hidden_me_receiver_param_count(func);
    let lane = |index: usize| {
        Lane::of(&func.locals[index].ty)
            .map(Lane::register)
            .ok_or_else(|| JitError::unsupported("a frameless procedure holds only numbers"))
    };
    let mut signature = ir::Signature::new(cranelift_codegen::isa::CallConv::Tail);
    signature.params = vec![AbiParam::new(types::I64); 3];
    signature.params.extend(vec![AbiParam::new(types::I64); me]);
    for index in me..func.param_count {
        signature.params.push(AbiParam::new(lane(index)?));
    }
    signature.returns = vec![AbiParam::new(types::I64)];
    if let Some(result) = func.return_local {
        signature.returns.push(AbiParam::new(lane(result.0)?));
    }
    Ok(signature)
}

fn result_lane(func: &CalcFunc) -> Option<Lane> {
    Lane::of(&func.locals[func.return_local?.0].ty)
}

impl<'a> LowerFunc<'a> {
    /// The signature, for the function under construction.
    pub(crate) fn frameless_signature(func: &CalcFunc) -> Result<ir::Signature, JitError> {
        signature(func)
    }

    /// Take the arguments and check the stack.
    pub(crate) fn begin_frameless(
        &mut self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        entry: ir::Block,
    ) -> Result<(), JitError> {
        let params = builder.block_params(entry).to_vec();
        let pointer = module.target_config().pointer_type();
        let placeholders: Vec<Value> = (0..6).map(|_| builder.ins().iconst(pointer, 0)).collect();
        self.run = placeholders[0];
        self.state = placeholders[1];
        let cost = frame_cost(self.func);
        let cost = i64::try_from(cost)
            .map_err(|_| JitError::unsupported("procedure frame is too large"))?;
        let stack_left = builder.ins().iadd_imm(params[2], -cost);
        self.inline = Some(Inline::frameless(
            builder,
            Plan::new(self.program, self.func, true),
            [
                placeholders[2],
                placeholders[3],
                placeholders[4],
                placeholders[5],
            ],
            params[1],
            Frameless {
                placeholders,
                run: params[0],
                stack_left,
                calls: RefCell::default(),
            },
        ));
        let me = hidden_me_receiver_param_count(self.func);
        for (index, value) in params[3..].iter().enumerate().skip(me) {
            self.take_argument(builder, index, *value)?;
        }
        let no_stack = builder
            .ins()
            .icmp_imm(ir::condcodes::IntCC::SignedLessThan, stack_left, 0);
        self.give_up_if(builder, no_stack);
        let here = builder.ins().get_stack_pointer(pointer);
        let low = builder.ins().load(
            pointer,
            trusted(),
            params[0],
            std::mem::offset_of!(JitRun, current.native_low) as i32,
        );
        let no_stack = builder
            .ins()
            .icmp(ir::condcodes::IntCC::UnsignedLessThan, here, low);
        self.give_up_if(builder, no_stack);
        if me != 0 {
            self.take_own_fields(builder, params[3], pointer);
        }
        self.take_globals(builder, params[0], pointer)?;
        Ok(())
    }

    /// Whether the finished body names the frame it does not have.
    pub(crate) fn uses_frame(&self, function: &ir::Function) -> bool {
        let Some(frameless) = self.frameless() else {
            return false;
        };
        let calls = frameless.calls.borrow();
        function.layout.blocks().any(|block| {
            function.layout.block_insts(block).any(|inst| {
                (function.dfg.insts[inst].opcode().is_call() && !calls.contains(&inst))
                    || function.dfg.inst_values(inst).any(|value| {
                        let value = function.dfg.resolve_aliases(value);
                        frameless.placeholders.contains(&value)
                    })
            })
        })
    }

    /// Allow a call of a helper that only computes with what it is given in a frameless body.
    pub(crate) fn allow_call(&self, builder: &FunctionBuilder<'_>, result: Value) {
        if let Some(frameless) = self.frameless()
            && let Some(call) = builder.func.dfg.value_def(result).inst()
        {
            frameless.calls.borrow_mut().insert(call);
        }
    }

    fn stack_used(&self, builder: &mut FunctionBuilder<'_>) -> Value {
        let offset = std::mem::offset_of!(JitRun, current.stack_used) as i32;
        builder.ins().load(types::I64, trusted(), self.run, offset)
    }

    fn gave_up_at(&self, builder: &mut FunctionBuilder<'_>) -> Value {
        let offset = std::mem::offset_of!(JitRun, current.gave_up_at) as i32;
        builder.ins().load(types::I64, trusted(), self.run, offset)
    }

    /// See [`crate::runtime::CurrentSlots::gave_up_at`].
    pub(crate) fn set_gave_up_at(&self, builder: &mut FunctionBuilder<'_>, at: Value) {
        let offset = std::mem::offset_of!(JitRun, current.gave_up_at) as i32;
        builder.ins().store(trusted(), at, self.run, offset);
    }

    fn is_candidate(&self, proc: FuncId) -> bool {
        self.candidates
            .is_some_and(|candidates| candidates.contains(proc.0))
    }

    pub(crate) fn frameless(&self) -> Option<&Frameless> {
        self.inline.as_ref()?.frameless.as_ref()
    }

    /// Call the frameless form of a procedure where it has one, else run `ordinary`. False when
    /// the call can never be frameless; nothing was emitted then.
    pub(crate) fn emit_frameless_call<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        dst: Option<CalcPlace>,
        proc: FuncId,
        args: &[CalcArg],
        ordinary: impl FnOnce(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<bool, JitError> {
        let callee = &self.program.funcs[proc.0];
        // A class member called this way has its object among the arguments, as a variable.
        if !self.is_candidate(proc) || args.len() != callee.param_count {
            return Ok(false);
        }
        if let Some(dst) = dst
            && self.place_lane(dst)? != result_lane(callee)
        {
            return Ok(false);
        }
        let mut operands = Vec::with_capacity(args.len());
        for (arg, param) in args.iter().zip(&callee.locals) {
            let Some(lane) = Lane::of(&param.ty) else {
                return Ok(false);
            };
            let operand = match arg {
                CalcArg::ByVal(operand) => operand.clone(),
                CalcArg::ByRef(place) if *self.place_ty(*place)? == param.ty => {
                    CalcOperand::Use(*place)
                }
                _ => return Ok(false),
            };
            if self.operand_lane(&operand)? != Some(lane) {
                return Ok(false);
            }
            operands.push((lane, operand));
        }
        self.emit_frameless(builder, module, dst, proc, None, &operands, ordinary)?;
        Ok(true)
    }

    /// The procedure a member call reaches when its receiver has the class it is declared with,
    /// or the only one with such a member, and the arguments of its frameless form.
    #[allow(clippy::type_complexity)]
    pub(crate) fn frameless_member(
        &self,
        inputs: &ProjectMemberCallInputs<'_>,
        kind: ProjectMemberKind,
        dst: Option<CalcPlace>,
    ) -> Result<Option<(FuncId, Vec<(Lane, CalcOperand)>)>, JitError> {
        if self.frameless().is_some() || inputs.default_member {
            return Ok(None);
        }
        let declared = match operand_static_ty(self.program, self.func, inputs.recv)? {
            CalcTy::Object(ObjClass::Class(class)) => Some(class.0),
            _ => None,
        };
        let mut members = self
            .program
            .classes
            .iter()
            .enumerate()
            .filter(|(index, _)| declared.is_none_or(|class| class == *index))
            .flat_map(|(_, class)| &class.methods)
            .filter(|method| method.name.eq_ignore_ascii_case(inputs.name) && method.kind == kind);
        let (Some(method), None) = (members.next(), members.next()) else {
            return Ok(None);
        };
        let proc = method.proc;
        let callee = &self.program.funcs[proc.0];
        if !self.is_candidate(proc)
            || hidden_me_receiver_param_count(callee) != 1
            || callee.param_count != inputs.args.len() + 1
        {
            return Ok(None);
        }
        if let Some(dst) = dst {
            let result = result_lane(callee);
            let variant = *self.place_ty(dst)? == CalcTy::Variant
                && !self.is_reference(dst)
                && !matches!(dst, CalcPlace::Temp(temp) if self.names_a_variable(temp));
            if result.is_none() || !variant && self.place_lane(dst)? != result {
                return Ok(None);
            }
        }
        let mut operands = Vec::with_capacity(inputs.args.len());
        for (arg, param) in inputs.args.iter().zip(&callee.locals[1..]) {
            let Some(lane) = Lane::of(&param.ty) else {
                return Ok(None);
            };
            let by_ref = param.param.as_ref().is_some_and(|info| info.by_ref);
            let operand = match arg {
                CalcCallArg::Operand(operand) => operand.clone(),
                // A ByRef parameter of the caller may be one of the object's own fields.
                CalcCallArg::ByRef(place) if !by_ref || !self.is_reference(*place) => {
                    CalcOperand::Use(*place)
                }
                _ => return Ok(None),
            };
            let fits = match (self.operand_lane(&operand)?, lane) {
                (Some(given), lane) if given == lane => true,
                (Some(Lane::Integer | Lane::Long), Lane::Double)
                | (Some(Lane::Integer), Lane::Long) => !by_ref,
                _ => false,
            };
            if !fits {
                return Ok(None);
            }
            operands.push((lane, operand));
        }
        Ok(Some((proc, operands)))
    }

    /// Call the frameless form of `proc` where it has one and nothing speaks against it, else
    /// run `ordinary`. A class member comes with the cell of its object and the call's site.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn emit_frameless<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        dst: Option<CalcPlace>,
        proc: FuncId,
        receiver: Option<(Value, *const crate::plain::MemberSite)>,
        operands: &[(Lane, CalcOperand)],
        ordinary: impl FnOnce(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<(), JitError> {
        let callee = &self.program.funcs[proc.0];
        let lane = result_lane(callee);
        let variant = match dst {
            Some(dst) => self.place_lane(dst)?.is_none(),
            None => false,
        };
        let pointer = module.target_config().pointer_type();
        self.steps_to_register(builder);
        let [ready, attempt, general, retry, next] =
            std::array::from_fn(|_| builder.create_block());
        let give_up = match self.frameless() {
            Some(_) => self.given_up(builder),
            None => general,
        };
        let retry = match self.frameless() {
            Some(_) => give_up,
            None => retry,
        };
        let slot = self.frameless_entries.wrapping_add(proc.0);
        let slot = builder.ins().iconst(pointer, slot as i64);
        let entry = builder.ins().load(pointer, trusted(), slot, 0);
        builder.ins().brif(entry, ready, &[], give_up, &[]);
        self.enter(builder, ready);
        let (run, stack_left) = match self.frameless() {
            Some(frameless) => {
                builder.ins().jump(attempt, &[]);
                (frameless.run, frameless.stack_left)
            }
            None => {
                let used = self.stack_used(builder);
                let all = builder.ins().iconst(types::I64, STACK_BUDGET as i64);
                let left = builder.ins().isub(all, used);
                // An object waiting for its Class_Terminate has it run by the callee's first
                // statement.
                let waiting = self.waiting_objects(builder);
                let gave_up_at = self.gave_up_at(builder);
                let below =
                    builder
                        .ins()
                        .icmp(ir::condcodes::IntCC::UnsignedGreaterThan, used, gave_up_at);
                let mut stay = builder.ins().bor(waiting, below);
                if let Some(dst) = dst.filter(|_| variant) {
                    let free = self.variant_slot_is_free(builder, dst)?;
                    let owns = builder.ins().bxor_imm(free, 1);
                    stay = builder.ins().bor(stay, owns);
                }
                // A member may store what it is given; a function's result never carries an
                // observation in compiled code.
                for (_, operand) in operands.iter().filter(|_| receiver.is_some()) {
                    if let Some(observed) = self.observation(builder, operand)? {
                        let observed =
                            builder
                                .ins()
                                .icmp_imm(ir::condcodes::IntCC::NotEqual, observed, 0);
                        stay = builder.ins().bor(stay, observed);
                    }
                }
                builder.ins().brif(stay, general, &[], attempt, &[]);
                (self.run, left)
            }
        };
        self.enter(builder, attempt);
        let mut values = vec![run, self.steps_left(builder), stack_left];
        if let Some((cell, site)) = receiver {
            values.push(self.expected_receiver(builder, pointer, cell, site, general));
        }
        for (lane, operand) in operands {
            values.push(self.lower_lane_operand(builder, module, *lane, operand)?);
        }
        let signature = builder.import_signature(signature(callee)?);
        let call = builder.ins().call_indirect(signature, entry, &values);
        if let Some(frameless) = self.frameless() {
            frameless.calls.borrow_mut().insert(call);
        }
        let steps = builder.inst_results(call)[0];
        let value = builder.inst_results(call).get(1).copied();
        let done = builder.create_block();
        let gave_up = builder
            .ins()
            .icmp_imm(ir::condcodes::IntCC::Equal, steps, GAVE_UP);
        builder.ins().brif(gave_up, retry, &[], done, &[]);
        self.enter(builder, done);
        self.set_steps_left(builder, steps);
        if let (Some(dst), Some(lane), Some(value)) = (dst, lane, value) {
            if variant {
                self.store_in_variant(builder, dst, lane, value)?;
            } else {
                self.store_scalar(builder, module, dst, lane, value)?;
            }
        }
        builder.ins().jump(next, &[]);
        if self.frameless().is_none() {
            self.enter_cold(builder, retry);
            let used = self.stack_used(builder);
            self.set_gave_up_at(builder, used);
            builder.ins().jump(general, &[]);
            self.enter_cold(builder, general);
            self.forget_stored();
            ordinary(builder, module)?;
            if let Some(dst) = dst {
                self.settle_call_result(builder, module, dst)?;
            }
            self.steps_to_register(builder);
            let used = self.stack_used(builder);
            let gave_up_at = self.gave_up_at(builder);
            let here = builder
                .ins()
                .icmp(ir::condcodes::IntCC::Equal, used, gave_up_at);
            let nowhere = builder.ins().iconst(types::I64, -1);
            let gave_up_at = builder.ins().select(here, nowhere, gave_up_at);
            self.set_gave_up_at(builder, gave_up_at);
            builder.ins().jump(next, &[]);
        }
        self.enter(builder, next);
        if let Some(dst) = dst {
            self.mark_stored(dst);
        }
        Ok(())
    }
}
