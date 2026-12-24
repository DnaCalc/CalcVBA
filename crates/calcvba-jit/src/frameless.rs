//! Frameless procedures. A member that just copies a field to its result can do
//! so directly at the call site after dispatch ([`Getter`]). The other frameless
//! bodies described below compute with numbers.
//!
//! An ordinary call fills a frame of cells, saves the error state and undoes both. A procedure
//! whose variables are all numbers or Booleans, that at most reads the arrays and records it is
//! given and calls only others like it needs none of that: its second form takes its arguments and
//! gives its result in registers ([`arguments`]). It reads the module-level variables, the own
//! fields and the ByRef numbers it uses at the start and writes them at the end. So it has no effect until it returns, and whatever it cannot finish - an
//! error, the end of the step budget or of the stack - it leaves undone. It then answers that it
//! gave up, and the caller runs the ordinary form from the start, which raises the error or stops
//! where it should. A number it wrote into an array or a record it puts back ([`undo`]).
//! The calls that makes are ordinary too, so no work is done more than twice.
//!
//! A branch that needs more, such as the one that resizes a full buffer, gives up as well
//! ([`cut`]). A procedure that keeps coming there loses its frameless form ([`PATIENCE`]).
//!
//! The body goes through the same lowering as the ordinary one. That has no frame to use here:
//! the addresses it would start from are placeholders, and a body that still names one, or calls
//! anything but another frameless procedure or the arithmetic of a floating expression
//! ([`LowerFunc::allow_call`]), has no frameless form ([`LowerFunc::uses_frame`]).

mod arguments;
mod getter;
mod undo;

pub(crate) use getter::Getter;

pub(crate) use arguments::{Argument, Made};

use super::*;
use crate::inline::{Inline, PAYLOAD, trusted};
use crate::plan::{Lane, Plan, used_globals};
use crate::refine::Refined;
use arguments::{Taken, taken};
use calcvba_ir::analysis::written_places;
use calcvba_rt_abi::stack_budget::{STACK_BUDGET, frame_cost};
use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::{Arc, Mutex};

/// What the lowering of a frameless body adds to [`Inline`].
pub(crate) struct Frameless {
    /// Stand for the addresses a frameless body does not have.
    placeholders: Vec<Value>,
    pub(crate) run: Value,
    /// What is left of VBA's stack after this activation.
    stack_left: Value,
    /// The calls of other frameless procedures.
    pub(crate) calls: RefCell<HashSet<ir::Inst>>,
    known: Known,
    changes: undo::Changes,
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
    /// The bodies of those that give up in some branches ([`cut`]).
    cut: Mutex<HashMap<usize, Arc<CalcFunc>>>,
}

/// Whether a procedure may have a frameless form, and whether it reads and writes module-level
/// variables, itself or through one it calls.
#[derive(Clone, Copy, Default)]
pub(crate) struct Known {
    fits: bool,
    reads: bool,
    writes: bool,
    /// It writes into the arrays or records it is given.
    changes: bool,
    /// It gives up in a branch that needs a frame.
    cut: bool,
    /// The ByRef numbers it writes, one bit for each parameter.
    written: u64,
}

impl Known {
    fn writes_param(self, index: usize) -> bool {
        index < 64 && self.written >> index & 1 != 0
    }
}

impl<'p> Candidates<'p> {
    pub(crate) fn new(program: &'p CalcProgram) -> Self {
        Self {
            program,
            known: Mutex::default(),
            cut: Mutex::default(),
        }
    }

    /// The body to lower for the frameless form of a procedure, where that is not its own.
    pub(crate) fn body(&self, proc: usize) -> Option<Arc<CalcFunc>> {
        let cut = self.cut.lock();
        let cut = cut.unwrap_or_else(std::sync::PoisonError::into_inner);
        cut.get(&proc).cloned()
    }

    /// The procedures that the frameless form of a procedure calls.
    pub(crate) fn callees(&self, proc: usize) -> Vec<usize> {
        match self.body(proc) {
            Some(body) => callees(&body).collect(),
            None => callees(&self.program.funcs[proc]).collect(),
        }
    }

    /// What is known of a procedure by itself.
    fn look_at(&self, proc: usize, func: &CalcFunc) -> Known {
        if let Some(own) = only_computes(self.program, func) {
            return own;
        }
        let Some(body) = cut(self.program, func) else {
            return Known::default();
        };
        let Some(own) = only_computes(self.program, &body) else {
            return Known::default();
        };
        let mut cut = self
            .cut
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cut.insert(proc, Arc::new(body));
        Known { cut: true, ..own }
    }

    /// What is known of a procedure that may have a frameless form.
    pub(crate) fn get(&self, proc: usize) -> Option<Known> {
        let known = self.decide(proc);
        known.fits.then_some(known)
    }

    fn decide(&self, proc: usize) -> Known {
        let mut known = self
            .known
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(known) = known.get(&proc) {
            return *known;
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
            let own = self.look_at(index, func);
            known.insert(index, own);
            if own.fits {
                asked.extend(self.callees(index));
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
                let body = self.body(index);
                let func = body.as_deref().unwrap_or(&self.program.funcs[index]);
                for (callee, args) in calls(func) {
                    let callee = known.get(&callee).copied().unwrap_or_default();
                    for (position, arg) in args.iter().enumerate() {
                        match arg {
                            CalcArg::ByRef(CalcPlace::Global(_))
                                if callee.writes_param(position) =>
                            {
                                own.fits = false;
                            }
                            CalcArg::ByRef(CalcPlace::Local(id))
                                if callee.writes_param(position) && is_by_ref(func, id.0) =>
                            {
                                if id.0 < 64 {
                                    changed |= !own.writes_param(id.0);
                                    own.written |= 1 << id.0;
                                } else {
                                    own.fits = false;
                                }
                            }
                            _ => {}
                        }
                    }
                    // One that gives up often would take all the work of its caller with it.
                    let undone = callee.cut || callee.writes || callee.changes;
                    let stale = own.writes && callee.reads;
                    own.fits &= callee.fits && !undone && !stale;
                    changed |= callee.reads && !own.reads;
                    own.reads |= callee.reads;
                }
                changed |= !own.fits;
                known.insert(index, own);
            }
            if !changed {
                return known.get(&proc).copied().unwrap_or_default();
            }
        }
    }
}

/// The procedures a frameless body calls.
fn callees(func: &CalcFunc) -> impl Iterator<Item = usize> + '_ {
    calls(func).map(|(proc, _)| proc)
}

fn calls(func: &CalcFunc) -> impl Iterator<Item = (usize, &[CalcArg])> + '_ {
    func.blocks
        .iter()
        .flat_map(|block| &block.instrs)
        .filter_map(|inst| match inst {
            CalcInst::CallProc { proc, args, .. } => Some((proc.0, args.as_slice())),
            _ => None,
        })
}

fn is_by_ref(func: &CalcFunc, index: usize) -> bool {
    let param = func.locals[index].param.as_ref();
    param.is_some_and(|info| info.by_ref)
}

/// Whether every variable of a procedure has a place in a frameless form.
fn holds_numbers(func: &CalcFunc) -> bool {
    (hidden_me_receiver_param_count(func)..func.locals.len())
        .all(|index| taken(func, index).is_some())
}

/// Whether a frameless form can run a block; `undoable` says whether it may write into the arrays
/// and records it is given.
fn computes(
    program: &CalcProgram,
    func: &CalcFunc,
    undoable: bool,
    block: &calcvba_ir::CalcBlock,
) -> bool {
    let own = |place: &CalcPlace| match place {
        // A number, or what a ByRef parameter names.
        CalcPlace::Local(id) => {
            Lane::of(&func.locals[id.0].ty).is_some() && (id.0 < 64 || !is_by_ref(func, id.0))
        }
        CalcPlace::Temp(_) => true,
        CalcPlace::Global(id) => Lane::of(&program.globals[id.0].ty).is_some(),
    };
    let ends = match block.terminator {
        CalcTerminator::Jump(_)
        | CalcTerminator::Branch { .. }
        | CalcTerminator::Return
        | CalcTerminator::FaultDispatch { .. }
        | CalcTerminator::Unreachable => true,
        // It gives up there.
        CalcTerminator::Halt => block.instrs.is_empty(),
        _ => false,
    };
    ends && (block.instrs.iter().enumerate()).all(|(at, inst)| {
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
            // Of the arrays and records it is given.
            CalcInst::ArrayGet { array: from, .. }
            | CalcInst::RecordGet { record: from, .. }
            | CalcInst::RecordArrayGet { record: from, .. }
            | CalcInst::Bound { array: from, .. } => {
                matches!(
                    from,
                    CalcOperand::Use(CalcPlace::Local(_) | CalcPlace::Temp(_))
                )
            }
            // One that only a bound or nothing at all needs is never made.
            CalcInst::MakeRef { .. } => {
                crate::inline::places::reference_in_passing(&block.instrs[at..])
            }
            CalcInst::ReleaseRef { .. } => {
                let from = at.saturating_sub(2)..at;
                from.into_iter().any(|from| {
                    crate::inline::places::reference_in_passing(&block.instrs[from..=at])
                })
            }
            inst if undo::changes(inst) => undoable,
            CalcInst::CallExtern { import, .. } => resolve_vba_library_import(program, *import)
                .is_ok_and(|(_, id, _)| {
                    id == NativeImplId::Sqr || crate::refine::conversion(id).is_some()
                }),
            CalcInst::FieldGet { object, field, .. } | CalcInst::FieldSet { object, field, .. } => {
                crate::refine::own_field(program, func, object, *field)
                    .is_some_and(|field| Lane::of(&field.ty).is_some())
            }
            CalcInst::CallProc { args, .. } => args
                .iter()
                .all(|arg| matches!(arg, CalcArg::ByVal(_) | CalcArg::ByRef(_))),
            _ => false,
        };
        // What a callee writes through its ByRef parameters is added later.
        let writes = match inst {
            CalcInst::CallProc { dst, .. } => dst.iter().copied().collect(),
            // One in passing only reads what it names.
            CalcInst::MakeRef { .. } => Vec::new(),
            _ => written_places(inst),
        };
        let other_global = |place: &CalcPlace| {
            matches!(place, CalcPlace::Global(id)
                if Lane::of(&program.globals[id.0].ty).is_none())
        };
        let reads_other = calcvba_ir::analysis::operands(inst)
            .into_iter()
            .any(|operand| matches!(operand, CalcOperand::Use(place) if other_global(place)));
        let gives_other = matches!(inst, CalcInst::CallProc { args, .. }
            if args.iter().any(|arg| matches!(arg, CalcArg::ByRef(place) if other_global(place))));
        let writes_own = undo::changes(inst) && undo::given(func, inst);
        computes && !reads_other && !gives_other && (writes_own || writes.iter().all(own))
    })
}

/// The procedure with every block that needs a frame replaced by one that gives up, if it can
/// return without coming to any of them.
fn cut(program: &CalcProgram, func: &CalcFunc) -> Option<CalcFunc> {
    if !holds_numbers(func) {
        return None;
    }
    let needs_frame: HashSet<BlockId> = (func.blocks.iter())
        .filter(|block| !computes(program, func, true, block))
        .map(|block| block.id)
        .collect();
    let mut open = vec![func.entry];
    let mut seen = HashSet::new();
    let mut returns = false;
    while let Some(id) = open.pop() {
        if needs_frame.contains(&id) || !seen.insert(id) {
            continue;
        }
        let block = func.blocks.iter().find(|block| block.id == id)?;
        match &block.terminator {
            CalcTerminator::Return => returns = true,
            CalcTerminator::Jump(next) => open.push(*next),
            CalcTerminator::Branch {
                then_blk, else_blk, ..
            } => open.extend([*then_blk, *else_blk]),
            _ => {}
        }
    }
    returns.then(|| {
        let mut body = func.clone();
        for block in &mut body.blocks {
            if needs_frame.contains(&block.id) {
                block.instrs.clear();
                block.terminator = CalcTerminator::Halt;
            }
        }
        body
    })
}

/// What a procedure uses of the module-level variables, if it only computes with numbers.
fn only_computes(program: &CalcProgram, func: &CalcFunc) -> Option<Known> {
    if !holds_numbers(func) {
        return None;
    }
    let undoable = undo::ranks(func).is_some();
    let computes = |block: &calcvba_ir::CalcBlock| computes(program, func, undoable, block);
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
    let mut written = 0;
    let mut changes = false;
    for inst in (func.blocks.iter())
        .filter(|block| !refined.is_dead(block.id))
        .flat_map(|block| &block.instrs)
        .filter(|inst| !matches!(inst, CalcInst::CallProc { .. }))
    {
        changes |= undo::changes(inst);
        for place in written_places(inst) {
            if let CalcPlace::Local(id) = place
                && is_by_ref(func, id.0)
                && Lane::of(&func.locals[id.0].ty).is_some()
            {
                written |= 1 << id.0;
            }
        }
    }
    let used = used_globals(func, &refined);
    let writes = used.values().any(|written| *written);
    // A ByRef parameter may name one of the module-level variables.
    let by_ref = (0..func.param_count)
        .any(|index| is_by_ref(func, index) && Lane::of(&func.locals[index].ty).is_some());
    (!(by_ref && writes)).then_some(Known {
        fits: true,
        reads: !used.is_empty(),
        writes,
        changes,
        cut: false,
        written,
    })
}

/// How often a procedure may give up in a branch that needs a frame.
const PATIENCE: i64 = 4096;

/// The step count of a procedure that gave up. One that finishes was charged at least one step,
/// so even an unlimited budget, which counts down from the same bits, is then below it.
pub(crate) const GAVE_UP: i64 = -1;

/// `(run, steps, stack left, arguments...)` to `(steps, result)`, or to `(steps)` for a Sub, and
/// then the ByRef numbers it writes. The first argument of a class member is the address of its
/// object.
fn signature(func: &CalcFunc, known: Known) -> Result<ir::Signature, JitError> {
    let me = hidden_me_receiver_param_count(func);
    let register = |index: usize| match taken(func, index) {
        Some(Taken::Number(lane)) => Ok(lane.register()),
        Some(Taken::Array(_) | Taken::Record) => Ok(POINTER),
        None => Err(JitError::unsupported(
            "a frameless procedure holds only numbers",
        )),
    };
    let mut signature = ir::Signature::new(cranelift_codegen::isa::CallConv::Tail);
    signature.params = [POINTER, types::I64, types::I64]
        .map(AbiParam::new)
        .to_vec();
    signature.params.extend(vec![AbiParam::new(POINTER); me]);
    for index in me..func.param_count {
        signature.params.push(AbiParam::new(register(index)?));
    }
    signature.returns = vec![AbiParam::new(types::I64)];
    if let Some(result) = func.return_local {
        signature.returns.push(AbiParam::new(register(result.0)?));
    }
    for index in (0..func.param_count).filter(|index| known.writes_param(*index)) {
        signature.returns.push(AbiParam::new(register(index)?));
    }
    Ok(signature)
}

fn result_lane(func: &CalcFunc) -> Option<Lane> {
    Lane::of(&func.locals[func.return_local?.0].ty)
}

impl<'a> LowerFunc<'a> {
    /// The signature, for the function under construction.
    pub(crate) fn frameless_signature(
        func: &CalcFunc,
        candidates: &Candidates<'_>,
        proc: usize,
    ) -> Result<ir::Signature, JitError> {
        signature(func, candidates.decide(proc))
    }

    /// Take the arguments and check the stack.
    pub(crate) fn begin_frameless(
        &mut self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        entry: ir::Block,
        proc: usize,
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
        let views = crate::views::find(self.program, self.func)
            .iter()
            .map(|viewed| crate::views::View::declare(builder, pointer, viewed))
            .collect();
        let changes = undo::Changes::declare(builder, self.func);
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
            views,
            Frameless {
                placeholders,
                run: params[0],
                stack_left,
                calls: RefCell::default(),
                changes,
                known: self.callee_facts(proc).unwrap_or_default(),
            },
        ));
        let me = hidden_me_receiver_param_count(self.func);
        for (index, value) in params[3..].iter().enumerate().skip(me) {
            match taken(self.func, index) {
                Some(Taken::Number(_)) => self.take_argument(builder, index, *value)?,
                _ => self.take_reference(index, *value),
            }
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

    /// What is known of a procedure that may have a frameless form.
    fn callee_facts(&self, proc: usize) -> Option<Known> {
        self.candidates?.get(proc)
    }

    /// The ByRef numbers this procedure writes, by parameter.
    pub(crate) fn written_params(&self) -> impl Iterator<Item = usize> + '_ {
        let known = self.frameless().map(|frameless| frameless.known);
        (0..self.func.param_count)
            .filter(move |index| known.is_some_and(|known| known.writes_param(*index)))
    }

    pub(crate) fn frameless(&self) -> Option<&Frameless> {
        self.inline.as_ref()?.frameless.as_ref()
    }

    /// Call the frameless form of a procedure where it has one, else run `ordinary`. False when
    /// the call can never be frameless; nothing was emitted then.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn emit_frameless_call<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        dst: Option<CalcPlace>,
        proc: FuncId,
        args: &[CalcArg],
        mut made: Made<'_>,
        ordinary: impl FnOnce(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<bool, JitError> {
        let callee = &self.program.funcs[proc.0];
        // A class member called this way has its object among the arguments, as a variable.
        let Some(known) = self
            .callee_facts(proc.0)
            .filter(|_| args.len() == callee.param_count)
        else {
            return Ok(false);
        };
        if let Some(dst) = dst
            && self.place_lane(dst)? != result_lane(callee)
        {
            return Ok(false);
        }
        let mut operands = Vec::with_capacity(args.len());
        for (index, arg) in args.iter().enumerate() {
            let argument = match (arg, taken(callee, index)) {
                (CalcArg::ByVal(operand), Some(Taken::Number(lane)))
                    if self.operand_lane(operand)? == Some(lane) =>
                {
                    Argument::Number(lane, operand.clone())
                }
                (CalcArg::ByRef(place), Some(_)) => {
                    let Some(argument) =
                        self.by_ref_argument(*place, callee, index, known, &mut made)?
                    else {
                        return Ok(false);
                    };
                    argument
                }
                _ => return Ok(false),
            };
            operands.push(argument);
        }
        if !made.is_empty() || !self.stay_apart(&operands, known) {
            return Ok(false);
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
    ) -> Result<Option<(FuncId, Vec<Argument<'static>>)>, JitError> {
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
        let Some(known) = self.callee_facts(proc.0) else {
            return Ok(None);
        };
        if hidden_me_receiver_param_count(callee) != 1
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
        let mut made = Made::new();
        for (index, arg) in inputs.args.iter().enumerate() {
            let index = index + 1;
            let by_ref = is_by_ref(callee, index);
            let lane = match taken(callee, index) {
                Some(Taken::Number(lane)) => lane,
                Some(Taken::Array(_) | Taken::Record) => {
                    let CalcCallArg::ByRef(place) = arg else {
                        return Ok(None);
                    };
                    let Some(argument) =
                        self.by_ref_argument(*place, callee, index, known, &mut made)?
                    else {
                        return Ok(None);
                    };
                    operands.push(argument);
                    continue;
                }
                None => return Ok(None),
            };
            if known.writes_param(index) && matches!(arg, CalcCallArg::ByRef(_)) {
                // One of the object's own fields may be behind a reference.
                let argument = match arg {
                    CalcCallArg::ByRef(place) if !self.is_reference(*place) => {
                        self.by_ref_argument(*place, callee, index, known, &mut made)?
                    }
                    _ => None,
                };
                let Some(argument @ Argument::Written(..)) = argument else {
                    return Ok(None);
                };
                operands.push(argument);
                continue;
            }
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
            operands.push(match operand {
                CalcOperand::Use(place) if by_ref => Argument::Named(lane, place),
                operand => Argument::Number(lane, operand),
            });
        }
        Ok(self
            .stay_apart(&operands, known)
            .then_some((proc, operands)))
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
        operands: &[Argument<'_>],
        ordinary: impl FnOnce(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<(), JitError> {
        let callee = &self.program.funcs[proc.0];
        let lane = result_lane(callee);
        let variant = match dst {
            Some(dst) => self.place_lane(dst)?.is_none(),
            None => false,
        };
        let pointer = module.target_config().pointer_type();
        let known = self.callee_facts(proc.0).unwrap_or_default();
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
        let mut addresses = vec![None; operands.len()];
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
                for operand in operands.iter() {
                    let operand = match operand {
                        Argument::Number(_, operand) if receiver.is_some() => operand.clone(),
                        Argument::Named(_, place) if receiver.is_some() => CalcOperand::Use(*place),
                        // One that is left as it was would lose it.
                        Argument::Written(_, place) => CalcOperand::Use(*place),
                        _ => continue,
                    };
                    if let Some(observed) = self.observation(builder, &operand)? {
                        let observed =
                            builder
                                .ins()
                                .icmp_imm(ir::condcodes::IntCC::NotEqual, observed, 0);
                        stay = builder.ins().bor(stay, observed);
                    }
                }
                for (address, argument) in addresses.iter_mut().zip(operands) {
                    *address = self.argument_address(builder, module, argument, general)?;
                }
                if let Some(same) = self.name_one_variable(builder, operands, &addresses)? {
                    stay = builder.ins().bor(stay, same);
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
        for (argument, address) in operands.iter().zip(&addresses) {
            values.push(self.argument_value(builder, module, argument, *address)?);
        }
        let signature = builder.import_signature(signature(callee, known)?);
        let call = builder.ins().call_indirect(signature, entry, &values);
        if let Some(frameless) = self.frameless() {
            frameless.calls.borrow_mut().insert(call);
        }
        let steps = builder.inst_results(call)[0];
        let value = lane.map(|_| builder.inst_results(call)[1]);
        let changed = builder.inst_results(call)[1 + usize::from(lane.is_some())..].to_vec();
        let done = builder.create_block();
        self.take_steps_back(builder, module, steps, retry, done)?;
        self.enter(builder, done);
        // An object comes first and is no operand.
        let me = callee.param_count - operands.len();
        let written = (me..callee.param_count).filter(|index| known.writes_param(*index));
        for (index, value) in written.zip(changed) {
            let (argument, address) = (&operands[index - me], addresses[index - me]);
            self.store_argument(builder, module, argument, address, value)?;
        }
        // The result comes last: `n = Bump(n)`.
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
            self.steps_after_giving_up(builder);
            if known.cut {
                self.lose_patience(builder, pointer, slot);
            }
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

    /// Count that a procedure gave up, and take its frameless form away when it does so all the
    /// time. Its entry is in `slot`, and the count as many slots further on as there are
    /// procedures.
    fn lose_patience(&self, builder: &mut FunctionBuilder<'_>, pointer: ir::Type, slot: Value) {
        let count = self.program.funcs.len() * size_of::<usize>();
        let count = builder.ins().iadd_imm(slot, count as i64);
        let times = builder.ins().load(pointer, trusted(), count, 0);
        let times = builder.ins().iadd_imm(times, 1);
        builder.ins().store(trusted(), times, count, 0);
        let entry = builder.ins().load(pointer, trusted(), slot, 0);
        let none = builder.ins().iconst(pointer, 0);
        let enough =
            builder
                .ins()
                .icmp_imm(ir::condcodes::IntCC::UnsignedGreaterThan, times, PATIENCE);
        let entry = builder.ins().select(enough, none, entry);
        builder.ins().store(trusted(), entry, slot, 0);
    }
}
