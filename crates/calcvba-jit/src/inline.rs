//! Scalar loads, stores, arithmetic and statement boundaries emitted as machine code.
//!
//! [`Plan`] says which variables live in registers. The rest are read and written in the slots
//! of the frame, whose addresses the procedure loads once on entry. An integer or Boolean slot
//! always holds its declared `VARTYPE`, or Empty (all zero) for a cleared temporary, so a load
//! reads the payload alone; [`LowerFunc::settle_writes`] restores that after a helper wrote the
//! slot. A Double temporary can hold another type (`/` answers Null or a class operator's own
//! result), so floating-point loads check the tag.
//!
//! Errors leave through cold blocks that raise the same fault as the shared helpers.

use super::*;
use crate::plain;
use crate::plan::{
    CharTest, ElementKind, FieldAccess, Lane, Plan, Release, char_at, record_element,
};
use calcvba_rt_abi::{EXEC_STEPS_OFFSET, StepBudget};
use cranelift_frontend::Variable;
use std::cell::{Cell, RefCell};

pub(crate) mod currency;
pub(crate) mod places;
pub(crate) mod variants;

const SLOT_SIZE: usize = std::mem::size_of::<Variant>();
pub(crate) const PAYLOAD: i32 = calcvba_automation::abi::PAYLOAD_OFFSET as i32;

/// Where a ByRef scalar parameter's value lives. `payload` is null when the argument is not a
/// cell of the declared type; the helpers then convert it. `header` is the cell's first word,
/// or a scratch word when the argument is bare storage (an array element or a UDT field).
#[derive(Clone, Copy)]
struct Reference {
    payload: Value,
    header: Value,
}

/// Where an array's descriptor puts an element.
struct Element {
    address: Value,
    descriptor: Value,
    data: Value,
    /// The lower bound and the count of each dimension, the last one first.
    bounds: Vec<(Value, Value)>,
}

/// The faults inline code raises itself.
#[derive(Clone, Copy)]
pub(crate) enum InlineFault {
    Overflow,
    /// A Single or Double result past its type, raised with the project's name as its source.
    FloatOverflow,
}

/// Where an array is that compiled code reads or writes itself.
#[derive(Clone, Copy)]
pub(crate) enum ArrayAt<'o> {
    Variable(CalcPlace),
    /// A field, by token, of the class member's own object.
    OwnField(&'o CalcOperand, i32),
}

/// A number in a field of a class member's own object.
#[derive(Clone, Copy)]
struct OwnField {
    lane: Lane,
    /// The address of its cell; in an ordinary body null until first used.
    cell: Variable,
    /// In a frameless body, its value until the member returns.
    value: Option<Variable>,
    written: bool,
}

/// The state of one procedure's inline code while it is lowered.
pub(crate) struct Inline {
    pub(crate) plan: Plan,
    locals: Value,
    temps: Value,
    globals: Value,
    /// The address of the flag set when an object waits for `Class_Terminate`.
    pending: Value,
    references: HashMap<usize, Reference>,
    variables: HashMap<CalcPlace, (Variable, Lane)>,
    /// The slot headers of the Double variables in registers that may carry an observation.
    headers: HashMap<CalcPlace, Variable>,
    /// The numbers in the object's own fields, by token.
    own_fields: HashMap<i32, OwnField>,
    /// The cells of the arrays in its own fields, by token: null until first used.
    own_arrays: HashMap<i32, (Variable, ElementKind)>,
    /// The host's step budget, held in a register between helper calls.
    steps: Variable,
    /// The budget is currently in memory, where a helper can charge it.
    pub(crate) steps_in_memory: Cell<bool>,
    /// Places the current instruction stored itself.
    stored: RefCell<Vec<CalcPlace>>,
    /// The program's entry procedure: the host reads its variables when it returns.
    snapshot: bool,
    /// Cold blocks by `steps_in_memory`. `failure` and `faults` belong to the current block of
    /// a procedure that handles errors, else they are shared until emitted.
    exits: [Cell<Option<ir::Block>>; 2],
    failure: [Cell<Option<ir::Block>>; 2],
    faults: [[Cell<Option<ir::Block>>; 2]; 2],
    /// Where blocks go that get no more steps.
    pub(crate) stopped: Cell<Option<ir::Block>>,
    /// Where blocks go whose steps run out where they cannot ask for more.
    pub(crate) short: Cell<Option<ir::Block>>,
    /// The position of the current block.
    pub(crate) position: Cell<usize>,
    /// Where the next pass of a loop starts.
    pub(crate) loops: RefCell<HashMap<BlockId, ir::Block>>,
    /// Where a frameless body gives up.
    given_up: Cell<Option<ir::Block>>,
    /// Cells on the native stack for operands that are not in a slot, by operand position.
    scratch: [Cell<Option<ir::StackSlot>>; plain::MAX_LIBRARY_ARGUMENTS],
    /// The cell addresses of a library call's arguments.
    addresses: Cell<Option<ir::StackSlot>>,
    /// Set while lowering a procedure's frameless form.
    pub(crate) frameless: Option<crate::frameless::Frameless>,
    pub(crate) texts: Vec<crate::texts::Text>,
    pub(crate) views: Vec<crate::views::View>,
}

/// Accesses to live engine storage never trap and are aligned.
pub(crate) fn trusted() -> ir::MemFlagsData {
    ir::MemFlagsData::trusted()
}

fn slot_offset(index: usize) -> Result<i32, JitError> {
    index
        .checked_mul(SLOT_SIZE)
        .and_then(|offset| i32::try_from(offset).ok())
        .filter(|offset| *offset < i32::MAX - SLOT_SIZE as i32)
        .ok_or_else(|| JitError::unsupported("procedure frame is too large"))
}

/// An indirect call of a named runtime helper.
pub(crate) fn call_address(
    symbols: &Symbols,
    builder: &mut FunctionBuilder<'_>,
    module: &impl Module,
    address: Helper,
    args: &[Value],
    result: Option<ir::Type>,
) -> Option<Value> {
    let mut signature = module.make_signature();
    for arg in args {
        let ty = builder.func.dfg.value_type(*arg);
        signature.params.push(AbiParam::new(ty));
    }
    signature.returns.extend(result.map(AbiParam::new));
    let signature = builder.import_signature(signature);
    let address = symbols.helper(builder, address);
    let call = builder.ins().call_indirect(signature, address, args);
    builder.inst_results(call).first().copied()
}

/// Declare the variables that live in registers, at zero.
#[allow(clippy::type_complexity)]
fn declare_registers(
    builder: &mut FunctionBuilder<'_>,
    plan: &Plan,
) -> (
    HashMap<CalcPlace, (Variable, Lane)>,
    HashMap<CalcPlace, Variable>,
) {
    let mut places: Vec<_> = plan
        .registers
        .iter()
        .map(|(place, lane)| (*place, *lane))
        .collect();
    places.sort_unstable_by_key(|(place, _)| place_addr(*place));
    let mut variables = HashMap::with_capacity(places.len());
    let mut headers = HashMap::with_capacity(plan.observed.len());
    for (place, lane) in places {
        if matches!(place, CalcPlace::Temp(temp) if plan.constants.contains_key(&temp.0)) {
            continue;
        }
        let variable = builder.declare_var(lane.register());
        let zero = zero_of(builder, lane);
        builder.def_var(variable, zero);
        variables.insert(place, (variable, lane));
        if plan.observed.contains(&place) {
            let header = builder.declare_var(types::I64);
            let double = header_of(builder, lane);
            builder.def_var(header, double);
            headers.insert(place, header);
        }
    }
    (variables, headers)
}

impl Inline {
    /// Forget what belongs to the block before.
    pub(crate) fn begin_block(&self, position: usize) {
        self.position.set(position);
        self.steps_in_memory.set(false);
        if self.plan.handles_errors {
            for cell in self.failure.iter().chain(self.faults.iter().flatten()) {
                cell.set(None);
            }
        }
    }

    /// The state of a frameless body: `addresses` stand for the frame it does not have.
    pub(crate) fn frameless(
        builder: &mut FunctionBuilder<'_>,
        plan: Plan,
        [locals, temps, globals, pending]: [Value; 4],
        steps_left: Value,
        views: Vec<crate::views::View>,
        frameless: crate::frameless::Frameless,
    ) -> Self {
        let steps = builder.declare_var(types::I64);
        builder.def_var(steps, steps_left);
        let (variables, headers) = declare_registers(builder, &plan);
        Self {
            own_fields: HashMap::new(),
            own_arrays: HashMap::new(),
            plan,
            locals,
            temps,
            globals,
            pending,
            references: HashMap::new(),
            variables,
            headers,
            steps,
            steps_in_memory: Cell::new(false),
            stored: RefCell::default(),
            snapshot: false,
            exits: Default::default(),
            failure: Default::default(),
            faults: Default::default(),
            stopped: Cell::new(None),
            short: Cell::new(None),
            position: Cell::new(0),
            loops: RefCell::default(),
            given_up: Cell::new(None),
            scratch: Default::default(),
            addresses: Cell::new(None),
            frameless: Some(frameless),
            texts: Vec::new(),
            views,
        }
    }
    pub(crate) fn steps_in_memory(&self) -> bool {
        self.steps_in_memory.get()
    }
    pub(crate) fn set_steps_in_memory(&self, in_memory: bool) {
        self.steps_in_memory.set(in_memory);
    }
}

impl<'a> LowerFunc<'a> {
    /// Load the frame's addresses, the step budget and the parameters kept in registers.
    pub(crate) fn begin_inline(
        &mut self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
    ) -> Result<(), JitError> {
        let pointer = module.target_config().pointer_type();
        let mut plan = Plan::new(self.program, self.func, false);
        let field = |builder: &mut FunctionBuilder<'_>, offset: usize| {
            builder
                .ins()
                .load(pointer, trusted(), self.run, offset as i32)
        };
        let locals = field(builder, std::mem::offset_of!(JitRun, current.locals));
        let temps = field(builder, std::mem::offset_of!(JitRun, current.temps));
        let globals = field(builder, std::mem::offset_of!(JitRun, current.globals));
        let pending = field(builder, std::mem::offset_of!(JitRun, current.pending));
        let steps = builder.declare_var(types::I64);
        let value = builder
            .ins()
            .load(types::I64, trusted(), self.state, steps_offset());
        builder.def_var(steps, value);

        let snapshot = self
            .program
            .entry
            .and_then(|entry| self.program.funcs.get(entry.0))
            .is_some_and(|entry| std::ptr::eq(entry, self.func));
        // The host reads the entry procedure's variables, whatever it was doing.
        if !snapshot {
            plan.texts = crate::texts::Texts::find(self.func);
        }
        let (variables, headers) = declare_registers(builder, &plan);
        let mut texts = Vec::with_capacity(plan.texts.variables.len());
        for (index, local) in plan.texts.variables.iter().enumerate() {
            let offset = slot_offset(self.func.locals.len() + index)?;
            let buffer = builder.ins().iadd_imm(locals, i64::from(offset));
            texts.push(crate::texts::Text::declare(builder, *local, buffer));
        }
        let views = crate::views::find(self.program, self.func)
            .iter()
            .map(|viewed| crate::views::View::declare(builder, pointer, viewed))
            .collect();
        let mut own_fields = HashMap::with_capacity(plan.own_fields.len());
        for (token, (lane, written)) in &plan.own_fields {
            let cell = builder.declare_var(pointer);
            let unknown = builder.ins().iconst(pointer, 0);
            builder.def_var(cell, unknown);
            let field = OwnField {
                lane: *lane,
                cell,
                value: None,
                written: *written,
            };
            own_fields.insert(*token, field);
        }
        let mut own_arrays = HashMap::with_capacity(plan.own_arrays.len());
        for (token, kind) in &plan.own_arrays {
            let cell = builder.declare_var(pointer);
            let unknown = builder.ins().iconst(pointer, 0);
            builder.def_var(cell, unknown);
            own_arrays.insert(*token, (cell, *kind));
        }
        self.inline = Some(Inline {
            own_fields,
            own_arrays,
            plan,
            locals,
            temps,
            globals,
            pending,
            references: HashMap::new(),
            variables,
            headers,
            steps,
            steps_in_memory: Cell::new(false),
            stored: RefCell::default(),
            snapshot,
            exits: Default::default(),
            failure: Default::default(),
            faults: Default::default(),
            stopped: Cell::new(None),
            short: Cell::new(None),
            position: Cell::new(0),
            loops: RefCell::default(),
            given_up: Cell::new(None),
            scratch: Default::default(),
            addresses: Cell::new(None),
            frameless: None,
            texts,
            views,
        });

        for (index, local) in self
            .func
            .locals
            .iter()
            .enumerate()
            .take(self.func.param_count)
        {
            let array = match &local.ty {
                CalcTy::Array(element, _) => element_vartype(element),
                CalcTy::Str if local.param.as_ref().is_some_and(|info| info.by_ref) => {
                    Some(VarType::String as u16)
                }
                CalcTy::Record(_) if local.param.as_ref().is_some_and(|info| info.by_ref) => {
                    Some(VarType::Record as u16)
                }
                _ => None,
            };
            let scalar = Lane::of(&local.ty);
            let Some(vartype) = scalar.map(Lane::vartype).or(array) else {
                continue;
            };
            let place = CalcPlace::Local(calcvba_ir::LocalId(index));
            if local.param.as_ref().is_some_and(|info| info.by_ref) {
                let header = builder.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    16,
                    3,
                ));
                let out = builder.ins().stack_addr(pointer, header, 0);
                let index_value = builder.ins().iconst(types::I32, index as i64);
                let vartype = builder.ins().iconst(types::I32, i64::from(vartype));
                let payload = call_address(
                    self.symbols,
                    builder,
                    module,
                    helper!(helpers::rt_jit_reference),
                    &[self.run, index_value, vartype, out],
                    Some(pointer),
                )
                .expect("reference address");
                let header = builder.ins().stack_load(pointer, header, 0);
                self.inline
                    .as_mut()
                    .expect("inline state")
                    .references
                    .insert(index, Reference { payload, header });
                continue;
            }
            if let Some(lane) = scalar.filter(|lane| self.is_settled(place, *lane)) {
                self.settle_slot(builder, module, place, lane)?;
            }
            self.reload(builder, place)?;
        }
        Ok(())
    }

    pub(crate) fn inline_state(&self) -> &Inline {
        self.inline.as_ref().expect("inline state")
    }

    fn register(&self, place: CalcPlace) -> Option<(Variable, Lane)> {
        self.inline.as_ref()?.variables.get(&place).copied()
    }

    /// The type compiled code gives a place: the declared one, or a narrower one for a
    /// temporary that can hold nothing else.
    pub(crate) fn place_ty(&self, place: CalcPlace) -> Result<&'a CalcTy, JitError> {
        if let CalcPlace::Temp(temp) = place
            && let Some(ty) = self.refined(temp.0)
        {
            return Ok(ty);
        }
        self.declared_ty(place)
    }

    /// The type the IR gives a place, for checks on the shape of an instruction.
    pub(crate) fn declared_ty(&self, place: CalcPlace) -> Result<&'a CalcTy, JitError> {
        place_ty(self.program, self.func, place)
    }

    fn refined(&self, temp: usize) -> Option<&'static CalcTy> {
        self.inline.as_ref()?.plan.refined.ty(temp)
    }

    /// Whether no path reaches a block.
    pub(crate) fn is_dead(&self, block: BlockId) -> bool {
        self.inline
            .as_ref()
            .is_some_and(|inline| inline.plan.refined.is_dead(block))
    }

    /// Whether the slot of `place` holds its declared `VARTYPE` whenever compiled code reads it.
    fn is_settled(&self, place: CalcPlace, lane: Lane) -> bool {
        lane.is_settled() || self.register(place).is_some()
    }

    /// The slot header of a Double in a register, when it may carry a workbook observation.
    fn header(&self, builder: &mut FunctionBuilder<'_>, place: CalcPlace) -> Option<Value> {
        let header = self.inline.as_ref()?.headers.get(&place).copied()?;
        Some(builder.use_var(header))
    }

    pub(crate) fn in_register(&self, place: CalcPlace) -> bool {
        self.register(place).is_some()
    }

    /// Store the Double result of the current instruction. One that is not finite is left to
    /// the general helper, which does the operation again and raises its error.
    pub(crate) fn emit_finite_or_general(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        value: Value,
    ) -> Result<(), JitError> {
        self.emit_finite_or(builder, module, dst, value, |builder, module| {
            self.emit_general(builder, module, plain::OPERATE)
        })
    }

    /// Store a Double result, or call `general` for one that is not finite.
    pub(crate) fn emit_finite_or<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        dst: CalcPlace,
        value: Value,
        general: impl FnOnce(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<(), JitError> {
        let magnitude = builder.ins().fabs(value);
        let largest = builder.ins().f64const(f64::MAX);
        // False for a NaN too.
        let finite =
            builder
                .ins()
                .fcmp(ir::condcodes::FloatCC::LessThanOrEqual, magnitude, largest);
        if self.frameless().is_some() {
            self.store_scalar(builder, module, dst, Lane::Double, value)?;
            let not = builder
                .ins()
                .icmp_imm(ir::condcodes::IntCC::Equal, finite, 0);
            self.give_up_if(builder, not);
            return Ok(());
        }
        let in_memory = self.inline_state().steps_in_memory.get();
        let [direct, other, next] = self.branches(builder);
        builder.ins().brif(finite, direct, &[], other, &[]);
        self.enter(builder, direct);
        self.store_scalar(builder, module, dst, Lane::Double, value)?;
        builder.ins().jump(next, &[]);
        self.enter_cold(builder, other);
        general(builder, module)?;
        self.settle_slot(builder, module, dst, Lane::Double)?;
        self.reload(builder, dst)?;
        self.rejoin(builder, in_memory, next);
        Ok(())
    }

    /// Go to `good` with a Double that is finite, or run the general helper. `good` stores its
    /// parameter, `result`.
    pub(crate) fn emit_known_or_general(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        value: Value,
        good: ir::Block,
        result: Value,
    ) -> Result<(), JitError> {
        let magnitude = builder.ins().fabs(value);
        let largest = builder.ins().f64const(f64::MAX);
        let finite =
            builder
                .ins()
                .fcmp(ir::condcodes::FloatCC::LessThanOrEqual, magnitude, largest);
        if self.frameless().is_some() {
            let given_up = self.given_up(builder);
            builder
                .ins()
                .brif(finite, good, &[value.into()], given_up, &[]);
            self.enter(builder, good);
            self.store_scalar(builder, module, dst, Lane::Double, result)?;
            return Ok(());
        }
        let in_memory = self.inline_state().steps_in_memory.get();
        let [other, next] = self.branches(builder);
        builder
            .ins()
            .brif(finite, good, &[value.into()], other, &[]);
        self.enter(builder, good);
        self.store_scalar(builder, module, dst, Lane::Double, result)?;
        builder.ins().jump(next, &[]);
        self.enter_cold(builder, other);
        self.emit_general(builder, module, plain::OPERATE)?;
        self.settle_slot(builder, module, dst, Lane::Double)?;
        self.reload(builder, dst)?;
        self.rejoin(builder, in_memory, next);
        Ok(())
    }

    /// Whether [`Self::emit_round`] can convert `src` for `dst`: a Double or Single in a register
    /// or a literal, to an Integer or Long place.
    pub(crate) fn rounds_inline(
        &self,
        dst: CalcPlace,
        lane: Lane,
        src: &CalcOperand,
    ) -> Result<bool, JitError> {
        let known = match src {
            CalcOperand::Use(place) => self.in_register(*place),
            CalcOperand::Const(_) => true,
        };
        Ok(known
            && matches!(lane, Lane::Integer | Lane::Long)
            && matches!(self.operand_lane(src)?, Some(Lane::Double | Lane::Single))
            && self.place_lane(dst)? == Some(lane)
            && !self.is_reference(dst))
    }

    /// Round a Double to an Integer or Long, halves to the even neighbour, and store it. One out
    /// of range is left to `general`, which raises the error.
    pub(crate) fn emit_round<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        dst: CalcPlace,
        lane: Lane,
        src: &CalcOperand,
        general: impl FnOnce(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<(), JitError> {
        let value = if self.operand_lane(src)? == Some(Lane::Single) {
            let single = self.lower_operand_f32(builder, module, src)?;
            builder.ins().fpromote(types::F64, single)
        } else {
            self.lower_operand_f64(builder, module, src)?
        };
        let (whole, fits) = variants::round_to_whole(builder, value, lane);
        self.emit_checked_or(builder, module, dst, lane, whole, fits, general)
    }

    /// Store `value` if `holds`, else run the general helper.
    pub(crate) fn emit_checked_or_general(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        lane: Lane,
        value: Value,
        holds: Value,
    ) -> Result<(), JitError> {
        self.emit_checked_or(
            builder,
            module,
            dst,
            lane,
            value,
            holds,
            |builder, module| self.emit_general(builder, module, plain::OPERATE),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn emit_checked_or<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        dst: CalcPlace,
        lane: Lane,
        value: Value,
        holds: Value,
        general: impl FnOnce(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<(), JitError> {
        if self.frameless().is_some() {
            self.store_scalar(builder, module, dst, lane, value)?;
            let not = builder
                .ins()
                .icmp_imm(ir::condcodes::IntCC::Equal, holds, 0);
            self.give_up_if(builder, not);
            return Ok(());
        }
        let in_memory = self.inline_state().steps_in_memory.get();
        let [direct, other, next] = self.branches(builder);
        builder.ins().brif(holds, direct, &[], other, &[]);
        self.enter(builder, direct);
        self.store_scalar(builder, module, dst, lane, value)?;
        builder.ins().jump(next, &[]);
        self.enter_cold(builder, other);
        general(builder, module)?;
        self.settle_slot(builder, module, dst, lane)?;
        self.reload(builder, dst)?;
        self.rejoin(builder, in_memory, next);
        Ok(())
    }

    /// Bring a register variable up to date from its slot.
    fn reload(&self, builder: &mut FunctionBuilder<'_>, place: CalcPlace) -> Result<(), JitError> {
        if let Some((variable, lane)) = self.register(place) {
            let value = self.load_slot(builder, place, lane)?;
            builder.def_var(variable, value);
            if let Some(header) = self.inline_state().headers.get(&place) {
                let (base, offset) = self.slot_address(place)?;
                let value = builder.ins().load(types::I64, trusted(), base, offset);
                builder.def_var(*header, value);
            }
        }
        Ok(())
    }

    /// The constant an operand is known to hold, in the plan's terms (True is -1).
    pub(crate) fn known(&self, operand: &CalcOperand) -> Option<i64> {
        self.inline.as_ref()?.plan.constant(operand)
    }

    fn slot_address(&self, place: CalcPlace) -> Result<(Value, i32), JitError> {
        if self.frameless().is_some() {
            return Err(JitError::unsupported("a frameless procedure has no slots"));
        }
        let inline = self.inline_state();
        Ok(match place {
            CalcPlace::Local(id) => (inline.locals, slot_offset(id.0)?),
            CalcPlace::Temp(id) => (inline.temps, slot_offset(id.0)?),
            CalcPlace::Global(id) => (inline.globals, slot_offset(id.0)?),
        })
    }

    /// The lane inline code may access `place` in.
    pub(crate) fn place_lane(&self, place: CalcPlace) -> Result<Option<Lane>, JitError> {
        let reference = matches!(place, CalcPlace::Temp(temp)
            if self.inline_state().plan.references.contains(&temp.0));
        let ty = self.place_ty(place)?;
        Ok(if reference { None } else { Lane::of(ty) })
    }

    /// Whether a temporary holds a reference (`MakeRef`) instead of a value.
    pub(crate) fn names_a_variable(&self, temp: calcvba_ir::TempId) -> bool {
        self.inline_state().plan.references.contains(&temp.0)
    }

    /// Whether `place` is a ByRef parameter, whose slot may only name another one.
    pub(crate) fn is_reference(&self, place: CalcPlace) -> bool {
        if self.frameless().is_some() {
            return false;
        }
        matches!(place, CalcPlace::Local(id)
            if self.func.locals[id.0].param.as_ref().is_some_and(|info| info.by_ref))
    }

    fn reference(&self, place: CalcPlace) -> Option<Reference> {
        let CalcPlace::Local(id) = place else {
            return None;
        };
        self.inline_state().references.get(&id.0).copied()
    }

    /// The payload and the header a ByRef parameter leads to.
    pub(crate) fn reference_address(&self, place: CalcPlace) -> Option<(Value, Value)> {
        let reference = self.reference(place)?;
        Some((reference.payload, reference.header))
    }

    /// Let a frameless body find the array or record it was given at `address`.
    pub(crate) fn take_reference(&mut self, index: usize, address: Value) {
        if let Some(inline) = &mut self.inline {
            let reference = Reference {
                payload: address,
                header: address,
            };
            inline.references.insert(index, reference);
        }
    }

    /// The address of a variable's slot.
    pub(crate) fn cell_address(
        &self,
        builder: &mut FunctionBuilder<'_>,
        place: CalcPlace,
    ) -> Result<Value, JitError> {
        let (base, offset) = self.slot_address(place)?;
        Ok(builder.ins().iadd_imm(base, i64::from(offset)))
    }

    /// Where an access goes that needs a helper, and where it continues. A frameless body gives
    /// up instead.
    fn ways_on(&self, builder: &mut FunctionBuilder<'_>) -> [ir::Block; 2] {
        let [other, next] = self.branches(builder);
        if self.frameless().is_some() {
            return [self.given_up(builder), next];
        }
        [other, next]
    }

    pub(crate) fn load_payload(
        &self,
        builder: &mut FunctionBuilder<'_>,
        lane: Lane,
        base: Value,
        offset: i32,
    ) -> Value {
        match lane {
            Lane::Bool => {
                let word = builder.ins().load(types::I16, trusted(), base, offset);
                builder
                    .ins()
                    .icmp_imm(ir::condcodes::IntCC::NotEqual, word, 0)
            }
            Lane::Byte => {
                let byte = builder.ins().load(types::I8, trusted(), base, offset);
                builder.ins().uextend(types::I32, byte)
            }
            Lane::Integer => {
                let word = builder.ins().load(types::I16, trusted(), base, offset);
                builder.ins().sextend(types::I32, word)
            }
            _ => builder.ins().load(lane.register(), trusted(), base, offset),
        }
    }

    fn load_slot(
        &self,
        builder: &mut FunctionBuilder<'_>,
        place: CalcPlace,
        lane: Lane,
    ) -> Result<Value, JitError> {
        let (base, offset) = self.slot_address(place)?;
        Ok(self.load_payload(builder, lane, base, offset + PAYLOAD))
    }

    /// Write a value as bare storage of its type (an array element, a UDT field).
    pub(crate) fn store_payload(
        &self,
        builder: &mut FunctionBuilder<'_>,
        lane: Lane,
        value: Value,
        address: Value,
    ) {
        let stored = match lane {
            Lane::Bool => {
                let word = builder.ins().uextend(types::I16, value);
                builder.ins().ineg(word)
            }
            Lane::Integer => builder.ins().ireduce(types::I16, value),
            Lane::Byte => builder.ins().ireduce(types::I8, value),
            _ => value,
        };
        builder.ins().store(trusted(), stored, address, 0);
    }

    /// Write a whole typed slot of this frame.
    fn store_slot(
        &self,
        builder: &mut FunctionBuilder<'_>,
        place: CalcPlace,
        lane: Lane,
        value: Value,
    ) -> Result<(), JitError> {
        let (base, offset) = self.slot_address(place)?;
        let header = self.header(builder, place);
        self.store_cell(builder, base, offset, lane, value);
        if let Some(header) = header {
            builder.ins().store(trusted(), header, base, offset);
        }
        Ok(())
    }

    /// Write a scalar cell: its `VARTYPE` with clear reserved words, and the payload.
    fn store_cell(
        &self,
        builder: &mut FunctionBuilder<'_>,
        base: Value,
        offset: i32,
        lane: Lane,
        value: Value,
    ) {
        let header = header_of(builder, lane);
        builder.ins().store(trusted(), header, base, offset);
        let payload = match lane {
            Lane::Bool => {
                let value = builder.ins().uextend(types::I64, value);
                let value = builder.ins().ineg(value);
                builder.ins().band_imm(value, 0xFFFF)
            }
            Lane::Integer => {
                let value = builder.ins().band_imm(value, 0xFFFF);
                builder.ins().uextend(types::I64, value)
            }
            Lane::Byte => {
                let value = builder.ins().band_imm(value, 0xFF);
                builder.ins().uextend(types::I64, value)
            }
            Lane::Long => builder.ins().uextend(types::I64, value),
            Lane::Single => {
                let bits = builder
                    .ins()
                    .bitcast(types::I32, ir::MemFlagsData::new(), value);
                builder.ins().uextend(types::I64, bits)
            }
            Lane::LongLong | Lane::Currency | Lane::Double | Lane::Date => value,
        };
        builder
            .ins()
            .store(trusted(), payload, base, offset + PAYLOAD);
    }

    /// Read a typed variable, in its lane's register form. `None` without inline state (the
    /// typed-entry thunks), or for a place of another type.
    pub(crate) fn load_scalar(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &impl Module,
        place: CalcPlace,
    ) -> Result<Option<(Value, Lane)>, JitError> {
        let Some(inline) = &self.inline else {
            return Ok(None);
        };
        let Some(lane) = self.place_lane(place)? else {
            return Ok(None);
        };
        if let CalcPlace::Temp(temp) = place
            && let Some(value) = inline.plan.constants.get(&temp.0)
        {
            let value = inline
                .plan
                .constant(&CalcOperand::Const(value.clone()))
                .expect("integer constant");
            let value = if lane == Lane::Bool { value & 1 } else { value };
            return Ok(Some((builder.ins().iconst(lane.register(), value), lane)));
        }
        if let Some((variable, lane)) = self.register(place) {
            return Ok(Some((builder.use_var(variable), lane)));
        }
        let (cell, offset, direct_load) = if let Some(reference) = self.reference(place) {
            (reference.payload, 0, reference.payload)
        } else {
            let (base, offset) = self.slot_address(place)?;
            if lane.is_settled() {
                let value = self.load_payload(builder, lane, base, offset + PAYLOAD);
                return Ok(Some((value, lane)));
            }
            let vartype = builder.ins().load(types::I16, trusted(), base, offset);
            let typed = builder.ins().icmp_imm(
                ir::condcodes::IntCC::Equal,
                vartype,
                i64::from(lane.vartype()),
            );
            (base, offset + PAYLOAD, typed)
        };
        let [direct, convert, next] = self.branches(builder);
        builder.append_block_param(next, lane.register());
        builder.ins().brif(direct_load, direct, &[], convert, &[]);
        self.enter(builder, direct);
        let value = self.load_payload(builder, lane, cell, offset);
        builder.ins().jump(next, &[value.into()]);
        self.enter_cold(builder, convert);
        let (area, index) = place_addr(place);
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, i64::from(index));
        let args = [self.run, area, index];
        let (address, ty) = match lane {
            Lane::Bool => (helper!(helpers::rt_jit_load_bool), types::I32),
            Lane::Byte | Lane::Integer | Lane::Long => {
                (helper!(helpers::rt_jit_load_i32), types::I32)
            }
            Lane::LongLong | Lane::Currency => (helper!(helpers::rt_jit_load_i64), types::I64),
            Lane::Single => (helper!(helpers::rt_jit_load_f32), types::F32),
            Lane::Double | Lane::Date => (helper!(helpers::rt_jit_load_f64), types::F64),
        };
        let mut value = call_address(self.symbols, builder, module, address, &args, Some(ty))
            .expect("loaded value");
        if lane == Lane::Bool {
            value = builder
                .ins()
                .icmp_imm(ir::condcodes::IntCC::NotEqual, value, 0);
        }
        builder.ins().jump(next, &[value.into()]);
        self.enter(builder, next);
        Ok(Some((builder.block_params(next)[0], lane)))
    }

    /// Write a typed variable from its lane's register form. False without inline state, or for
    /// a place of another type: the caller then uses the helper.
    pub(crate) fn store_scalar(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        place: CalcPlace,
        lane: Lane,
        value: Value,
    ) -> Result<bool, JitError> {
        let Some(inline) = &self.inline else {
            return Ok(false);
        };
        if self.place_lane(place)? != Some(lane) {
            return Ok(false);
        }
        inline.stored.borrow_mut().push(place);
        if let Some((variable, _)) = self.register(place) {
            builder.def_var(variable, value);
            if let Some(header) = inline.headers.get(&place) {
                let double = header_of(builder, lane);
                builder.def_var(*header, double);
            }
            return Ok(true);
        }
        let Some(reference) = self.reference(place) else {
            self.store_slot(builder, place, lane, value)?;
            return Ok(true);
        };
        let [direct, convert, next] = self.branches(builder);
        builder
            .ins()
            .brif(reference.payload, direct, &[], convert, &[]);
        self.enter(builder, direct);
        let header = builder.ins().iconst(types::I64, i64::from(lane.vartype()));
        builder.ins().store(trusted(), header, reference.header, 0);
        self.store_payload(builder, lane, value, reference.payload);
        builder.ins().jump(next, &[]);
        self.enter_cold(builder, convert);
        let (area, index) = place_addr(place);
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, i64::from(index));
        let value = if lane == Lane::Bool {
            builder.ins().uextend(types::I32, value)
        } else {
            value
        };
        let address = match lane {
            Lane::Bool => helper!(helpers::rt_jit_store_bool),
            Lane::Byte => helper!(helpers::rt_jit_store_u8),
            Lane::Integer => helper!(helpers::rt_jit_store_i16),
            Lane::Long => helper!(helpers::rt_jit_store_i32),
            Lane::LongLong => helper!(helpers::rt_jit_store_i64),
            Lane::Single => helper!(helpers::rt_jit_store_f32),
            Lane::Double => helper!(helpers::rt_jit_store_f64),
            Lane::Currency => helper!(helpers::rt_jit_store_currency_i64),
            Lane::Date => helper!(helpers::rt_jit_store_date_f64),
        };
        let status = call_address(
            self.symbols,
            builder,
            module,
            address,
            &[self.run, area, index, value],
            Some(types::I32),
        )
        .expect("store status");
        self.return_if_not_ok(builder, status);
        builder.ins().jump(next, &[]);
        self.enter(builder, next);
        Ok(true)
    }

    /// Give a Double just stored in `dst` the slot header of the cell it came from.
    fn set_header(
        &self,
        builder: &mut FunctionBuilder<'_>,
        dst: CalcPlace,
        header: Value,
    ) -> Result<(), JitError> {
        if let Some(to) = self.inline_state().headers.get(&dst) {
            builder.def_var(*to, header);
        } else if self.register(dst).is_none() {
            let (to, offset) = self.slot_address(dst)?;
            builder.ins().store(trusted(), header, to, offset);
        }
        Ok(())
    }

    /// Copy one Double variable to another with the slot header, which may carry a workbook
    /// observation. False when a helper has to do it.
    pub(crate) fn copy_double(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        src: CalcPlace,
    ) -> Result<bool, JitError> {
        let Some(inline) = &self.inline else {
            return Ok(false);
        };
        if self.is_reference(dst) || self.is_reference(src) {
            return Ok(false);
        }
        if let Some((from, _)) = self.register(src) {
            let value = builder.use_var(from);
            let header = self.header(builder, src);
            self.store_scalar(builder, module, dst, Lane::Double, value)?;
            if let Some(header) = header {
                self.set_header(builder, dst, header)?;
            }
            return Ok(true);
        }
        if self.register(dst).is_some() {
            // The slot may hold anything a helper can convert.
            self.emit_general(builder, module, plain::STORE)?;
            return Ok(true);
        }
        let (from, from_offset) = self.slot_address(src)?;
        let (to, to_offset) = self.slot_address(dst)?;
        let header = builder.ins().load(types::I64, trusted(), from, from_offset);
        let vartype = builder.ins().ireduce(types::I16, header);
        let typed = builder.ins().icmp_imm(
            ir::condcodes::IntCC::Equal,
            vartype,
            i64::from(Lane::Double.vartype()),
        );
        let in_memory = inline.steps_in_memory.get();
        let [direct, convert, next] = self.branches(builder);
        builder.ins().brif(typed, direct, &[], convert, &[]);
        self.enter_cold(builder, convert);
        self.emit_store_variant(builder, module, dst, &CalcOperand::Use(src))?;
        if !in_memory {
            self.steps_to_register(builder);
        }
        builder.ins().jump(next, &[]);
        self.enter(builder, direct);
        inline.steps_in_memory.set(in_memory);
        let value = builder
            .ins()
            .load(types::I64, trusted(), from, from_offset + PAYLOAD);
        builder.ins().store(trusted(), header, to, to_offset);
        builder
            .ins()
            .store(trusted(), value, to, to_offset + PAYLOAD);
        builder.ins().jump(next, &[]);
        self.enter(builder, next);
        inline.stored.borrow_mut().push(dst);
        Ok(true)
    }

    /// A register variable as an operand the helpers take by value; other variables are read
    /// from their slots.
    pub(crate) fn register_operand(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module_place: CalcPlace,
    ) -> Result<Option<(i32, Value)>, JitError> {
        let Some(inline) = &self.inline else {
            return Ok(None);
        };
        let constant = match module_place {
            CalcPlace::Temp(temp) => inline.plan.constants.get(&temp.0),
            _ => None,
        };
        let (value, lane) = if let Some(constant) = constant {
            let lane = inline.plan.registers[&module_place];
            let value = inline
                .plan
                .constant(&CalcOperand::Const(constant.clone()))
                .expect("integer constant");
            let value = if lane == Lane::Bool { value & 1 } else { value };
            return Ok(Some((
                operand_kind(lane),
                builder.ins().iconst(types::I64, value),
            )));
        } else if let Some((variable, lane)) = self.register(module_place) {
            (builder.use_var(variable), lane)
        } else {
            return Ok(None);
        };
        if lane == Lane::Byte || !lane.is_settled() {
            // There is no by-value operand of these types: read it from the slot.
            self.store_slot(builder, module_place, lane, value)?;
            return Ok(None);
        }
        let value = match lane {
            Lane::Bool => builder.ins().uextend(types::I64, value),
            Lane::LongLong => value,
            _ => builder.ins().sextend(types::I64, value),
        };
        Ok(Some((operand_kind(lane), value)))
    }

    /// Before an instruction that a helper may finish without assigning its result, give the
    /// result's slot the variable's current value.
    pub(crate) fn begin_inst(
        &self,
        builder: &mut FunctionBuilder<'_>,
        inst: &CalcInst,
    ) -> Result<(), JitError> {
        let Some(inline) = &self.inline else {
            return Ok(());
        };
        inline.stored.borrow_mut().clear();
        if inline.frameless.is_some() {
            return Ok(());
        }
        if matches!(
            inst,
            CalcInst::CallProc { .. }
                | CalcInst::CallProcRef { .. }
                | CalcInst::CallExtern { .. }
                | CalcInst::CallNative { .. }
                | CalcInst::CallByName { .. }
                | CalcInst::ComCallEarly { .. }
                | CalcInst::ComCallLate { .. }
                | CalcInst::ForEachNext { .. }
                | CalcInst::WithEventsGet { .. }
                | CalcInst::WithEventsSet { .. }
                | CalcInst::WithEventsClearOwner { .. }
                | CalcInst::WithEventsFirstOwner { .. }
                | CalcInst::WithEventsNextOwner { .. }
                | CalcInst::ErrFieldGet { .. }
        ) {
            for place in calcvba_ir::analysis::written_places(inst) {
                if let Some((variable, lane)) = self.register(place) {
                    let value = builder.use_var(variable);
                    self.store_slot(builder, place, lane, value)?;
                }
            }
        }
        Ok(())
    }

    /// Whether `inst` only computes a temporary the plan already knows.
    pub(crate) fn is_known_constant(&self, inst: &CalcInst) -> bool {
        self.inline.as_ref().is_some_and(|inline| {
            matches!(calcvba_ir::analysis::written_places(inst)[..],
                [CalcPlace::Temp(temp)] if inline.plan.constants.contains_key(&temp.0))
        })
    }

    /// After an instruction, bring what helpers wrote back to the declared types and into the
    /// registers.
    pub(crate) fn settle_writes(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        inst: &CalcInst,
    ) -> Result<(), JitError> {
        let Some(inline) = self
            .inline
            .as_ref()
            .filter(|inline| inline.frameless.is_none())
        else {
            return Ok(());
        };
        for place in calcvba_ir::analysis::written_places(inst) {
            if inline.stored.borrow().contains(&place) || self.is_reference(place) {
                continue;
            }
            let Some(lane) = self
                .place_lane(place)?
                .filter(|lane| self.is_settled(place, *lane))
            else {
                continue;
            };
            self.settle_slot(builder, module, place, lane)?;
            self.reload(builder, place)?;
        }
        Ok(())
    }

    /// Bring a call's result into its place, unless the call's own code did.
    pub(crate) fn settle_call_result(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
    ) -> Result<(), JitError> {
        if self.inline_state().stored.borrow().contains(&dst) || self.is_reference(dst) {
            return Ok(());
        }
        if let Some(lane) = self.place_lane(dst)?
            && self.is_settled(dst, lane)
        {
            self.settle_slot(builder, module, dst, lane)?;
        }
        self.reload(builder, dst)
    }

    pub(crate) fn mark_stored(&self, place: CalcPlace) {
        self.inline_state().stored.borrow_mut().push(place);
    }

    pub(crate) fn forget_stored(&self) {
        self.inline_state().stored.borrow_mut().clear();
    }

    /// Convert a slot that does not hold its declared `VARTYPE`.
    fn settle_slot(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        place: CalcPlace,
        lane: Lane,
    ) -> Result<(), JitError> {
        let (base, offset) = self.slot_address(place)?;
        let vartype = builder.ins().load(types::I16, trusted(), base, offset);
        let typed = builder.ins().icmp_imm(
            ir::condcodes::IntCC::Equal,
            vartype,
            i64::from(lane.vartype()),
        );
        let next = builder.create_block();
        let convert = builder.create_block();
        builder.ins().brif(typed, next, &[], convert, &[]);
        self.enter_cold(builder, convert);
        let slot = builder.ins().iadd_imm(base, i64::from(offset));
        let vartype = builder.ins().iconst(types::I32, i64::from(lane.vartype()));
        call_address(
            self.symbols,
            builder,
            module,
            helper!(helpers::rt_jit_settle_slot),
            &[slot, vartype],
            None,
        );
        builder.ins().jump(next, &[]);
        self.enter(builder, next);
        Ok(())
    }

    // ── Integer arithmetic ──────────────────────────────────────────────────────────────

    /// Checked integer arithmetic on operands in register form (32 bits, 64 for LongLong).
    /// `divisor` is the right operand when it is known.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn emit_integer(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        lane: Lane,
        op: ArithOp,
        lhs: Value,
        rhs: Value,
        divisor: Option<i64>,
    ) -> Result<(), JitError> {
        let value = match (lane, op) {
            (Lane::Long | Lane::LongLong, ArithOp::Add | ArithOp::Sub | ArithOp::Mul) => {
                let (value, overflow) = match op {
                    ArithOp::Add => builder.ins().sadd_overflow(lhs, rhs),
                    ArithOp::Sub => builder.ins().ssub_overflow(lhs, rhs),
                    _ => builder.ins().smul_overflow(lhs, rhs),
                };
                self.fault_if(builder, overflow, InlineFault::Overflow);
                value
            }
            (Lane::Byte | Lane::Integer, ArithOp::Add | ArithOp::Sub | ArithOp::Mul) => {
                // Two 32-bit operands cannot overflow 64 bits.
                let lhs = builder.ins().sextend(types::I64, lhs);
                let rhs = builder.ins().sextend(types::I64, rhs);
                let value = match op {
                    ArithOp::Add => builder.ins().iadd(lhs, rhs),
                    ArithOp::Sub => builder.ins().isub(lhs, rhs),
                    _ => builder.ins().imul(lhs, rhs),
                };
                let (above_low, span) = if lane == Lane::Byte {
                    (value, 0xFF)
                } else {
                    (builder.ins().iadd_imm(value, 0x8000), 0xFFFF)
                };
                let outside = builder.ins().icmp_imm(
                    ir::condcodes::IntCC::UnsignedGreaterThan,
                    above_low,
                    span,
                );
                self.fault_if(builder, outside, InlineFault::Overflow);
                builder.ins().ireduce(types::I32, value)
            }
            (_, ArithOp::IntDiv | ArithOp::Mod) => {
                self.emit_division(builder, module, lane, op, lhs, rhs, divisor)
            }
            _ => {
                return Err(JitError::Compile(format!(
                    "integer arithmetic on {lane:?} operands"
                )));
            }
        };
        if !self.store_scalar(builder, module, dst, lane, value)? {
            return Err(JitError::Compile(format!(
                "integer result for {dst:?} is not {lane:?}"
            )));
        }
        Ok(())
    }

    /// `\` and `Mod`. The machine instruction cannot take 0 or -1 (the smallest value divided
    /// by -1 overflows), so those go through the shared runtime function.
    #[allow(clippy::too_many_arguments)]
    fn emit_division(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        lane: Lane,
        op: ArithOp,
        lhs: Value,
        rhs: Value,
        divisor: Option<i64>,
    ) -> Value {
        let divide = |builder: &mut FunctionBuilder<'_>| match op {
            ArithOp::IntDiv => builder.ins().sdiv(lhs, rhs),
            _ => builder.ins().srem(lhs, rhs),
        };
        if divisor.is_some_and(|value| value != 0 && value != -1) {
            return divide(builder);
        }
        let ty = lane.register();
        let [usual, special, next] = self.branches(builder);
        builder.append_block_param(next, ty);
        let above = builder.ins().iadd_imm(rhs, 1);
        let is_special = builder
            .ins()
            .icmp_imm(ir::condcodes::IntCC::UnsignedLessThan, above, 2);
        builder.ins().brif(is_special, special, &[], usual, &[]);
        self.enter(builder, usual);
        let value = divide(builder);
        builder.ins().jump(next, &[value.into()]);
        self.enter_cold(builder, special);
        let out =
            builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
        let zero = builder.ins().iconst(types::I64, 0);
        builder.ins().stack_store(zero, out, 0);
        let pointer = builder
            .ins()
            .stack_addr(module.target_config().pointer_type(), out, 0);
        let address = match (lane, op) {
            (Lane::LongLong, ArithOp::IntDiv) => helper!(rt_div_i64),
            (Lane::LongLong, _) => helper!(rt_rem_i64),
            (_, ArithOp::IntDiv) => helper!(rt_div_i32),
            _ => helper!(rt_rem_i32),
        };
        let status = call_address(
            self.symbols,
            builder,
            module,
            address,
            &[self.state, lhs, rhs, pointer],
            Some(types::I32),
        )
        .expect("division status");
        self.return_if_not_ok(builder, status);
        let value = builder.ins().stack_load(ty, out, 0);
        builder.ins().jump(next, &[value.into()]);
        self.enter(builder, next);
        builder.block_params(next)[0]
    }

    /// `\` and `Mod` on Byte or Integer operands: a divisor of 0 or -1 takes the shared helper,
    /// which knows the narrow type's bounds.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn emit_narrow_division<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        dst: CalcPlace,
        lane: Lane,
        op: ArithOp,
        (lhs, rhs): (Value, Value),
        through_helper: impl Fn(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<(), JitError> {
        let in_memory = self.inline_state().steps_in_memory.get();
        let [usual, special, next] = self.branches(builder);
        let above = builder.ins().iadd_imm(rhs, 1);
        let is_special = builder
            .ins()
            .icmp_imm(ir::condcodes::IntCC::UnsignedLessThan, above, 2);
        builder.ins().brif(is_special, special, &[], usual, &[]);
        self.enter_cold(builder, special);
        through_helper(builder, module)?;
        if !self.is_reference(dst) {
            self.settle_slot(builder, module, dst, lane)?;
        }
        if let Some((variable, lane)) = self.register(dst) {
            let value = self.load_slot(builder, dst, lane)?;
            builder.def_var(variable, value);
        }
        if !in_memory {
            self.steps_to_register(builder);
        }
        builder.ins().jump(next, &[]);
        self.enter(builder, usual);
        self.inline_state().steps_in_memory.set(in_memory);
        self.emit_integer(builder, module, dst, lane, op, lhs, rhs, Some(1))?;
        builder.ins().jump(next, &[]);
        self.enter(builder, next);
        Ok(())
    }

    // ── Array elements ──────────────────────────────────────────────────────────────────

    /// What an array inline code may index holds, if `array` is one. A Variant may hold an
    /// array of Variants, or anything else.
    fn element_kind(&self, array: ArrayAt<'_>) -> Result<Option<ElementKind>, JitError> {
        let place = match array {
            ArrayAt::Variable(place) => place,
            ArrayAt::OwnField(object, field) => {
                let own = self.inline.as_ref().and_then(|inline| {
                    crate::refine::own_field(self.program, self.func, object, field)?;
                    inline.own_arrays.get(&field)
                });
                return Ok(own.map(|(_, kind)| *kind));
            }
        };
        if self.inline.is_none()
            || matches!(place, CalcPlace::Temp(_))
            || (self.is_reference(place) && self.reference(place).is_none())
        {
            return Ok(None);
        }
        Ok(match self.place_ty(place)? {
            CalcTy::Variant if !self.is_reference(place) => Some(ElementKind::Variant),
            CalcTy::Array(element, _) => ElementKind::of(element),
            _ => None,
        })
    }

    /// The address of an array's element, by one subscript for each dimension. Control goes to
    /// `other` for anything else: an array not allocated or of another shape, or a subscript
    /// outside its bounds.
    fn emit_element_address(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        array: ArrayAt<'_>,
        shape: (u16, u32),
        subscripts: &[Value],
        other: ir::Block,
    ) -> Result<Value, JitError> {
        let view = match array {
            ArrayAt::Variable(place) => self.view(place, None, subscripts.len()),
            ArrayAt::OwnField(..) => None,
        };
        let Some(view) = view else {
            let element =
                self.emit_described_element(builder, module, array, shape, subscripts, other)?;
            return Ok(element.address);
        };
        self.emit_viewed_element(
            builder,
            module,
            view,
            shape.1,
            subscripts,
            |builder, module| {
                self.emit_described_element(builder, module, array, shape, subscripts, other)
            },
        )
    }

    /// The address of an element of an array that `view` keeps in registers, or that `describe`
    /// finds when they hold nothing.
    fn emit_viewed_element<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        view: &crate::views::View,
        size: u32,
        subscripts: &[Value],
        describe: impl FnOnce(&mut FunctionBuilder<'_>, &mut M) -> Result<Element, JitError>,
    ) -> Result<Value, JitError> {
        let pointer = module.target_config().pointer_type();
        let [unknown, found] = self.branches(builder);
        let address = builder.append_block_param(found, pointer);
        let bounds = view.bounds(builder);
        let position = self.emit_position(builder, pointer, &bounds, subscripts, unknown)?;
        let data = view.data(builder);
        let distance = builder.ins().imul_imm(position, i64::from(size));
        let known = builder.ins().iadd(data, distance);
        builder.ins().jump(found, &[known.into()]);
        self.enter_cold(builder, unknown);
        let element = describe(builder, module)?;
        view.keep(builder, element.data, &element.bounds);
        builder.ins().jump(found, &[element.address.into()]);
        self.enter(builder, found);
        Ok(address)
    }

    /// The number of elements before the one at `subscripts`, inside `bounds`. These name the
    /// last dimension first, and the elements of the first one lie next to each other: from the
    /// last to the first, step over the smaller dimensions.
    fn emit_position(
        &self,
        builder: &mut FunctionBuilder<'_>,
        pointer: ir::Type,
        bounds: &[(Value, Value)],
        subscripts: &[Value],
        other: ir::Block,
    ) -> Result<Value, JitError> {
        let widen = |builder: &mut FunctionBuilder<'_>, value: Value| {
            if pointer == types::I32 {
                value
            } else {
                builder.ins().uextend(pointer, value)
            }
        };
        let mut position = None;
        for (&(lower, count), &subscript) in bounds.iter().zip(subscripts.iter().rev()) {
            // The last subscript is itself a Long, so one below the lower bound wraps past
            // `count`.
            let offset = builder.ins().isub(subscript, lower);
            let inside = builder
                .ins()
                .icmp(ir::condcodes::IntCC::UnsignedLessThan, offset, count);
            let [next] = self.branches(builder);
            builder.ins().brif(inside, next, &[], other, &[]);
            self.enter(builder, next);
            let offset = widen(builder, offset);
            position = Some(match position {
                None => offset,
                Some(outer) => {
                    let count = widen(builder, count);
                    let outer = builder.ins().imul(outer, count);
                    builder.ins().iadd(outer, offset)
                }
            });
        }
        position.ok_or_else(|| JitError::Compile("an element has a subscript".into()))
    }

    /// The same from the array's descriptor.
    fn emit_described_element(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        array: ArrayAt<'_>,
        (vartype, size): (u16, u32),
        subscripts: &[Value],
        other: ir::Block,
    ) -> Result<Element, JitError> {
        use calcvba_automation::abi::VT_ARRAY;
        let require = |builder: &mut FunctionBuilder<'_>, condition: Value| {
            let next = builder.create_block();
            builder.ins().brif(condition, next, &[], other, &[]);
            self.enter(builder, next);
        };
        let reference = match array {
            ArrayAt::Variable(place) => self.reference(place),
            ArrayAt::OwnField(..) => None,
        };
        let (cell, offset) = if let Some(reference) = reference {
            require(builder, reference.payload);
            (reference.payload, 0)
        } else {
            let (base, offset) = match array {
                ArrayAt::Variable(place) => self.slot_address(place)?,
                ArrayAt::OwnField(object, field) => {
                    let missing = || JitError::Compile("an array field has a cell".into());
                    let own = self.inline_state().own_arrays.get(&field);
                    let (variable, _) = *own.ok_or_else(missing)?;
                    let find = helper!(plain::rt_jit_array_field_cell);
                    let cell = self
                        .find_own_cell(builder, module, object, field, variable, find)?
                        .ok_or_else(missing)?;
                    require(builder, cell);
                    (cell, 0)
                }
            };
            let held = builder.ins().load(types::I16, trusted(), base, offset);
            let typed = builder.ins().icmp_imm(
                ir::condcodes::IntCC::Equal,
                held,
                i64::from(VT_ARRAY | vartype),
            );
            require(builder, typed);
            (base, offset + PAYLOAD)
        };
        self.emit_element_in(builder, module, (cell, offset), size, subscripts, other)
    }

    /// The same for the array whose descriptor the pointer at `slot` names.
    fn emit_element_in(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        slot: (Value, i32),
        size: u32,
        subscripts: &[Value],
        other: ir::Block,
    ) -> Result<Element, JitError> {
        use calcvba_automation::safe_array::layout;
        let pointer = module.target_config().pointer_type();
        let require = |builder: &mut FunctionBuilder<'_>, condition: Value| {
            let next = builder.create_block();
            builder.ins().brif(condition, next, &[], other, &[]);
            self.enter(builder, next);
        };
        let descriptor = builder.ins().load(pointer, trusted(), slot.0, slot.1);
        require(builder, descriptor);
        let field = |offset: usize| offset as i32;
        let rank = builder
            .ins()
            .load(types::I16, trusted(), descriptor, field(layout::DIMENSIONS));
        let same =
            builder
                .ins()
                .icmp_imm(ir::condcodes::IntCC::Equal, rank, subscripts.len() as i64);
        require(builder, same);
        let mut bounds = Vec::with_capacity(subscripts.len());
        for entry in 0..subscripts.len() {
            let mut bound = |offset: usize| {
                let offset = field(offset + entry * layout::BOUND_SIZE);
                builder
                    .ins()
                    .load(types::I32, trusted(), descriptor, offset)
            };
            bounds.push((bound(layout::LOWER_BOUND), bound(layout::COUNT)));
        }
        let position = self.emit_position(builder, pointer, &bounds, subscripts, other)?;
        let data = builder
            .ins()
            .load(pointer, trusted(), descriptor, field(layout::DATA));
        let distance = builder.ins().imul_imm(position, i64::from(size));
        Ok(Element {
            address: builder.ins().iadd(data, distance),
            descriptor,
            data,
            bounds,
        })
    }

    /// Read `array(indices)` of a scalar element type into a variable of that type. False when
    /// the helper has to do it all.
    pub(crate) fn emit_element_get<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        dst: CalcPlace,
        array: ArrayAt<'_>,
        indices: &[CalcOperand],
        through_helper: impl Fn(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<bool, JitError> {
        if !indices
            .iter()
            .all(|index| self.can_lower_direct_i32_operand(index))
        {
            return Ok(false);
        }
        let lane = match self.element_kind(array)? {
            Some(ElementKind::Number(lane)) => lane,
            Some(kind) => {
                return self.emit_owning_element_get(
                    builder,
                    module,
                    dst,
                    (array, kind),
                    indices,
                    through_helper,
                );
            }
            None => return Ok(false),
        };
        if self.place_lane(dst)? != Some(lane) || self.is_reference(dst) {
            return Ok(false);
        }
        let subscripts = self.lower_subscripts(builder, module, indices)?;
        let in_memory = self.inline_state().steps_in_memory.get();
        let [other, next] = self.ways_on(builder);
        let size = element_size(lane);
        let address = self.emit_element_address(
            builder,
            module,
            array,
            (lane.vartype(), size),
            &subscripts,
            other,
        )?;
        let value = self.load_payload(builder, lane, address, 0);
        self.store_scalar(builder, module, dst, lane, value)?;
        builder.ins().jump(next, &[]);
        if self.frameless().is_some() {
            self.enter(builder, next);
            return Ok(true);
        }
        self.enter_cold(builder, other);
        through_helper(builder, module)?;
        if self.is_settled(dst, lane) {
            self.settle_slot(builder, module, dst, lane)?;
        }
        self.reload(builder, dst)?;
        self.rejoin(builder, in_memory, next);
        Ok(true)
    }

    /// Write `array(indices)` of a scalar element type. False when the helper has to do it all.
    pub(crate) fn emit_element_set<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        array: ArrayAt<'_>,
        indices: &[CalcOperand],
        value: &CalcOperand,
        through_helper: impl Fn(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<bool, JitError> {
        if !indices
            .iter()
            .all(|index| self.can_lower_direct_i32_operand(index))
        {
            return Ok(false);
        }
        let lane = match self.element_kind(array)? {
            Some(ElementKind::Number(lane)) => lane,
            Some(kind) => {
                return self.emit_owning_element_set(
                    builder,
                    module,
                    (array, kind),
                    indices,
                    value,
                    through_helper,
                );
            }
            None => return Ok(false),
        };
        let CalcOperand::Use(source) = value else {
            return Ok(false);
        };
        if self.place_lane(*source)? != Some(lane) {
            return Ok(false);
        }
        let subscripts = self.lower_subscripts(builder, module, indices)?;
        let (value, _) = self
            .load_scalar(builder, module, *source)?
            .expect("scalar source");
        let in_memory = self.inline_state().steps_in_memory.get();
        let [other, next] = self.ways_on(builder);
        let size = element_size(lane);
        let address = self.emit_element_address(
            builder,
            module,
            array,
            (lane.vartype(), size),
            &subscripts,
            other,
        )?;
        self.keep_for_undo(builder, lane, address)?;
        self.store_payload(builder, lane, value, address);
        builder.ins().jump(next, &[]);
        if self.frameless().is_some() {
            self.enter(builder, next);
            return Ok(true);
        }
        self.enter_cold(builder, other);
        through_helper(builder, module)?;
        self.rejoin(builder, in_memory, next);
        Ok(true)
    }

    fn lower_subscripts(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        indices: &[CalcOperand],
    ) -> Result<Vec<Value>, JitError> {
        indices
            .iter()
            .map(|index| self.lower_operand_i32(builder, module, index))
            .collect()
    }

    /// Copy an element that is a String, Object or Variant into a variable that can hold it.
    fn emit_owning_element_get<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        dst: CalcPlace,
        (array, kind): (ArrayAt<'_>, ElementKind),
        indices: &[CalcOperand],
        through_helper: impl Fn(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<bool, JitError> {
        let out = match (self.place_ty(dst)?, kind) {
            (CalcTy::Object(_), ElementKind::Object) => {
                self.any_cell(builder, &CalcOperand::Use(dst))?
            }
            (CalcTy::Variant, _) | (CalcTy::Str, ElementKind::Text) => {
                self.slot_cell(builder, dst)?
            }
            _ => return Ok(false),
        };
        let Some(out) = out else {
            return Ok(false);
        };
        let subscripts = self.lower_subscripts(builder, module, indices)?;
        let in_memory = self.inline_state().steps_in_memory.get();
        let [other, next] = self.branches(builder);
        let shape = owning_shape(kind);
        let element =
            self.emit_element_address(builder, module, array, shape, &subscripts, other)?;
        if matches!(kind, ElementKind::Text | ElementKind::Object) {
            let address = if kind == ElementKind::Object {
                helper!(plain::rt_jit_object_element_get)
            } else {
                helper!(plain::rt_jit_plain_text_element_get)
            };
            self.emit_plain(builder, module, address, &[element, out], &through_helper)?;
        } else {
            let cells = (element, out);
            self.emit_copy_cell(builder, module, cells, plain::COPY, &through_helper)?;
        }
        builder.ins().jump(next, &[]);
        self.enter_cold(builder, other);
        through_helper(builder, module)?;
        self.rejoin(builder, in_memory, next);
        Ok(true)
    }

    /// Store a value in an element that is a String or a Variant.
    fn emit_owning_element_set<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        (array, kind): (ArrayAt<'_>, ElementKind),
        indices: &[CalcOperand],
        value: &CalcOperand,
        through_helper: impl Fn(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<bool, JitError> {
        // Object stores still need the array's interface checks.
        if kind == ElementKind::Object {
            return Ok(false);
        }
        // The helper also writes an element of a ParamArray to the caller's variable.
        if kind == ElementKind::Variant
            && let ArrayAt::Variable(CalcPlace::Local(id)) = array
            && let Some(param) = &self.func.locals[id.0].param
            && (param.by_ref || param.variadic)
        {
            return Ok(false);
        }
        let Some(source) = self.read_cell(builder, module, value, 0)? else {
            return Ok(false);
        };
        let subscripts = self.lower_subscripts(builder, module, indices)?;
        let in_memory = self.inline_state().steps_in_memory.get();
        let [other, next] = self.branches(builder);
        let shape = owning_shape(kind);
        let element =
            self.emit_element_address(builder, module, array, shape, &subscripts, other)?;
        let how = self.takes(value);
        if kind == ElementKind::Text {
            let take = builder.ins().iconst(types::I32, i64::from(how));
            let address = helper!(plain::rt_jit_plain_text_element_set);
            let args = [source, element, take];
            self.emit_plain(builder, module, address, &args, &through_helper)?;
        } else {
            self.emit_copy_cell(builder, module, (source, element), how, &through_helper)?;
        }
        builder.ins().jump(next, &[]);
        self.enter_cold(builder, other);
        through_helper(builder, module)?;
        self.rejoin(builder, in_memory, next);
        Ok(true)
    }

    /// End a cold arm that called a helper: restore where the budget is and go on in `next`.
    fn rejoin(&self, builder: &mut FunctionBuilder<'_>, in_memory: bool, next: ir::Block) {
        if !in_memory {
            self.steps_to_register(builder);
        }
        builder.ins().jump(next, &[]);
        self.enter(builder, next);
    }

    // ── Values in cells ─────────────────────────────────────────────────────────────────

    /// The address of a variable's slot, unless it is a reference or holds something the plain
    /// helpers never take.
    pub(crate) fn slot_cell(
        &self,
        builder: &mut FunctionBuilder<'_>,
        place: CalcPlace,
    ) -> Result<Option<Value>, JitError> {
        let ty = self.place_ty(place)?;
        let takes =
            Lane::of(ty).is_some() || matches!(ty, CalcTy::Variant | CalcTy::Str | CalcTy::Decimal);
        let named = matches!(place, CalcPlace::Temp(temp)
            if self.inline_state().plan.references.contains(&temp.0));
        if !takes || named || self.is_reference(place) {
            return Ok(None);
        }
        let (base, offset) = self.slot_address(place)?;
        Ok(Some(builder.ins().iadd_imm(base, i64::from(offset))))
    }

    /// As [`Self::slot_cell`], and also the slot of a whole array.
    fn owning_cell(
        &self,
        builder: &mut FunctionBuilder<'_>,
        place: CalcPlace,
    ) -> Result<Option<Value>, JitError> {
        if !matches!(self.place_ty(place)?, CalcTy::Array(..)) || self.is_reference(place) {
            return self.slot_cell(builder, place);
        }
        let (base, offset) = self.slot_address(place)?;
        Ok(Some(builder.ins().iadd_imm(base, i64::from(offset))))
    }

    /// The address of a cell holding an operand's value: its slot, a literal's cell, or a
    /// scratch cell at `position`.
    pub(crate) fn operand_cell(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &impl Module,
        operand: &CalcOperand,
        position: usize,
    ) -> Result<Option<Value>, JitError> {
        let pointer = module.target_config().pointer_type();
        let literal = |builder: &mut FunctionBuilder<'_>, text: Option<&str>| {
            let cell = self.literals.cell(text);
            Ok(Some(self.symbols.bind(
                builder,
                cell as usize,
                || format!("cell:{}", serde_json::json!(text)),
                |name| {
                    let text: Option<String> =
                        serde_json::from_str(name.strip_prefix("cell:").unwrap()).unwrap();
                    self.literals.cell(text.as_deref()) as usize
                },
            )))
        };
        let scalar = match operand {
            CalcOperand::Use(place) => {
                let known = matches!(place, CalcPlace::Temp(temp)
                    if self.inline_state().plan.constants.contains_key(&temp.0));
                if !known && self.register(*place).is_none() {
                    return self.slot_cell(builder, *place);
                }
                self.load_scalar(builder, module, *place)?
            }
            CalcOperand::Const(CalcConst::Str(text)) => return literal(builder, Some(text)),
            CalcOperand::Const(CalcConst::NullStr) => return literal(builder, None),
            CalcOperand::Const(value) => constant_scalar(builder, value),
        };
        let Some((value, lane)) = scalar else {
            return Ok(None);
        };
        let cell = self.scratch_cell(builder, position);
        let cell = builder.ins().stack_addr(pointer, cell, 0);
        self.store_cell(builder, cell, 0, lane, value);
        if let CalcOperand::Use(place) = operand
            && let Some(header) = self.header(builder, *place)
        {
            builder.ins().store(trusted(), header, cell, 0);
        }
        // The second pointer of a record's payload; clear in every other cell.
        let zero = builder.ins().iconst(types::I64, 0);
        builder.ins().store(trusted(), zero, cell, PAYLOAD + 8);
        Ok(Some(cell))
    }

    /// As [`Self::operand_cell`], for a helper that only reads the cell, before it writes its
    /// result: a ByRef String has one too, with the text of the variable it names.
    pub(crate) fn read_cell(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        operand: &CalcOperand,
        position: usize,
    ) -> Result<Option<Value>, JitError> {
        let CalcOperand::Use(place @ CalcPlace::Local(id)) = operand else {
            return self.operand_cell(builder, module, operand, position);
        };
        let Some(Reference { payload, .. }) = self
            .reference(*place)
            .filter(|_| self.func.locals[id.0].ty == CalcTy::Str)
        else {
            return self.operand_cell(builder, module, operand, position);
        };
        let pointer = module.target_config().pointer_type();
        let scratch = self.scratch_cell(builder, position);
        let [named, unknown, next] = self.branches(builder);
        let cell = builder.append_block_param(next, pointer);
        builder.ins().brif(payload, named, &[], unknown, &[]);
        self.enter(builder, named);
        let text = builder.ins().load(pointer, trusted(), payload, 0);
        // The borrowed cell has an eight-byte pointer slot even on wasm32.
        let text = if pointer == types::I32 {
            builder.ins().uextend(types::I64, text)
        } else {
            text
        };
        let borrowed = builder.ins().stack_addr(pointer, scratch, 0);
        let header = builder
            .ins()
            .iconst(types::I64, i64::from(VarType::String as u16));
        builder.ins().store(trusted(), header, borrowed, 0);
        builder.ins().store(trusted(), text, borrowed, PAYLOAD);
        let zero = builder.ins().iconst(types::I64, 0);
        builder.ins().store(trusted(), zero, borrowed, PAYLOAD + 8);
        builder.ins().jump(next, &[borrowed.into()]);
        // What it names is no String variable: the helper sees what is there.
        self.enter_cold(builder, unknown);
        let index = builder.ins().iconst(types::I32, id.0 as i64);
        let address = helper!(helpers::rt_jit_parameter_cell);
        let found = call_address(
            self.symbols,
            builder,
            module,
            address,
            &[self.run, index],
            Some(pointer),
        )
        .ok_or_else(|| JitError::Compile("a parameter has a cell".into()))?;
        builder.ins().jump(next, &[found.into()]);
        self.enter(builder, next);
        Ok(Some(cell))
    }

    fn scratch_cell(&self, builder: &mut FunctionBuilder<'_>, position: usize) -> ir::StackSlot {
        let cell = &self.inline_state().scratch[position];
        cell.get().unwrap_or_else(|| {
            let size = SLOT_SIZE as u32;
            let kind = StackSlotKind::ExplicitSlot;
            let slot = builder.create_sized_stack_slot(StackSlotData::new(kind, size, 3));
            cell.set(Some(slot));
            slot
        })
    }

    /// Run the current instruction in the general runtime helper, which reads its operands from
    /// their slots: objects with default members, references, errors.
    pub(crate) fn emit_general(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        how: u32,
    ) -> Result<(), JitError> {
        let (block, index) = self.at.get();
        let current = &self.func.blocks[block].instrs[index];
        for operand in calcvba_ir::analysis::operands(current) {
            let CalcOperand::Use(place) = operand else {
                continue;
            };
            let ty = self.place_ty(*place)?;
            if !is_m4_4_variant_descriptor_operand_ty(ty) {
                return Err(JitError::unsupported(format!(
                    "the general runtime path does not read {ty:?} at {place:?}"
                )));
            }
            let known = matches!(place, CalcPlace::Temp(temp)
                if self.inline_state().plan.constants.contains_key(&temp.0));
            if (known || self.register(*place).is_some())
                && let Some((value, lane)) = self.load_scalar(builder, module, *place)?
            {
                self.store_slot(builder, *place, lane, value)?;
            }
        }
        // A typed overflow stores its infinity and then raises error 6, so a variable in a
        // register needs what the helper left in its slot on the way to the handler too.
        let written = match current {
            CalcInst::Arith { dst, .. }
            | CalcInst::Div { dst, .. }
            | CalcInst::Pow { dst, .. }
            | CalcInst::Real { dst, .. } => self
                .register(*dst)
                .filter(|(_, lane)| !lane.is_settled())
                .map(|(variable, lane)| (*dst, variable, lane)),
            _ => None,
        };
        if let Some((dst, variable, lane)) = written {
            let value = builder.use_var(variable);
            self.store_slot(builder, dst, lane, value)?;
        }
        self.steps_to_memory(builder);
        let inst = self.instruction_address(builder, current);
        let how = builder.ins().iconst(types::I32, i64::from(how));
        let status = call_address(
            self.symbols,
            builder,
            module,
            helper!(plain::rt_jit_general),
            &[self.state, self.run, inst, how],
            Some(types::I32),
        )
        .expect("general status");
        if let Some((dst, ..)) = written {
            self.reload(builder, dst)?;
        }
        if let CalcInst::Real {
            failed: Some(failed),
            ..
        } = current
        {
            self.reload(builder, *failed)?;
        }
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    /// Raise the error whose number is `number`, unless it is 0.
    pub(crate) fn emit_raise_number(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        number: &CalcOperand,
    ) -> Result<(), JitError> {
        if self.frameless().is_some() {
            // An expression that fails has given up already.
            return Ok(());
        }
        let CalcOperand::Use(place) = number else {
            return Err(JitError::unsupported("an error number in a constant"));
        };
        let Some((value, _)) = self.load_scalar(builder, module, *place)? else {
            return self.emit_general(builder, module, plain::OPERATE);
        };
        let in_memory = self.inline_state().steps_in_memory.get();
        let [raise, next] = self.branches(builder);
        builder.ins().brif(value, raise, &[], next, &[]);
        self.enter_cold(builder, raise);
        self.emit_general(builder, module, plain::OPERATE)?;
        self.rejoin(builder, in_memory, next);
        Ok(())
    }

    /// Call a plain helper and, when it declines, the general one.
    fn emit_plain<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        address: Helper,
        args: &[Value],
        general: impl FnOnce(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<(), JitError> {
        let declined = call_address(
            self.symbols,
            builder,
            module,
            address,
            args,
            Some(types::I32),
        )
        .expect("plain helper status");
        let in_memory = self.inline_state().steps_in_memory.get();
        let [other, next] = self.branches(builder);
        builder.ins().brif(declined, other, &[], next, &[]);
        self.enter_cold(builder, other);
        general(builder, module)?;
        self.rejoin(builder, in_memory, next);
        Ok(())
    }

    /// Call a plain helper that raises the operation's own errors: only `DECLINED` goes on to
    /// the general one.
    fn emit_plain_operation<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        address: Helper,
        args: &[Value],
        general: impl FnOnce(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<(), JitError> {
        let status = call_address(
            self.symbols,
            builder,
            module,
            address,
            args,
            Some(types::I32),
        )
        .expect("plain helper status");
        let in_memory = self.inline_state().steps_in_memory.get();
        let [other, declined, next] = self.branches(builder);
        builder.ins().brif(status, other, &[], next, &[]);
        self.enter_cold(builder, other);
        let is_declined = builder.ins().icmp_imm(
            ir::condcodes::IntCC::Equal,
            status,
            i64::from(plain::DECLINED),
        );
        let failure = self.failure_block(builder);
        builder
            .ins()
            .brif(is_declined, declined, &[], failure, &[status.into()]);
        self.enter_cold(builder, declined);
        general(builder, module)?;
        self.rejoin(builder, in_memory, next);
        Ok(())
    }

    /// The cells of an operator's operands and result, when all have one.
    fn operator_cells<const N: usize>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        operands: [&CalcOperand; N],
    ) -> Result<Option<([Value; N], Value)>, JitError> {
        let Some(out) = self.slot_cell(builder, dst)? else {
            return Ok(None);
        };
        let mut cells = [out; N];
        for (position, operand) in operands.into_iter().enumerate() {
            let Some(cell) = self.read_cell(builder, module, operand, position)? else {
                return Ok(None);
            };
            cells[position] = cell;
        }
        Ok(Some((cells, out)))
    }

    pub(crate) fn emit_variant_compare_slot_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        comparison: (CmpOp, StringCompareMode, calcvba_bundle::ComparisonCoercion),
        operands: BinaryVariantOperands<'_>,
    ) -> Result<(), JitError> {
        let general = |builder: &mut FunctionBuilder<'_>, module: &mut _| {
            self.emit_plain_variant_compare_slot_call(builder, module, dst, comparison, operands)
        };
        let pair = [operands.lhs, operands.rhs];
        if comparison.2 != calcvba_bundle::ComparisonCoercion::String
            && self.emit_number_compare(builder, module, dst, comparison.0, pair, general)?
        {
            return Ok(());
        }
        general(builder, module)
    }

    fn emit_plain_variant_compare_slot_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        comparison: (CmpOp, StringCompareMode, calcvba_bundle::ComparisonCoercion),
        operands: BinaryVariantOperands<'_>,
    ) -> Result<(), JitError> {
        let BinaryVariantOperands { lhs, rhs } = operands;
        let cells = self.operator_cells(builder, module, dst, [lhs, rhs])?;
        let Some(([left, right], out)) = cells else {
            return self.emit_general(builder, module, plain::OPERATE);
        };
        let (op, mode, coercion) = comparison;
        let coercion = plain::raw_comparison_coercion(coercion);
        let how = raw_compare_op(op) | raw_string_compare_mode(mode) << 8 | coercion << 16;
        let how = builder.ins().iconst(types::I32, i64::from(how));
        self.emit_plain_operation(
            builder,
            module,
            helper!(plain::rt_jit_plain_compare),
            &[self.state, left, right, out, how],
            |builder, module| self.emit_general(builder, module, plain::OPERATE),
        )
    }

    pub(crate) fn emit_variant_logical_slot_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        op: LogicalOp,
        lhs: &CalcOperand,
        rhs: &CalcOperand,
    ) -> Result<(), JitError> {
        let cells = self.operator_cells(builder, module, dst, [lhs, rhs])?;
        let Some(([left, right], out)) = cells else {
            return self.emit_general(builder, module, plain::OPERATE);
        };
        let raw = builder
            .ins()
            .iconst(types::I32, i64::from(raw_logical_op(op)));
        self.emit_plain_operation(
            builder,
            module,
            helper!(plain::rt_jit_plain_logical),
            &[self.state, left, right, out, raw],
            |builder, module| self.emit_general(builder, module, plain::OPERATE),
        )
    }

    pub(crate) fn emit_variant_neg_slot_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        mode: NumericMode,
        src: &CalcOperand,
    ) -> Result<(), JitError> {
        let Some(([cell], out)) = self.operator_cells(builder, module, dst, [src])? else {
            return self.emit_general(builder, module, plain::OPERATE);
        };
        let raw = builder
            .ins()
            .iconst(types::I32, i64::from(raw_numeric_mode(mode)?));
        self.emit_plain_operation(
            builder,
            module,
            helper!(plain::rt_jit_plain_neg),
            &[self.state, cell, out, raw],
            |builder, module| self.emit_general(builder, module, plain::OPERATE),
        )
    }

    pub(crate) fn emit_variant_not_slot_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        src: &CalcOperand,
    ) -> Result<(), JitError> {
        let Some(([cell], out)) = self.operator_cells(builder, module, dst, [src])? else {
            return self.emit_general(builder, module, plain::OPERATE);
        };
        self.emit_plain_operation(
            builder,
            module,
            helper!(plain::rt_jit_plain_not),
            &[self.state, cell, out],
            |builder, module| self.emit_general(builder, module, plain::OPERATE),
        )
    }

    pub(crate) fn emit_variant_truthy_slot_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        src: &CalcOperand,
    ) -> Result<(), JitError> {
        let general = |builder: &mut FunctionBuilder<'_>, module: &mut _| {
            self.emit_plain_variant_truthy_slot_call(builder, module, dst, src)
        };
        if self.emit_number_truthy(builder, module, dst, src, general)? {
            return Ok(());
        }
        general(builder, module)
    }

    fn emit_plain_variant_truthy_slot_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        src: &CalcOperand,
    ) -> Result<(), JitError> {
        let Some(([cell], out)) = self.operator_cells(builder, module, dst, [src])? else {
            return self.emit_general(builder, module, plain::OPERATE);
        };
        self.emit_plain_operation(
            builder,
            module,
            helper!(plain::rt_jit_plain_truthy),
            &[self.state, cell, out],
            |builder, module| self.emit_general(builder, module, plain::OPERATE),
        )
    }

    pub(crate) fn emit_variant_arith_raw_slot_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        op: u32,
        mode: u32,
        operands: BinaryVariantOperands<'_>,
    ) -> Result<(), JitError> {
        let general = |builder: &mut FunctionBuilder<'_>, module: &mut _| {
            self.emit_plain_variant_arith_raw_slot_call(builder, module, dst, op, mode, operands)
        };
        let pair = [operands.lhs, operands.rhs];
        if self.emit_number_arith(builder, module, dst, (op, mode), pair, general)? {
            return Ok(());
        }
        general(builder, module)
    }

    fn emit_plain_variant_arith_raw_slot_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        op: u32,
        mode: u32,
        operands: BinaryVariantOperands<'_>,
    ) -> Result<(), JitError> {
        let BinaryVariantOperands { lhs, rhs } = operands;
        let left = self.read_cell(builder, module, lhs, 0)?;
        let right = self.read_cell(builder, module, rhs, 1)?;
        if let (Some(left), Some(right), Some(out)) = (left, right, self.slot_cell(builder, dst)?) {
            let op_value = builder.ins().iconst(types::I32, i64::from(op));
            let mode_value = builder.ins().iconst(types::I32, i64::from(mode));
            return self.emit_plain(
                builder,
                module,
                helper!(plain::rt_jit_plain_arith),
                &[left, right, out, op_value, mode_value],
                |builder, module| self.emit_general(builder, module, plain::OPERATE),
            );
        }
        self.emit_general(builder, module, plain::OPERATE)
    }

    pub(crate) fn emit_variant_concat_slot_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        lhs: &CalcOperand,
        rhs: &CalcOperand,
    ) -> Result<(), JitError> {
        let left = self.read_cell(builder, module, lhs, 0)?;
        let right = self.read_cell(builder, module, rhs, 1)?;
        if let (Some(left), Some(right), Some(out)) = (left, right, self.slot_cell(builder, dst)?) {
            return self.emit_plain(
                builder,
                module,
                helper!(plain::rt_jit_plain_concat),
                &[left, right, out],
                |builder, module| self.emit_general(builder, module, plain::OPERATE),
            );
        }
        self.emit_general(builder, module, plain::OPERATE)
    }

    pub(crate) fn emit_variant_numeric_coerce_slot_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        target: NumericCoerceTarget,
        src: &CalcOperand,
    ) -> Result<(), JitError> {
        let lane = match target {
            NumericCoerceTarget::Integer => Some(Lane::Integer),
            NumericCoerceTarget::Long => Some(Lane::Long),
            _ => None,
        };
        if let Some(lane) = lane
            && self.rounds_inline(dst, lane, src)?
        {
            return self.emit_round(builder, module, dst, lane, src, |builder, module| {
                self.emit_general(builder, module, plain::OPERATE)
            });
        }
        let general = |builder: &mut FunctionBuilder<'_>, module: &mut _| {
            self.emit_plain_variant_numeric_coerce_slot_call(builder, module, dst, target, src)
        };
        let lane = lane.or((target == NumericCoerceTarget::Double).then_some(Lane::Double));
        if let Some(lane) = lane
            && self.emit_from_currency(builder, module, dst, lane, src, general)?
        {
            return Ok(());
        }
        if target == NumericCoerceTarget::Currency
            && self.emit_to_currency(builder, module, dst, src, general)?
        {
            return Ok(());
        }
        if let Some(lane) = lane
            && self.emit_number_conversion(builder, module, dst, lane, src, general)?
        {
            return Ok(());
        }
        general(builder, module)
    }

    fn emit_plain_variant_numeric_coerce_slot_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        target: NumericCoerceTarget,
        src: &CalcOperand,
    ) -> Result<(), JitError> {
        let source = self.read_cell(builder, module, src, 0)?;
        if let (Some(source), Some(out)) = (source, self.slot_cell(builder, dst)?) {
            let mode = raw_numeric_target(target)?;
            let mode = builder.ins().iconst(types::I32, i64::from(mode));
            return self.emit_plain(
                builder,
                module,
                helper!(plain::rt_jit_plain_numeric),
                &[source, out, mode],
                |builder, module| self.emit_general(builder, module, plain::OPERATE),
            );
        }
        self.emit_general(builder, module, plain::OPERATE)
    }

    /// Whether `operand` is a temporary this read may take the value of. Taking leaves the
    /// variable's old value in the temporary, so only one a statement boundary releases will do:
    /// not a number's slot, nor the scratch cell of a register.
    fn takes(&self, operand: &CalcOperand) -> u32 {
        let CalcOperand::Use(CalcPlace::Temp(temp)) = operand else {
            return plain::COPY;
        };
        let released = matches!(
            self.func.temps[temp.0],
            CalcTy::Variant | CalcTy::Str | CalcTy::Array(..)
        ) && self.refined(temp.0).is_none();
        let plan = &self.inline_state().plan;
        let last = std::ptr::from_ref(operand) as usize;
        if released && (plan.movable.contains(&temp.0) || plan.last_reads.contains(&last)) {
            plain::TAKE
        } else {
            plain::COPY
        }
    }

    pub(crate) fn emit_variant_string_coerce_slot_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        src: &CalcOperand,
    ) -> Result<(), JitError> {
        let source = self.read_cell(builder, module, src, 0)?;
        if let (Some(source), Some(out)) = (source, self.slot_cell(builder, dst)?) {
            let take = builder.ins().iconst(types::I32, i64::from(self.takes(src)));
            return self.emit_plain(
                builder,
                module,
                helper!(plain::rt_jit_plain_string),
                &[source, out, take],
                |builder, module| self.emit_general(builder, module, plain::OPERATE),
            );
        }
        self.emit_general(builder, module, plain::OPERATE)
    }

    /// Assign a value to a variable that may own what it holds.
    pub(crate) fn emit_store_variant(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        value: &CalcOperand,
    ) -> Result<(), JitError> {
        let general = |builder: &mut FunctionBuilder<'_>, module: &mut _| {
            self.emit_general(builder, module, plain::STORE)
        };
        let dst_ty = self.place_ty(dst)?;
        if self.inline.is_none() {
            return general(builder, module);
        }
        // A temporary for a Variant that only ever holds one integer type.
        if Lane::of(dst_ty).is_some_and(Lane::is_settled) {
            let scalar = match value {
                CalcOperand::Use(place) => self.load_scalar(builder, module, *place)?,
                CalcOperand::Const(value) => constant_scalar(builder, value),
            };
            if let Some((value, lane)) = scalar
                && self.store_scalar(builder, module, dst, lane, value)?
            {
                return Ok(());
            }
        }
        let returned = self
            .inline_state()
            .plan
            .returned
            .contains(&(std::ptr::from_ref(value) as usize));
        let whole_array =
            returned || matches!(dst_ty, CalcTy::Array(..)) && self.takes(value) == plain::TAKE;
        if !matches!(dst_ty, CalcTy::Variant | CalcTy::Str) && !whole_array {
            return general(builder, module);
        }
        let source = match value {
            CalcOperand::Use(place) if returned || self.takes(value) == plain::TAKE => {
                self.owning_cell(builder, *place)?
            }
            _ => self.read_cell(builder, module, value, 0)?,
        };
        let Some(source) = source else {
            return general(builder, module);
        };
        let Some(out) = self.owning_cell(builder, dst)? else {
            return general(builder, module);
        };
        // Every String variable gets this at the start, when it is there already. A temporary
        // may be Empty.
        if *dst_ty == CalcTy::Str
            && !matches!(dst, CalcPlace::Temp(_))
            && matches!(value, CalcOperand::Const(CalcConst::NullStr))
        {
            let in_memory = self.inline_state().steps_in_memory.get();
            let text = builder.ins().load(POINTER, trusted(), out, PAYLOAD);
            let [other, next] = self.branches(builder);
            builder.ins().brif(text, other, &[], next, &[]);
            self.enter(builder, other);
            let take = builder.ins().iconst(types::I32, i64::from(plain::COPY));
            let address = helper!(plain::rt_jit_plain_copy);
            self.emit_plain(builder, module, address, &[source, out, take], general)?;
            builder.ins().jump(next, &[]);
            self.enter(builder, next);
            self.inline_state().steps_in_memory.set(in_memory);
            return Ok(());
        }
        let addresses = matches!(dst, CalcPlace::Temp(_))
            && matches!(value, CalcOperand::Const(CalcConst::Str(_)));
        let how = match self.takes(value) {
            _ if addresses => plain::ADDRESS_LITERAL,
            _ if returned => plain::TAKE_VARIABLE,
            plain::TAKE if !matches!(dst, CalcPlace::Temp(_)) => plain::TAKE_INTO_VARIABLE,
            how => how,
        };
        if *dst_ty != CalcTy::Variant {
            let take = builder.ins().iconst(types::I32, i64::from(how));
            let address = helper!(plain::rt_jit_plain_copy);
            return self.emit_plain(builder, module, address, &[source, out, take], general);
        }
        let scalar = match value {
            CalcOperand::Const(value) => constant_scalar(builder, value),
            CalcOperand::Use(place) if self.header(builder, *place).is_none() => {
                match self.register(*place) {
                    Some(_) => self.load_scalar(builder, module, *place)?,
                    None => None,
                }
            }
            CalcOperand::Use(_) => None,
        };
        let Some((value, lane)) = scalar else {
            return self.emit_copy_cell(builder, module, (source, out), how, general);
        };
        // A number over a value that owns nothing.
        let in_memory = self.inline_state().steps_in_memory.get();
        let old = builder.ins().load(types::I16, trusted(), out, 0);
        let owns = builder.ins().icmp_imm(
            ir::condcodes::IntCC::UnsignedGreaterThanOrEqual,
            old,
            i64::from(VarType::String as u16),
        );
        let [direct, other, next] = self.branches(builder);
        builder.ins().brif(owns, other, &[], direct, &[]);
        self.enter(builder, other);
        let take = builder.ins().iconst(types::I32, i64::from(how));
        let address = helper!(plain::rt_jit_plain_copy);
        self.emit_plain(builder, module, address, &[source, out, take], general)?;
        builder.ins().jump(next, &[]);
        self.enter(builder, direct);
        self.store_cell(builder, out, 0, lane, value);
        builder.ins().jump(next, &[]);
        self.enter(builder, next);
        self.inline_state().steps_in_memory.set(in_memory);
        Ok(())
    }

    /// Copy a Variant from one cell to another.
    fn emit_copy_cell<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        (source, out): (Value, Value),
        how: u32,
        general: impl FnOnce(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<(), JitError> {
        // Neither cell owns anything (every `VARTYPE` below String): copy it here.
        let in_memory = self.inline_state().steps_in_memory.get();
        let header = builder.ins().load(types::I64, trusted(), source, 0);
        let old = builder.ins().load(types::I64, trusted(), out, 0);
        let either = builder.ins().bor(header, old);
        let vartype = builder.ins().ireduce(types::I16, either);
        let owns = builder.ins().icmp_imm(
            ir::condcodes::IntCC::UnsignedGreaterThanOrEqual,
            vartype,
            i64::from(VarType::String as u16),
        );
        let [direct, other, next] = self.branches(builder);
        builder.ins().brif(owns, other, &[], direct, &[]);
        self.enter(builder, other);
        let take = builder.ins().iconst(types::I32, i64::from(how));
        let address = helper!(plain::rt_jit_plain_copy);
        self.emit_plain(builder, module, address, &[source, out, take], general)?;
        builder.ins().jump(next, &[]);
        self.enter(builder, direct);
        let payload = builder.ins().load(types::I64, trusted(), source, PAYLOAD);
        builder.ins().store(trusted(), header, out, 0);
        builder.ins().store(trusted(), payload, out, PAYLOAD);
        builder.ins().jump(next, &[]);
        self.enter(builder, next);
        self.inline_state().steps_in_memory.set(in_memory);
        Ok(())
    }

    /// `Rnd()` for a Single.
    pub(crate) fn emit_random(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
    ) -> Result<(), JitError> {
        let address = helper!(helpers::rt_jit_random);
        let value = call_address(
            self.symbols,
            builder,
            module,
            address,
            &[self.state],
            Some(types::F32),
        )
        .ok_or_else(|| JitError::Compile("a random number is a value".into()))?;
        self.store_scalar(builder, module, dst, Lane::Single, value)?;
        Ok(())
    }

    /// Call a pure library function on its arguments' own cells. False when an argument has
    /// none or the function is not one of those.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn emit_library_call<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        dst: CalcPlace,
        id: NativeImplId,
        flags: i32,
        args: &[&CalcOperand],
        general: impl FnOnce(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<bool, JitError> {
        if self.inline.is_none()
            || args.len() > plain::MAX_LIBRARY_ARGUMENTS
            || !plain::is_pure_library_function(id)
        {
            return Ok(false);
        }
        let Some(out) = self.slot_cell(builder, dst)? else {
            return Ok(false);
        };
        let mut cells = Vec::with_capacity(args.len());
        for (position, arg) in args.iter().enumerate() {
            let cell = match arg {
                CalcOperand::Use(place) if id == NativeImplId::Join && position == 0 => {
                    self.owning_cell(builder, *place)?
                }
                _ => self.read_cell(builder, module, arg, position)?,
            };
            let Some(cell) = cell else {
                return Ok(false);
            };
            cells.push(cell);
        }
        let pointer = module.target_config().pointer_type();
        let size = pointer.bytes();
        let addresses = self.inline_state().addresses.get().unwrap_or_else(|| {
            let slot = builder.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                size * plain::MAX_LIBRARY_ARGUMENTS as u32,
                3,
            ));
            self.inline_state().addresses.set(Some(slot));
            slot
        });
        for (position, cell) in cells.iter().enumerate() {
            builder
                .ins()
                .stack_store(*cell, addresses, (position as u32 * size) as i32);
        }
        let table = builder.ins().stack_addr(pointer, addresses, 0);
        let numbers = [
            i64::from(native_impl_index(id)?),
            i64::from(flags),
            args.len() as i64,
        ]
        .map(|value| builder.ins().iconst(types::I32, value));
        let address = helper!(plain::rt_jit_plain_library);
        let args = [self.state, numbers[0], numbers[1], table, numbers[2], out];
        self.emit_plain_operation(builder, module, address, &args, general)?;
        Ok(true)
    }

    // ── Fields ──────────────────────────────────────────────────────────────────────────

    /// The address of a variable's slot whatever it holds, unless it is a reference.
    fn any_cell(
        &self,
        builder: &mut FunctionBuilder<'_>,
        operand: &CalcOperand,
    ) -> Result<Option<Value>, JitError> {
        let CalcOperand::Use(place) = operand else {
            return Ok(None);
        };
        let named = matches!(place, CalcPlace::Temp(temp)
            if self.inline_state().plan.references.contains(&temp.0));
        if named || self.is_reference(*place) || self.register(*place).is_some() {
            return Ok(None);
        }
        let (base, offset) = self.slot_address(*place)?;
        Ok(Some(builder.ins().iadd_imm(base, i64::from(offset))))
    }

    /// Read the numbers in this member's own fields into registers, for a frameless body. It
    /// gives up unless each has a cell with a value of its type and no workbook observation.
    pub(crate) fn take_own_fields(
        &mut self,
        builder: &mut FunctionBuilder<'_>,
        object: Value,
        pointer: ir::Type,
    ) {
        let layout = calcvba_runtime::object_ref::project_object_layout();
        let load = |builder: &mut FunctionBuilder<'_>, offset: usize| {
            builder
                .ins()
                .load(pointer, trusted(), object, offset as i32)
        };
        let fields = self.inline_state().plan.own_fields.clone();
        let Some(last) = fields.keys().next_back().copied() else {
            return;
        };
        let count = load(builder, layout.cell_count);
        let missing = builder.ins().icmp_imm(
            ir::condcodes::IntCC::UnsignedLessThanOrEqual,
            count,
            i64::from(last),
        );
        self.give_up_if(builder, missing);
        let cells = load(builder, layout.cells);
        let mut own_fields = HashMap::with_capacity(fields.len());
        for (token, (lane, written)) in fields {
            let offset = token * pointer.bytes() as i32;
            let address = builder.ins().load(pointer, trusted(), cells, offset);
            let missing = builder
                .ins()
                .icmp_imm(ir::condcodes::IntCC::Equal, address, 0);
            self.give_up_if(builder, missing);
            let header = builder.ins().load(types::I32, trusted(), address, 0);
            let other = builder.ins().icmp_imm(
                ir::condcodes::IntCC::NotEqual,
                header,
                i64::from(lane.vartype()),
            );
            self.give_up_if(builder, other);
            let cell = builder.declare_var(pointer);
            builder.def_var(cell, address);
            let value = builder.declare_var(lane.register());
            let held = self.load_payload(builder, lane, address, PAYLOAD);
            builder.def_var(value, held);
            let field = OwnField {
                lane,
                cell,
                value: Some(value),
                written,
            };
            own_fields.insert(token, field);
        }
        if let Some(inline) = &mut self.inline {
            inline.own_fields = own_fields;
        }
    }

    /// Read the module-level variables a frameless body uses. One that does not hold a plain
    /// number of its declared type is left to the ordinary form.
    pub(crate) fn take_globals(
        &mut self,
        builder: &mut FunctionBuilder<'_>,
        run: Value,
        pointer: ir::Type,
    ) -> Result<(), JitError> {
        let globals = self.inline_state().plan.globals.clone();
        if globals.is_empty() {
            return Ok(());
        }
        let offset = std::mem::offset_of!(JitRun, current.globals) as i32;
        let base = builder.ins().load(pointer, trusted(), run, offset);
        for (id, (lane, _)) in globals {
            let offset = slot_offset(id)?;
            let header = builder.ins().load(types::I32, trusted(), base, offset);
            let other = builder.ins().icmp_imm(
                ir::condcodes::IntCC::NotEqual,
                header,
                i64::from(lane.vartype()),
            );
            self.give_up_if(builder, other);
            let held = self.load_payload(builder, lane, base, offset + PAYLOAD);
            let (variable, _) = self
                .register(CalcPlace::Global(calcvba_ir::GlobalId(id)))
                .expect("a frameless body has its variables in registers");
            builder.def_var(variable, held);
        }
        if let Some(inline) = &mut self.inline {
            inline.globals = base;
        }
        Ok(())
    }

    /// Where a frameless body keeps a field.
    fn own_field_value(
        &self,
        object: &CalcOperand,
        field: i32,
    ) -> Result<(Variable, Lane), JitError> {
        crate::refine::own_field(self.program, self.func, object, field)
            .and_then(|_| self.inline_state().own_fields.get(&field))
            .and_then(|own| Some((own.value?, own.lane)))
            .ok_or_else(|| {
                JitError::unsupported("a frameless member uses only numbers in its own fields")
            })
    }

    /// The cell of a number in a field of this member's own object, and its type. It is looked
    /// up once a call, since the object and the cell stay where they are until the member
    /// returns; null when there is none.
    fn own_field_cell(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        object: &CalcOperand,
        field: i32,
    ) -> Result<Option<(Value, Lane)>, JitError> {
        let Some(own) = self.inline_state().own_fields.get(&field) else {
            return Ok(None);
        };
        let (variable, lane) = (own.cell, own.lane);
        let find = helper!(plain::rt_jit_field_cell);
        let cell = self.find_own_cell(builder, module, object, field, variable, find)?;
        Ok(cell.map(|cell| (cell, lane)))
    }

    /// The cell of a field of this member's own object, held in `variable` once `find` gave it.
    fn find_own_cell(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        object: &CalcOperand,
        field: i32,
        variable: Variable,
        address: Helper,
    ) -> Result<Option<Value>, JitError> {
        if crate::refine::own_field(self.program, self.func, object, field).is_none() {
            return Ok(None);
        }
        let Some(object) = self.any_cell(builder, object)? else {
            return Ok(None);
        };
        let pointer = module.target_config().pointer_type();
        let known = builder.use_var(variable);
        let [find, next] = self.branches(builder);
        builder.ins().brif(known, next, &[], find, &[]);
        self.enter(builder, find);
        let token = builder.ins().iconst(types::I32, i64::from(field));
        let found = call_address(
            self.symbols,
            builder,
            module,
            address,
            &[object, token],
            Some(pointer),
        )
        .expect("field cell");
        builder.def_var(variable, found);
        builder.ins().jump(next, &[]);
        self.enter(builder, next);
        Ok(Some(builder.use_var(variable)))
    }

    /// Go to `typed` when a field's cell exists and holds a number of its declared type.
    fn branch_on_typed_cell(
        &self,
        builder: &mut FunctionBuilder<'_>,
        cell: Value,
        lane: Lane,
        typed: ir::Block,
        other: ir::Block,
    ) {
        let [exists] = self.branches(builder);
        builder.ins().brif(cell, exists, &[], other, &[]);
        self.enter(builder, exists);
        let vartype = builder.ins().load(types::I16, trusted(), cell, 0);
        let is_typed = builder.ins().icmp_imm(
            ir::condcodes::IntCC::Equal,
            vartype,
            i64::from(lane.vartype()),
        );
        builder.ins().brif(is_typed, typed, &[], other, &[]);
    }

    pub(crate) fn emit_field_get_to_slot(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        object: &CalcOperand,
        field: i32,
    ) -> Result<(), JitError> {
        self.ensure_variant_carrier_place(dst)?;
        if self.frameless().is_some() {
            let (variable, lane) = self.own_field_value(object, field)?;
            let value = builder.use_var(variable);
            if !self.store_scalar(builder, module, dst, lane, value)? {
                return Err(JitError::unsupported("a field read into another type"));
            }
            return Ok(());
        }
        if let Some(lane) = self.place_lane(dst)?
            && let Some((cell, field_lane)) = self.own_field_cell(builder, module, object, field)?
            && lane == field_lane
        {
            let in_memory = self.inline_state().steps_in_memory.get();
            let [direct, other, next] = self.branches(builder);
            self.branch_on_typed_cell(builder, cell, lane, direct, other);
            self.enter(builder, direct);
            let value = self.load_payload(builder, lane, cell, PAYLOAD);
            self.store_scalar(builder, module, dst, lane, value)?;
            if lane == Lane::Double {
                let header = builder.ins().load(types::I64, trusted(), cell, 0);
                self.set_header(builder, dst, header)?;
            }
            builder.ins().jump(next, &[]);
            self.enter_cold(builder, other);
            self.emit_general(builder, module, plain::OPERATE)?;
            self.settle_slot(builder, module, dst, lane)?;
            self.reload(builder, dst)?;
            self.rejoin(builder, in_memory, next);
            return Ok(());
        }
        let object_cell = self.any_cell(builder, object)?;
        if let (Some(cell), Some(out)) = (object_cell, self.slot_cell(builder, dst)?) {
            let token = builder.ins().iconst(types::I32, i64::from(field));
            return self.emit_plain(
                builder,
                module,
                helper!(plain::rt_jit_plain_field_get),
                &[cell, token, out],
                |builder, module| self.emit_general(builder, module, plain::OPERATE),
            );
        }
        self.emit_general(builder, module, plain::OPERATE)
    }

    pub(crate) fn emit_field_set(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        object: &CalcOperand,
        field: i32,
        value: &CalcOperand,
    ) -> Result<(), JitError> {
        if self.frameless().is_some() {
            let (variable, lane) = self.own_field_value(object, field)?;
            if self.operand_lane(value)? != Some(lane) {
                return Err(JitError::unsupported("a field given another type"));
            }
            let value = self.lower_lane_operand(builder, module, lane, value)?;
            builder.def_var(variable, value);
            return Ok(());
        }
        // A Double that is not in a register may carry an observation in its slot.
        if let CalcOperand::Use(place) = value
            && let Some((_, lane)) = self.register(*place)
            && let Some((cell, field_lane)) = self.own_field_cell(builder, module, object, field)?
            && lane == field_lane
        {
            let in_memory = self.inline_state().steps_in_memory.get();
            let [direct, other, next] = self.branches(builder);
            self.branch_on_typed_cell(builder, cell, lane, direct, other);
            self.enter(builder, direct);
            let (value, _) = self
                .load_scalar(builder, module, *place)?
                .ok_or_else(|| JitError::Compile("a register variable has a value".into()))?;
            self.store_cell(builder, cell, 0, lane, value);
            if let Some(header) = self.header(builder, *place) {
                builder.ins().store(trusted(), header, cell, 0);
            }
            builder.ins().jump(next, &[]);
            self.enter_cold(builder, other);
            self.emit_general(builder, module, plain::OPERATE)?;
            self.rejoin(builder, in_memory, next);
            return Ok(());
        }
        let object_cell = self.any_cell(builder, object)?;
        let value_cell = self.read_cell(builder, module, value, 0)?;
        if let (Some(cell), Some(value_cell)) = (object_cell, value_cell) {
            let token = builder.ins().iconst(types::I32, i64::from(field));
            return self.emit_plain(
                builder,
                module,
                helper!(plain::rt_jit_plain_field_set),
                &[cell, token, value_cell],
                |builder, module| self.emit_general(builder, module, plain::OPERATE),
            );
        }
        self.emit_general(builder, module, plain::OPERATE)
    }

    pub(crate) fn emit_record_get_to_slot(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        record: &CalcOperand,
        index: usize,
    ) -> Result<(), JitError> {
        let cell = self.any_cell(builder, record)?;
        if let (Some(cell), Some(out)) = (cell, self.slot_cell(builder, dst)?) {
            let field = builder.ins().iconst(types::I32, index as i64);
            return self.emit_plain(
                builder,
                module,
                helper!(plain::rt_jit_plain_record_get),
                &[cell, field, out],
                |builder, module| self.emit_general(builder, module, plain::OPERATE),
            );
        }
        self.emit_general(builder, module, plain::OPERATE)
    }

    /// The address and the number of characters of the text in a String variable. Control goes to
    /// `other` when it holds no string, or one with half a character.
    fn emit_text(
        &self,
        builder: &mut FunctionBuilder<'_>,
        pointer: ir::Type,
        text: CalcPlace,
        other: ir::Block,
    ) -> Result<(Value, Value), JitError> {
        let require = |builder: &mut FunctionBuilder<'_>, condition: Value| {
            let next = builder.create_block();
            builder.ins().brif(condition, next, &[], other, &[]);
            self.enter(builder, next);
        };
        let address = if let Some(reference) = self.reference(text) {
            require(builder, reference.payload);
            builder.ins().load(pointer, trusted(), reference.payload, 0)
        } else {
            let (base, offset) = self.slot_address(text)?;
            let held = builder.ins().load(types::I16, trusted(), base, offset);
            let string = i64::from(VarType::String as u16);
            let typed = builder
                .ins()
                .icmp_imm(ir::condcodes::IntCC::Equal, held, string);
            require(builder, typed);
            builder
                .ins()
                .load(pointer, trusted(), base, offset + PAYLOAD)
        };
        require(builder, address);
        // A BSTR has its length in bytes in front of the text.
        let bytes = builder.ins().load(types::I32, trusted(), address, -4);
        let half = builder.ins().band_imm(bytes, 1);
        let whole = builder.ins().icmp_imm(ir::condcodes::IntCC::Equal, half, 0);
        require(builder, whole);
        Ok((address, builder.ins().ushr_imm(bytes, 1)))
    }

    fn holds_text(&self, place: CalcPlace) -> Result<bool, JitError> {
        let found = matches!(place, CalcPlace::Temp(temp)
            if self.inline_state().plan.refined.is_text(temp.0));
        Ok(found || *self.declared_ty(place)? == CalcTy::Str)
    }

    /// Whether a place is a String variable [`Self::emit_text`] can read.
    fn is_text(&self, place: CalcPlace) -> Result<bool, JitError> {
        let named = matches!(place, CalcPlace::Temp(temp) if self.names_a_variable(temp));
        Ok(self.inline.is_some()
            && self.frameless().is_none()
            && !named
            && self.holds_text(place)?
            && (!self.is_reference(place) || self.reference(place).is_some()))
    }

    fn takes_length(&self, dst: CalcPlace, text: CalcPlace) -> Result<bool, JitError> {
        Ok(self.place_lane(dst)? == Some(Lane::Long)
            && !self.is_reference(dst)
            && self.is_text(text)?)
    }

    /// Whether `inst` is a `Len` that needs no string.
    pub(crate) fn asks_only_length(
        &self,
        inst: &CalcInst,
        text: CalcPlace,
    ) -> Result<bool, JitError> {
        let CalcInst::CallExtern {
            dst: Some(dst),
            import,
            args,
        } = inst
        else {
            return Ok(false);
        };
        let whole = CalcOperand::Use(text);
        let is_len = matches!(&args[..], [CalcArg::ByVal(from)] if *from == whole)
            && resolve_vba_library_import(self.program, *import)
                .is_ok_and(|(_, id, _)| id == NativeImplId::Len);
        Ok(is_len && self.takes_length(*dst, text)?)
    }

    /// `Len` of a String variable. False when the helper has to do it all.
    pub(crate) fn emit_text_length<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        dst: CalcPlace,
        text: &CalcOperand,
        general: impl Fn(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<bool, JitError> {
        let CalcOperand::Use(text) = text else {
            return Ok(false);
        };
        if !self.takes_length(dst, *text)? {
            return Ok(false);
        }
        let pointer = module.target_config().pointer_type();
        let in_memory = self.inline_state().steps_in_memory.get();
        let [other, next] = self.branches(builder);
        let known = |builder: &mut FunctionBuilder<'_>, length| {
            self.store_scalar(builder, module, dst, Lane::Long, length)
                .map(|_| ())
        };
        self.branch_on_open_text(builder, *text, known, next)?;
        let (_, length) = self.emit_text(builder, pointer, *text, other)?;
        self.store_scalar(builder, module, dst, Lane::Long, length)?;
        builder.ins().jump(next, &[]);
        self.enter_cold(builder, other);
        general(builder, module)?;
        self.settle_slot(builder, module, dst, Lane::Long)?;
        self.reload(builder, dst)?;
        self.rejoin(builder, in_memory, next);
        Ok(true)
    }

    /// Look at one character of a string without making a string of it. Answers how many
    /// instructions that covered, 0 for none.
    pub(crate) fn emit_char_test(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        at: (usize, usize),
        insts: &[CalcInst],
    ) -> Result<usize, JitError> {
        use ir::condcodes::IntCC;
        let Some(inline) = &self.inline else {
            return Ok(0);
        };
        let Some(access) = char_at(self.program, self.func, &inline.plan.uses, insts) else {
            return Ok(0);
        };
        let lane = match access.test {
            CharTest::Code { .. } => Lane::Integer,
            CharTest::Equals { .. } => Lane::Bool,
        };
        if self.place_lane(access.dst)? != Some(lane)
            || self.is_reference(access.dst)
            || !self.is_text(access.text)?
            || !self.can_lower_direct_i32_operand(access.index)
        {
            return Ok(0);
        }
        let pointer = module.target_config().pointer_type();
        let index = self.lower_operand_i32(builder, module, access.index)?;
        let in_memory = inline.steps_in_memory.get();
        let [other, next] = self.branches(builder);
        let (address, length) = self.emit_text(builder, pointer, access.text, other)?;
        // The first character is 1: a position before it wraps past the length.
        let position = builder.ins().iadd_imm(index, -1);
        let inside = builder
            .ins()
            .icmp(IntCC::UnsignedLessThan, position, length);
        let found = builder.create_block();
        builder.ins().brif(inside, found, &[], other, &[]);
        self.enter(builder, found);
        let position = if pointer == types::I32 {
            position
        } else {
            builder.ins().uextend(pointer, position)
        };
        let distance = builder.ins().ishl_imm(position, 1);
        let address = builder.ins().iadd(address, distance);
        let unit = builder.ins().load(types::I16, trusted(), address, 0);
        let value = match access.test {
            CharTest::Code { ascii_only } => {
                if ascii_only {
                    let ascii = builder.ins().icmp_imm(IntCC::UnsignedLessThan, unit, 128);
                    let code = builder.create_block();
                    builder.ins().brif(ascii, code, &[], other, &[]);
                    self.enter(builder, code);
                }
                builder.ins().sextend(types::I32, unit)
            }
            CharTest::Equals {
                unit: wanted,
                negated,
            } => {
                let condition = if negated {
                    IntCC::NotEqual
                } else {
                    IntCC::Equal
                };
                let wanted = i64::from(wanted.cast_signed());
                builder.ins().icmp_imm(condition, unit, wanted)
            }
        };
        self.store_scalar(builder, module, access.dst, lane, value)?;
        builder.ins().jump(next, &[]);
        self.enter_cold(builder, other);
        for (offset, inst) in insts[..2].iter().enumerate() {
            self.lower_block_inst(builder, module, (at.0, at.1 + offset), inst)?;
        }
        self.rejoin(builder, in_memory, next);
        Ok(2)
    }

    /// Read or write one field of an element of a UDT array in place, where the IR copies the
    /// whole element out (and back). Answers how many instructions that covered, 0 for none.
    pub(crate) fn emit_record_element(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        at: (usize, usize),
        insts: &[CalcInst],
    ) -> Result<usize, JitError> {
        let uses = &self.inline_state().plan.uses;
        let Some(access) = record_element(self.program, self.func, uses, insts) else {
            return Ok(0);
        };
        let (array, index, field, used) = (access.array, access.index, access.field, access.length);
        // The boundary analysis leaves the copies to this function.
        let as_written = |builder: &mut FunctionBuilder<'_>, module: &mut _| {
            for (offset, inst) in insts[..used].iter().enumerate() {
                self.lower_block_inst(builder, module, (at.0, at.1 + offset), inst)?;
            }
            self.emit_temps_release(builder, module, &access.temps)
        };
        let layout =
            calcvba_rt_abi::vba_record_layout_for_program_record(self.program, access.record)
                .map_err(JitError::Compile)?;
        let field_layout = layout
            .fields()
            .get(field)
            .ok_or_else(|| JitError::Compile(format!("record field {field} out of range")))?;
        let field_lane = field_lane(field_layout.kind());

        // A scalar field is read or written directly.
        let direct = match (field_lane, access.access) {
            (Some(lane), FieldAccess::Read(dst)) => {
                let variant = *self.place_ty(dst)? == CalcTy::Variant
                    && self.slot_cell(builder, dst)?.is_some();
                (variant || self.place_lane(dst)? == Some(lane)).then_some((lane, None))
            }
            (Some(lane), FieldAccess::Write(CalcOperand::Use(value)))
                if self.place_lane(*value)? == Some(lane) =>
            {
                let value = self.load_scalar(builder, module, *value)?;
                value.map(|(value, _)| (lane, Some(value)))
            }
            _ => None,
        };
        if let Some((lane, value)) = direct {
            let index = self.lower_operand_i32(builder, module, index)?;
            let in_memory = self.inline_state().steps_in_memory.get();
            let [other, next] = self.ways_on(builder);
            let size = u32::try_from(layout.size())
                .map_err(|_| JitError::unsupported("record is too large"))?;
            let shape = (VarType::Record as u16, size);
            let element = self.emit_element_address(
                builder,
                module,
                ArrayAt::Variable(array),
                shape,
                &[index],
                other,
            )?;
            let address = builder
                .ins()
                .iadd_imm(element, field_layout.offset() as i64);
            match (value, access.access) {
                (Some(value), _) => {
                    self.keep_for_undo(builder, lane, address)?;
                    self.store_payload(builder, lane, value, address);
                }
                (None, FieldAccess::Read(dst)) if self.place_lane(dst)? == Some(lane) => {
                    let value = self.load_payload(builder, lane, address, 0);
                    self.store_scalar(builder, module, dst, lane, value)?;
                }
                (None, FieldAccess::Read(dst)) => {
                    let (base, offset) = self.slot_address(dst)?;
                    let held = builder.ins().load(types::I16, trusted(), base, offset);
                    let free = builder.ins().icmp_imm(
                        ir::condcodes::IntCC::UnsignedLessThan,
                        held,
                        i64::from(VarType::String as u16),
                    );
                    let write = builder.create_block();
                    builder.ins().brif(free, write, &[], other, &[]);
                    self.enter(builder, write);
                    let value = self.load_payload(builder, lane, address, 0);
                    self.store_cell(builder, base, offset, lane, value);
                }
                (None, FieldAccess::Write(_)) => unreachable!("a write has its value"),
            }
            builder.ins().jump(next, &[]);
            if self.frameless().is_some() {
                self.enter(builder, next);
                return Ok(used);
            }
            self.enter_cold(builder, other);
            as_written(builder, module)?;
            self.rejoin(builder, in_memory, next);
            return Ok(used);
        }

        // Any other field goes through the runtime, still without copying the element.
        let array_cell = match self.reference(array) {
            // A reference to an array of records leads to a cell, or has no payload.
            Some(Reference { payload, header }) => {
                let none = builder.ins().iconst(POINTER, 0);
                Some(builder.ins().select(payload, header, none))
            }
            None => self.any_cell(builder, &CalcOperand::Use(array))?,
        };
        let other_cell = match access.access {
            FieldAccess::Read(dst) => self.slot_cell(builder, dst)?,
            FieldAccess::Write(value) => self.read_cell(builder, module, value, 0)?,
        };
        let (Some(array_cell), Some(other_cell)) = (array_cell, other_cell) else {
            as_written(builder, module)?;
            return Ok(used);
        };
        let index = self.lower_operand_i32(builder, module, index)?;
        let field = builder.ins().iconst(types::I32, field as i64);
        let address = match access.access {
            FieldAccess::Read(_) => helper!(plain::rt_jit_plain_element_get),
            FieldAccess::Write(_) => helper!(plain::rt_jit_plain_element_set),
        };
        self.emit_plain(
            builder,
            module,
            address,
            &[array_cell, index, field, other_cell],
            as_written,
        )?;
        if let FieldAccess::Read(dst) = access.access
            && let Some((_, lane)) = self.register(dst)
        {
            self.settle_slot(builder, module, dst, lane)?;
            self.reload(builder, dst)?;
        }
        Ok(used)
    }

    /// Read (into `Ok`) or write (from `Err`) a number in a field of the record a variable or a
    /// ByRef parameter holds, where it is. `general` does what this cannot.
    pub(crate) fn emit_record_field<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        record: CalcPlace,
        index: usize,
        access: Result<CalcPlace, &CalcOperand>,
        general: impl FnOnce(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<(), JitError> {
        let CalcTy::Record(id) = self.declared_ty(record)? else {
            return general(builder, module);
        };
        if self.inline.is_none() {
            return general(builder, module);
        }
        let layout = calcvba_rt_abi::vba_record_layout_for_program_record(self.program, *id)
            .map_err(JitError::Compile)?;
        let field = layout.fields().get(index);
        let Some((lane, offset)) =
            field.and_then(|field| Some((field_lane(field.kind())?, field.offset())))
        else {
            return general(builder, module);
        };
        let value = match access {
            Ok(dst) if self.place_lane(dst)? == Some(lane) => None,
            Err(CalcOperand::Use(value)) if self.place_lane(*value)? == Some(lane) => {
                self.load_scalar(builder, module, *value)?
            }
            Err(CalcOperand::Const(value)) => {
                constant_scalar(builder, value).filter(|(_, given)| *given == lane)
            }
            _ => return general(builder, module),
        };
        if access.is_err() && value.is_none() {
            return general(builder, module);
        }
        let in_memory = self.inline_state().steps_in_memory.get();
        let [other, next] = self.ways_on(builder);
        let data = self.emit_record_data(builder, record, other)?;
        let address = builder.ins().iadd_imm(data, offset as i64);
        match (access, value) {
            (Ok(dst), _) => {
                let value = self.load_payload(builder, lane, address, 0);
                self.store_scalar(builder, module, dst, lane, value)?;
            }
            (Err(_), Some((value, _))) => {
                self.keep_for_undo(builder, lane, address)?;
                self.store_payload(builder, lane, value, address);
            }
            (Err(_), None) => unreachable!("a write has its value"),
        }
        builder.ins().jump(next, &[]);
        if self.frameless().is_some() {
            self.enter(builder, next);
            return Ok(());
        }
        self.enter_cold(builder, other);
        general(builder, module)?;
        self.rejoin(builder, in_memory, next);
        Ok(())
    }

    // ── Direct calls ────────────────────────────────────────────────────────────────────

    /// Run a procedure whose frame is already pushed; its status.
    pub(crate) fn emit_entry_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        proc: FuncId,
    ) -> Value {
        let pointer = module.target_config().pointer_type();
        let slot = self.entry_slot(builder, proc, false);
        // The enter helpers fill the entry before the first call.
        let entry = builder.ins().load(pointer, trusted(), slot, 0);
        self.emit_call_of(builder, module, entry)
    }

    fn emit_call_of(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        entry: Value,
    ) -> Value {
        let pointer = module.target_config().pointer_type();
        let mut signature = module.make_signature();
        signature.params = vec![AbiParam::new(pointer); 2];
        signature.returns.push(AbiParam::new(types::I32));
        let signature = builder.import_signature(signature);
        self.steps_to_memory(builder);
        let call = builder
            .ins()
            .call_indirect(signature, entry, &[self.run, self.state]);
        builder.inst_results(call)[0]
    }

    /// Call a procedure of this program. Compiled code stores ByVal scalars itself; the enter
    /// helper binds ByRef variables of the parameter's own type and copies other values. False
    /// for a call with an omitted, `ParamArray` or converted ByRef argument.
    pub(crate) fn emit_direct_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: Option<CalcPlace>,
        proc: FuncId,
        args: &[CalcArg],
    ) -> Result<bool, JitError> {
        let callee = &self.program.funcs[proc.0];
        // Not ByVal scalars: a ByRef argument's place, or a value's cell.
        let mut others = Vec::new();
        let mut values = Vec::new();
        for (index, arg) in args.iter().enumerate() {
            let param = &callee.locals[index];
            let Some(info) = &param.param else {
                return Ok(false);
            };
            match arg {
                CalcArg::ByVal(operand) if !info.variadic => {
                    let given = match operand {
                        CalcOperand::Use(place) => Lane::of(self.place_ty(*place)?),
                        CalcOperand::Const(_) => Lane::of(&param.ty),
                    };
                    if let Some(lane) = Lane::of(&param.ty)
                        && given.is_some()
                        && !info.by_ref
                    {
                        values.push((index, lane, operand));
                        continue;
                    }
                    let object = matches!(operand, CalcOperand::Use(place)
                        if matches!(self.place_ty(*place)?,
                            CalcTy::Object(_) | CalcTy::Array(..) | CalcTy::Record(_)));
                    let cell = if object {
                        self.any_cell(builder, operand)?
                    } else if others.len() < plain::MAX_LIBRARY_ARGUMENTS {
                        self.read_cell(builder, module, operand, others.len())?
                    } else {
                        None
                    };
                    let Some(cell) = cell else {
                        return Ok(false);
                    };
                    others.push((index, Some(cell), (0, 0), helpers::BIND));
                }
                CalcArg::ByVal(CalcOperand::Use(place @ CalcPlace::Temp(_)))
                    if is_m4_4_supported_paramarray_param(&param.ty, info) =>
                {
                    others.push((index, None, place_addr(*place), helpers::TAKE_PACK));
                }
                CalcArg::ByRef(place) if info.by_ref && !info.variadic => {
                    let given = self.place_ty(*place)?;
                    let same_array = matches!((given, &param.ty),
                        (CalcTy::Array(given, _), CalcTy::Array(wanted, _)) if given == wanted);
                    let how = if *given == param.ty || same_array {
                        helpers::BIND
                    } else if param.ty == CalcTy::Variant && given.is_byref_variant_reference() {
                        helpers::BIND_AS_VARIANT
                    } else {
                        return Ok(false);
                    };
                    others.push((index, None, place_addr(*place), how));
                }
                _ => return Ok(false),
            }
        }
        let pointer = module.target_config().pointer_type();
        let values = values
            .into_iter()
            .map(|(index, lane, operand)| {
                let value = self.lower_lane_operand(builder, module, lane, operand)?;
                Ok((index, lane, value))
            })
            .collect::<Result<Vec<_>, JitError>>()?;
        let entry_size = std::mem::size_of::<JitEnterArg>();
        let count = others.len();
        let table = if others.is_empty() {
            builder.ins().iconst(pointer, 0)
        } else {
            let slot = builder.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                (count * entry_size) as u32,
                3,
            ));
            for (at, (param, cell, (area, index), how)) in others.into_iter().enumerate() {
                let at = at * entry_size;
                let cell = cell.unwrap_or_else(|| builder.ins().iconst(pointer, 0));
                let offset = at + std::mem::offset_of!(JitEnterArg, cell);
                builder.ins().stack_store(cell, slot, offset as i32);
                for (offset, value) in [
                    (std::mem::offset_of!(JitEnterArg, param), param as u32),
                    (std::mem::offset_of!(JitEnterArg, area), area),
                    (std::mem::offset_of!(JitEnterArg, index), index),
                    (std::mem::offset_of!(JitEnterArg, how), how),
                ] {
                    let value = builder.ins().iconst(types::I32, i64::from(value));
                    builder.ins().stack_store(value, slot, (at + offset) as i32);
                }
            }
            builder.ins().stack_addr(pointer, slot, 0)
        };
        let proc_value = builder.ins().iconst(types::I32, proc.0 as i64);
        let count = builder.ins().iconst(types::I32, count as i64);
        let status = call_address(
            self.symbols,
            builder,
            module,
            helper!(helpers::rt_jit_enter),
            &[self.run, self.state, proc_value, table, count],
            Some(types::I32),
        )
        .expect("enter status");
        self.return_if_not_ok(builder, status);
        let locals = builder.ins().load(
            pointer,
            trusted(),
            self.run,
            std::mem::offset_of!(JitRun, current.locals) as i32,
        );
        for (index, lane, value) in values {
            self.store_cell(builder, locals, slot_offset(index)?, lane, value);
        }
        let status = self.emit_entry_call(builder, module, proc);

        // A scalar result is read from the callee's slot before the frame goes.
        let result = match (dst, callee.return_local) {
            (Some(dst), Some(ret)) => {
                let lane = Lane::of(&callee.locals[ret.0].ty);
                match lane {
                    Some(lane) if self.place_lane(dst)? == Some(lane) => {
                        Some((dst, lane, slot_offset(ret.0)?))
                    }
                    _ => {
                        self.emit_leave_with_result(builder, module, proc, status, dst)?;
                        return Ok(true);
                    }
                }
            }
            _ => None,
        };
        let Some((dst, lane, offset)) = result else {
            self.emit_leave(builder, module, status);
            return Ok(true);
        };
        let vartype = builder.ins().load(types::I16, trusted(), locals, offset);
        let typed = builder.ins().icmp_imm(
            ir::condcodes::IntCC::Equal,
            vartype,
            i64::from(lane.vartype()),
        );
        let [direct, convert, next] = self.branches(builder);
        builder.ins().brif(typed, direct, &[], convert, &[]);
        self.enter_cold(builder, convert);
        self.emit_leave_with_result(builder, module, proc, status, dst)?;
        if self.is_settled(dst, lane) && !self.is_reference(dst) {
            self.settle_slot(builder, module, dst, lane)?;
        }
        self.reload(builder, dst)?;
        builder.ins().jump(next, &[]);
        self.enter(builder, direct);
        let value = self.load_payload(builder, lane, locals, offset + PAYLOAD);
        self.emit_leave(builder, module, status);
        self.store_scalar(builder, module, dst, lane, value)?;
        builder.ins().jump(next, &[]);
        self.enter(builder, next);
        Ok(true)
    }

    /// Call a member of an object. A compiled procedure of a project class is entered here; any
    /// other receiver or member takes the general path.
    pub(crate) fn emit_project_member_call_to_slot(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: Option<CalcPlace>,
        inputs: ProjectMemberCallInputs<'_>,
    ) -> Result<(), JitError> {
        let internal_receiver = matches!(
            operand_static_ty(self.program, self.func, inputs.recv)?,
            CalcTy::Object(ObjClass::Class(_) | ObjClass::Iface(_))
        );
        let kind = raw_member_invoke_kind(inputs.invoke_kind);
        let Some(kind) = helpers::project_member_kind_from_raw(kind) else {
            return self.emit_general_member_call(builder, module, dst, inputs);
        };
        let expected = self.frameless_member(&inputs, kind, dst)?;
        let site = self.literals.site(plain::MemberSite {
            name: if inputs.default_member {
                String::new()
            } else {
                inputs.name.to_owned()
            },
            early: inputs
                .early_member
                .map_or(std::ptr::null(), std::ptr::from_ref),
            kind,
            public_only: !internal_receiver,
            wants_result: dst.is_some(),
            collection: collection_method(&inputs),
            found: Cell::new(None),
            expected: expected
                .as_ref()
                .map(|(proc, _)| (self.program_index, proc.0)),
            shape: Cell::new([0; 2]),
        });
        let Some((proc, operands)) = expected else {
            return self.emit_entered_member_call(builder, module, dst, inputs, site);
        };
        let Some(receiver) = self.any_cell(builder, inputs.recv)? else {
            return self.emit_entered_member_call(builder, module, dst, inputs, site);
        };
        self.emit_frameless(
            builder,
            module,
            dst,
            proc,
            Some((receiver, site)),
            &operands,
            |builder, module| self.emit_entered_member_call(builder, module, dst, inputs, site),
        )
    }

    /// Go to `other` unless the receiver of a member call has the class for which the site
    /// expects a procedure; the object's address.
    pub(crate) fn expected_receiver(
        &self,
        builder: &mut FunctionBuilder<'_>,
        pointer: ir::Type,
        cell: Value,
        site: crate::code::Site,
        other: ir::Block,
    ) -> Value {
        use ir::condcodes::IntCC;
        let require = |builder: &mut FunctionBuilder<'_>, condition: Value| {
            let next = builder.create_block();
            builder.ins().brif(condition, next, &[], other, &[]);
            self.enter(builder, next);
        };
        let vartype = builder.ins().load(types::I16, trusted(), cell, 0);
        let object = i64::from(VarType::Object as u16);
        let is_object = builder.ins().icmp_imm(IntCC::Equal, vartype, object);
        require(builder, is_object);
        let object = builder.ins().load(pointer, trusted(), cell, PAYLOAD);
        require(builder, object);
        let layout = calcvba_runtime::object_ref::project_object_layout();
        let shape = std::mem::offset_of!(plain::MemberSite, shape);
        let shape = self.site_address(builder, site, shape);
        for (index, offset) in [0, layout.class].into_iter().enumerate() {
            let at = (index * pointer.bytes() as usize) as i32;
            let expected = builder.ins().load(pointer, trusted(), shape, at);
            let found = builder
                .ins()
                .load(pointer, trusted(), object, offset as i32);
            let same = builder.ins().icmp(IntCC::Equal, expected, found);
            require(builder, same);
        }
        let offset = layout.program as i32;
        let program = builder.ins().load(types::I32, trusted(), object, offset);
        let expected = self.program_number(builder, self.program_index);
        let same = builder.ins().icmp(IntCC::Equal, program, expected);
        require(builder, same);
        object
    }

    fn emit_entered_member_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: Option<CalcPlace>,
        inputs: ProjectMemberCallInputs<'_>,
        site: crate::code::Site,
    ) -> Result<(), JitError> {
        let mut cells = Vec::with_capacity(inputs.args.len());
        let receiver = if inputs.args.len() <= plain::MAX_LIBRARY_ARGUMENTS {
            self.any_cell(builder, inputs.recv)?
        } else {
            None
        };
        if receiver.is_some() {
            for (position, arg) in inputs.args.iter().enumerate() {
                let (operand, slot) = match arg {
                    CalcCallArg::Operand(operand) => {
                        (operand.clone(), (plain::NO_SLOT, plain::NO_SLOT))
                    }
                    CalcCallArg::ByRef(place) => (CalcOperand::Use(*place), place_addr(*place)),
                    CalcCallArg::Omitted => {
                        let pointer = module.target_config().pointer_type();
                        let none = builder.ins().iconst(pointer, 0);
                        cells.push((none, (plain::NO_SLOT, plain::NO_SLOT)));
                        continue;
                    }
                    _ => break,
                };
                let object = matches!(&operand, CalcOperand::Use(place)
                    if matches!(self.place_ty(*place)?, CalcTy::Object(_)));
                let cell = if object {
                    self.any_cell(builder, &operand)?
                } else {
                    self.operand_cell(builder, module, &operand, position)?
                };
                let Some(cell) = cell else {
                    break;
                };
                cells.push((cell, slot));
            }
        }
        let Some(receiver) = receiver.filter(|_| cells.len() == inputs.args.len()) else {
            return self.emit_general_member_call(builder, module, dst, inputs);
        };
        if let Some(dst) = dst {
            self.ensure_variant_carrier_place(dst)?;
        }
        let pointer = module.target_config().pointer_type();
        let arg_size = std::mem::size_of::<plain::MemberArg>();
        let kind = StackSlotKind::ExplicitSlot;
        let table = builder.create_sized_stack_slot(StackSlotData::new(
            kind,
            (cells.len().max(1) * arg_size) as u32,
            3,
        ));
        for (position, (cell, (area, index))) in cells.into_iter().enumerate() {
            let at = position * arg_size;
            builder.ins().stack_store(cell, table, at as i32);
            for (offset, value) in [
                (std::mem::offset_of!(plain::MemberArg, area), area),
                (std::mem::offset_of!(plain::MemberArg, index), index),
            ] {
                let value = builder.ins().iconst(types::I32, i64::from(value));
                builder
                    .ins()
                    .stack_store(value, table, (at + offset) as i32);
            }
        }
        let entry = builder.create_sized_stack_slot(StackSlotData::new(
            kind,
            std::mem::size_of::<plain::MemberEntry>() as u32,
            3,
        ));
        let site = self.site_address(builder, site, 0);
        let table = builder.ins().stack_addr(pointer, table, 0);
        let count = builder.ins().iconst(types::I32, inputs.args.len() as i64);
        let out = builder.ins().stack_addr(pointer, entry, 0);
        let result = match dst {
            Some(dst) => self.any_cell(builder, &CalcOperand::Use(dst))?,
            None => None,
        };
        let result = result.unwrap_or_else(|| builder.ins().iconst(pointer, 0));
        self.steps_to_memory(builder);
        let declined = call_address(
            self.symbols,
            builder,
            module,
            helper!(plain::rt_jit_enter_member),
            &[
                self.run, self.state, receiver, site, table, count, out, result,
            ],
            Some(types::I32),
        )
        .expect("member status");
        let [direct, other, general, next] = self.branches(builder);
        builder.ins().brif(declined, other, &[], direct, &[]);
        self.enter(builder, other);
        let done = builder.ins().icmp_imm(
            ir::condcodes::IntCC::Equal,
            declined,
            i64::from(plain::DONE),
        );
        builder.ins().brif(done, next, &[], general, &[]);
        self.enter(builder, general);
        self.emit_general_member_call(builder, module, dst, inputs)?;
        builder.ins().jump(next, &[]);
        self.enter(builder, direct);
        let address = std::mem::offset_of!(plain::MemberEntry, entry) as i32;
        let address = builder.ins().stack_load(pointer, entry, address);
        let status = self.emit_call_of(builder, module, address);
        let Some(dst) = dst else {
            self.emit_leave(builder, module, status);
            builder.ins().jump(next, &[]);
            self.enter(builder, next);
            return Ok(());
        };
        let proc = std::mem::offset_of!(plain::MemberEntry, proc) as i32;
        let proc = builder.ins().stack_load(types::I32, entry, proc);
        self.emit_leave_with_result_of(builder, module, proc, status, dst);
        builder.ins().jump(next, &[]);
        self.enter(builder, next);
        Ok(())
    }

    /// An operand in the register form of `lane`, converted as an argument of that type is.
    pub(crate) fn lower_lane_operand(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        lane: Lane,
        operand: &CalcOperand,
    ) -> Result<Value, JitError> {
        match lane {
            Lane::Bool => {
                let value = self.lower_operand_bool_i32(builder, module, operand)?;
                Ok(flag_of(builder, value))
            }
            Lane::Byte => self.lower_operand_u8_i32(builder, module, operand),
            Lane::Integer => self.lower_operand_i16_i32(builder, module, operand),
            Lane::Long => self.lower_operand_i32(builder, module, operand),
            Lane::LongLong => self.lower_operand_i64(builder, module, operand),
            Lane::Single => self.lower_operand_f32(builder, module, operand),
            Lane::Double => self.lower_operand_f64(builder, module, operand),
            Lane::Currency => self.lower_operand_currency_i64(builder, module, operand),
            Lane::Date => self.lower_operand_date_f64(builder, module, operand),
        }
    }

    fn emit_leave(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        status: Value,
    ) {
        let status = call_address(
            self.symbols,
            builder,
            module,
            helper!(helpers::rt_jit_direct_exit_noarg_sub),
            &[self.run, self.state, status],
            Some(types::I32),
        )
        .expect("leave status");
        self.return_if_not_ok(builder, status);
    }

    fn emit_leave_with_result(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        proc: FuncId,
        status: Value,
        dst: CalcPlace,
    ) -> Result<(), JitError> {
        let proc = builder.ins().iconst(types::I32, proc.0 as i64);
        self.emit_leave_with_result_of(builder, module, proc, status, dst);
        Ok(())
    }

    fn emit_leave_with_result_of(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        proc: Value,
        status: Value,
        dst: CalcPlace,
    ) {
        let (area, index) = place_addr(dst);
        let args = [area, index].map(|value| builder.ins().iconst(types::I32, i64::from(value)));
        let status = call_address(
            self.symbols,
            builder,
            module,
            helper!(helpers::rt_jit_direct_exit_noarg_func),
            &[self.run, self.state, proc, status, args[0], args[1]],
            Some(types::I32),
        )
        .expect("leave status");
        self.return_if_not_ok(builder, status);
    }

    // ── Statement boundaries, the step budget and cold exits ────────────────────────────

    /// Put the budget where a helper that runs VBA code charges it.
    pub(crate) fn steps_to_memory(&self, builder: &mut FunctionBuilder<'_>) {
        let Some(inline) = &self.inline else { return };
        self.forget_shared_views(builder);
        if !inline.steps_in_memory.replace(true) {
            let left = builder.use_var(inline.steps);
            builder
                .ins()
                .store(trusted(), left, self.state, steps_offset());
        }
    }

    /// Take the budget back before control leaves the block.
    pub(crate) fn steps_to_register(&self, builder: &mut FunctionBuilder<'_>) {
        let Some(inline) = &self.inline else { return };
        if inline.steps_in_memory.replace(false) {
            self.reload_steps(builder);
        }
    }

    fn reload_steps(&self, builder: &mut FunctionBuilder<'_>) {
        let left = builder
            .ins()
            .load(types::I64, trusted(), self.state, steps_offset());
        builder.def_var(self.inline_state().steps, left);
    }

    /// Release the previous statement's temporaries and run any waiting `Class_Terminate`.
    pub(crate) fn emit_boundary(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        at: (usize, usize),
        clear_temps_from: usize,
    ) -> Result<(), JitError> {
        let inline = self.inline_state();
        for temp in &inline.plan.resets {
            if *temp >= clear_temps_from
                && let Some((variable, lane)) =
                    self.register(CalcPlace::Temp(calcvba_ir::TempId(*temp)))
            {
                let zero = zero_of(builder, lane);
                builder.def_var(variable, zero);
            }
        }
        if self.frameless().is_some() {
            // Numbers own nothing, and no object can have started waiting since the call.
            return Ok(());
        }
        match inline.plan.boundaries.get(&at).unwrap_or(&Release::All) {
            Release::All => return self.emit_boundary_helper(builder, module, clear_temps_from),
            Release::Nothing => {}
            Release::Temps(temps) => self.emit_temps_release(builder, module, temps)?,
        }
        let busy = builder.ins().load(types::I8, trusted(), inline.pending, 0);
        let in_memory = inline.steps_in_memory.get();
        let next = builder.create_block();
        let work = builder.create_block();
        builder.ins().brif(busy, work, &[], next, &[]);
        self.enter_cold(builder, work);
        self.emit_boundary_helper(builder, module, clear_temps_from)?;
        if !in_memory {
            self.steps_to_register(builder);
        }
        builder.ins().jump(next, &[]);
        self.enter(builder, next);
        Ok(())
    }

    /// Empty temporaries. A few Variants are tested here first: a number owns nothing.
    fn emit_temps_release(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        temps: &[usize],
    ) -> Result<(), JitError> {
        let variants = temps
            .iter()
            .all(|temp| self.func.temps[*temp] == CalcTy::Variant);
        if temps.len() > 4 || !variants {
            self.call_temps_release(builder, module, temps);
            return Ok(());
        }
        let mut owns = None;
        for temp in temps {
            let place = CalcPlace::Temp(calcvba_ir::TempId(*temp));
            let (base, offset) = self.slot_address(place)?;
            let vartype = builder.ins().load(types::I16, trusted(), base, offset);
            let one = builder.ins().icmp_imm(
                ir::condcodes::IntCC::UnsignedGreaterThanOrEqual,
                vartype,
                i64::from(VarType::String as u16),
            );
            owns = Some(match owns {
                Some(others) => builder.ins().bor(others, one),
                None => one,
            });
        }
        let Some(owns) = owns else { return Ok(()) };
        let [work, next] = self.branches(builder);
        builder.ins().brif(owns, work, &[], next, &[]);
        self.enter(builder, work);
        self.call_temps_release(builder, module, temps);
        builder.ins().jump(next, &[]);
        self.enter(builder, next);
        Ok(())
    }

    pub(crate) fn call_temps_release(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        temps: &[usize],
    ) {
        let list = self.literals.list(temps);
        let list = self.symbols.bind(
            builder,
            list as usize,
            || format!("temps:{temps:?}"),
            |name| {
                let temps: Vec<usize> =
                    serde_json::from_str(name.strip_prefix("temps:").unwrap()).unwrap();
                self.literals.list(&temps) as usize
            },
        );
        let count = builder.ins().iconst(types::I32, temps.len() as i64);
        let args = [self.inline_state().temps, list, count];
        let address = helper!(plain::rt_jit_release_temps);
        call_address(self.symbols, builder, module, address, &args, None);
    }

    /// Branch to a cold block raising `fault` when `condition` holds.
    pub(crate) fn fault_if(
        &self,
        builder: &mut FunctionBuilder<'_>,
        condition: Value,
        fault: InlineFault,
    ) {
        if self.frameless().is_some() {
            return self.give_up_if(builder, condition);
        }
        let inline = self.inline_state();
        let in_memory = usize::from(inline.steps_in_memory.get());
        let raise = cold_block(builder, &inline.faults[fault as usize][in_memory], false);
        let next = builder.create_block();
        builder.ins().brif(condition, raise, &[], next, &[]);
        self.enter(builder, next);
    }

    /// The block that ends a frameless procedure without a result.
    pub(crate) fn given_up(&self, builder: &mut FunctionBuilder<'_>) -> ir::Block {
        cold_block(builder, &self.inline_state().given_up, false)
    }

    pub(crate) fn give_up_if(&self, builder: &mut FunctionBuilder<'_>, condition: Value) {
        let given_up = self.given_up(builder);
        let next = builder.create_block();
        builder.ins().brif(condition, given_up, &[], next, &[]);
        self.enter(builder, next);
    }

    /// Give a parameter of a frameless procedure its argument.
    pub(crate) fn take_argument(
        &self,
        builder: &mut FunctionBuilder<'_>,
        index: usize,
        value: Value,
    ) -> Result<(), JitError> {
        let place = CalcPlace::Local(calcvba_ir::LocalId(index));
        let (variable, _) = self.register(place).ok_or_else(|| {
            JitError::unsupported("a frameless procedure's parameters are in registers")
        })?;
        builder.def_var(variable, value);
        Ok(())
    }

    /// The type of a number an operand is known to hold.
    pub(crate) fn operand_lane(&self, operand: &CalcOperand) -> Result<Option<Lane>, JitError> {
        match operand {
            CalcOperand::Use(place) => self.place_lane(*place),
            CalcOperand::Const(value) => Ok(crate::plan::const_lane(value)),
        }
    }

    /// Not zero when a Double carries a workbook observation, which only a cell can pass on;
    /// `None` when it never does.
    pub(crate) fn observation(
        &self,
        builder: &mut FunctionBuilder<'_>,
        operand: &CalcOperand,
    ) -> Result<Option<Value>, JitError> {
        let CalcOperand::Use(place) = operand else {
            return Ok(None);
        };
        if self.place_lane(*place)? != Some(Lane::Double) {
            return Ok(None);
        }
        let header = if let Some(header) = self.header(builder, *place) {
            header
        } else if self.register(*place).is_some() {
            return Ok(None);
        } else if let Some(reference) = self.reference(*place) {
            builder
                .ins()
                .load(types::I64, trusted(), reference.header, 0)
        } else {
            let (base, offset) = self.slot_address(*place)?;
            builder.ins().load(types::I64, trusted(), base, offset)
        };
        Ok(Some(builder.ins().ushr_imm(header, 16)))
    }

    /// Not zero when a Variant variable's slot owns nothing, so that a number can replace it.
    pub(crate) fn variant_slot_is_free(
        &self,
        builder: &mut FunctionBuilder<'_>,
        place: CalcPlace,
    ) -> Result<Value, JitError> {
        let (base, offset) = self.slot_address(place)?;
        let held = builder.ins().load(types::I16, trusted(), base, offset);
        Ok(builder.ins().icmp_imm(
            ir::condcodes::IntCC::UnsignedLessThan,
            held,
            i64::from(VarType::String as u16),
        ))
    }

    pub(crate) fn store_in_variant(
        &self,
        builder: &mut FunctionBuilder<'_>,
        place: CalcPlace,
        lane: Lane,
        value: Value,
    ) -> Result<(), JitError> {
        let (base, offset) = self.slot_address(place)?;
        self.store_cell(builder, base, offset, lane, value);
        Ok(())
    }

    /// Whether an object waits for its `Class_Terminate`.
    pub(crate) fn waiting_objects(&self, builder: &mut FunctionBuilder<'_>) -> Value {
        let pending = self.inline_state().pending;
        builder.ins().load(types::I8, trusted(), pending, 0)
    }

    pub(crate) fn steps_left(&self, builder: &mut FunctionBuilder<'_>) -> Value {
        builder.use_var(self.inline_state().steps)
    }

    pub(crate) fn set_steps_left(&self, builder: &mut FunctionBuilder<'_>, steps: Value) {
        builder.def_var(self.inline_state().steps, steps);
    }

    /// The block a failed status goes to (its one parameter).
    pub(crate) fn failure_block(&self, builder: &mut FunctionBuilder<'_>) -> ir::Block {
        let inline = self.inline_state();
        let in_memory = usize::from(inline.steps_in_memory.get());
        let cell = if inline.plan.handles_errors && self.current_fault_target.is_some() {
            &inline.failure[in_memory]
        } else {
            &inline.exits[in_memory]
        };
        cold_block(builder, cell, true)
    }

    /// Leave the procedure with `status`.
    pub(crate) fn exit_with(&self, builder: &mut FunctionBuilder<'_>, status: Value) {
        let inline = self.inline_state();
        let in_memory = usize::from(inline.steps_in_memory.get());
        let exit = cold_block(builder, &inline.exits[in_memory], true);
        builder.ins().jump(exit, &[status.into()]);
    }

    /// `Return` and `Halt`: put the budget, the result and, for the program's entry procedure,
    /// every variable back in memory.
    pub(crate) fn leave(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        status: i32,
    ) -> Result<(), JitError> {
        if self.frameless().is_some() {
            let mut own: Vec<_> = self.inline_state().own_fields.iter().collect();
            own.sort_unstable_by_key(|(token, _)| **token);
            for (_, field) in own {
                if let Some(value) = field.value.filter(|_| field.written) {
                    let (cell, value) = (builder.use_var(field.cell), builder.use_var(value));
                    self.store_cell(builder, cell, 0, field.lane, value);
                }
            }
            for (id, (lane, written)) in &self.inline_state().plan.globals {
                let place = CalcPlace::Global(calcvba_ir::GlobalId(*id));
                if let Some((variable, _)) = self.register(place).filter(|_| *written) {
                    let value = builder.use_var(variable);
                    let globals = self.inline_state().globals;
                    self.store_cell(builder, globals, slot_offset(*id)?, *lane, value);
                }
            }
            let mut returned = vec![self.steps_left(builder)];
            if let Some((result, _)) = self.frameless_result()? {
                returned.push(builder.use_var(result));
            }
            for (param, _) in self.written_registers()? {
                returned.push(builder.use_var(param));
            }
            builder.ins().return_(&returned);
            return Ok(());
        }
        if status == ST_OK {
            self.leave_enough_steps(builder, module)?;
        }
        self.store_text_result(builder, module)?;
        self.steps_to_memory(builder);
        self.store_visible(builder)?;
        let status = builder.ins().iconst(types::I32, i64::from(status));
        builder.ins().return_(&[status]);
        Ok(())
    }

    fn frameless_result(&self) -> Result<Option<(Variable, Lane)>, JitError> {
        let Some(local) = self.func.return_local else {
            return Ok(None);
        };
        let result = self.register(CalcPlace::Local(local)).ok_or_else(|| {
            JitError::unsupported("a frameless procedure's result is in a register")
        })?;
        Ok(Some(result))
    }

    /// The ByRef numbers a frameless procedure writes.
    fn written_registers(&self) -> Result<Vec<(Variable, Lane)>, JitError> {
        self.written_params()
            .map(|index| {
                self.register(CalcPlace::Local(calcvba_ir::LocalId(index)))
                    .ok_or_else(|| {
                        JitError::unsupported("a frameless procedure's parameters are in registers")
                    })
            })
            .collect()
    }

    fn store_visible(&self, builder: &mut FunctionBuilder<'_>) -> Result<(), JitError> {
        let inline = self.inline_state();
        for index in 0..self.func.locals.len() {
            let place = CalcPlace::Local(calcvba_ir::LocalId(index));
            if (inline.snapshot || self.func.return_local.is_some_and(|id| id.0 == index))
                && let Some((variable, lane)) = self.register(place)
            {
                let value = builder.use_var(variable);
                self.store_slot(builder, place, lane, value)?;
            }
        }
        Ok(())
    }

    /// Emit the cold blocks the finished IR block needs, in a procedure that handles errors.
    pub(crate) fn end_block(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
    ) -> Result<(), JitError> {
        if self.inline_state().plan.handles_errors {
            self.emit_stopped(builder, module)?;
            self.emit_faults(builder, module);
            for in_memory in [false, true] {
                let inline = self.inline_state();
                let Some(block) = inline.failure[usize::from(in_memory)].take() else {
                    continue;
                };
                builder.switch_to_block(block);
                let status = builder.block_params(block)[0];
                if in_memory {
                    self.reload_steps(builder);
                }
                self.leave_or_land(builder, status, in_memory);
            }
        }
        Ok(())
    }

    /// Where blocks go that get no more steps. The number of steps is a new 0 here: each block's own
    /// would be one more value alive to the end of the code, and V8's quick compiler takes time
    /// for each such value at every branch.
    fn emit_stopped(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &impl Module,
    ) -> Result<(), JitError> {
        let inline = self.inline_state();
        if let Some(block) = inline.short.take() {
            builder.switch_to_block(block);
            self.stop(builder, module)?;
            let stopped = cold_block(builder, &inline.stopped, false);
            builder.ins().jump(stopped, &[]);
        }
        let Some(block) = inline.stopped.take() else {
            return Ok(());
        };
        builder.switch_to_block(block);
        let status = self.status_without_steps(builder);
        let none = builder.ins().iconst(types::I64, 0);
        builder.def_var(inline.steps, none);
        self.leave_or_land(builder, status, false);
        Ok(())
    }

    /// Go to the handler with an error, and out of the procedure with any other status.
    fn leave_or_land(&self, builder: &mut FunctionBuilder<'_>, status: Value, in_memory: bool) {
        let exit = cold_block(
            builder,
            &self.inline_state().exits[usize::from(in_memory)],
            true,
        );
        let handles_errors = self.inline_state().plan.handles_errors;
        let Some(target) = self.current_fault_target.filter(|_| handles_errors) else {
            builder.ins().jump(exit, &[status.into()]);
            return;
        };
        let is_fault =
            builder
                .ins()
                .icmp_imm(ir::condcodes::IntCC::Equal, status, i64::from(ST_FAULT));
        builder
            .ins()
            .brif(is_fault, target, &[], exit, &[status.into()]);
    }

    fn emit_faults(&self, builder: &mut FunctionBuilder<'_>, module: &mut impl Module) {
        let inline = self.inline_state();
        for (fault, cells) in inline.faults.iter().enumerate() {
            for (in_memory, cell) in cells.iter().enumerate() {
                let Some(block) = cell.take() else {
                    continue;
                };
                builder.switch_to_block(block);
                let mut args = vec![self.state];
                let address = if fault == InlineFault::Overflow as usize {
                    helper!(helpers::rt_jit_raise_overflow)
                } else {
                    let source = &self.program.unit_name;
                    args.extend([
                        builder.ins().iconst(types::I32, 6),
                        builder.ins().iconst(types::I32, 0),
                        self.unit(builder),
                        builder.ins().iconst(types::I32, source.len() as i64),
                    ]);
                    helper!(rt_raise_error_number)
                };
                let status = call_address(
                    self.symbols,
                    builder,
                    module,
                    address,
                    &args,
                    Some(types::I32),
                )
                .expect("fault status");
                inline.steps_in_memory.set(in_memory != 0);
                let failure = self.failure_block(builder);
                builder.ins().jump(failure, &[status.into()]);
            }
        }
    }

    /// Emit the pending cold exits. Later blocks start a fresh set.
    pub(crate) fn emit_exits(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
    ) -> Result<(), JitError> {
        let inline = self.inline_state();
        if self.frameless().is_some() {
            let Some(block) = inline.given_up.take() else {
                return Ok(());
            };
            builder.switch_to_block(block);
            self.undo_changes(builder);
            let mut returned = vec![builder.ins().iconst(types::I64, crate::frameless::GAVE_UP)];
            if let Some((_, lane)) = self.frameless_result()? {
                returned.push(zero_of(builder, lane));
            }
            for (_, lane) in self.written_registers()? {
                returned.push(zero_of(builder, lane));
            }
            builder.ins().return_(&returned);
            return Ok(());
        }
        self.emit_stopped(builder, module)?;
        self.emit_faults(builder, module);
        for in_memory in [false, true] {
            let Some(block) = inline.exits[usize::from(in_memory)].take() else {
                continue;
            };
            builder.switch_to_block(block);
            let status = builder.block_params(block)[0];
            inline.steps_in_memory.set(in_memory);
            self.steps_to_memory(builder);
            if inline.snapshot {
                self.store_visible(builder)?;
            }
            let nowhere = builder.ins().iconst(types::I64, -1);
            self.set_gave_up_at(builder, nowhere);
            let lands = i64::from(!inline.plan.handles_errors);
            let lands = builder.ins().iconst(types::I32, lands);
            let status = call_address(
                self.symbols,
                builder,
                module,
                helper!(helpers::rt_jit_unwind),
                &[self.state, status, lands],
                Some(types::I32),
            )
            .expect("unwind status");
            builder.ins().return_(&[status]);
        }
        Ok(())
    }

    pub(crate) fn branches<const N: usize>(
        &self,
        builder: &mut FunctionBuilder<'_>,
    ) -> [ir::Block; N] {
        std::array::from_fn(|_| builder.create_block())
    }

    /// Continue in a block all of whose predecessors are already emitted.
    pub(crate) fn enter(&self, builder: &mut FunctionBuilder<'_>, block: ir::Block) {
        builder.switch_to_block(block);
        builder.seal_block(block);
    }

    pub(crate) fn enter_cold(&self, builder: &mut FunctionBuilder<'_>, block: ir::Block) {
        builder.set_cold_block(block);
        self.enter(builder, block);
    }
}

fn steps_offset() -> i32 {
    (EXEC_STEPS_OFFSET + StepBudget::REMAINING_OFFSET) as i32
}

/// The first word of a slot of this type: its `VARTYPE` and clear reserved words.
fn header_of(builder: &mut FunctionBuilder<'_>, lane: Lane) -> Value {
    builder.ins().iconst(types::I64, i64::from(lane.vartype()))
}

fn zero_of(builder: &mut FunctionBuilder<'_>, lane: Lane) -> Value {
    match lane.register() {
        types::F32 => builder.ins().f32const(0.0),
        types::F64 => builder.ins().f64const(0.0),
        ty => builder.ins().iconst(ty, 0),
    }
}

/// A number, Boolean, Empty or Null constant in register form.
fn constant_scalar(builder: &mut FunctionBuilder<'_>, value: &CalcConst) -> Option<(Value, Lane)> {
    let mut integer = |value: i64, lane: Lane| (builder.ins().iconst(lane.register(), value), lane);
    Some(match value {
        CalcConst::Bool(value) => integer(i64::from(*value), Lane::Bool),
        CalcConst::I16(value) => integer(i64::from(*value), Lane::Integer),
        CalcConst::I32(value) => integer(i64::from(*value), Lane::Long),
        CalcConst::I64(value) => integer(*value, Lane::LongLong),
        CalcConst::Currency(value) => integer(*value, Lane::Currency),
        CalcConst::F32(bits) => {
            let value = builder.ins().f32const(Ieee32::with_bits(*bits));
            (value, Lane::Single)
        }
        CalcConst::F64(bits) => {
            let value = builder.ins().f64const(Ieee64::with_bits(*bits));
            (value, Lane::Double)
        }
        CalcConst::Date(bits) => {
            let value = builder.ins().f64const(Ieee64::with_bits(*bits));
            (value, Lane::Date)
        }
        _ => return None,
    })
}

/// The `VARTYPE` of an array cell whose elements inline code can address.
pub(crate) fn element_vartype(element: &CalcTy) -> Option<u16> {
    let element = match element {
        CalcTy::Record(_) => VarType::Record as u16,
        element => Lane::of(element)?.vartype(),
    };
    Some(calcvba_automation::abi::VT_ARRAY | element)
}

fn field_lane(kind: &calcvba_runtime::VbaRecordFieldKind) -> Option<Lane> {
    use calcvba_runtime::VbaRecordFieldKind as Kind;
    Some(match kind {
        Kind::Boolean => Lane::Bool,
        Kind::Byte => Lane::Byte,
        Kind::Integer => Lane::Integer,
        Kind::Long => Lane::Long,
        Kind::LongLong => Lane::LongLong,
        Kind::Single => Lane::Single,
        Kind::Double => Lane::Double,
        Kind::Currency => Lane::Currency,
        Kind::Date => Lane::Date,
        _ => return None,
    })
}

/// The Collection method a member call names, as VM3 matches it.
fn collection_method(inputs: &ProjectMemberCallInputs<'_>) -> Option<CollectionMethod> {
    if inputs.default_member || inputs.name.is_empty() {
        return (!inputs.args.is_empty()).then_some(CollectionMethod::Item);
    }
    [
        ("Add", CollectionMethod::Add),
        ("Item", CollectionMethod::Item),
        ("Count", CollectionMethod::Count),
        ("Remove", CollectionMethod::Remove),
    ]
    .into_iter()
    .find_map(|(name, method)| inputs.name.eq_ignore_ascii_case(name).then_some(method))
}

/// The `VARTYPE` and size of an element that may own what it holds.
fn owning_shape(kind: ElementKind) -> (u16, u32) {
    let pointer = calcvba_automation::abi::POINTER_SLOT_SIZE as u32;
    match kind {
        ElementKind::Text => (VT_BSTR_VALUE, pointer),
        ElementKind::Object => (VT_DISPATCH_VALUE, pointer),
        ElementKind::Variant => (VT_VARIANT_VALUE, SLOT_SIZE as u32),
        ElementKind::Number(_) => unreachable!("number elements have their own lane"),
    }
}

fn element_size(lane: Lane) -> u32 {
    match lane {
        Lane::Byte => 1,
        Lane::Bool | Lane::Integer => 2,
        Lane::Long | Lane::Single => 4,
        Lane::LongLong | Lane::Double | Lane::Currency | Lane::Date => 8,
    }
}

fn operand_kind(lane: Lane) -> i32 {
    match lane {
        Lane::Bool => JIT_VARIANT_OPERAND_BOOL,
        Lane::Integer => JIT_VARIANT_OPERAND_I16,
        Lane::LongLong => JIT_VARIANT_OPERAND_I64,
        _ => JIT_VARIANT_OPERAND_I32,
    }
}

pub(crate) fn cold_block(
    builder: &mut FunctionBuilder<'_>,
    cell: &Cell<Option<ir::Block>>,
    status: bool,
) -> ir::Block {
    if let Some(block) = cell.get() {
        return block;
    }
    let block = builder.create_block();
    builder.set_cold_block(block);
    if status {
        builder.append_block_param(block, types::I32);
    }
    cell.set(Some(block));
    block
}
