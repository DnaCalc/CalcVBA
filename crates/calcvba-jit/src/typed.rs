//! Native typed scalar primary entries. Eligible bodies use physical stack
//! slots/registers and an explicit status/result convention, never JitFrame.
use super::*;
use calcvba_rt_abi::host_entry::activation::{
    self, Activation, CONTROL, FINISHED_PC, RawActivation, SUSPENDED,
};
use calcvba_rt_abi::host_entry::value;
use calcvba_rt_abi::host_entry::{Arguments, Scalar, ScalarLayout, ScalarType, TypedContext};
use std::marker::PhantomData;

/// The resumable form of one procedure, in memory of its own.
pub(crate) struct ResumableEntry {
    pointer: *const u8,
    module: Option<JITModule>,
}
impl Drop for ResumableEntry {
    fn drop(&mut self) {
        if let Some(module) = self.module.take() {
            // SAFETY: the image owns this entry and is borrowed by every activation of it.
            unsafe { module.free_memory() };
        }
    }
}

/// The resumable procedures the host has started so far. Most images never need one, so each
/// is compiled when it first runs.
pub(crate) struct ResumableEntries {
    configuration: JitConfiguration,
    entries: Vec<Vec<std::cell::OnceCell<Option<ResumableEntry>>>>,
}
impl ResumableEntries {
    pub(crate) fn new(configuration: JitConfiguration, programs: &[&CalcProgram]) -> Self {
        Self {
            configuration,
            entries: programs
                .iter()
                .map(|program| program.funcs.iter().map(|_| Default::default()).collect())
                .collect(),
        }
    }
    /// The entry's address, compiled now if need be; `None` for a procedure without one.
    fn get(
        &self,
        programs: &[&CalcProgram],
        unit: usize,
        func: FuncId,
    ) -> Result<Option<*const u8>, JitError> {
        let Some(slot) = self.entries.get(unit).and_then(|p| p.get(func.0)) else {
            return Ok(None);
        };
        if slot.get().is_none() {
            let entry = compile_resumable_entry(&self.configuration, programs, unit, func.0)?;
            let _ = slot.set(entry);
        }
        Ok(slot
            .get()
            .and_then(Option::as_ref)
            .map(|entry| entry.pointer))
    }
}

pub(crate) struct ScalarEntry {
    pub(crate) pointer: *const u8,
    pub(crate) slots_pointer: *const u8,
    pub(crate) layout: ScalarLayout,
}

/// A typed resolved address can only execute with its original live image.
/// Keeping a stale copy is harmless: invocation checks image identity first.
pub struct TypedEntry<A, R> {
    pointer: *const u8,
    owner: std::sync::Arc<()>,
    signature: PhantomData<fn() -> (A, R)>,
}
impl<A, R> Clone for TypedEntry<A, R> {
    fn clone(&self) -> Self {
        Self {
            pointer: self.pointer,
            owner: self.owner.clone(),
            signature: PhantomData,
        }
    }
}
impl<A: Arguments, R: Scalar> TypedEntry<A, R> {
    pub fn invoke(&self, image: &CompiledImage<'_>, args: A, blocks: u64) -> Result<R, i32> {
        self.invoke_in_context(
            image,
            args,
            &mut TypedContext {
                remaining_blocks: blocks,
            },
        )
    }
    pub fn invoke_in_context(
        &self,
        image: &CompiledImage<'_>,
        args: A,
        context: &mut TypedContext,
    ) -> Result<R, i32> {
        if !std::sync::Arc::ptr_eq(&self.owner, &image.typed_identity) {
            return Err(5);
        }
        if !args.is_valid() {
            return Err(6);
        }
        let mut result = R::default();
        // SAFETY: bind checked A/R against the compiler's exact typed signature;
        // image identity proves the original executable owner is still live.
        let status = unsafe { args.invoke(self.pointer, context, &mut result) };
        if status == 0 { Ok(result) } else { Err(status) }
    }
}
impl CompiledImage<'_> {
    /// Compile the resumable form of a procedure, if it has one, before an activation of it
    /// starts: running one allocates nothing.
    pub fn prepare_activation(&self, unit: usize, func: FuncId) -> Result<(), JitError> {
        self.resumable.get(&self.programs, unit, func).map(drop)
    }
    /// # Safety
    /// frame was admitted and initialized for exactly func in this image; its
    /// canonical global store and factory-object owners remain leased.
    pub unsafe fn resume_activation(
        &self,
        func: FuncId,
        frame: &mut Activation<'_>,
        context: &mut TypedContext,
        operations: u64,
    ) -> Result<i32, i32> {
        // SAFETY: forwards this exact admitted frame to the root unit.
        unsafe {
            self.resume_activation_in(self.programs.len() - 1, func, frame, context, operations)
        }
    }
    /// # Safety
    /// Same frame/store contract as resume_activation, for exactly this unit.
    pub unsafe fn resume_activation_in(
        &self,
        unit: usize,
        func: FuncId,
        frame: &mut Activation<'_>,
        context: &mut TypedContext,
        operations: u64,
    ) -> Result<i32, i32> {
        // 51 is VBA's internal error: `prepare_activation` reports the compiler's own message.
        let entry = self
            .resumable
            .get(&self.programs, unit, func)
            .map_err(|_| 51)?
            .ok_or(5)?;
        // SAFETY: this exact signature is emitted below; self retains its code.
        let call: unsafe extern "C" fn(*mut TypedContext, *mut RawActivation, u64) -> i32 =
            unsafe { std::mem::transmute(entry) };
        // SAFETY: caller proves admitted slots, unique frame and live storage.
        let status = unsafe { call(context, frame.raw_mut(), operations) };
        frame.clear_scratch();
        if status == 0 || status == SUSPENDED || status == CONTROL {
            Ok(status)
        } else {
            Err(status)
        }
    }
    /// Slot ABI adapter into the same native primary entry, with no Variant frame.
    pub fn invoke_typed_slots(
        &self,
        func: FuncId,
        args: &[calcvba_host_api::Slot<'_>],
        context: &mut TypedContext,
    ) -> Result<calcvba_host_api::ScalarBits, i32> {
        let entry = self
            .typed_functions
            .last()
            .and_then(|p| p.get(func.0))
            .and_then(Option::as_ref)
            .ok_or(5)?;
        if args.len() != entry.layout.parameters.len()
            || args
                .iter()
                .zip(&entry.layout.parameters)
                .any(|(a, t)| a.ty() != *t)
        {
            return Err(13);
        }
        if args.iter().any(|a| !a.is_valid()) {
            return Err(6);
        }
        let mut bits = [calcvba_host_api::ScalarBits::ZERO; calcvba_host_api::MAX_TYPED_ARGS];
        for (i, arg) in args.iter().enumerate() {
            bits[i] = arg.bits();
        }
        let mut result = calcvba_host_api::ScalarBits::ZERO;
        // SAFETY: generated slots thunk has this exact signature and remains
        // owned by self. Safe Slot borrows retain every referenced host object.
        let call: unsafe extern "C" fn(
            *mut TypedContext,
            *const calcvba_host_api::ScalarBits,
            *mut calcvba_host_api::ScalarBits,
        ) -> i32 = unsafe { std::mem::transmute(entry.slots_pointer) };
        // SAFETY: context, initialized slots and nonaliasing output span entry.
        let status = unsafe { call(context, bits.as_ptr(), &mut result) };
        if status == 0 { Ok(result) } else { Err(status) }
    }
    pub fn bind_typed<A: Arguments, R: Scalar>(
        &self,
        func: FuncId,
    ) -> Result<TypedEntry<A, R>, JitError> {
        let entry = self
            .typed_functions
            .last()
            .and_then(|p| p.get(func.0))
            .and_then(Option::as_ref)
            .ok_or_else(|| JitError::unsupported("procedure has no typed scalar entry"))?;
        if entry.layout.parameters != A::types() || entry.layout.result != R::TYPE {
            return Err(JitError::unsupported("typed entry signature mismatch"));
        }
        Ok(TypedEntry {
            pointer: entry.pointer,
            owner: self.typed_identity.clone(),
            signature: PhantomData,
        })
    }
}

fn compile_resumable_entry(
    configuration: &JitConfiguration,
    programs: &[&CalcProgram],
    p: usize,
    f: usize,
) -> Result<Option<ResumableEntry>, JitError> {
    let program = programs[p];
    let func = &program.funcs[f];
    let Ok(layout) = ScalarLayout::with_programs(func, program, programs) else {
        return Ok(None);
    };
    let mut module = UnpublishedModule(Some(JITModule::new(configuration.builder())));
    let mut signature = module.make_signature();
    signature.params = [POINTER, POINTER, types::I64].map(AbiParam::new).to_vec();
    signature.returns.push(AbiParam::new(types::I32));
    let id = module
        .declare_function(&format!("ox$resume$p{p}$f{f}"), Linkage::Local, &signature)
        .map_err(module_err)?;
    let symbols = Symbols::default();
    let mut context = module.make_context();
    context.func.signature = signature;
    let mut function_context = FunctionBuilderContext::new();
    {
        let mut b = FunctionBuilder::new(&mut context.func, &mut function_context);
        let entry = b.create_block();
        b.switch_to_block(entry);
        b.append_block_params_for_function_params(entry);
        let params = b.block_params(entry).to_vec();
        let runtime = params[0];
        let frame = params[1];
        b.ins().store(
            ir::MemFlagsData::new(),
            params[2],
            frame,
            std::mem::offset_of!(RawActivation, remaining_operations) as i32,
        );
        let slice =
            b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
        b.ins().stack_store(params[2], slice, 0);
        let dispatch = b.create_block();
        b.ins().jump(dispatch, &[]);
        let mut starts = HashMap::new();
        let mut operations = Vec::new();
        let mut pc = 0u32;
        for block in &func.blocks {
            starts.insert(block.id, pc);
            let count = u32::try_from(block.instrs.len())
                .map_err(|_| JitError::unsupported("typed PC overflow"))?
                .checked_add(2)
                .ok_or_else(|| JitError::unsupported("typed PC overflow"))?;
            let end = pc
                .checked_add(count)
                .filter(|end| *end != FINISHED_PC)
                .ok_or_else(|| JitError::unsupported("typed PC overflow"))?;
            for offset in 0..count {
                operations.push((pc + offset, block, offset as usize, b.create_block()));
            }
            pc = end;
        }
        if pc == FINISHED_PC {
            return Err(JitError::unsupported("typed PC overflow"));
        }
        let lower = ScalarLower {
            symbols: &symbols,
            program,
            procedure: f,
            layout: &layout,
            slots: PhysicalSlots::Frame(frame),
            runtime,
            call_conv: module.target_config().default_call_conv,
            fault_target: std::cell::Cell::new(None),
        };
        b.switch_to_block(dispatch);
        let current = b.ins().load(
            types::I32,
            ir::MemFlagsData::new(),
            frame,
            std::mem::offset_of!(RawActivation, pc) as i32,
        );
        let mut switch = cranelift_frontend::Switch::new();
        for (pc, _, _, block) in &operations {
            switch.set_entry(u128::from(*pc), *block);
        }
        let invalid = b.create_block();
        switch.emit(&mut b, current, invalid);
        b.switch_to_block(invalid);
        let status = b.ins().iconst(types::I32, 5);
        b.ins().return_(&[status]);
        for (pc, block, offset, native) in operations {
            b.switch_to_block(native);
            let left = b.ins().stack_load(types::I64, slice, 0);
            let exhausted = b.ins().icmp_imm(ir::condcodes::IntCC::Equal, left, 0);
            lower.fail_if(&mut b, exhausted, SUSPENDED);
            let left = b.ins().iadd_imm(left, -1);
            b.ins().stack_store(left, slice, 0);
            b.ins().store(
                ir::MemFlagsData::new(),
                left,
                frame,
                std::mem::offset_of!(RawActivation, remaining_operations) as i32,
            );
            let mut next_pc = None;
            if offset == 0 {
                let remaining = b
                    .ins()
                    .load(types::I64, ir::MemFlagsData::new(), runtime, 0);
                let exhausted = b.ins().icmp_imm(ir::condcodes::IntCC::Equal, remaining, 0);
                lower.fail_if(&mut b, exhausted, -1);
                let remaining = b.ins().iadd_imm(remaining, -1);
                b.ins()
                    .store(ir::MemFlagsData::new(), remaining, runtime, 0);
            } else if let Some(inst) = block.instrs.get(offset - 1) {
                if calcvba_rt_abi::host_entry::stack_instruction(inst, &layout)
                    || matches!(inst, CalcInst::StmtBoundary { .. })
                {
                    let status = b.ins().iconst(types::I32, i64::from(CONTROL));
                    b.ins().return_(&[status]);
                    continue;
                }
                lower.instruction(&mut b, inst);
            } else {
                if calcvba_rt_abi::host_entry::stack_terminator(&block.terminator) {
                    let status = b.ins().iconst(types::I32, i64::from(CONTROL));
                    b.ins().return_(&[status]);
                    continue;
                }
                match &block.terminator {
                    CalcTerminator::Jump(target) => {
                        next_pc = Some(b.ins().iconst(types::I32, i64::from(starts[target])));
                    }
                    CalcTerminator::Branch {
                        cond,
                        then_blk,
                        else_blk,
                    } => {
                        let test = lower.operand(&mut b, cond, ScalarType::Boolean);
                        let yes = b.ins().iconst(types::I32, i64::from(starts[then_blk]));
                        let no = b.ins().iconst(types::I32, i64::from(starts[else_blk]));
                        next_pc = Some(b.ins().select(test, yes, no));
                    }
                    CalcTerminator::Return => {
                        next_pc = Some(b.ins().iconst(types::I32, i64::from(FINISHED_PC)));
                    }
                    _ => {
                        let status = b.ins().iconst(types::I32, 5);
                        b.ins().return_(&[status]);
                        continue;
                    }
                }
            }
            // Release transient global receiver borrows after completing
            // the instruction, before its continuation can be published.
            let mut clear = ir::Signature::new(module.target_config().default_call_conv);
            clear.params.push(AbiParam::new(POINTER));
            let sig = b.import_signature(clear);
            let address = symbols.helper(&mut b, helper!(activation::scratch_clear));
            b.ins().call_indirect(sig, address, &[frame]);
            let next = next_pc.unwrap_or_else(|| b.ins().iconst(types::I32, i64::from(pc + 1)));
            b.ins().store(
                ir::MemFlagsData::new(),
                next,
                frame,
                std::mem::offset_of!(RawActivation, pc) as i32,
            );
            if offset == block.instrs.len() + 1
                && matches!(block.terminator, CalcTerminator::Return)
            {
                let status = b.ins().iconst(types::I32, 0);
                b.ins().return_(&[status]);
            } else {
                b.ins().jump(dispatch, &[]);
            }
        }
        b.seal_all_blocks();
        b.finalize();
    }
    crate::code::define_function(&mut module, id, symbols.finish(context.func))?;
    module.finalize_definitions().map_err(module_err)?;
    Ok(Some(ResumableEntry {
        pointer: module.get_finalized_function(id),
        module: module.0.take(),
    }))
}

pub(crate) fn machine_type(ty: ScalarType) -> ir::Type {
    match ty {
        ScalarType::Double | ScalarType::Date => types::F64,
        ScalarType::Single => types::F32,
        ScalarType::Long | ScalarType::Boolean | ScalarType::Byte | ScalarType::Integer => {
            types::I32
        }
        ScalarType::LongLong | ScalarType::Currency => types::I64,
        ScalarType::HostObject
        | ScalarType::String
        | ScalarType::Variant
        | ScalarType::Record
        | ScalarType::Array
        | ScalarType::Void
        | ScalarType::Interface(_) => POINTER,
    }
}

pub(crate) type ScalarDefinitions = Vec<Vec<Option<(ClifFuncId, ScalarLayout, ClifFuncId)>>>;
fn compile_slots_thunk(
    module: &mut impl Module,
    p: usize,
    f: usize,
    native: ClifFuncId,
    layout: &ScalarLayout,
) -> Result<ClifFuncId, JitError> {
    let ptr = module.target_config().pointer_type();
    let mut signature = module.make_signature();
    signature.params = vec![AbiParam::new(ptr); 3];
    signature.returns.push(AbiParam::new(types::I32));
    let id = module
        .declare_function(&format!("ox$slots$p{p}$f{f}"), Linkage::Local, &signature)
        .map_err(module_err)?;
    let mut ctx = module.make_context();
    ctx.func.signature = signature;
    let mut function_context = FunctionBuilderContext::new();
    {
        let mut b = FunctionBuilder::new(&mut ctx.func, &mut function_context);
        let block = b.create_block();
        b.switch_to_block(block);
        b.append_block_params_for_function_params(block);
        let params = b.block_params(block).to_vec();
        let mut args = vec![params[0]];
        for (i, ty) in layout.parameters.iter().enumerate() {
            args.push(b.ins().load(
                machine_type(*ty),
                ir::MemFlagsData::new(),
                params[1],
                (i * 8) as i32,
            ));
        }
        args.push(params[2]);
        let native = module.declare_func_in_func(native, b.func);
        let call = b.ins().call(native, &args);
        let status = b.inst_results(call)[0];
        b.ins().return_(&[status]);
        b.seal_all_blocks();
        b.finalize();
    }
    module.define_function(id, &mut ctx).map_err(module_err)?;
    Ok(id)
}
pub(crate) fn compile_scalar_entries(
    module: &mut JITModule,
    programs: &[&CalcProgram],
    export: bool,
) -> Result<ScalarDefinitions, JitError> {
    let mut entries = Vec::new();
    let allow_typed = programs
        .iter()
        .all(|p| p.classes.is_empty() && p.record_layouts.is_empty());
    for (p, program) in programs.iter().enumerate() {
        let mut functions = Vec::new();
        for (f, func) in program.funcs.iter().enumerate() {
            if !allow_typed {
                functions.push(None);
                continue;
            }
            let Ok(layout) = ScalarLayout::with_interfaces(func, &program.com_interfaces) else {
                functions.push(None);
                continue;
            };
            let mut signature = module.make_signature();
            let ptr = module.target_config().pointer_type();
            signature.params.push(AbiParam::new(ptr));
            signature.params.extend(
                layout
                    .parameters
                    .iter()
                    .map(|ty| AbiParam::new(machine_type(*ty))),
            );
            signature.params.push(AbiParam::new(ptr));
            signature.returns.push(AbiParam::new(types::I32));
            let id = module
                .declare_function(&format!("ox$typed$p{p}$f{f}"), Linkage::Local, &signature)
                .map_err(module_err)?;
            if export {
                // The ordinary form calls this named typed entry. No host
                // adapter needs to be instantiated to describe that call.
                functions.push(Some((id, layout, id)));
                continue;
            }
            let symbols = Symbols::default();
            let mut context = module.make_context();
            context.func.signature = signature;
            context.func.name = UserFuncName::user(p as u32, id.as_u32());
            let mut function_context = FunctionBuilderContext::new();
            {
                let mut b = FunctionBuilder::new(&mut context.func, &mut function_context);
                let entry = b.create_block();
                b.switch_to_block(entry);
                b.append_block_params_for_function_params(entry);
                let params = b.block_params(entry).to_vec();
                let runtime = params[0];
                let output = *params.last().expect("typed result pointer");
                let slots = b.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    (layout.slots.len().max(1) * 8) as u32,
                    3,
                ));
                for (index, ty) in layout.slots.iter().enumerate() {
                    let value = if index < layout.parameters.len() {
                        params[index + 1]
                    } else if *ty == ScalarType::Double {
                        b.ins().f64const(0.0)
                    } else {
                        b.ins().iconst(machine_type(*ty), 0)
                    };
                    b.ins().stack_store(value, slots, (index * 8) as i32);
                }
                let blocks = func
                    .blocks
                    .iter()
                    .map(|block| (block.id, b.create_block()))
                    .collect::<HashMap<_, _>>();
                let lower = ScalarLower {
                    symbols: &symbols,
                    program,
                    procedure: f,
                    layout: &layout,
                    slots: PhysicalSlots::Stack(slots),
                    runtime,
                    call_conv: module.target_config().default_call_conv,
                    fault_target: std::cell::Cell::new(None),
                };
                for (index, iid) in layout.parameter_iids.iter().enumerate() {
                    if let Some(iid) = iid {
                        lower.check_interface(&mut b, params[index + 1], *iid);
                    }
                }
                b.ins().jump(blocks[&func.entry], &[]);
                for block in &func.blocks {
                    b.switch_to_block(blocks[&block.id]);
                    let remaining = b
                        .ins()
                        .load(types::I64, ir::MemFlagsData::new(), runtime, 0);
                    let [used_up, run] = [b.create_block(), b.create_block()];
                    b.append_block_param(run, types::I64);
                    b.ins()
                        .brif(remaining, run, &[remaining.into()], used_up, &[]);
                    b.set_cold_block(used_up);
                    b.switch_to_block(used_up);
                    lower.helper(
                        &mut b,
                        helper!(crate::slices::typed_out_of_steps),
                        &[runtime],
                        &[POINTER],
                    );
                    let more = b
                        .ins()
                        .load(types::I64, ir::MemFlagsData::new(), runtime, 0);
                    b.ins().jump(run, &[more.into()]);
                    b.switch_to_block(run);
                    let remaining = b.block_params(run)[0];
                    let remaining = b.ins().iadd_imm(remaining, -1);
                    b.ins()
                        .store(ir::MemFlagsData::new(), remaining, runtime, 0);
                    for inst in &block.instrs {
                        lower.instruction(&mut b, inst);
                    }
                    match &block.terminator {
                        CalcTerminator::Jump(next) => {
                            b.ins().jump(blocks[next], &[]);
                        }
                        CalcTerminator::Branch {
                            cond,
                            then_blk,
                            else_blk,
                        } => {
                            let value = lower.operand(&mut b, cond, ScalarType::Boolean);
                            b.ins()
                                .brif(value, blocks[then_blk], &[], blocks[else_blk], &[]);
                        }
                        CalcTerminator::Return => {
                            let value = b.ins().stack_load(
                                machine_type(layout.result),
                                slots,
                                (layout.return_slot * 8) as i32,
                            );
                            b.ins().store(ir::MemFlagsData::new(), value, output, 0);
                            let status = b.ins().iconst(types::I32, 0);
                            b.ins().return_(&[status]);
                        }
                        _ => {
                            let status = b.ins().iconst(types::I32, 5);
                            b.ins().return_(&[status]);
                        }
                    }
                }
                b.seal_all_blocks();
                b.finalize();
            }
            crate::code::define_function(module, id, symbols.finish(context.func))?;
            let slots_id = compile_slots_thunk(module, p, f, id, &layout)?;
            functions.push(Some((id, layout, slots_id)));
        }
        entries.push(functions);
    }
    Ok(entries)
}

pub(crate) struct ScalarLower<'a> {
    pub(crate) symbols: &'a Symbols,
    pub(crate) program: &'a CalcProgram,
    pub(crate) procedure: usize,
    pub(crate) layout: &'a ScalarLayout,
    pub(crate) slots: PhysicalSlots,
    pub(crate) runtime: Value,
    pub(crate) call_conv: cranelift_codegen::isa::CallConv,
    pub(crate) fault_target: std::cell::Cell<Option<ir::Block>>,
}
#[derive(Clone, Copy)]
pub(crate) enum PhysicalSlots {
    Stack(ir::StackSlot),
    Frame(Value),
    /// Each cell contains a native address. ByRef parameters and globals point
    /// at their canonical storage, preserving aliases through direct calls.
    Native(ir::StackSlot),
}
impl ScalarLower<'_> {
    pub(crate) fn return_status(&self, b: &mut FunctionBuilder<'_>, status: Value) {
        if let Some(target) = self.fault_target.get() {
            b.ins().jump(target, &[status.into()]);
        } else {
            b.ins().return_(&[status]);
        }
    }
    pub(crate) fn check_status(&self, b: &mut FunctionBuilder<'_>, status: Value) {
        let failed = b.ins().icmp_imm(ir::condcodes::IntCC::NotEqual, status, 0);
        let fail = b.create_block();
        let next = b.create_block();
        b.ins().brif(failed, fail, &[], next, &[]);
        b.switch_to_block(fail);
        self.return_status(b, status);
        b.switch_to_block(next);
    }

    fn load_slot(&self, b: &mut FunctionBuilder<'_>, index: usize, ty: ScalarType) -> Value {
        match self.slots {
            PhysicalSlots::Native(pointers) => {
                let pointer = b.ins().stack_load(POINTER, pointers, (index * 8) as i32);
                if matches!(ty, ScalarType::Variant | ScalarType::Record) {
                    pointer
                } else if matches!(ty, ScalarType::Boolean | ScalarType::Integer) {
                    let value = b
                        .ins()
                        .load(types::I16, ir::MemFlagsData::new(), pointer, 0);
                    b.ins().sextend(types::I32, value)
                } else if ty == ScalarType::Byte {
                    let value = b.ins().load(types::I8, ir::MemFlagsData::new(), pointer, 0);
                    b.ins().uextend(types::I32, value)
                } else {
                    b.ins()
                        .load(machine_type(ty), ir::MemFlagsData::new(), pointer, 0)
                }
            }
            PhysicalSlots::Stack(slots) => {
                b.ins()
                    .stack_load(machine_type(ty), slots, (index * 8) as i32)
            }
            PhysicalSlots::Frame(frame)
                if index < self.layout.global_base
                    && !self
                        .layout
                        .by_ref_parameters
                        .get(index)
                        .copied()
                        .unwrap_or(false) =>
            {
                if index < calcvba_rt_abi::host_entry::INLINE_TYPED_SLOTS {
                    b.ins().load(
                        machine_type(ty),
                        ir::MemFlagsData::new(),
                        frame,
                        (std::mem::offset_of!(RawActivation, slots) + index * 8) as i32,
                    )
                } else {
                    let overflow = b.ins().load(
                        POINTER,
                        ir::MemFlagsData::new(),
                        frame,
                        std::mem::offset_of!(RawActivation, overflow_slots) as i32,
                    );
                    b.ins().load(
                        machine_type(ty),
                        ir::MemFlagsData::new(),
                        overflow,
                        ((index - calcvba_rt_abi::host_entry::INLINE_TYPED_SLOTS) * 8) as i32,
                    )
                }
            }
            PhysicalSlots::Frame(frame) => {
                let output = b.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    8,
                    3,
                ));
                let ptr = b.ins().stack_addr(POINTER, output, 0);
                let global = b.ins().iconst(POINTER, index as i64);
                let kind = b.ins().iconst(types::I32, i64::from(activation::kind(ty)));
                self.helper(
                    b,
                    helper!(activation::slot_read),
                    &[frame, global, kind, ptr],
                    &[POINTER, POINTER, types::I32, POINTER],
                );
                b.ins().stack_load(machine_type(ty), output, 0)
            }
        }
    }
    fn check_interface(&self, b: &mut FunctionBuilder<'_>, pointer: Value, iid: [u8; 16]) {
        let low = b.ins().iconst(
            types::I64,
            i64::from_le_bytes(iid[..8].try_into().expect("IID half")),
        );
        let high = b.ins().iconst(
            types::I64,
            i64::from_le_bytes(iid[8..].try_into().expect("IID half")),
        );
        self.helper(
            b,
            helper!(activation::check_object_interface),
            &[pointer, low, high],
            &[POINTER, types::I64, types::I64],
        );
    }

    fn helper(
        &self,
        b: &mut FunctionBuilder<'_>,
        pointer: Helper,
        args: &[Value],
        types: &[ir::Type],
    ) {
        let mut signature = ir::Signature::new(self.call_conv);
        signature.params = types.iter().copied().map(AbiParam::new).collect();
        signature.returns.push(AbiParam::new(types::I32));
        let sig = b.import_signature(signature);
        let address = self.symbols.helper(b, pointer);
        let call = b.ins().call_indirect(sig, address, args);
        let status = b.inst_results(call)[0];
        let failed = b.ins().icmp_imm(ir::condcodes::IntCC::NotEqual, status, 0);
        let fail = b.create_block();
        let next = b.create_block();
        b.ins().brif(failed, fail, &[], next, &[]);
        b.switch_to_block(fail);
        self.return_status(b, status);
        b.switch_to_block(next);
    }
    pub(crate) fn store_slot(
        &self,
        b: &mut FunctionBuilder<'_>,
        index: usize,
        ty: ScalarType,
        value: Value,
    ) {
        match self.slots {
            PhysicalSlots::Native(pointers) => {
                let pointer = b.ins().stack_load(POINTER, pointers, (index * 8) as i32);
                let value = if matches!(ty, ScalarType::Boolean | ScalarType::Integer) {
                    b.ins().ireduce(types::I16, value)
                } else if ty == ScalarType::Byte {
                    b.ins().ireduce(types::I8, value)
                } else {
                    value
                };
                b.ins().store(ir::MemFlagsData::new(), value, pointer, 0);
            }
            PhysicalSlots::Stack(slots) => {
                b.ins().stack_store(value, slots, (index * 8) as i32);
            }
            PhysicalSlots::Frame(frame)
                if index < self.layout.global_base
                    && matches!(
                        ty,
                        ScalarType::Long | ScalarType::Double | ScalarType::Boolean
                    )
                    && !self
                        .layout
                        .by_ref_parameters
                        .get(index)
                        .copied()
                        .unwrap_or(false) =>
            {
                if index < calcvba_rt_abi::host_entry::INLINE_TYPED_SLOTS {
                    b.ins().store(
                        ir::MemFlagsData::new(),
                        value,
                        frame,
                        (std::mem::offset_of!(RawActivation, slots) + index * 8) as i32,
                    );
                } else {
                    let overflow = b.ins().load(
                        POINTER,
                        ir::MemFlagsData::new(),
                        frame,
                        std::mem::offset_of!(RawActivation, overflow_slots) as i32,
                    );
                    b.ins().store(
                        ir::MemFlagsData::new(),
                        value,
                        overflow,
                        ((index - calcvba_rt_abi::host_entry::INLINE_TYPED_SLOTS) * 8) as i32,
                    );
                }
            }
            PhysicalSlots::Frame(frame) => {
                let input = b.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    8,
                    3,
                ));
                let zero = b.ins().iconst(types::I64, 0);
                b.ins().stack_store(zero, input, 0);
                b.ins().stack_store(value, input, 0);
                let ptr = b.ins().stack_addr(POINTER, input, 0);
                let index = b.ins().iconst(POINTER, index as i64);
                let kind = b.ins().iconst(types::I32, i64::from(activation::kind(ty)));
                self.helper(
                    b,
                    helper!(activation::slot_write),
                    &[frame, index, kind, ptr],
                    &[POINTER, POINTER, types::I32, POINTER],
                );
            }
        }
    }
    fn fail_if(&self, b: &mut FunctionBuilder<'_>, condition: Value, number: i32) {
        let fail = b.create_block();
        let next = b.create_block();
        b.ins().brif(condition, fail, &[], next, &[]);
        b.switch_to_block(fail);
        let status = b.ins().iconst(types::I32, i64::from(number));
        self.return_status(b, status);
        b.switch_to_block(next);
    }
    pub(crate) fn operand(
        &self,
        b: &mut FunctionBuilder<'_>,
        operand: &CalcOperand,
        to: ScalarType,
    ) -> Value {
        let from = self.layout.operand_type(operand).expect("admitted operand");
        let value = match operand {
            CalcOperand::Use(place) => {
                self.load_slot(b, self.layout.slot(*place).expect("admitted slot"), from)
            }
            CalcOperand::Const(CalcConst::F64(bits)) => b.ins().f64const(Ieee64::with_bits(*bits)),
            CalcOperand::Const(CalcConst::I16(value)) => {
                b.ins().iconst(types::I32, i64::from(*value))
            }
            CalcOperand::Const(CalcConst::I32(value)) => {
                b.ins().iconst(types::I32, i64::from(*value))
            }
            CalcOperand::Const(CalcConst::I64(value) | CalcConst::Currency(value)) => {
                b.ins().iconst(types::I64, *value)
            }
            CalcOperand::Const(CalcConst::F32(bits)) => b.ins().f32const(Ieee32::with_bits(*bits)),
            CalcOperand::Const(CalcConst::Date(bits)) => b.ins().f64const(Ieee64::with_bits(*bits)),
            CalcOperand::Const(CalcConst::Bool(value)) => {
                b.ins().iconst(types::I32, if *value { -1 } else { 0 })
            }
            // Nothing, and vbNullString's null BSTR (an owned String slot needs no free).
            CalcOperand::Const(CalcConst::Nothing | CalcConst::NullStr) => {
                b.ins().iconst(POINTER, 0)
            }
            CalcOperand::Const(CalcConst::Str(text)) => {
                let PhysicalSlots::Frame(frame) = self.slots else {
                    unreachable!("owning string literal");
                };
                let output = b.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    8,
                    3,
                ));
                let out = b.ins().stack_addr(POINTER, output, 0);
                let bytes = self.symbols.bind(
                    b,
                    text.as_ptr() as usize,
                    || format!("text:{}", serde_json::json!(text)),
                    |name| {
                        let decoded: String =
                            serde_json::from_str(name.strip_prefix("text:").unwrap()).unwrap();
                        assert_eq!(&decoded, text);
                        text.as_ptr() as usize
                    },
                );
                let length = b.ins().iconst(POINTER, text.len() as i64);
                self.helper(
                    b,
                    helper!(activation::literal_string),
                    &[frame, bytes, length, out],
                    &[POINTER; 4],
                );
                b.ins().stack_load(POINTER, output, 0)
            }
            CalcOperand::Const(CalcConst::Empty | CalcConst::Null | CalcConst::Missing) => {
                let PhysicalSlots::Frame(frame) = self.slots else {
                    unreachable!("owning Variant literal");
                };
                let output = b.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    8,
                    3,
                ));
                let out = b.ins().stack_addr(POINTER, output, 0);
                let null = b.ins().iconst(
                    types::I32,
                    match operand {
                        CalcOperand::Const(CalcConst::Null) => 1,
                        CalcOperand::Const(CalcConst::Missing) => 2,
                        _ => 0,
                    },
                );
                self.helper(
                    b,
                    helper!(activation::constant_variant),
                    &[frame, null, out],
                    &[POINTER, types::I32, POINTER],
                );
                b.ins().stack_load(POINTER, output, 0)
            }
        };
        // A Boolean is its -1/0 word: `/` of Booleans divides them as Doubles.
        if matches!(from, ScalarType::Long | ScalarType::Boolean) && to == ScalarType::Double {
            b.ins().fcvt_from_sint(types::F64, value)
        } else {
            value
        }
    }
    pub(crate) fn finite(&self, b: &mut FunctionBuilder<'_>, value: Value) {
        let abs = b.ins().fabs(value);
        let max = b.ins().f64const(f64::MAX);
        let finite = b
            .ins()
            .fcmp(ir::condcodes::FloatCC::LessThanOrEqual, abs, max);
        let bad = b.ins().icmp_imm(ir::condcodes::IntCC::Equal, finite, 0);
        self.fail_if(b, bad, 6);
    }
    fn host_values(
        &self,
        b: &mut FunctionBuilder<'_>,
        plan: &calcvba_rt_abi::host_entry::HostCallPlan,
        dst: Option<CalcPlace>,
        recv: &CalcOperand,
        args: &[calcvba_ir::CalcCallArg],
    ) {
        use calcvba_host_api::object::{NativeSlot, ObjectHeader};
        let header = self.operand(b, recv, ScalarType::HostObject);
        let null = b.ins().icmp_imm(ir::condcodes::IntCC::Equal, header, 0);
        self.fail_if(b, null, 91);
        for (offset, chunk) in plan.iid.as_chunks::<8>().0.iter().enumerate() {
            let actual = b.ins().load(
                types::I64,
                ir::MemFlagsData::new(),
                header,
                (std::mem::offset_of!(ObjectHeader, iid) + offset * 8) as i32,
            );
            let wrong = b.ins().icmp_imm(
                ir::condcodes::IntCC::NotEqual,
                actual,
                i64::from_le_bytes(*chunk),
            );
            self.fail_if(b, wrong, 438);
        }
        let count = b.ins().load(
            POINTER,
            ir::MemFlagsData::new(),
            header,
            std::mem::offset_of!(ObjectHeader, slot_count) as i32,
        );
        let invalid = b.ins().icmp_imm(
            ir::condcodes::IntCC::UnsignedLessThanOrEqual,
            count,
            plan.slot as i64,
        );
        self.fail_if(b, invalid, 438);
        let table = b.ins().load(
            POINTER,
            ir::MemFlagsData::new(),
            header,
            std::mem::offset_of!(ObjectHeader, slots) as i32,
        );
        let slot = b.ins().iadd_imm(
            table,
            (plan.slot * std::mem::size_of::<NativeSlot>()) as i64,
        );
        let actual = b.ins().load(
            types::I32,
            ir::MemFlagsData::new(),
            slot,
            std::mem::offset_of!(NativeSlot, signature) as i32,
        );
        let expected = calcvba_host_api::value_slot_signature(&plan.parameters, plan.result)
            .expect("admitted host signature");
        let wrong = b
            .ins()
            .icmp_imm(ir::condcodes::IntCC::NotEqual, actual, i64::from(expected));
        self.fail_if(b, wrong, 13);
        let entry = b.ins().load(
            POINTER,
            ir::MemFlagsData::new(),
            slot,
            std::mem::offset_of!(NativeSlot, entry) as i32,
        );
        let data = b.ins().load(
            POINTER,
            ir::MemFlagsData::new(),
            slot,
            std::mem::offset_of!(NativeSlot, data) as i32,
        );
        let input = b.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            (args.len().max(1) * 8) as u32,
            3,
        ));
        for (i, (arg, ty)) in args.iter().zip(&plan.parameters).enumerate() {
            let value = match arg {
                calcvba_ir::CalcCallArg::Operand(op) => self.operand(b, op, ty.carrier()),
                calcvba_ir::CalcCallArg::ByRef(place) => {
                    self.operand(b, &CalcOperand::Use(*place), ty.carrier())
                }
                calcvba_ir::CalcCallArg::Const(value) => {
                    b.ins().iconst(types::I32, i64::from(*value))
                }
                _ => unreachable!("admitted host argument"),
            };
            if let Some(iid) = ty.interface() {
                self.check_interface(b, value, iid);
            }
            let zero = b.ins().iconst(types::I64, 0);
            b.ins().stack_store(zero, input, (i * 8) as i32);
            b.ins().stack_store(value, input, (i * 8) as i32);
        }
        let args = b.ins().stack_addr(POINTER, input, 0);
        let output = b.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            std::mem::size_of::<Variant>().max(8) as u32,
            3,
        ));
        let out = b.ins().stack_addr(POINTER, output, 0);
        let mut signature = ir::Signature::new(self.call_conv);
        signature.params = vec![AbiParam::new(POINTER); 4];
        signature.returns.push(AbiParam::new(types::I32));
        let signature = b.import_signature(signature);
        let call = b
            .ins()
            .call_indirect(signature, entry, &[data, self.runtime, args, out]);
        let status = b.inst_results(call)[0];
        let failed = b.ins().icmp_imm(ir::condcodes::IntCC::NotEqual, status, 0);
        let fail = b.create_block();
        let success = b.create_block();
        b.ins().brif(failed, fail, &[], success, &[]);
        b.switch_to_block(fail);
        self.return_status(b, status);
        b.switch_to_block(success);
        let Some(dst) = dst else {
            if matches!(
                plan.result,
                ScalarType::String | ScalarType::Variant | ScalarType::HostObject
            ) {
                let kind = b
                    .ins()
                    .iconst(types::I32, i64::from(activation::kind(plan.result)));
                self.helper(
                    b,
                    helper!(activation::result_drop),
                    &[kind, out],
                    &[types::I32, POINTER],
                );
            }
            return;
        };
        let index = self.layout.slot(dst).expect("admitted destination");
        match self.slots {
            PhysicalSlots::Stack(_) | PhysicalSlots::Native(_) => {
                let value = b.ins().stack_load(machine_type(plan.result), output, 0);
                self.store_slot(b, index, plan.result, value);
            }
            PhysicalSlots::Frame(frame) => {
                let index = b.ins().iconst(POINTER, index as i64);
                let kind = b
                    .ins()
                    .iconst(types::I32, i64::from(activation::kind(plan.result)));
                let iid = plan.result_iid.unwrap_or([0; 16]);
                let low = b.ins().iconst(
                    types::I64,
                    i64::from_le_bytes(iid[..8].try_into().expect("IID")),
                );
                let high = b.ins().iconst(
                    types::I64,
                    i64::from_le_bytes(iid[8..].try_into().expect("IID")),
                );
                self.helper(
                    b,
                    helper!(activation::result_write_checked),
                    &[frame, index, kind, out, low, high],
                    &[
                        POINTER,
                        POINTER,
                        types::I32,
                        POINTER,
                        types::I64,
                        types::I64,
                    ],
                );
            }
        }
    }
    pub(crate) fn instruction(&self, b: &mut FunctionBuilder<'_>, inst: &CalcInst) {
        if calcvba_rt_abi::host_entry::value::needs_helper(inst, self.layout) {
            let PhysicalSlots::Frame(frame) = self.slots else {
                unreachable!("admitted owning value operation");
            };
            let descriptor = self
                .symbols
                .instruction(b, inst, self.program, self.procedure);
            self.helper(
                b,
                helper!(calcvba_rt_abi::host_entry::value::evaluate),
                &[frame, descriptor, self.runtime],
                &[POINTER; 3],
            );
            return;
        }
        if let CalcInst::ComCallEarly {
            method,
            dst,
            recv,
            args,
            ..
        } = inst
        {
            let plan = &self.layout.host_calls[method];
            if plan.result != ScalarType::Double
                || !matches!(plan.parameters.as_slice(), [] | [ScalarType::Long])
            {
                self.host_values(b, plan, *dst, recv, args);
                return;
            }
        }
        let (dst, value) = match inst {
            CalcInst::ComCallEarly {
                dst: Some(dst),
                method,
                recv,
                args,
                ..
            } => {
                use calcvba_host_api::object::{
                    NativeSlot, ObjectHeader, SLOT_DOUBLE_0, SLOT_DOUBLE_LONG,
                };
                let plan = &self.layout.host_calls[method];
                let header = self.operand(b, recv, ScalarType::HostObject);
                let null = b.ins().icmp_imm(ir::condcodes::IntCC::Equal, header, 0);
                self.fail_if(b, null, 91);
                for (offset, chunk) in plan.iid.as_chunks::<8>().0.iter().enumerate() {
                    let expected = i64::from_le_bytes(*chunk);
                    let actual = b.ins().load(
                        types::I64,
                        ir::MemFlagsData::new(),
                        header,
                        (std::mem::offset_of!(ObjectHeader, iid) + offset * 8) as i32,
                    );
                    let wrong = b
                        .ins()
                        .icmp_imm(ir::condcodes::IntCC::NotEqual, actual, expected);
                    self.fail_if(b, wrong, 438);
                }
                let count = b.ins().load(
                    POINTER,
                    ir::MemFlagsData::new(),
                    header,
                    std::mem::offset_of!(ObjectHeader, slot_count) as i32,
                );
                let out_of_bounds = b.ins().icmp_imm(
                    ir::condcodes::IntCC::UnsignedLessThanOrEqual,
                    count,
                    plan.slot as i64,
                );
                self.fail_if(b, out_of_bounds, 438);
                let table = b.ins().load(
                    POINTER,
                    ir::MemFlagsData::new(),
                    header,
                    std::mem::offset_of!(ObjectHeader, slots) as i32,
                );
                let native = b.ins().iadd_imm(
                    table,
                    (plan.slot * std::mem::size_of::<NativeSlot>()) as i64,
                );
                let signature = b.ins().load(
                    types::I32,
                    ir::MemFlagsData::new(),
                    native,
                    std::mem::offset_of!(NativeSlot, signature) as i32,
                );
                let expected = if plan.long_argument {
                    SLOT_DOUBLE_LONG
                } else {
                    SLOT_DOUBLE_0
                };
                let wrong = b.ins().icmp_imm(
                    ir::condcodes::IntCC::NotEqual,
                    signature,
                    i64::from(expected),
                );
                self.fail_if(b, wrong, 13);
                let entry = b.ins().load(
                    POINTER,
                    ir::MemFlagsData::new(),
                    native,
                    std::mem::offset_of!(NativeSlot, entry) as i32,
                );
                let data = b.ins().load(
                    POINTER,
                    ir::MemFlagsData::new(),
                    native,
                    std::mem::offset_of!(NativeSlot, data) as i32,
                );
                let result = b.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    8,
                    3,
                ));
                let result_ptr = b.ins().stack_addr(POINTER, result, 0);
                let mut call_args = vec![data, self.runtime];
                let mut call_sig = ir::Signature::new(self.call_conv);
                call_sig.params = vec![AbiParam::new(POINTER); 2];
                if let Some(arg) = args.first() {
                    let value = match arg {
                        calcvba_ir::CalcCallArg::Operand(op) => {
                            self.operand(b, op, ScalarType::Long)
                        }
                        calcvba_ir::CalcCallArg::ByRef(place) => {
                            self.operand(b, &CalcOperand::Use(*place), ScalarType::Long)
                        }
                        calcvba_ir::CalcCallArg::Const(value) => {
                            b.ins().iconst(types::I32, i64::from(*value))
                        }
                        _ => unreachable!("admitted host argument"),
                    };
                    call_args.push(value);
                    call_sig.params.push(AbiParam::new(types::I32));
                }
                call_args.push(result_ptr);
                call_sig.params.push(AbiParam::new(POINTER));
                call_sig.returns.push(AbiParam::new(types::I32));
                let sig = b.import_signature(call_sig);
                let call = b.ins().call_indirect(sig, entry, &call_args);
                let status = b.inst_results(call)[0];
                let failed = b.ins().icmp_imm(ir::condcodes::IntCC::NotEqual, status, 0);
                let fail = b.create_block();
                let success = b.create_block();
                b.ins().brif(failed, fail, &[], success, &[]);
                b.switch_to_block(fail);
                self.return_status(b, status);
                b.switch_to_block(success);
                let value = b.ins().stack_load(types::F64, result, 0);
                self.finite(b, value);
                (*dst, value)
            }
            CalcInst::StmtBoundary {
                clear_temps_from, ..
            } => {
                for i in self.layout.local_count + clear_temps_from..self.layout.global_base {
                    if self.layout.slots[i] == ScalarType::Variant {
                        let PhysicalSlots::Frame(frame) = self.slots else {
                            unreachable!("actual Variant requires owning storage");
                        };
                        let index = b.ins().iconst(POINTER, i as i64);
                        self.helper(
                            b,
                            helper!(activation::clear_variant),
                            &[frame, index],
                            &[POINTER; 2],
                        );
                        continue;
                    }
                    let value = if self.layout.slots[i] == ScalarType::Double {
                        b.ins().f64const(0.0)
                    } else {
                        b.ins().iconst(machine_type(self.layout.slots[i]), 0)
                    };
                    self.store_slot(b, i, self.layout.slots[i], value);
                }
                return;
            }
            CalcInst::DrainTerminations => return,
            CalcInst::ValidateAssignment {
                src,
                target_type_name,
                ..
            } => {
                if let Some(iid) = self.layout.assignment_iids[target_type_name] {
                    let pointer = self.operand(b, src, ScalarType::HostObject);
                    self.check_interface(b, pointer, iid);
                }
                return;
            }
            CalcInst::Assign { dst, value }
            | CalcInst::Coerce {
                dst, src: value, ..
            } => {
                let ty = self.layout.slots[self.layout.slot(*dst).expect("admitted slot")];
                let value = self.operand(b, value, ty);
                (*dst, value)
            }
            CalcInst::Arith {
                dst, op, lhs, rhs, ..
            } => {
                let ty = self.layout.slots[self.layout.slot(*dst).expect("admitted slot")];
                let a = self.operand(b, lhs, ty);
                let c = self.operand(b, rhs, ty);
                let value = if ty == ScalarType::Double {
                    let value = match op {
                        ArithOp::Add => b.ins().fadd(a, c),
                        ArithOp::Sub => b.ins().fsub(a, c),
                        ArithOp::Mul => b.ins().fmul(a, c),
                        _ => unreachable!("admitted arithmetic"),
                    };
                    let slot = self.layout.slot(*dst).expect("admitted destination");
                    self.store_slot(b, slot, self.layout.slots[slot], value);
                    self.finite(b, value);
                    return;
                } else {
                    let a = b.ins().sextend(types::I64, a);
                    let c = b.ins().sextend(types::I64, c);
                    if matches!(op, ArithOp::IntDiv | ArithOp::Mod) {
                        let zero = b.ins().icmp_imm(ir::condcodes::IntCC::Equal, c, 0);
                        self.fail_if(b, zero, 11);
                    }
                    // The Long minimum Mod -1 overflows, as its quotient does (Excel VBA).
                    if *op == ArithOp::Mod {
                        let min =
                            b.ins()
                                .icmp_imm(ir::condcodes::IntCC::Equal, a, i64::from(i32::MIN));
                        let minus_one = b.ins().icmp_imm(ir::condcodes::IntCC::Equal, c, -1);
                        let both = b.ins().band(min, minus_one);
                        self.fail_if(b, both, 6);
                    }
                    let wide = match op {
                        ArithOp::Add => b.ins().iadd(a, c),
                        ArithOp::Sub => b.ins().isub(a, c),
                        ArithOp::Mul => b.ins().imul(a, c),
                        ArithOp::IntDiv => b.ins().sdiv(a, c),
                        ArithOp::Mod => b.ins().srem(a, c),
                    };
                    let narrow = b.ins().ireduce(types::I32, wide);
                    let back = b.ins().sextend(types::I64, narrow);
                    let overflow = b.ins().icmp(ir::condcodes::IntCC::NotEqual, wide, back);
                    self.fail_if(b, overflow, 6);
                    narrow
                };
                (*dst, value)
            }
            CalcInst::Real {
                dst,
                steps,
                operands,
                failed,
                ..
            } => {
                let size = 8 * operands.len().max(1) as u32;
                let kind = StackSlotKind::ExplicitSlot;
                let cells = b.create_sized_stack_slot(StackSlotData::new(kind, size, 3));
                let loads = steps.iter().filter(|step| step.is_load());
                for (i, (step, operand)) in loads.zip(operands).enumerate() {
                    let value = if *step == calcvba_bundle::RealStep::LoadDouble {
                        self.operand(b, operand, ScalarType::Double)
                    } else {
                        let ty = self.layout.operand_type(operand).expect("admitted operand");
                        let value = self.operand(b, operand, ty);
                        b.ins().sextend(types::I64, value)
                    };
                    b.ins().stack_store(value, cells, (i * 8) as i32);
                }
                let slot = self.layout.slot(*dst).expect("admitted destination");
                let ty = self.layout.slots[slot];
                // An error before the store leaves the destination as it was.
                let result = b.create_sized_stack_slot(StackSlotData::new(kind, 16, 3));
                let before = self.load_slot(b, slot, ty);
                b.ins().stack_store(before, result, 0);
                let pointer = helper!(value::plain_real);
                let mut signature = ir::Signature::new(self.call_conv);
                signature.params = vec![AbiParam::new(POINTER); 3];
                signature.returns.push(AbiParam::new(types::I32));
                let signature = b.import_signature(signature);
                let pointer = self.symbols.helper(b, pointer);
                let inst = self
                    .symbols
                    .instruction(b, inst, self.program, self.procedure);
                let cells = b.ins().stack_addr(POINTER, cells, 0);
                let out = b.ins().stack_addr(POINTER, result, 0);
                let call = b
                    .ins()
                    .call_indirect(signature, pointer, &[inst, cells, out]);
                let status = b.inst_results(call)[0];
                let value = b.ins().stack_load(machine_type(ty), result, 0);
                self.store_slot(b, slot, ty, value);
                self.check_status(b, status);
                if let Some(failed) = failed {
                    let number = b.ins().stack_load(types::I32, result, 8);
                    let slot = self.layout.slot(*failed).expect("admitted destination");
                    self.store_slot(b, slot, ScalarType::Long, number);
                }
                return;
            }
            CalcInst::RaiseNumber { number } => {
                let number = self.operand(b, number, ScalarType::Long);
                self.check_status(b, number);
                return;
            }
            CalcInst::Div { dst, lhs, rhs } => {
                let a = self.operand(b, lhs, ScalarType::Double);
                let c = self.operand(b, rhs, ScalarType::Double);
                let zero = b.ins().f64const(0.0);
                let bad = b.ins().fcmp(ir::condcodes::FloatCC::Equal, c, zero);
                self.fail_if(b, bad, 11);
                let value = b.ins().fdiv(a, c);
                let slot = self.layout.slot(*dst).expect("admitted destination");
                self.store_slot(b, slot, self.layout.slots[slot], value);
                self.finite(b, value);
                return;
            }
            CalcInst::Neg { dst, src, .. } => {
                let ty = self.layout.slots[self.layout.slot(*dst).expect("admitted destination")];
                let value = self.operand(b, src, ty);
                let value = if ty == ScalarType::Double {
                    b.ins().fneg(value)
                } else {
                    let overflow =
                        b.ins()
                            .icmp_imm(ir::condcodes::IntCC::Equal, value, i64::from(i32::MIN));
                    self.fail_if(b, overflow, 6);
                    b.ins().ineg(value)
                };
                (*dst, value)
            }
            CalcInst::Compare {
                dst, op, lhs, rhs, ..
            } => {
                let ty = self
                    .layout
                    .comparison_type(lhs, rhs)
                    .expect("admitted comparison");
                let a = self.operand(b, lhs, ty);
                let c = self.operand(b, rhs, ty);
                let value = if ty == ScalarType::Double {
                    let bad = b.ins().fcmp(ir::condcodes::FloatCC::Unordered, a, c);
                    self.fail_if(b, bad, 6);
                    b.ins().fcmp(float_compare_cc(*op), a, c)
                } else {
                    b.ins().icmp(int_compare_cc(*op), a, c)
                };
                let value = b.ins().uextend(types::I32, value);
                let value = b.ins().ineg(value);
                (*dst, value)
            }
            CalcInst::Truthy { dst, src } => {
                let ty = self.layout.operand_type(src).expect("admitted operand");
                let value = self.operand(b, src, ty);
                let truth = if ty == ScalarType::Double {
                    let zero = b.ins().f64const(0.0);
                    b.ins().fcmp(ir::condcodes::FloatCC::NotEqual, value, zero)
                } else {
                    b.ins().icmp_imm(ir::condcodes::IntCC::NotEqual, value, 0)
                };
                let value = b.ins().uextend(types::I32, truth);
                let value = b.ins().ineg(value);
                (*dst, value)
            }
            CalcInst::Not { dst, src } => {
                let ty = self.layout.operand_type(src).expect("admitted Not");
                let value = self.operand(b, src, ty);
                (*dst, b.ins().bnot(value))
            }
            CalcInst::Logical { dst, op, lhs, rhs } => {
                let left = self
                    .layout
                    .operand_type(lhs)
                    .expect("admitted logical operand");
                let right = self
                    .layout
                    .operand_type(rhs)
                    .expect("admitted logical operand");
                let a = self.operand(b, lhs, left);
                let c = self.operand(b, rhs, right);
                let value = match op {
                    calcvba_ir::LogicalOp::And => b.ins().band(a, c),
                    calcvba_ir::LogicalOp::Or => b.ins().bor(a, c),
                    calcvba_ir::LogicalOp::Xor => b.ins().bxor(a, c),
                    calcvba_ir::LogicalOp::Eqv => {
                        let xor = b.ins().bxor(a, c);
                        b.ins().bnot(xor)
                    }
                    calcvba_ir::LogicalOp::Imp => {
                        let not = b.ins().bnot(a);
                        b.ins().bor(not, c)
                    }
                };
                (*dst, value)
            }
            _ => unreachable!("admitted instruction"),
        };
        let slot = self.layout.slot(dst).expect("admitted destination");
        self.store_slot(b, slot, self.layout.slots[slot], value);
    }
}
