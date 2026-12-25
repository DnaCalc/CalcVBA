//! Compiled code whose steps are used up parks where it is ([`calcvba_hal::wait::slices`]), in the
//! middle of a procedure and with its variables in registers: nothing else of its session runs
//! until it goes on.

use super::*;
use crate::inline::{cold_block, trusted};
use calcvba_hal::wait;
use calcvba_rt_abi::StepBudget;
use calcvba_rt_abi::host_entry::{INTERRUPT, TYPED_GIVEN_UP, TypedContext};
use ir::condcodes::IntCC;
use std::collections::HashSet;

enum Next {
    /// With so many steps.
    GoOn(u64),
    /// A person's interrupt raises its error here.
    Interrupt,
    GivenUp,
    End,
}

/// The place in a procedure where the steps run out.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub(crate) enum At {
    /// The block starts with a statement, whose error a handler could resume.
    Statement,
    Other,
    /// Any block of a frameless body, which raises no errors and has the procedure run again
    /// in its ordinary form.
    Frameless,
    /// After a call or at the end of a procedure, where a run may use its last step.
    After,
    AfterFrameless,
    /// A block that cannot ask for more.
    Last,
}

/// Compiled code asks for more steps when it has no more than this. The blocks between two places
/// that ask are fewer, so they only see whether there are any left: there are, but in a run that
/// its host ends, and in one that is interrupted.
const ENOUGH: u64 = 100;

/// A straight-line call can skip all its budget checks only when it will
/// leave enough for the caller, and no interrupt is waiting for a statement.
pub(crate) fn can_spend(budget: StepBudget, steps: u64) -> bool {
    budget
        .limit()
        .is_none_or(|left| !is_interrupted(left) && left > ENOUGH + steps)
}

/// The steps of an interrupted run up to the next statement, whose check of a signed number
/// stops there. Everything else goes on with them.
const INTERRUPTED: u64 = 3 << 62;

const fn is_interrupted(steps: u64) -> bool {
    steps > i64::MAX as u64
}

/// The budget of a run, which has no limit beyond what compiled code can tell from
/// [`INTERRUPTED`].
pub(crate) fn budget(steps: Option<u64>) -> StepBudget {
    StepBudget::new(Some(steps.unwrap_or(u64::MAX).min(i64::MAX as u64)))
}

/// The budget of the code that a host call runs. In an interrupted run it asks at once.
pub(crate) fn for_callbacks(steps: StepBudget) -> StepBudget {
    match steps.limit() {
        Some(left) if is_interrupted(left) => StepBudget::new(Some(0)),
        _ => steps,
    }
}

/// What a block does before it takes its step.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Check {
    /// See whether there is one.
    #[default]
    Any,
    /// Ask for more unless there are [`ENOUGH`].
    Enough,
    /// The same, in the first block of a loop.
    Loop,
}

#[derive(Default)]
pub(crate) struct Checks {
    /// By the block's position.
    blocks: Vec<Check>,
    /// The first blocks of loops without a statement: an interrupt raises its error there.
    stops: HashSet<usize>,
    /// Jumps that end a pass of a loop, from a position to a position.
    passes: HashSet<(usize, usize)>,
}

fn is_statement(block: &calcvba_ir::CalcBlock) -> bool {
    block.fault_target.is_some()
        && matches!(block.instrs.first(), Some(CalcInst::StmtBoundary { .. }))
}

impl Checks {
    pub(crate) fn new(
        func: &CalcFunc,
        runtime_targets: &[BlockId],
        is_dead: impl Fn(BlockId) -> bool,
    ) -> Self {
        let count = func.blocks.len();
        let next = |at: usize| {
            let targets = match &func.blocks[at].terminator {
                CalcTerminator::Jump(to) => [Some(to.0), None],
                CalcTerminator::Branch {
                    then_blk, else_blk, ..
                } => [Some(then_blk.0), Some(else_blk.0)],
                CalcTerminator::GoSub { target, .. } => [Some(target.0), None],
                _ => [None, None],
            };
            let is_dead = &is_dead;
            (targets.into_iter().flatten()).filter(move |to| !is_dead(BlockId(*to)))
        };
        let entered: Vec<usize> = std::iter::once(0)
            .chain(runtime_targets.iter().map(|id| id.0))
            .chain((func.blocks.iter().filter_map(|block| block.fault_target)).map(|id| id.0))
            .filter(|at| *at < count)
            .collect();
        let mut checks = Self {
            blocks: vec![Check::Any; count],
            ..Self::default()
        };
        for at in &entered {
            checks.blocks[*at] = Check::Enough;
        }
        let order = reverse_postorder(count, &entered, next);
        let mut place = vec![usize::MAX; count];
        for (index, at) in order.iter().enumerate() {
            place[*at] = index;
        }
        let mut before = vec![Vec::new(); count];
        for at in &order {
            for to in next(*at) {
                before[to].push(*at);
            }
        }
        for first in &order {
            let last: Vec<usize> = (before[*first].iter().copied())
                .filter(|at| place[*at] >= place[*first])
                .collect();
            if last.is_empty() {
                continue;
            }
            checks.blocks[*first] = Check::Enough;
            let body = reached(count, &last, *first, |at| before[at].iter().copied());
            if !is_statement(&func.blocks[*first])
                && !(0..count).any(|at| body[at] && is_statement(&func.blocks[at]))
            {
                checks.stops.insert(*first);
            }
            // One that is also entered elsewhere is not a loop to the code generator.
            let around = reached(count, &entered, *first, next);
            for at in last {
                if at == *first || !around[at] {
                    checks.blocks[*first] = Check::Loop;
                    checks.passes.insert((at, *first));
                }
            }
        }
        // The blocks since the last that asks, on the longest way.
        let mut since = vec![0; count];
        for at in &order {
            if checks.blocks[*at] == Check::Any && since[*at] >= ENOUGH - 1 {
                checks.blocks[*at] = Check::Enough;
            }
            if checks.blocks[*at] != Check::Any {
                since[*at] = 0;
            }
            for to in next(*at).filter(|to| place[*to] > place[*at]) {
                since[to] = since[to].max(since[*at] + 1);
            }
        }
        checks
    }

    /// Whether the jump ends a pass of the loop that starts at `to`.
    pub(crate) fn is_pass(&self, from: usize, to: BlockId) -> bool {
        self.passes.contains(&(from, to.0))
    }
}

/// Each block before those it goes to, but for a loop's way back.
fn reverse_postorder<I: Iterator<Item = usize>>(
    count: usize,
    roots: &[usize],
    next: impl Fn(usize) -> I,
) -> Vec<usize> {
    let mut seen = vec![false; count];
    let mut order = Vec::new();
    for root in roots.iter().rev() {
        if std::mem::replace(&mut seen[*root], true) {
            continue;
        }
        let mut open = vec![(*root, next(*root))];
        while let Some((at, rest)) = open.last_mut() {
            match rest.find(|to| !seen[*to]) {
                Some(to) => {
                    seen[to] = true;
                    open.push((to, next(to)));
                }
                None => {
                    order.push(*at);
                    open.pop();
                }
            }
        }
    }
    order.reverse();
    order
}

/// What `next` leads to from `roots` without `but`.
fn reached<I: Iterator<Item = usize>>(
    count: usize,
    roots: &[usize],
    but: usize,
    next: impl Fn(usize) -> I,
) -> Vec<bool> {
    let mut seen = vec![false; count];
    let mut open = roots.to_vec();
    while let Some(at) = open.pop() {
        if at != but && !std::mem::replace(&mut seen[at], true) {
            open.extend(next(at));
        }
    }
    seen
}

fn out_of_steps(at: At, left: u64) -> Next {
    if at == At::Last {
        return match wait::take_interrupted() {
            true => Next::Interrupt,
            false => Next::End,
        };
    }
    let mut left = if is_interrupted(left) { 0 } else { left };
    loop {
        let more = if wait::allowed() {
            if crate::waiting::given_up() {
                return Next::GivenUp;
            }
            if wait::interrupted() {
                if matches!(at, At::Other | At::After) {
                    return Next::GoOn(INTERRUPTED);
                }
                if at == At::Statement {
                    wait::take_interrupted();
                }
                return Next::Interrupt;
            }
            if left > ENOUGH {
                return Next::GoOn(left);
            }
            let slice = wait::end_slice();
            if slice.is_some() && !crate::waiting::park() {
                return Next::GivenUp;
            }
            slice
        } else if left > ENOUGH {
            return Next::GoOn(left);
        } else {
            wait::more_steps()
        };
        match more {
            Some(steps) => left = left.saturating_add(steps).min(i64::MAX as u64),
            // The run goes on to its last step.
            None if left > 0 => return Next::GoOn(left),
            None => return Next::End,
        }
    }
}

/// What [`rt_jit_out_of_steps`] answers, in [`crate::runtime::CurrentSlots`].
pub(crate) struct Answer {
    /// 0 when the procedure does not go on, and then what it leaves with.
    pub(crate) steps: u64,
    pub(crate) status: i32,
    /// All bits set, or 0 when the ordinary form of a frameless call that gave up has no steps
    /// left either: it only ends the run or raises the error of an interrupt.
    pub(crate) kept: u64,
}

impl Default for Answer {
    fn default() -> Self {
        Self {
            steps: 0,
            status: ST_OK,
            kept: u64::MAX,
        }
    }
}

/// # Safety
/// `run` is the live run, and the caller borrows neither it nor its state.
pub(crate) unsafe extern "C" fn rt_jit_out_of_steps(run: *mut JitRun, at: At, left: u64) {
    let mut answer = Answer::default();
    match out_of_steps(at, left) {
        Next::GoOn(steps) => answer.steps = steps,
        Next::End if matches!(at, At::After | At::AfterFrameless) => {}
        Next::Interrupt | Next::GivenUp if matches!(at, At::Frameless | At::AfterFrameless) => {
            answer.kept = 0;
            answer.status = calcvba_rt_abi::ST_ABORT;
        }
        // SAFETY: the caller's contract.
        next => answer.status = unsafe { status_of(&next, (*run).current.state) },
    }
    // SAFETY: the caller's contract; nothing borrows the run while its code is suspended.
    unsafe { &mut *run }.current.answer = answer;
}

/// The status a procedure that does not go on leaves with.
///
/// # Safety
/// `state` is the live state, not borrowed by the caller.
unsafe fn status_of(next: &Next, state: *mut RawExecState) -> i32 {
    match next {
        Next::GoOn(_) => ST_OK,
        Next::Interrupt => {
            let fault = Fault::new(INTERRUPT, calcvba_rt_abi::default_error_message(INTERRUPT));
            // SAFETY: the caller's contract.
            unsafe { calcvba_rt_abi::seat_fault(state, fault) }
        }
        // SAFETY: the caller's contract.
        Next::GivenUp => unsafe { calcvba_rt_abi::give_up(state) },
        Next::End => calcvba_rt_abi::ST_ABORT,
    }
}

/// Compiled code that goes on after a helper has [`ENOUGH`] steps left. Unless the run ends with
/// them, or is interrupted.
///
/// # Safety
/// `state` is the live state, not borrowed by the caller.
pub(crate) unsafe fn keep_enough(state: *mut RawExecState) -> i32 {
    // SAFETY: the caller's contract; no borrow lasts across the wait.
    let left = unsafe { jit_exec_state_mut(state) }.and_then(|exec| exec.steps.limit());
    let Some(left) = left else { return ST_OK };
    if left > ENOUGH && !(is_interrupted(left) && !wait::interrupted()) {
        return ST_OK;
    }
    match out_of_steps(At::Other, left) {
        Next::GoOn(steps) => {
            // SAFETY: the caller's contract.
            if let Some(exec) = unsafe { jit_exec_state_mut(state) } {
                exec.steps = StepBudget::new(Some(steps));
            }
            ST_OK
        }
        // The next block ends the run, if there is one.
        Next::End => ST_OK,
        // SAFETY: the caller's contract.
        next => unsafe { status_of(&next, state) },
    }
}

/// Pay for a block that no code is emitted for. The status is not `ST_OK` when the run ends.
///
/// # Safety
/// `state` is the live state, not borrowed by the caller.
pub(crate) unsafe fn pay_for_block(state: *mut RawExecState) -> i32 {
    // SAFETY: the caller's contract.
    let status = unsafe { keep_enough(state) };
    // SAFETY: the caller's contract.
    let pay =
        || unsafe { jit_exec_state_mut(state) }.is_some_and(|exec| exec.consume_execution_step());
    match status {
        ST_OK if !pay() => calcvba_rt_abi::ST_ABORT,
        status => status,
    }
}

/// The same for a typed body, which has no `On Error`. The status to leave with, or 0.
///
/// # Safety
/// `context` is the caller's live context.
pub(crate) unsafe extern "C" fn typed_out_of_steps(context: *mut TypedContext) -> i32 {
    match out_of_steps(At::Statement, 0) {
        Next::GoOn(steps) => {
            // SAFETY: the caller's contract.
            unsafe { (*context).remaining_blocks = steps };
            0
        }
        Next::Interrupt => INTERRUPT,
        Next::GivenUp => TYPED_GIVEN_UP,
        Next::End => -1,
    }
}

/// `rt_jit_out_of_steps` for a caller all of whose registers keep their values, so that asking
/// costs a loop nothing until it does.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn keeping_registers() -> Result<usize, JitError> {
    static ENTRY: std::sync::OnceLock<Result<usize, String>> = std::sync::OnceLock::new();
    let build = || -> Result<usize, JitError> {
        let configuration = JitConfiguration::native_with_optimization(true)?;
        let mut module = JITModule::new(configuration.builder());
        let signature = signature(&module);
        let mut context = module.make_context();
        context.func.signature = signature.clone();
        let mut function_context = FunctionBuilderContext::new();
        let mut builder = FunctionBuilder::new(&mut context.func, &mut function_context);
        let block = builder.create_block();
        builder.append_block_params_for_function_params(block);
        builder.switch_to_block(block);
        let args = builder.block_params(block).to_vec();
        let symbols = Symbols::default();
        let helper = helper!(rt_jit_out_of_steps);
        crate::inline::call_address(&symbols, &mut builder, &module, helper, &args, None);
        builder.ins().return_(&[]);
        builder.seal_all_blocks();
        builder.finalize();
        let id = module
            .declare_anonymous_function(&signature)
            .map_err(module_err)?;
        crate::code::define_function(&mut module, id, symbols.finish(context.func))?;
        module.finalize_definitions().map_err(module_err)?;
        // The code stays for as long as the process: `JITModule` frees it only when it is told to.
        Ok(module.get_finalized_function(id) as usize)
    };
    ENTRY
        .get_or_init(|| build().map_err(|error| error.to_string()))
        .clone()
        .map_err(JitError::Compile)
}

fn signature(module: &impl Module) -> ir::Signature {
    let mut signature = module.make_signature();
    #[cfg(not(target_family = "wasm"))]
    {
        signature.call_conv = cranelift_codegen::isa::CallConv::PreserveAll;
    }
    signature.params = [POINTER, types::I32, types::I64]
        .map(AbiParam::new)
        .to_vec();
    signature
}

impl LowerFunc<'_> {
    /// The start of an IR block: charge the host's budget one step.
    pub(crate) fn begin_block(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &impl Module,
        position: usize,
    ) -> Result<(), JitError> {
        let block = &self.func.blocks[position];
        let inline = self.inline_state();
        inline.begin_block(position);
        let checks = &inline.plan.checks;
        // An interrupt raises its error before a statement, which a handler can then resume.
        let statement = is_statement(block) || checks.stops.contains(&position);
        match checks.blocks[position] {
            Check::Any => {
                let left = self.steps_left(builder);
                let any = if statement && self.frameless().is_none() {
                    builder.ins().icmp_imm(IntCC::SignedGreaterThan, left, 0)
                } else {
                    left
                };
                let run = builder.create_block();
                let short = match self.frameless() {
                    Some(_) => self.given_up(builder),
                    None => cold_block(builder, &inline.short, false),
                };
                builder.ins().brif(any, run, &[], short, &[]);
                self.enter(builder, run);
            }
            Check::Enough => {
                let enough = builder.ins().iconst(types::I64, ENOUGH as i64);
                self.see_enough(builder, module, enough, statement, None)?;
            }
            Check::Loop => {
                // The loop itself has no call: around it is another, for each time that it asks.
                // That one also holds the number that is enough, which is 0 for a run that gets
                // no more.
                let (outer, inner) = (builder.create_block(), self.next_pass(builder, block.id));
                let enough = builder.append_block_param(outer, types::I64);
                let usual = builder.ins().iconst(types::I64, ENOUGH as i64);
                builder.ins().jump(outer, &[usual.into()]);
                builder.switch_to_block(outer);
                builder.ins().jump(inner, &[]);
                builder.switch_to_block(inner);
                self.see_enough(builder, module, enough, statement, Some(outer))?;
            }
        }
        let left = self.steps_left(builder);
        let left = builder.ins().iadd_imm(left, -1);
        self.set_steps_left(builder, left);
        Ok(())
    }

    /// Where the jump goes that ends a pass of the loop: behind the place that asks for steps.
    pub(crate) fn next_pass(&self, builder: &mut FunctionBuilder<'_>, first: BlockId) -> ir::Block {
        let mut loops = self.inline_state().loops.borrow_mut();
        *(loops.entry(first)).or_insert_with(|| builder.create_block())
    }

    /// Ask for more steps unless there are more than `enough`, and go on with them at `again`.
    fn see_enough(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &impl Module,
        enough: Value,
        statement: bool,
        again: Option<ir::Block>,
    ) -> Result<(), JitError> {
        let left = self.steps_left(builder);
        let greater = if statement || self.frameless().is_some() {
            IntCC::SignedGreaterThan
        } else {
            IntCC::UnsignedGreaterThan
        };
        let sees = builder.ins().icmp(greater, left, enough);
        let run = builder.create_block();
        let ask = builder.create_block();
        builder.ins().brif(sees, run, &[], ask, &[]);
        self.enter_cold(builder, ask);
        let steps = self.ask_for_steps(builder, module, statement)?;
        let stopped = self.stopped(builder);
        match again {
            None => {
                builder.ins().brif(steps, run, &[], stopped, &[]);
            }
            Some(again) => {
                let usual = builder.ins().iconst(types::I64, ENOUGH as i64);
                let none = builder.ins().iconst(types::I64, 0);
                let more = builder.ins().icmp(IntCC::UnsignedGreaterThan, steps, usual);
                let enough = builder.ins().select(more, usual, none);
                builder
                    .ins()
                    .brif(steps, again, &[enough.into()], stopped, &[]);
            }
        }
        self.enter(builder, run);
        Ok(())
    }

    fn stopped(&self, builder: &mut FunctionBuilder<'_>) -> ir::Block {
        match self.frameless() {
            Some(_) => self.given_up(builder),
            None => cold_block(builder, &self.inline_state().stopped, false),
        }
    }

    /// The caller of a procedure has enough steps when it goes on.
    pub(crate) fn leave_enough_steps(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &impl Module,
    ) -> Result<(), JitError> {
        self.steps_to_register(builder);
        let left = self.steps_left(builder);
        let enough = (builder.ins()).icmp_imm(IntCC::UnsignedGreaterThan, left, ENOUGH as i64);
        let [ask, leave] = [(); 2].map(|()| builder.create_block());
        builder.ins().brif(enough, leave, &[], ask, &[]);
        self.enter_cold(builder, ask);
        self.ask_after(builder, module, leave)?;
        self.enter(builder, leave);
        Ok(())
    }

    /// Go on at `done` with the steps that a frameless procedure left, or at `retry` when it
    /// gave up.
    pub(crate) fn take_steps_back(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &impl Module,
        steps: Value,
        retry: ir::Block,
        done: ir::Block,
    ) -> Result<(), JitError> {
        const { assert!(crate::frameless::GAVE_UP == -1) };
        let one_more = builder.ins().iadd_imm(steps, 1);
        let enough =
            builder
                .ins()
                .icmp_imm(IntCC::UnsignedGreaterThan, one_more, ENOUGH as i64 + 1);
        let [few, ask, usual] = [(); 3].map(|()| builder.create_block());
        builder.ins().brif(enough, usual, &[], few, &[]);
        self.enter_cold(builder, few);
        builder.ins().brif(one_more, ask, &[], retry, &[]);
        self.enter_cold(builder, ask);
        self.set_steps_left(builder, steps);
        self.ask_after(builder, module, done)?;
        self.enter(builder, usual);
        self.set_steps_left(builder, steps);
        builder.ins().jump(done, &[]);
        Ok(())
    }

    /// Ask for more steps and go on at `next`, also with none.
    fn ask_after(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &impl Module,
        next: ir::Block,
    ) -> Result<(), JitError> {
        let (run, at) = match self.frameless() {
            Some(frameless) => (frameless.run, At::AfterFrameless),
            None => (self.run, At::After),
        };
        self.ask(builder, module, run, at)?;
        let status = std::mem::offset_of!(JitRun, current.answer.status) as i32;
        let status = builder.ins().load(types::I32, trusted(), run, status);
        let stopped = self.stopped(builder);
        builder.ins().brif(status, stopped, &[], next, &[]);
        Ok(())
    }

    /// Ask for more steps: their number, or 0 with the reason in [`Answer::status`].
    fn ask_for_steps(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &impl Module,
        statement: bool,
    ) -> Result<Value, JitError> {
        let (run, at) = match self.frameless() {
            Some(frameless) => (frameless.run, At::Frameless),
            None if statement => (self.run, At::Statement),
            None => (self.run, At::Other),
        };
        self.ask(builder, module, run, at)
    }

    fn ask(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &impl Module,
        run: Value,
        at: At,
    ) -> Result<Value, JitError> {
        let left = self.steps_left(builder);
        self.call_out_of_steps(builder, module, run, at, left)?;
        let steps = std::mem::offset_of!(JitRun, current.answer.steps) as i32;
        let steps = builder.ins().load(types::I64, trusted(), run, steps);
        self.set_steps_left(builder, steps);
        Ok(steps)
    }

    /// Have the reason why the run ends here in [`Answer::status`].
    pub(crate) fn stop(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &impl Module,
    ) -> Result<(), JitError> {
        let none = builder.ins().iconst(types::I64, 0);
        self.call_out_of_steps(builder, module, self.run, At::Last, none)
    }

    fn call_out_of_steps(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &impl Module,
        run: Value,
        at: At,
        left: Value,
    ) -> Result<(), JitError> {
        let signature = signature(module);
        #[cfg(not(target_family = "wasm"))]
        let address = self.symbols.bind(
            builder,
            keeping_registers()?,
            || "helper:keeping_registers".into(),
            |name| {
                assert_eq!(name, "helper:keeping_registers");
                keeping_registers().expect("already built")
            },
        );
        // WebAssembly has locals in place of registers.
        #[cfg(target_family = "wasm")]
        let address = self.symbols.helper(builder, helper!(rt_jit_out_of_steps));
        let signature = builder.import_signature(signature);

        let at = builder.ins().iconst(types::I32, i64::from(at as i32));
        let args = [run, at, left];
        let call = builder.ins().call_indirect(signature, address, &args);
        if let Some(frameless) = self.frameless() {
            frameless.calls.borrow_mut().insert(call);
        }
        Ok(())
    }

    /// Why there are no more steps.
    pub(crate) fn status_without_steps(&self, builder: &mut FunctionBuilder<'_>) -> Value {
        let status = std::mem::offset_of!(JitRun, current.answer.status) as i32;
        builder.ins().load(types::I32, trusted(), self.run, status)
    }

    /// The steps the ordinary form of a call has after its frameless form gave up.
    pub(crate) fn steps_after_giving_up(&self, builder: &mut FunctionBuilder<'_>) {
        let kept = std::mem::offset_of!(JitRun, current.answer.kept) as i32;
        let mask = builder.ins().load(types::I64, trusted(), self.run, kept);
        let left = self.steps_left(builder);
        let left = builder.ins().band(left, mask);
        self.set_steps_left(builder, left);
        let all = builder.ins().iconst(types::I64, -1);
        builder.ins().store(trusted(), all, self.run, kept);
    }
}
