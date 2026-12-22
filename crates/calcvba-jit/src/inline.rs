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
use crate::plan::{Lane, Plan, Release};
use calcvba_rt_abi::{EXEC_STEPS_OFFSET, ST_ABORT, StepBudget};
use cranelift_frontend::Variable;
use std::cell::{Cell, RefCell};

const SLOT_SIZE: usize = std::mem::size_of::<Variant>();
const PAYLOAD: i32 = calcvba_automation::abi::PAYLOAD_OFFSET as i32;

/// Where a ByRef scalar parameter's value lives. `payload` is null when the argument is not a
/// cell of the declared type; the helpers then convert it. `header` is the cell's first word,
/// or a scratch word when the argument is bare storage (an array element or a UDT field).
#[derive(Clone, Copy)]
struct Reference {
    payload: Value,
    header: Value,
}

/// The faults inline code raises itself.
#[derive(Clone, Copy)]
pub(crate) enum InlineFault {
    Overflow,
    /// A Single or Double result past its type, raised with the project's name as its source.
    FloatOverflow,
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
    /// The host's step budget, held in a register between helper calls.
    steps: Variable,
    /// The budget is currently in memory, where a helper can charge it.
    steps_in_memory: Cell<bool>,
    /// Places the current instruction stored itself.
    stored: RefCell<Vec<CalcPlace>>,
    /// The program's entry procedure: the host reads its variables when it returns.
    snapshot: bool,
    /// Cold blocks by `steps_in_memory`. `failure` and `faults` belong to the current block of
    /// a procedure that handles errors, else to the whole procedure.
    exits: [Cell<Option<ir::Block>>; 2],
    failure: [Cell<Option<ir::Block>>; 2],
    faults: [[Cell<Option<ir::Block>>; 2]; 2],
    exhausted: Cell<Option<ir::Block>>,
    /// Cells on the native stack for operands that are not in a slot, by operand position.
    scratch: [Cell<Option<ir::StackSlot>>; plain::MAX_LIBRARY_ARGUMENTS],
    /// The cell addresses of a library call's arguments.
    addresses: Cell<Option<ir::StackSlot>>,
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

/// Call a runtime function at its absolute address.
pub(crate) fn call_address(
    builder: &mut FunctionBuilder<'_>,
    module: &impl Module,
    address: *const u8,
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
    let pointer = module.target_config().pointer_type();
    let address = builder.ins().iconst(pointer, address as i64);
    let call = builder.ins().call_indirect(signature, address, args);
    builder.inst_results(call).first().copied()
}

impl Inline {
    pub(crate) fn steps_in_memory(&self) -> bool {
        self.steps_in_memory.get()
    }
    pub(crate) fn set_steps_in_memory(&self, in_memory: bool) {
        self.steps_in_memory.set(in_memory);
    }
}

impl LowerFunc<'_> {
    /// Load the frame's addresses, the step budget and the parameters kept in registers.
    pub(crate) fn begin_inline(
        &mut self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
    ) -> Result<(), JitError> {
        let pointer = module.target_config().pointer_type();
        let plan = Plan::new(self.func);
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
        let mut places: Vec<_> = plan
            .registers
            .iter()
            .map(|(place, lane)| (*place, *lane))
            .collect();
        places.sort_unstable_by_key(|(place, _)| place_addr(*place));
        let mut variables = HashMap::with_capacity(places.len());
        for (place, lane) in places {
            if matches!(place, CalcPlace::Temp(temp) if plan.constants.contains_key(&temp.0)) {
                continue;
            }
            let variable = builder.declare_var(lane.register());
            let zero = builder.ins().iconst(lane.register(), 0);
            builder.def_var(variable, zero);
            variables.insert(place, (variable, lane));
        }
        self.inline = Some(Inline {
            plan,
            locals,
            temps,
            globals,
            pending,
            references: HashMap::new(),
            variables,
            steps,
            steps_in_memory: Cell::new(false),
            stored: RefCell::default(),
            snapshot,
            exits: Default::default(),
            failure: Default::default(),
            faults: Default::default(),
            exhausted: Cell::new(None),
            scratch: Default::default(),
            addresses: Cell::new(None),
        });

        for (index, local) in self
            .func
            .locals
            .iter()
            .enumerate()
            .take(self.func.param_count)
        {
            let array = match &local.ty {
                CalcTy::Array(element, _) => Lane::of(element),
                _ => None,
            };
            let Some(lane) = Lane::of(&local.ty).or(array) else {
                continue;
            };
            let vartype = match array {
                Some(_) => calcvba_automation::abi::VT_ARRAY | lane.vartype(),
                None => lane.vartype(),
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
                    builder,
                    module,
                    helpers::rt_jit_reference as *const u8,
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
            if array.is_none() && lane.in_registers() {
                self.settle_slot(builder, module, place, lane)?;
            }
            if let Some((variable, lane)) = self.register(place) {
                let value = self.load_slot(builder, place, lane)?;
                builder.def_var(variable, value);
            }
        }
        Ok(())
    }

    fn inline_state(&self) -> &Inline {
        self.inline.as_ref().expect("inline state")
    }

    fn register(&self, place: CalcPlace) -> Option<(Variable, Lane)> {
        self.inline.as_ref()?.variables.get(&place).copied()
    }

    /// The constant an operand is known to hold, in the plan's terms (True is -1).
    pub(crate) fn known(&self, operand: &CalcOperand) -> Option<i64> {
        self.inline.as_ref()?.plan.constant(operand)
    }

    fn slot_address(&self, place: CalcPlace) -> Result<(Value, i32), JitError> {
        let inline = self.inline_state();
        Ok(match place {
            CalcPlace::Local(id) => (inline.locals, slot_offset(id.0)?),
            CalcPlace::Temp(id) => (inline.temps, slot_offset(id.0)?),
            CalcPlace::Global(id) => (inline.globals, slot_offset(id.0)?),
        })
    }

    /// The lane inline code may access `place` in.
    fn place_lane(&self, place: CalcPlace) -> Result<Option<Lane>, JitError> {
        let reference = matches!(place, CalcPlace::Temp(temp)
            if self.inline_state().plan.references.contains(&temp.0));
        let ty = place_ty(self.program, self.func, place)?;
        Ok(if reference { None } else { Lane::of(ty) })
    }

    /// Whether `place` is a ByRef parameter, whose slot may only name another one.
    pub(crate) fn is_reference(&self, place: CalcPlace) -> bool {
        matches!(place, CalcPlace::Local(id)
            if self.func.locals[id.0].param.as_ref().is_some_and(|info| info.by_ref))
    }

    fn reference(&self, place: CalcPlace) -> Option<Reference> {
        let CalcPlace::Local(id) = place else {
            return None;
        };
        self.inline_state().references.get(&id.0).copied()
    }

    fn load_payload(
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
    fn store_payload(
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
        self.store_cell(builder, base, offset, lane, value);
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
        let header = builder.ins().iconst(types::I64, i64::from(lane.vartype()));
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
            if lane.in_registers() {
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
            Lane::Bool => (helpers::rt_jit_load_bool as *const u8, types::I32),
            Lane::Byte | Lane::Integer | Lane::Long => {
                (helpers::rt_jit_load_i32 as *const u8, types::I32)
            }
            Lane::LongLong | Lane::Currency => (helpers::rt_jit_load_i64 as *const u8, types::I64),
            Lane::Single => (helpers::rt_jit_load_f32 as *const u8, types::F32),
            Lane::Double | Lane::Date => (helpers::rt_jit_load_f64 as *const u8, types::F64),
        };
        let mut value =
            call_address(builder, module, address, &args, Some(ty)).expect("loaded value");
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
            Lane::Bool => helpers::rt_jit_store_bool as *const u8,
            Lane::Byte => helpers::rt_jit_store_u8 as *const u8,
            Lane::Integer => helpers::rt_jit_store_i16 as *const u8,
            Lane::Long => helpers::rt_jit_store_i32 as *const u8,
            Lane::LongLong => helpers::rt_jit_store_i64 as *const u8,
            Lane::Single => helpers::rt_jit_store_f32 as *const u8,
            Lane::Double => helpers::rt_jit_store_f64 as *const u8,
            Lane::Currency => helpers::rt_jit_store_currency_i64 as *const u8,
            Lane::Date => helpers::rt_jit_store_date_f64 as *const u8,
        };
        let status = call_address(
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
        if lane == Lane::Byte {
            // There is no by-value Byte operand: read it from the slot.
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
        let Some(inline) = &self.inline else {
            return Ok(());
        };
        for place in calcvba_ir::analysis::written_places(inst) {
            if inline.stored.borrow().contains(&place) || self.is_reference(place) {
                continue;
            }
            let Some(lane) = self.place_lane(place)?.filter(|lane| lane.in_registers()) else {
                continue;
            };
            self.settle_slot(builder, module, place, lane)?;
            if let Some((variable, lane)) = self.register(place) {
                let value = self.load_slot(builder, place, lane)?;
                builder.def_var(variable, value);
            }
        }
        Ok(())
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
            builder,
            module,
            helpers::rt_jit_settle_slot as *const u8,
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
            (Lane::LongLong, ArithOp::IntDiv) => rt_div_i64 as *const u8,
            (Lane::LongLong, _) => rt_rem_i64 as *const u8,
            (_, ArithOp::IntDiv) => rt_div_i32 as *const u8,
            _ => rt_rem_i32 as *const u8,
        };
        let status = call_address(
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

    /// The element lane of an array inline code may index, if `place` is one.
    fn element_lane(&self, place: CalcPlace) -> Result<Option<Lane>, JitError> {
        if self.inline.is_none()
            || matches!(place, CalcPlace::Temp(_))
            || (self.is_reference(place) && self.reference(place).is_none())
        {
            return Ok(None);
        }
        Ok(match place_ty(self.program, self.func, place)? {
            CalcTy::Array(element, _) => Lane::of(element),
            _ => None,
        })
    }

    /// The address of a one-dimensional array's element. Control goes to `other` for anything
    /// else: an array not allocated or of another shape, or a subscript outside its bounds.
    fn emit_element_address(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &impl Module,
        array: CalcPlace,
        (vartype, size): (u16, u32),
        index: Value,
        other: ir::Block,
    ) -> Result<Value, JitError> {
        use calcvba_automation::abi::VT_ARRAY;
        use calcvba_automation::safe_array::layout;
        let pointer = module.target_config().pointer_type();
        let require = |builder: &mut FunctionBuilder<'_>, condition: Value| {
            let next = builder.create_block();
            builder.ins().brif(condition, next, &[], other, &[]);
            self.enter(builder, next);
        };
        let (cell, offset) = if let Some(reference) = self.reference(array) {
            require(builder, reference.payload);
            (reference.payload, 0)
        } else {
            let (base, offset) = self.slot_address(array)?;
            let held = builder.ins().load(types::I16, trusted(), base, offset);
            let typed = builder.ins().icmp_imm(
                ir::condcodes::IntCC::Equal,
                held,
                i64::from(VT_ARRAY | vartype),
            );
            require(builder, typed);
            (base, offset + PAYLOAD)
        };
        let descriptor = builder.ins().load(pointer, trusted(), cell, offset);
        require(builder, descriptor);
        let field = |offset: usize| offset as i32;
        let rank = builder
            .ins()
            .load(types::I16, trusted(), descriptor, field(layout::DIMENSIONS));
        let one = builder.ins().icmp_imm(ir::condcodes::IntCC::Equal, rank, 1);
        require(builder, one);
        let lower = builder.ins().load(
            types::I32,
            trusted(),
            descriptor,
            field(layout::LOWER_BOUND),
        );
        let count = builder
            .ins()
            .load(types::I32, trusted(), descriptor, field(layout::COUNT));
        // The last subscript is itself a Long, so one below the lower bound wraps past `count`.
        let position = builder.ins().isub(index, lower);
        let inside = builder
            .ins()
            .icmp(ir::condcodes::IntCC::UnsignedLessThan, position, count);
        require(builder, inside);
        let data = builder
            .ins()
            .load(pointer, trusted(), descriptor, field(layout::DATA));
        let position = if pointer == types::I32 {
            position
        } else {
            builder.ins().uextend(pointer, position)
        };
        let distance = builder.ins().imul_imm(position, i64::from(size));
        Ok(builder.ins().iadd(data, distance))
    }

    /// Read `array(index)` of a scalar element type into a variable of that type. False when
    /// the helper has to do it all.
    pub(crate) fn emit_element_get<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        dst: CalcPlace,
        array: CalcPlace,
        index: &CalcOperand,
        through_helper: impl Fn(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<bool, JitError> {
        let Some(lane) = self.element_lane(array)? else {
            return Ok(false);
        };
        if self.place_lane(dst)? != Some(lane) || self.is_reference(dst) {
            return Ok(false);
        }
        let index = self.lower_operand_i32(builder, module, index)?;
        let in_memory = self.inline_state().steps_in_memory.get();
        let [other, next] = self.branches(builder);
        let size = element_size(lane);
        let address = self.emit_element_address(
            builder,
            module,
            array,
            (lane.vartype(), size),
            index,
            other,
        )?;
        let value = self.load_payload(builder, lane, address, 0);
        self.store_scalar(builder, module, dst, lane, value)?;
        builder.ins().jump(next, &[]);
        self.enter_cold(builder, other);
        through_helper(builder, module)?;
        if lane.in_registers() {
            self.settle_slot(builder, module, dst, lane)?;
        }
        if let Some((variable, lane)) = self.register(dst) {
            let value = self.load_slot(builder, dst, lane)?;
            builder.def_var(variable, value);
        }
        self.rejoin(builder, in_memory, next);
        Ok(true)
    }

    /// Write `array(index)` of a scalar element type. False when the helper has to do it all.
    pub(crate) fn emit_element_set<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        array: CalcPlace,
        index: &CalcOperand,
        value: &CalcOperand,
        through_helper: impl Fn(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<bool, JitError> {
        let Some(lane) = self.element_lane(array)? else {
            return Ok(false);
        };
        let CalcOperand::Use(source) = value else {
            return Ok(false);
        };
        if self.place_lane(*source)? != Some(lane) {
            return Ok(false);
        }
        let index = self.lower_operand_i32(builder, module, index)?;
        let (value, _) = self
            .load_scalar(builder, module, *source)?
            .expect("scalar source");
        let in_memory = self.inline_state().steps_in_memory.get();
        let [other, next] = self.branches(builder);
        let size = element_size(lane);
        let address = self.emit_element_address(
            builder,
            module,
            array,
            (lane.vartype(), size),
            index,
            other,
        )?;
        self.store_payload(builder, lane, value, address);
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
    fn slot_cell(
        &self,
        builder: &mut FunctionBuilder<'_>,
        place: CalcPlace,
    ) -> Result<Option<Value>, JitError> {
        let ty = place_ty(self.program, self.func, place)?;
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

    /// The address of a cell holding an operand's value: its slot, a literal's cell, or a
    /// scratch cell at `position`.
    fn operand_cell(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &impl Module,
        operand: &CalcOperand,
        position: usize,
    ) -> Result<Option<Value>, JitError> {
        let pointer = module.target_config().pointer_type();
        let literal = |builder: &mut FunctionBuilder<'_>, text: Option<&str>| {
            let cell = self.literals.cell(text);
            Ok(Some(builder.ins().iconst(pointer, cell as i64)))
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
        // The second pointer of a record's payload; clear in every other cell.
        let zero = builder.ins().iconst(types::I64, 0);
        builder.ins().store(trusted(), zero, cell, PAYLOAD + 8);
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

    /// Call a plain helper and, when it declines, the general one.
    fn emit_plain<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        address: *const u8,
        args: &[Value],
        general: impl FnOnce(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<(), JitError> {
        let declined = call_address(builder, module, address, args, Some(types::I32))
            .expect("plain helper status");
        let in_memory = self.inline_state().steps_in_memory.get();
        let [other, next] = self.branches(builder);
        builder.ins().brif(declined, other, &[], next, &[]);
        self.enter_cold(builder, other);
        general(builder, module)?;
        self.rejoin(builder, in_memory, next);
        Ok(())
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
        let BinaryVariantOperands { lhs, rhs } = operands;
        let left = self.operand_cell(builder, module, lhs, 0)?;
        let right = self.operand_cell(builder, module, rhs, 1)?;
        if let (Some(left), Some(right), Some(out)) = (left, right, self.slot_cell(builder, dst)?) {
            let op_value = builder.ins().iconst(types::I32, i64::from(op));
            let mode_value = builder.ins().iconst(types::I32, i64::from(mode));
            return self.emit_plain(
                builder,
                module,
                plain::rt_jit_plain_arith as *const u8,
                &[left, right, out, op_value, mode_value],
                |builder, module| {
                    let operands = BinaryVariantOperands { lhs, rhs };
                    self.emit_general_arith(builder, module, dst, op, mode, operands)
                },
            );
        }
        let operands = BinaryVariantOperands { lhs, rhs };
        self.emit_general_arith(builder, module, dst, op, mode, operands)
    }

    pub(crate) fn emit_variant_concat_slot_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        lhs: &CalcOperand,
        rhs: &CalcOperand,
    ) -> Result<(), JitError> {
        let left = self.operand_cell(builder, module, lhs, 0)?;
        let right = self.operand_cell(builder, module, rhs, 1)?;
        if let (Some(left), Some(right), Some(out)) = (left, right, self.slot_cell(builder, dst)?) {
            return self.emit_plain(
                builder,
                module,
                plain::rt_jit_plain_concat as *const u8,
                &[left, right, out],
                |builder, module| self.emit_general_concat(builder, module, dst, lhs, rhs),
            );
        }
        self.emit_general_concat(builder, module, dst, lhs, rhs)
    }

    pub(crate) fn emit_variant_numeric_coerce_slot_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        target: NumericCoerceTarget,
        src: &CalcOperand,
    ) -> Result<(), JitError> {
        let source = self.operand_cell(builder, module, src, 0)?;
        if let (Some(source), Some(out)) = (source, self.slot_cell(builder, dst)?) {
            let mode = raw_numeric_target(target)?;
            let mode = builder.ins().iconst(types::I32, i64::from(mode));
            let args = [source, out, mode];
            let address = plain::rt_jit_plain_numeric as *const u8;
            let general = |builder: &mut FunctionBuilder<'_>, module: &mut _| {
                self.emit_general_numeric_coerce(builder, module, dst, target, src)
            };
            // A Double already is one: copy it, with any workbook observation in its header.
            let copies = target == NumericCoerceTarget::Double
                && matches!(src, CalcOperand::Use(place) if self.register(*place).is_none())
                && self.place_lane(dst)? == Some(Lane::Double);
            if !copies {
                return self.emit_plain(builder, module, address, &args, general);
            }
            let in_memory = self.inline_state().steps_in_memory.get();
            let [direct, convert, next] = self.branches(builder);
            let header = builder.ins().load(types::I64, trusted(), source, 0);
            let vartype = builder.ins().ireduce(types::I16, header);
            let typed = builder.ins().icmp_imm(
                ir::condcodes::IntCC::Equal,
                vartype,
                i64::from(Lane::Double.vartype()),
            );
            builder.ins().brif(typed, direct, &[], convert, &[]);
            self.enter(builder, convert);
            self.emit_plain(builder, module, address, &args, general)?;
            builder.ins().jump(next, &[]);
            self.enter(builder, direct);
            let value = builder.ins().load(types::I64, trusted(), source, PAYLOAD);
            builder.ins().store(trusted(), header, out, 0);
            builder.ins().store(trusted(), value, out, PAYLOAD);
            builder.ins().jump(next, &[]);
            self.enter(builder, next);
            self.inline_state().steps_in_memory.set(in_memory);
            return Ok(());
        }
        self.emit_general_numeric_coerce(builder, module, dst, target, src)
    }

    /// Whether `operand` is a temporary this read may take the value of.
    fn takes(&self, operand: &CalcOperand) -> i64 {
        i64::from(matches!(operand, CalcOperand::Use(CalcPlace::Temp(temp))
            if self.inline_state().plan.movable.contains(&temp.0)))
    }

    pub(crate) fn emit_variant_string_coerce_slot_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        src: &CalcOperand,
    ) -> Result<(), JitError> {
        let source = self.operand_cell(builder, module, src, 0)?;
        if let (Some(source), Some(out)) = (source, self.slot_cell(builder, dst)?) {
            let take = builder.ins().iconst(types::I32, self.takes(src));
            return self.emit_plain(
                builder,
                module,
                plain::rt_jit_plain_string as *const u8,
                &[source, out, take],
                |builder, module| self.emit_general_string_coerce(builder, module, dst, src),
            );
        }
        self.emit_general_string_coerce(builder, module, dst, src)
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
            self.emit_general_store(builder, module, dst, value)
        };
        let dst_ty = place_ty(self.program, self.func, dst)?;
        if self.inline.is_none() || !matches!(dst_ty, CalcTy::Variant | CalcTy::Str) {
            return general(builder, module);
        }
        let Some(source) = self.operand_cell(builder, module, value, 0)? else {
            return general(builder, module);
        };
        let Some(out) = self.slot_cell(builder, dst)? else {
            return general(builder, module);
        };
        let take = builder.ins().iconst(types::I32, self.takes(value));
        let args = [source, out, take];
        let address = plain::rt_jit_plain_copy as *const u8;
        if *dst_ty == CalcTy::Str {
            return self.emit_plain(builder, module, address, &args, general);
        }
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
        self.emit_plain(builder, module, address, &args, general)?;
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
            let Some(cell) = self.operand_cell(builder, module, arg, position)? else {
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
        let status = call_address(
            builder,
            module,
            plain::rt_jit_plain_library as *const u8,
            &[self.state, numbers[0], numbers[1], table, numbers[2], out],
            Some(types::I32),
        )
        .expect("library status");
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
        Ok(true)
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
        let slot = self.entries.wrapping_add(proc.0);
        let slot = builder.ins().iconst(pointer, slot as i64);
        // The enter helpers fill the entry before the first call.
        let entry = builder.ins().load(pointer, trusted(), slot, 0);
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

    /// Call a procedure of this program whose ByVal arguments are all scalars and whose ByRef
    /// arguments all name variables of the parameter's type. False for any other call.
    pub(crate) fn emit_direct_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: Option<CalcPlace>,
        proc: FuncId,
        args: &[CalcArg],
    ) -> Result<bool, JitError> {
        let callee = &self.program.funcs[proc.0];
        let mut references = Vec::new();
        let mut values = Vec::new();
        for (index, arg) in args.iter().enumerate() {
            let param = &callee.locals[index];
            let Some(info) = &param.param else {
                return Ok(false);
            };
            match arg {
                CalcArg::ByVal(operand) if !info.by_ref && !info.variadic => {
                    let Some(lane) = Lane::of(&param.ty) else {
                        return Ok(false);
                    };
                    if let CalcOperand::Use(place) = operand
                        && Lane::of(place_ty(self.program, self.func, *place)?).is_none()
                    {
                        return Ok(false);
                    }
                    values.push((index, lane, operand));
                }
                CalcArg::ByRef(place) if info.by_ref && !info.variadic => {
                    let given = place_ty(self.program, self.func, *place)?;
                    let same_array = matches!((given, &param.ty),
                        (CalcTy::Array(given, _), CalcTy::Array(wanted, _)) if given == wanted);
                    if *given != param.ty && !same_array {
                        return Ok(false);
                    }
                    references.push((index, *place));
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
        let entry_size = std::mem::size_of::<JitReferenceArg>();
        let table = if references.is_empty() {
            builder.ins().iconst(pointer, 0)
        } else {
            let slot = builder.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                (references.len() * entry_size) as u32,
                2,
            ));
            for (at, (param, place)) in references.iter().enumerate() {
                let (area, index) = place_addr(*place);
                for (word, value) in [*param as u32, area, index].into_iter().enumerate() {
                    let value = builder.ins().iconst(types::I32, i64::from(value));
                    let offset = (at * entry_size + word * 4) as i32;
                    builder.ins().stack_store(value, slot, offset);
                }
            }
            builder.ins().stack_addr(pointer, slot, 0)
        };
        let proc_value = builder.ins().iconst(types::I32, proc.0 as i64);
        let count = builder.ins().iconst(types::I32, references.len() as i64);
        let status = call_address(
            builder,
            module,
            helpers::rt_jit_enter as *const u8,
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
        if lane.in_registers() && !self.is_reference(dst) {
            self.settle_slot(builder, module, dst, lane)?;
        }
        if let Some((variable, lane)) = self.register(dst) {
            let value = self.load_slot(builder, dst, lane)?;
            builder.def_var(variable, value);
        }
        builder.ins().jump(next, &[]);
        self.enter(builder, direct);
        let value = self.load_payload(builder, lane, locals, offset + PAYLOAD);
        self.emit_leave(builder, module, status);
        self.store_scalar(builder, module, dst, lane, value)?;
        builder.ins().jump(next, &[]);
        self.enter(builder, next);
        Ok(true)
    }

    /// An operand in the register form of `lane`, converted as an argument of that type is.
    fn lower_lane_operand(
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
            builder,
            module,
            helpers::rt_jit_direct_exit_noarg_sub as *const u8,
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
        let (area, index) = place_addr(dst);
        let args = [proc.0 as i64, i64::from(area), i64::from(index)]
            .map(|value| builder.ins().iconst(types::I32, value));
        let status = call_address(
            builder,
            module,
            helpers::rt_jit_direct_exit_noarg_func as *const u8,
            &[self.run, self.state, args[0], status, args[1], args[2]],
            Some(types::I32),
        )
        .expect("leave status");
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    // ── Statement boundaries, the step budget and cold exits ────────────────────────────

    /// The start of an IR block: charge the host's budget one step.
    pub(crate) fn begin_block(&self, builder: &mut FunctionBuilder<'_>) {
        let inline = self.inline_state();
        inline.steps_in_memory.set(false);
        if inline.plan.handles_errors {
            for cell in inline.failure.iter().chain(inline.faults.iter().flatten()) {
                cell.set(None);
            }
        }
        let left = builder.use_var(inline.steps);
        let run = builder.create_block();
        let exhausted = cold_block(builder, &inline.exhausted, false);
        builder.ins().brif(left, run, &[], exhausted, &[]);
        self.enter(builder, run);
        let left = builder.ins().iadd_imm(left, -1);
        builder.def_var(inline.steps, left);
    }

    /// Put the budget where a helper that runs VBA code charges it.
    pub(crate) fn steps_to_memory(&self, builder: &mut FunctionBuilder<'_>) {
        let Some(inline) = &self.inline else { return };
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
                let zero = builder.ins().iconst(lane.register(), 0);
                builder.def_var(variable, zero);
            }
        }
        let release = inline.plan.boundaries.get(&at).unwrap_or(&Release::All);
        let mut busy = builder.ins().load(types::I8, trusted(), inline.pending, 0);
        match release {
            Release::All => return self.emit_boundary_helper(builder, module, clear_temps_from),
            Release::Nothing => {}
            Release::IfOwning(temps) => {
                for temp in temps {
                    let place = CalcPlace::Temp(calcvba_ir::TempId(*temp));
                    let (base, offset) = self.slot_address(place)?;
                    let vartype = builder.ins().load(types::I16, trusted(), base, offset);
                    let owns = builder.ins().icmp_imm(
                        ir::condcodes::IntCC::UnsignedGreaterThanOrEqual,
                        vartype,
                        i64::from(VarType::String as u16),
                    );
                    busy = builder.ins().bor(busy, owns);
                }
            }
        }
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

    /// Branch to a cold block raising `fault` when `condition` holds.
    pub(crate) fn fault_if(
        &self,
        builder: &mut FunctionBuilder<'_>,
        condition: Value,
        fault: InlineFault,
    ) {
        let inline = self.inline_state();
        let in_memory = usize::from(inline.steps_in_memory.get());
        let raise = cold_block(builder, &inline.faults[fault as usize][in_memory], false);
        let next = builder.create_block();
        builder.ins().brif(condition, raise, &[], next, &[]);
        self.enter(builder, next);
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
        status: i32,
    ) -> Result<(), JitError> {
        self.steps_to_memory(builder);
        self.store_visible(builder)?;
        let status = builder.ins().iconst(types::I32, i64::from(status));
        builder.ins().return_(&[status]);
        Ok(())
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
            self.emit_faults(builder, module);
            for in_memory in [false, true] {
                let inline = self.inline_state();
                let Some(block) = inline.failure[usize::from(in_memory)].take() else {
                    continue;
                };
                let target = self.current_fault_target.ok_or_else(|| {
                    JitError::Compile("fault edge without a landing block".into())
                })?;
                builder.switch_to_block(block);
                let status = builder.block_params(block)[0];
                if in_memory {
                    self.reload_steps(builder);
                }
                let is_fault = builder.ins().icmp_imm(
                    ir::condcodes::IntCC::Equal,
                    status,
                    i64::from(ST_FAULT),
                );
                let exit = cold_block(builder, &inline.exits[usize::from(in_memory)], true);
                builder
                    .ins()
                    .brif(is_fault, target, &[], exit, &[status.into()]);
            }
        }
        Ok(())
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
                    helpers::rt_jit_raise_overflow as *const u8
                } else {
                    let source = &self.program.unit_name;
                    let pointer = module.target_config().pointer_type();
                    args.extend([
                        builder.ins().iconst(types::I32, 6),
                        builder.ins().iconst(types::I32, 0),
                        builder.ins().iconst(pointer, source.as_ptr() as i64),
                        builder.ins().iconst(types::I32, source.len() as i64),
                    ]);
                    rt_raise_error_number as *const u8
                };
                let status = call_address(builder, module, address, &args, Some(types::I32))
                    .expect("fault status");
                inline.steps_in_memory.set(in_memory != 0);
                let failure = self.failure_block(builder);
                builder.ins().jump(failure, &[status.into()]);
            }
        }
    }

    /// Emit the cold blocks shared by the whole procedure.
    pub(crate) fn end_inline(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
    ) -> Result<(), JitError> {
        let inline = self.inline_state();
        self.emit_faults(builder, module);
        if let Some(block) = inline.exhausted.take() {
            builder.switch_to_block(block);
            inline.steps_in_memory.set(false);
            let status = builder.ins().iconst(types::I32, i64::from(ST_ABORT));
            self.exit_with(builder, status);
        }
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
            let lands = i64::from(!inline.plan.handles_errors);
            let lands = builder.ins().iconst(types::I32, lands);
            let status = call_address(
                builder,
                module,
                helpers::rt_jit_unwind as *const u8,
                &[self.state, status, lands],
                Some(types::I32),
            )
            .expect("unwind status");
            builder.ins().return_(&[status]);
        }
        Ok(())
    }

    fn branches<const N: usize>(&self, builder: &mut FunctionBuilder<'_>) -> [ir::Block; N] {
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

fn cold_block(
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
