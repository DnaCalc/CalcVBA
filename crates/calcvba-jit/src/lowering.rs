//! Cranelift procedure lowering and compile-time call planning.

use super::*;
use calcvba_rt_abi::host_entry::ScalarType;
use cranelift_frontend::Switch;

pub(crate) struct Compiler<'p> {
    pub(crate) module: UnpublishedModule,
    pub(crate) imports: Imports,
    pub(crate) programs: Vec<&'p CalcProgram>,
    pub(crate) clif_ids: Vec<Vec<ClifFuncId>>,
    scalar_entries: crate::typed::ScalarDefinitions,
    resumable_entries: crate::typed::ResumableDefinitions,
    scalar_start: ClifFuncId,
    scalar_finish: ClifFuncId,
    snapshot_ids: Vec<Option<ClifFuncId>>,
}

/// Own unpublished generated memory across all fallible compilation steps.
pub(crate) struct UnpublishedModule(Option<JITModule>);
impl std::ops::Deref for UnpublishedModule {
    type Target = JITModule;
    fn deref(&self) -> &JITModule {
        self.0.as_ref().expect("unpublished JIT module")
    }
}
impl std::ops::DerefMut for UnpublishedModule {
    fn deref_mut(&mut self) -> &mut JITModule {
        self.0.as_mut().expect("unpublished JIT module")
    }
}
impl Drop for UnpublishedModule {
    fn drop(&mut self) {
        if let Some(module) = self.0.take() {
            // SAFETY: no function pointer is published until this owner is disarmed
            // into CompiledImage. No generated code can be executing on an error/unwind.
            unsafe { module.free_memory() };
        }
    }
}

impl<'p> Compiler<'p> {
    pub(crate) fn compile_image(
        programs: &[&'p CalcProgram],
    ) -> Result<CompiledImage<'p>, JitError> {
        Self::compile_image_with_configuration(programs, &JitConfiguration::native()?)
    }
    pub(crate) fn compile_image_with_configuration(
        programs: &[&'p CalcProgram],
        configuration: &JitConfiguration,
    ) -> Result<CompiledImage<'p>, JitError> {
        Self::compile_image_with_builder(programs, configuration.builder())
    }
    pub(crate) fn compile_image_with_builder(
        programs: &[&'p CalcProgram],
        mut builder: JITBuilder,
    ) -> Result<CompiledImage<'p>, JitError> {
        if programs.is_empty() {
            return Err(JitError::unsupported(
                "JIT compile_image requires at least one OxProgram",
            ));
        }
        for program in programs {
            validate_program_shape(program)?;
        }

        register_symbols(&mut builder);
        builder.symbol(
            "ox_typed_context_start",
            calcvba_rt_abi::host_entry::typed_context_start as *const u8,
        );
        builder.symbol(
            "ox_typed_context_finish",
            calcvba_rt_abi::host_entry::typed_context_finish as *const u8,
        );
        let mut module = UnpublishedModule(Some(JITModule::new(builder)));
        let imports = declare_imports(&mut *module)?;
        let scalar_entries = crate::typed::compile_scalar_entries(&mut *module, programs)?;
        let resumable_entries = crate::typed::compile_resumable_entries(&mut *module, programs)?;
        let ptr = module.target_config().pointer_type();
        let mut signature = module.make_signature();
        signature.params = vec![AbiParam::new(ptr), AbiParam::new(ptr)];
        signature.returns.push(AbiParam::new(types::I32));
        let scalar_start = module
            .declare_function("ox_typed_context_start", Linkage::Import, &signature)
            .map_err(module_err)?;
        signature.params.push(AbiParam::new(types::I32));
        signature.params.push(AbiParam::new(ptr));
        signature.params.push(AbiParam::new(ptr));
        let scalar_finish = module
            .declare_function("ox_typed_context_finish", Linkage::Import, &signature)
            .map_err(module_err)?;
        let clif_ids = programs
            .iter()
            .enumerate()
            .map(|(program_index, program)| {
                declare_program_functions(&mut *module, program_index, program)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut compiler = Self {
            module,
            imports,
            programs: programs.to_vec(),
            clif_ids,
            scalar_entries,
            resumable_entries,
            scalar_start,
            scalar_finish,
            snapshot_ids: vec![None; programs.len()],
        };
        compiler.define_program_functions()?;
        compiler.module.finalize_definitions().map_err(module_err)?;
        let typed_functions = compiler
            .scalar_entries
            .into_iter()
            .map(|functions| {
                functions
                    .into_iter()
                    .map(|entry| {
                        entry.map(|(id, layout, slots_id)| crate::typed::ScalarEntry {
                            pointer: compiler.module.get_finalized_function(id),
                            slots_pointer: compiler.module.get_finalized_function(slots_id),
                            layout,
                        })
                    })
                    .collect()
            })
            .collect();

        let functions = compiler
            .clif_ids
            .iter()
            .map(|program_ids| {
                program_ids
                    .iter()
                    .map(|id| {
                        let ptr = compiler.module.get_finalized_function(*id);
                        // SAFETY: every declared local function uses `entry_signature`, which is
                        // exactly `unsafe extern "C" fn(*mut JitRun, *mut RawExecState) -> i32`.
                        unsafe { std::mem::transmute::<*const u8, JitEntryFn>(ptr) }
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        let resumable_functions = compiler
            .resumable_entries
            .into_iter()
            .map(|functions| {
                functions
                    .into_iter()
                    .map(|id| {
                        id.map(|id| crate::typed::ResumableEntry {
                            pointer: compiler.module.get_finalized_function(id),
                        })
                    })
                    .collect()
            })
            .collect();
        let snapshot_entries = compiler
            .snapshot_ids
            .iter()
            .map(|id| {
                id.map(|id| {
                    let pointer = compiler.module.get_finalized_function(id);
                    // SAFETY: diagnostic bodies use the identical universal entry ABI.
                    unsafe { std::mem::transmute::<*const u8, JitEntryFn>(pointer) }
                })
            })
            .collect();

        Ok(CompiledImage {
            module: compiler.module.0.take(),
            programs: programs.to_vec(),
            functions,
            typed_functions,
            resumable_functions,
            typed_identity: std::sync::Arc::new(()),
            snapshot_entries,
        })
    }

    fn define_program_functions(&mut self) -> Result<(), JitError> {
        let mut ctx = self.module.make_context();
        let mut func_ctx = FunctionBuilderContext::new();
        for program_index in 0..self.programs.len() {
            for index in 0..self.programs[program_index].funcs.len() {
                if self.scalar_entries[program_index][index]
                    .as_ref()
                    .is_some_and(|(_, layout, _)| {
                        !layout.parameters.contains(&ScalarType::HostObject)
                            && layout.host_calls.is_empty()
                    })
                {
                    self.define_scalar_thunk(program_index, index, &mut ctx, &mut func_ctx)?;
                    self.module.clear_context(&mut ctx);
                    if self.programs[program_index].entry == Some(FuncId(index)) {
                        let signature = entry_signature(&mut *self.module);
                        let id = self
                            .module
                            .declare_function(
                                &format!("ox$snapshot$p{program_index}"),
                                Linkage::Local,
                                &signature,
                            )
                            .map_err(module_err)?;
                        let primary = self.clif_ids[program_index][index];
                        self.clif_ids[program_index][index] = id;
                        self.define_function(program_index, index, &mut ctx, &mut func_ctx)?;
                        self.clif_ids[program_index][index] = primary;
                        self.snapshot_ids[program_index] = Some(id);
                    }
                } else {
                    self.define_function(program_index, index, &mut ctx, &mut func_ctx)?;
                }
                self.module.clear_context(&mut ctx);
            }
        }
        Ok(())
    }

    fn define_scalar_thunk(
        &mut self,
        program_index: usize,
        index: usize,
        ctx: &mut cranelift_codegen::Context,
        func_ctx: &mut FunctionBuilderContext,
    ) -> Result<(), JitError> {
        use calcvba_rt_abi::host_entry::ScalarType;
        let (typed_id, layout, _) = self.scalar_entries[program_index][index]
            .as_ref()
            .expect("scalar entry");
        let program = self.programs[program_index];
        let func = &program.funcs[index];
        ctx.func.signature = entry_signature(&mut *self.module);
        ctx.func.name = UserFuncName::user(
            program_index as u32,
            self.clif_ids[program_index][index].as_u32(),
        );
        {
            let mut builder = FunctionBuilder::new(&mut ctx.func, func_ctx);
            let entry = builder.create_block();
            builder.switch_to_block(entry);
            builder.append_block_params_for_function_params(entry);
            let run = builder.block_params(entry)[0];
            let state = builder.block_params(entry)[1];
            let lower = LowerFunc {
                programs: &self.programs,
                program_index,
                program,
                func,
                imports: self.imports,
                clif_ids: &self.clif_ids[program_index],
                blocks: HashMap::new(),
                static_proc_refs: HashMap::new(),
                has_label_error_handler: false,
                run,
                state,
                current_fault_target: None,
                runtime_dispatch: None,
            };
            let slot = builder.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                8,
                3,
            ));
            let result = builder.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                8,
                3,
            ));
            let ptr = self.module.target_config().pointer_type();
            let context_ptr = builder.ins().stack_addr(ptr, slot, 0);
            let result_ptr = builder.ins().stack_addr(ptr, result, 0);
            let start = self
                .module
                .declare_func_in_func(self.scalar_start, builder.func);
            let call = builder.ins().call(start, &[state, context_ptr]);
            let status = builder.inst_results(call)[0];
            lower.return_if_not_ok(&mut builder, status);
            let mut args = vec![context_ptr];
            for (i, ty) in layout.parameters.iter().enumerate() {
                let operand = CalcOperand::local(calcvba_ir::LocalId(i));
                args.push(match ty {
                    ScalarType::Double => {
                        lower.lower_operand_f64(&mut builder, &mut *self.module, &operand)?
                    }
                    ScalarType::Long => {
                        lower.lower_operand_i32(&mut builder, &mut *self.module, &operand)?
                    }
                    _ => {
                        unreachable!("scalar parameter admission")
                    }
                });
            }
            args.push(result_ptr);
            let native = self.module.declare_func_in_func(*typed_id, builder.func);
            let call = builder.ins().call(native, &args);
            let status = builder.inst_results(call)[0];
            let finish = self
                .module
                .declare_func_in_func(self.scalar_finish, builder.func);
            let source = builder
                .ins()
                .iconst(ptr, program.unit_name.as_ptr() as usize as i64);
            let source_len = builder.ins().iconst(ptr, program.unit_name.len() as i64);
            let call = builder
                .ins()
                .call(finish, &[state, context_ptr, status, source, source_len]);
            let status = builder.inst_results(call)[0];
            lower.return_if_not_ok(&mut builder, status);
            let dst = CalcPlace::Local(func.return_local.expect("typed return"));
            match layout.result {
                ScalarType::Double => {
                    let value = builder.ins().stack_load(types::F64, result, 0);
                    lower.emit_store_f64(&mut builder, &mut *self.module, dst, value)?;
                }
                ScalarType::Long => {
                    let value = builder.ins().stack_load(types::I32, result, 0);
                    lower.emit_store_i32(&mut builder, &mut *self.module, dst, value)?;
                }
                _ => {
                    unreachable!("scalar result admission")
                }
            }
            let status = builder.ins().iconst(types::I32, i64::from(ST_OK));
            builder.ins().return_(&[status]);
            builder.seal_all_blocks();
            builder.finalize();
        }
        self.module
            .define_function(self.clif_ids[program_index][index], ctx)
            .map_err(module_err)
    }

    fn define_function(
        &mut self,
        program_index: usize,
        index: usize,
        ctx: &mut cranelift_codegen::Context,
        func_ctx: &mut FunctionBuilderContext,
    ) -> Result<(), JitError> {
        let program = self.programs[program_index];
        let func = &program.funcs[index];
        validate_func_shape(func)?;
        ctx.func.signature = entry_signature(&mut *self.module);
        ctx.func.name = UserFuncName::user(
            program_index as u32,
            self.clif_ids[program_index][index].as_u32(),
        );

        {
            let mut builder = FunctionBuilder::new(&mut ctx.func, func_ctx);
            let entry = builder.create_block();
            builder.switch_to_block(entry);
            builder.append_block_params_for_function_params(entry);
            let run = builder.block_params(entry)[0];
            let state = builder.block_params(entry)[1];

            let mut blocks = HashMap::new();
            for block in &func.blocks {
                blocks.insert(block.id, builder.create_block());
            }
            let Some(first) = blocks.get(&func.entry).copied() else {
                return Err(JitError::Compile(format!(
                    "entry block {} missing in {}",
                    func.entry.0, func.name
                )));
            };
            builder.ins().jump(first, &[]);

            let mut lower = LowerFunc {
                programs: &self.programs,
                program_index,
                program,
                func,
                imports: self.imports,
                clif_ids: &self.clif_ids[program_index],
                blocks,
                static_proc_refs: collect_static_proc_refs(program, func),
                has_label_error_handler: func_has_label_error_handler(func),
                run,
                state,
                current_fault_target: None,
                runtime_dispatch: None,
            };
            lower.define_blocks(&mut builder, &mut *self.module)?;
            builder.seal_all_blocks();
            builder.finalize();
        }

        self.module
            .define_function(self.clif_ids[program_index][index], ctx)
            .map_err(module_err)
    }
}

pub(crate) struct LowerFunc<'a> {
    pub(crate) programs: &'a [&'a CalcProgram],
    pub(crate) program_index: usize,
    pub(crate) program: &'a CalcProgram,
    pub(crate) func: &'a CalcFunc,
    pub(crate) imports: Imports,
    pub(crate) clif_ids: &'a [ClifFuncId],
    pub(crate) blocks: HashMap<BlockId, ir::Block>,
    pub(crate) static_proc_refs: HashMap<CalcPlace, ProcRefStaticTarget>,
    pub(crate) has_label_error_handler: bool,
    pub(crate) run: Value,
    pub(crate) state: Value,
    pub(crate) current_fault_target: Option<ir::Block>,
    runtime_dispatch: Option<ir::Block>,
}

#[derive(Clone, Copy)]
pub(crate) struct LoweredCallArg {
    pub(crate) kind: Value,
    pub(crate) aux: Value,
    pub(crate) value: Value,
    pub(crate) area: Value,
    pub(crate) index: Value,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnknownProcRefArgShape {
    LongOnly,
    StringByValOnly,
    VariantByValOnly,
    StringByValCandidate,
    StringCandidate,
}

#[derive(Clone, Copy)]
pub(crate) struct LoweredVariantOperand {
    pub(crate) kind: Value,
    pub(crate) value: Value,
    pub(crate) area: Value,
    pub(crate) index: Value,
}

pub(crate) struct BinaryVariantOperands<'a> {
    pub(crate) lhs: &'a CalcOperand,
    pub(crate) rhs: &'a CalcOperand,
}

pub(crate) struct ProjectClassTarget {
    pub(crate) program_index: usize,
    pub(crate) class_index: usize,
}

pub(crate) struct ProjectMemberCallInputs<'a> {
    pub(crate) recv: &'a CalcOperand,
    pub(crate) name: &'a str,
    pub(crate) early_member: Option<&'a calcvba_com::TypeLibMemberMetadata>,
    pub(crate) default_member: bool,
    pub(crate) invoke_kind: TypeLibMemberInvokeKind,
    pub(crate) args: &'a [CalcCallArg],
}

pub(crate) struct CallByNameInputs<'a> {
    pub(crate) object: &'a CalcOperand,
    pub(crate) name: &'a CalcOperand,
    pub(crate) calltype: &'a CalcOperand,
    pub(crate) args: &'a [CalcCallArg],
}

pub(crate) struct ArrayRedimInputs<'a> {
    pub(crate) upper_bounds: &'a [CalcOperand],
    pub(crate) lower_bounds: &'a [CalcOperand],
    pub(crate) element: &'a ArrayElementType,
    pub(crate) preserve: bool,
    pub(crate) fixed: bool,
    pub(crate) explicit_element: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProcRefStaticTarget {
    Unique(FuncId),
    SameSignature(FuncId),
    Unknown,
}

impl ProcRefStaticTarget {
    fn signature_proc(self) -> Option<FuncId> {
        match self {
            Self::Unique(proc) | Self::SameSignature(proc) => Some(proc),
            Self::Unknown => None,
        }
    }

    fn expected_marker(self) -> Result<i32, JitError> {
        match self {
            Self::Unique(proc) => i32::try_from(proc.0).map_err(|_| {
                JitError::unsupported("M4-4 ProcRef target index does not fit helper marker")
            }),
            Self::SameSignature(proc) => {
                let marker = i32::try_from(proc.0)
                    .ok()
                    .and_then(|value| value.checked_add(2))
                    .and_then(|value| value.checked_neg())
                    .ok_or_else(|| {
                        JitError::unsupported(
                            "M4-4 ProcRef signature target index does not fit helper marker",
                        )
                    })?;
                Ok(marker)
            }
            Self::Unknown => Ok(-1),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum I64CompareLane {
    Plain,
    Currency,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FloatCompareLane {
    Single,
    Double,
    Date,
}

impl<'a> LowerFunc<'a> {
    fn define_blocks(
        &mut self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
    ) -> Result<(), JitError> {
        for block in &self.func.blocks {
            self.current_fault_target = block
                .fault_target
                .map(|target| self.clif_block(target))
                .transpose()?;
            let clif_block = self.clif_block(block.id)?;
            builder.switch_to_block(clif_block);
            let checkpoint = self.import(builder, module, self.imports.execution_step);
            let call = builder.ins().call(checkpoint, &[self.state]);
            let status = builder.inst_results(call)[0];
            self.return_if_not_ok(builder, status);
            for inst in &block.instrs {
                self.lower_inst(builder, module, inst)
                    .map_err(|error| match error {
                        JitError::Unsupported(message) => JitError::unsupported(format!(
                            "{}: {inst:?}: {message}",
                            self.func.name
                        )),
                        other => other,
                    })?;
            }
            self.lower_terminator(builder, module, &block.terminator)?;
        }
        self.current_fault_target = None;
        if let Some(dispatch) = self.runtime_dispatch {
            builder.switch_to_block(dispatch);
            let target = builder.block_params(dispatch)[0];
            let invalid_target = builder.create_block();
            let mut targets = Switch::new();
            for block in &self.func.blocks {
                targets.set_entry(block.id.0 as u128, self.clif_block(block.id)?);
            }
            targets.emit(builder, target, invalid_target);
            builder.switch_to_block(invalid_target);
            let fault = builder.ins().iconst(types::I32, i64::from(ST_FAULT));
            builder.ins().return_(&[fault]);
        }
        Ok(())
    }

    fn clif_block(&self, id: BlockId) -> Result<ir::Block, JitError> {
        self.blocks
            .get(&id)
            .copied()
            .ok_or_else(|| JitError::Compile(format!("block {} was not created", id.0)))
    }

    fn lower_inst(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        inst: &CalcInst,
    ) -> Result<(), JitError> {
        match inst {
            CalcInst::StmtBoundary {
                clear_temps_from, ..
            } => self.emit_stmt_boundary(builder, module, *clear_temps_from),
            CalcInst::ForEachEnd { iter } => {
                let calcvba_ir::CalcPlace::Temp(temp) = iter else {
                    return Err(JitError::unsupported("ForEachEnd of a non-temporary"));
                };
                let temp = builder.ins().iconst(types::I32, temp.0 as i64);
                let callee = self.import(builder, module, self.imports.for_each_end);
                let call = builder.ins().call(callee, &[self.run, self.state, temp]);
                let status = builder.inst_results(call)[0];
                self.return_if_not_ok(builder, status);
                Ok(())
            }
            CalcInst::ReleaseRef { src } => {
                let calcvba_ir::CalcPlace::Temp(temp) = src else {
                    return Err(JitError::unsupported("ReleaseRef of a non-temporary"));
                };
                let temp = builder.ins().iconst(types::I32, temp.0 as i64);
                let callee = self.import(builder, module, self.imports.release_ref);
                let call = builder.ins().call(callee, &[self.run, self.state, temp]);
                let status = builder.inst_results(call)[0];
                self.return_if_not_ok(builder, status);
                Ok(())
            }
            CalcInst::SetLineNumber { line } => self.emit_set_line_number(builder, module, *line),
            CalcInst::DrainTerminations => self.emit_drain_terminations(builder, module),
            CalcInst::AddRef { object } => self.emit_add_ref(builder, module, object),
            CalcInst::Release { object, .. } => self.emit_release(builder, module, object),
            CalcInst::Assign { dst, value } => match place_ty(self.program, self.func, *dst)? {
                CalcTy::Long => {
                    let value = self.lower_operand_i32(builder, module, value)?;
                    self.emit_store_i32(builder, module, *dst, value)
                }
                CalcTy::LongLong => {
                    let value = self.lower_operand_i64(builder, module, value)?;
                    self.emit_store_i64(builder, module, *dst, value)
                }
                CalcTy::Currency => {
                    let value = self.lower_operand_currency_i64(builder, module, value)?;
                    self.emit_store_currency_i64(builder, module, *dst, value)
                }
                CalcTy::Double => {
                    // A slot-to-slot copy also transports a workbook observation on the value.
                    if let CalcOperand::Use(place) = value {
                        self.ensure_double_place(*place)?;
                        return self.emit_store_variant(builder, module, *dst, value);
                    }
                    let value = self.lower_operand_f64(builder, module, value)?;
                    self.emit_store_f64(builder, module, *dst, value)
                }
                CalcTy::Date => {
                    let value = self.lower_operand_date_f64(builder, module, value)?;
                    self.emit_store_date_f64(builder, module, *dst, value)
                }
                CalcTy::Single => {
                    let value = self.lower_operand_f32(builder, module, value)?;
                    self.emit_store_f32(builder, module, *dst, value)
                }
                CalcTy::Byte => {
                    let value = self.lower_operand_u8_i32(builder, module, value)?;
                    self.emit_store_u8(builder, module, *dst, value)
                }
                CalcTy::Integer => {
                    let value = self.lower_operand_i16_i32(builder, module, value)?;
                    self.emit_store_i16(builder, module, *dst, value)
                }
                CalcTy::Bool => {
                    let value = self.lower_operand_bool_i32(builder, module, value)?;
                    self.emit_store_bool(builder, module, *dst, value)
                }
                ty if is_jit_variant_carrier_ty(ty) => {
                    self.emit_store_variant(builder, module, *dst, value)
                }
                ty => Err(JitError::unsupported(format!(
                    "JIT Assign lowering supports fast scalars and Variant-backed carriers, got {ty:?} at {dst:?}"
                ))),
            },
            CalcInst::ValidateAssignment {
                src,
                intent,
                target_kind,
                target_type_name,
                ..
            } => self.emit_validate_assignment(
                builder,
                module,
                src,
                *intent,
                *target_kind,
                target_type_name,
            ),
            CalcInst::AsNew { place, binding } => {
                self.emit_as_new_register(builder, module, *place, binding)
            }
            CalcInst::NewRecord { dst, fields } => {
                self.emit_new_record_to_slot(builder, module, *dst, fields)
            }
            CalcInst::RecordGet { dst, record, index } => {
                self.emit_record_get_to_slot(builder, module, *dst, record, *index)
            }
            CalcInst::RecordSet {
                record,
                index,
                value,
            } => self.emit_record_set(builder, module, *record, *index, value),
            CalcInst::RecordLSet { record, value } => {
                self.emit_record_lset(builder, module, *record, value)
            }
            CalcInst::RecordArrayGet {
                dst,
                record,
                index,
                indices,
            } => self.emit_record_array_get_to_slot(builder, module, *dst, record, *index, indices),
            CalcInst::RecordArraySet {
                record,
                index,
                indices,
                value,
            } => self.emit_record_array_set(builder, module, *record, *index, indices, value),
            CalcInst::NewObject { dst, class } => {
                self.emit_new_object_to_slot(builder, module, *dst, class.0)
            }
            CalcInst::NewExtern { dst, import } => {
                self.emit_new_extern_to_slot(builder, module, *dst, *import)
            }
            CalcInst::Predeclared { dst, class } => {
                self.emit_predeclared_to_slot(builder, module, *dst, class.0)
            }
            CalcInst::PredeclaredExtern { dst, import } => {
                self.emit_predeclared_extern_to_slot(builder, module, *dst, *import)
            }
            CalcInst::PredeclaredSet { class, value } => {
                self.emit_predeclared_set(builder, module, class.0, value)
            }
            CalcInst::PredeclaredExternSet { import, value } => {
                self.emit_predeclared_extern_set(builder, module, *import, value)
            }
            CalcInst::ExternGlobalGet { dst, import } => {
                self.emit_extern_global_get_to_slot(builder, module, *dst, *import)
            }
            CalcInst::ExternGlobalSet { import, value } => {
                self.emit_extern_global_set(builder, module, *import, value)
            }
            CalcInst::FieldGet { dst, object, field } => {
                self.emit_field_get_to_slot(builder, module, *dst, object, *field)
            }
            CalcInst::FieldSet {
                object,
                field,
                value,
            } => self.emit_field_set(builder, module, object, *field, value),
            CalcInst::FieldArrayGet {
                dst,
                object,
                field,
                indices,
            } => self.emit_field_array_get_to_slot(builder, module, *dst, object, *field, indices),
            CalcInst::FieldArraySet {
                object,
                field,
                indices,
                value,
            } => self.emit_field_array_set(builder, module, object, *field, indices, value),
            CalcInst::WithEventsGet {
                dst,
                owner,
                binding,
            } => self.emit_withevents_get_to_slot(builder, module, *dst, owner, *binding),
            CalcInst::WithEventsSet {
                dst,
                owner,
                binding,
                value,
            } => self.emit_withevents_set_to_slot(builder, module, *dst, owner, *binding, value),
            CalcInst::WithEventsClearOwner { dst, owner } => {
                self.emit_withevents_clear_owner_to_slot(builder, module, *dst, owner)
            }
            CalcInst::WithEventsFirstOwner {
                dst,
                source,
                binding,
            } => self.emit_withevents_first_owner_to_slot(builder, module, *dst, source, *binding),
            CalcInst::WithEventsNextOwner { dst } => {
                self.emit_withevents_next_owner_to_slot(builder, module, *dst)
            }
            CalcInst::RaiseEvent {
                source,
                event,
                args,
            } => self.emit_raise_event(builder, module, source, *event, args),
            CalcInst::ComCallEarly {
                dst,
                method,
                invoke_kind,
                recv,
                args,
            } => {
                let member = self
                    .program
                    .com_method(*method)
                    .ok_or_else(|| JitError::Compile("unresolved typed COM member".into()))?;
                self.emit_project_member_call_to_slot(
                    builder,
                    module,
                    *dst,
                    ProjectMemberCallInputs {
                        recv,
                        name: &member.name,
                        early_member: Some(member),
                        default_member: false,
                        invoke_kind: *invoke_kind,
                        args,
                    },
                )
            }
            CalcInst::ComCallLate {
                dst,
                recv,
                name,
                default_member,
                invoke_kind,
                args,
            } => self.emit_project_member_call_to_slot(
                builder,
                module,
                *dst,
                ProjectMemberCallInputs {
                    recv,
                    name,
                    early_member: None,
                    default_member: *default_member,
                    invoke_kind: *invoke_kind,
                    args,
                },
            ),
            CalcInst::CallByName {
                dst,
                object,
                name,
                calltype,
                args,
            } => self.emit_call_by_name_to_slot(
                builder,
                module,
                *dst,
                CallByNameInputs {
                    object,
                    name,
                    calltype,
                    args,
                },
            ),
            CalcInst::Box { dst, src, from } => {
                self.ensure_variant_place(*dst)?;
                if !is_jit_supported_slot_ty(from) {
                    return Err(JitError::unsupported(format!(
                        "JIT Box lowering supports only supported scalar/carrier sources, got {from:?}"
                    )));
                }
                self.emit_store_variant(builder, module, *dst, src)
            }
            CalcInst::ArrayLiteral {
                dst,
                values,
                aliases,
                lower_bound,
            } => self.lower_array_literal(builder, module, *dst, values, aliases, *lower_bound),
            CalcInst::ArrayRedim {
                dst,
                upper_bounds,
                lower_bounds,
                element,
                preserve,
                fixed,
                explicit_element,
            } => self.lower_array_redim(
                builder,
                module,
                *dst,
                ArrayRedimInputs {
                    upper_bounds,
                    lower_bounds,
                    element,
                    preserve: *preserve,
                    fixed: *fixed,
                    explicit_element: *explicit_element,
                },
            ),
            CalcInst::ArrayGet {
                dst,
                array,
                indices,
            } => self.lower_array_get(builder, module, *dst, array, indices),
            CalcInst::ArraySet {
                array,
                indices,
                value,
            } => self.lower_array_set(builder, module, *array, indices, value),
            CalcInst::ArrayErase { array, element } => {
                self.lower_array_erase(builder, module, *array, element)
            }
            CalcInst::Bound {
                dst,
                which,
                array,
                dimension,
            } => self.lower_bound(builder, module, *dst, *which, array, dimension.as_ref()),
            CalcInst::ForEachInit { iter, source } => {
                self.lower_for_each_init(builder, module, *iter, source)
            }
            CalcInst::ForEachNext {
                iter,
                item,
                has_value,
            } => self.lower_for_each_next(builder, module, *iter, *item, *has_value),
            CalcInst::Unbox {
                dst,
                src,
                to,
                checked,
            } => {
                self.ensure_unbox_target_place(*dst, to)?;
                if raw_unbox_target(to).is_none() {
                    return Err(JitError::unsupported(format!(
                        "M4-4 Unbox lowering supports only JIT scalar/carrier targets, got {to:?}"
                    )));
                }
                self.emit_unbox_to_slot(builder, module, *dst, src, to, *checked)
            }
            CalcInst::VariantChanged {
                dst,
                current,
                original,
            } => {
                self.ensure_bool_place(*dst)?;
                self.emit_variant_changed_slot_call(builder, module, *dst, current, original)
            }
            CalcInst::Coerce { dst, src, target } => {
                if let CalcCoerceTarget::Numeric(target_ty) = target {
                    if matches!(place_ty(self.program, self.func, *dst)?, CalcTy::Variant) {
                        return self.emit_variant_numeric_coerce_slot_call(
                            builder, module, *dst, *target_ty, src,
                        );
                    }
                    self.ensure_numeric_target_place(*dst, *target_ty)?;
                    if self.numeric_coerce_requires_variant_helper(src, *target_ty)? {
                        return self.emit_variant_numeric_coerce_slot_call(
                            builder, module, *dst, *target_ty, src,
                        );
                    }
                }
                match target {
                    CalcCoerceTarget::Numeric(NumericCoerceTarget::Long) => {
                        self.ensure_long_place(*dst)?;
                        let value = self.lower_operand_i32(builder, module, src)?;
                        self.emit_store_i32(builder, module, *dst, value)
                    }
                    CalcCoerceTarget::Numeric(NumericCoerceTarget::LongLong) => {
                        self.ensure_longlong_place(*dst)?;
                        let value = self.lower_operand_i64(builder, module, src)?;
                        self.emit_store_i64(builder, module, *dst, value)
                    }
                    CalcCoerceTarget::Numeric(NumericCoerceTarget::Currency) => {
                        self.ensure_currency_place(*dst)?;
                        let value = self.lower_operand_currency_i64(builder, module, src)?;
                        self.emit_store_currency_i64(builder, module, *dst, value)
                    }
                    CalcCoerceTarget::Numeric(NumericCoerceTarget::Double) => {
                        self.ensure_double_place(*dst)?;
                        if matches!(src, CalcOperand::Use(_)) {
                            return self.emit_variant_numeric_coerce_slot_call(
                                builder,
                                module,
                                *dst,
                                NumericCoerceTarget::Double,
                                src,
                            );
                        }
                        let value = self.lower_operand_f64(builder, module, src)?;
                        self.emit_store_f64(builder, module, *dst, value)
                    }
                    CalcCoerceTarget::Numeric(NumericCoerceTarget::Date) => {
                        self.ensure_date_place(*dst)?;
                        let value = self.lower_operand_date_f64(builder, module, src)?;
                        self.emit_store_date_f64(builder, module, *dst, value)
                    }
                    CalcCoerceTarget::Numeric(NumericCoerceTarget::Single) => {
                        self.ensure_single_place(*dst)?;
                        let value = self.lower_operand_f32(builder, module, src)?;
                        self.emit_store_f32(builder, module, *dst, value)
                    }
                    CalcCoerceTarget::Numeric(NumericCoerceTarget::Byte) => {
                        self.ensure_byte_place(*dst)?;
                        let value = self.lower_operand_i32(builder, module, src)?;
                        let zero = builder.ins().iconst(types::I32, 0);
                        self.emit_checked_slot_call(
                            builder,
                            module,
                            *dst,
                            self.imports.add_u8_slot,
                            value,
                            zero,
                        )
                    }
                    CalcCoerceTarget::Numeric(NumericCoerceTarget::Integer) => {
                        self.ensure_integer_place(*dst)?;
                        let value = self.lower_operand_i32(builder, module, src)?;
                        let zero = builder.ins().iconst(types::I32, 0);
                        self.emit_checked_slot_call(
                            builder,
                            module,
                            *dst,
                            self.imports.add_i16_slot,
                            value,
                            zero,
                        )
                    }
                    CalcCoerceTarget::Numeric(NumericCoerceTarget::Boolean) => {
                        self.ensure_bool_place(*dst)?;
                        let value = self.lower_operand_bool_i32(builder, module, src)?;
                        self.emit_store_bool(builder, module, *dst, value)
                    }
                    CalcCoerceTarget::Str => {
                        self.ensure_string_place(*dst)?;
                        // A String temp can hold the Null of `Null & Null`, which the String
                        // Let-coercion refuses (error 94), so only a declared String copies as is.
                        let temp = matches!(src, CalcOperand::Use(CalcPlace::Temp(_)));
                        if !temp && self.operand_is_static_string_source(src)? {
                            return self.emit_store_variant(builder, module, *dst, src);
                        }
                        self.emit_variant_string_coerce_slot_call(builder, module, *dst, src)
                    }
                    CalcCoerceTarget::FixedStr(len) => {
                        self.ensure_fixed_string_place(*dst, *len)?;
                        self.emit_variant_fixed_string_coerce_slot_call(
                            builder, module, *dst, *len, src,
                        )
                    }
                    _ => Err(JitError::unsupported(format!(
                        "M4-4 lowers only same-type Numeric(Long/LongLong/Currency/Single/Double/Date/Byte/Integer/Boolean), String, and fixed-length String coercions, got {target:?}"
                    ))),
                }
            }
            CalcInst::Arith {
                dst,
                op,
                lhs,
                rhs,
                mode,
            } => match place_ty(self.program, self.func, *dst)? {
                CalcTy::Variant => self.emit_variant_arith_slot_call(
                    builder,
                    module,
                    *dst,
                    *op,
                    *mode,
                    BinaryVariantOperands { lhs, rhs },
                ),
                CalcTy::Long => {
                    let helper = match (op, mode) {
                        (ArithOp::Add, NumericMode::Checked(NumericCoerceTarget::Long)) => {
                            self.imports.add_i32_slot
                        }
                        (ArithOp::Sub, NumericMode::Checked(NumericCoerceTarget::Long)) => {
                            self.imports.sub_i32_slot
                        }
                        (ArithOp::Mul, NumericMode::Checked(NumericCoerceTarget::Long)) => {
                            self.imports.mul_i32_slot
                        }
                        (ArithOp::IntDiv, NumericMode::Checked(NumericCoerceTarget::Long)) => {
                            self.imports.div_i32_slot
                        }
                        (ArithOp::Mod, NumericMode::Checked(NumericCoerceTarget::Long)) => {
                            self.imports.rem_i32_slot
                        }
                        _ => {
                            return Err(JitError::unsupported(format!(
                                "M4-4 lowers only checked Long add/sub/mul/intdiv/mod, got {op:?} {mode:?}",
                            )));
                        }
                    };
                    if self
                        .numeric_coerce_requires_variant_helper(lhs, NumericCoerceTarget::Long)?
                        || self.numeric_coerce_requires_variant_helper(
                            rhs,
                            NumericCoerceTarget::Long,
                        )?
                    {
                        return self.emit_variant_arith_slot_call(
                            builder,
                            module,
                            *dst,
                            *op,
                            *mode,
                            BinaryVariantOperands { lhs, rhs },
                        );
                    }
                    let lhs = self.lower_operand_i32(builder, module, lhs)?;
                    let rhs = self.lower_operand_i32(builder, module, rhs)?;
                    self.emit_checked_slot_call(builder, module, *dst, helper, lhs, rhs)
                }
                CalcTy::Integer => {
                    let helper = match (op, mode) {
                        (ArithOp::Add, NumericMode::Checked(NumericCoerceTarget::Integer)) => {
                            self.imports.add_i16_slot
                        }
                        (ArithOp::Sub, NumericMode::Checked(NumericCoerceTarget::Integer)) => {
                            self.imports.sub_i16_slot
                        }
                        (ArithOp::Mul, NumericMode::Checked(NumericCoerceTarget::Integer)) => {
                            self.imports.mul_i16_slot
                        }
                        // `\` and `Mod` keep the Integer/Byte result type of narrow operands; the
                        // runtime helper rounds, range-checks and tags the result.
                        (
                            ArithOp::IntDiv | ArithOp::Mod,
                            NumericMode::Checked(NumericCoerceTarget::Integer),
                        ) => {
                            return self.emit_variant_arith_slot_call(
                                builder,
                                module,
                                *dst,
                                *op,
                                *mode,
                                BinaryVariantOperands { lhs, rhs },
                            );
                        }
                        _ => {
                            return Err(JitError::unsupported(format!(
                                "M4-4 lowers only checked Long/Integer/Byte/LongLong/Currency add/sub/mul, got {op:?} {mode:?}",
                            )));
                        }
                    };
                    if self
                        .numeric_coerce_requires_variant_helper(lhs, NumericCoerceTarget::Integer)?
                        || self.numeric_coerce_requires_variant_helper(
                            rhs,
                            NumericCoerceTarget::Integer,
                        )?
                    {
                        return self.emit_variant_arith_slot_call(
                            builder,
                            module,
                            *dst,
                            *op,
                            *mode,
                            BinaryVariantOperands { lhs, rhs },
                        );
                    }
                    let lhs = self.lower_operand_i16_i32(builder, module, lhs)?;
                    let rhs = self.lower_operand_i16_i32(builder, module, rhs)?;
                    self.emit_checked_slot_call(builder, module, *dst, helper, lhs, rhs)
                }
                CalcTy::Byte => {
                    let helper = match (op, mode) {
                        (ArithOp::Add, NumericMode::Checked(NumericCoerceTarget::Byte)) => {
                            self.imports.add_u8_slot
                        }
                        (ArithOp::Sub, NumericMode::Checked(NumericCoerceTarget::Byte)) => {
                            self.imports.sub_u8_slot
                        }
                        (ArithOp::Mul, NumericMode::Checked(NumericCoerceTarget::Byte)) => {
                            self.imports.mul_u8_slot
                        }
                        // `\` and `Mod` keep the Integer/Byte result type of narrow operands; the
                        // runtime helper rounds, range-checks and tags the result.
                        (
                            ArithOp::IntDiv | ArithOp::Mod,
                            NumericMode::Checked(NumericCoerceTarget::Byte),
                        ) => {
                            return self.emit_variant_arith_slot_call(
                                builder,
                                module,
                                *dst,
                                *op,
                                *mode,
                                BinaryVariantOperands { lhs, rhs },
                            );
                        }
                        _ => {
                            return Err(JitError::unsupported(format!(
                                "M4-4 lowers only checked Long/Integer/Byte/LongLong/Currency add/sub/mul, got {op:?} {mode:?}",
                            )));
                        }
                    };
                    // The native helper takes Byte places and integer constants; an Integer or
                    // Long place (a Byte For counter's default step) converts in the runtime.
                    let non_byte_place = |operand: &CalcOperand| -> Result<bool, JitError> {
                        Ok(matches!(operand, CalcOperand::Use(place)
                            if !matches!(place_ty(self.program, self.func, *place)?, CalcTy::Byte)))
                    };
                    if self
                        .numeric_coerce_requires_variant_helper(lhs, NumericCoerceTarget::Byte)?
                        || self.numeric_coerce_requires_variant_helper(
                            rhs,
                            NumericCoerceTarget::Byte,
                        )?
                        || non_byte_place(lhs)?
                        || non_byte_place(rhs)?
                    {
                        return self.emit_variant_arith_slot_call(
                            builder,
                            module,
                            *dst,
                            *op,
                            *mode,
                            BinaryVariantOperands { lhs, rhs },
                        );
                    }
                    let lhs = self.lower_operand_u8_i32(builder, module, lhs)?;
                    let rhs = self.lower_operand_u8_i32(builder, module, rhs)?;
                    self.emit_checked_slot_call(builder, module, *dst, helper, lhs, rhs)
                }
                CalcTy::LongLong => {
                    let helper = match (op, mode) {
                        (ArithOp::Add, NumericMode::Checked(NumericCoerceTarget::LongLong)) => {
                            self.imports.add_i64_slot
                        }
                        (ArithOp::Sub, NumericMode::Checked(NumericCoerceTarget::LongLong)) => {
                            self.imports.sub_i64_slot
                        }
                        (ArithOp::Mul, NumericMode::Checked(NumericCoerceTarget::LongLong)) => {
                            self.imports.mul_i64_slot
                        }
                        (ArithOp::IntDiv, NumericMode::Checked(NumericCoerceTarget::LongLong)) => {
                            self.imports.div_i64_slot
                        }
                        (ArithOp::Mod, NumericMode::Checked(NumericCoerceTarget::LongLong)) => {
                            self.imports.rem_i64_slot
                        }
                        _ => {
                            return Err(JitError::unsupported(format!(
                                "M4-4 lowers only checked LongLong add/sub/mul/intdiv/mod, got {op:?} {mode:?}",
                            )));
                        }
                    };
                    if self.numeric_coerce_requires_variant_helper(
                        lhs,
                        NumericCoerceTarget::LongLong,
                    )? || self.numeric_coerce_requires_variant_helper(
                        rhs,
                        NumericCoerceTarget::LongLong,
                    )? {
                        return self.emit_variant_arith_slot_call(
                            builder,
                            module,
                            *dst,
                            *op,
                            *mode,
                            BinaryVariantOperands { lhs, rhs },
                        );
                    }
                    let lhs = self.lower_operand_i64(builder, module, lhs)?;
                    let rhs = self.lower_operand_i64(builder, module, rhs)?;
                    self.emit_checked_slot_call(builder, module, *dst, helper, lhs, rhs)
                }
                CalcTy::Currency => {
                    let helper = match (op, mode) {
                        (ArithOp::Add, NumericMode::Checked(NumericCoerceTarget::Currency)) => {
                            self.imports.add_currency_slot
                        }
                        (ArithOp::Sub, NumericMode::Checked(NumericCoerceTarget::Currency)) => {
                            self.imports.sub_currency_slot
                        }
                        (ArithOp::Mul, NumericMode::Checked(NumericCoerceTarget::Currency)) => {
                            self.imports.mul_currency_slot
                        }
                        // A Currency For counter steps in the widening regime; the runtime
                        // computes and stores it as VM3 does.
                        (_, NumericMode::Widening) => {
                            return self.emit_variant_arith_slot_call(
                                builder,
                                module,
                                *dst,
                                *op,
                                *mode,
                                BinaryVariantOperands { lhs, rhs },
                            );
                        }
                        _ => {
                            return Err(JitError::unsupported(format!(
                                "M4-4 lowers only checked Long/LongLong/Currency add/sub/mul, got {op:?} {mode:?}",
                            )));
                        }
                    };
                    if self.numeric_coerce_requires_variant_helper(
                        lhs,
                        NumericCoerceTarget::Currency,
                    )? || self.numeric_coerce_requires_variant_helper(
                        rhs,
                        NumericCoerceTarget::Currency,
                    )? {
                        return self.emit_variant_arith_slot_call(
                            builder,
                            module,
                            *dst,
                            *op,
                            *mode,
                            BinaryVariantOperands { lhs, rhs },
                        );
                    }
                    let lhs = self.lower_operand_currency_i64(builder, module, lhs)?;
                    let rhs = self.lower_operand_currency_i64(builder, module, rhs)?;
                    self.emit_checked_slot_call(builder, module, *dst, helper, lhs, rhs)
                }
                CalcTy::Single => {
                    // A Single For counter steps in the widening regime; the runtime computes and
                    // stores it as VM3 does.
                    if *mode == NumericMode::Widening {
                        return self.emit_variant_arith_slot_call(
                            builder,
                            module,
                            *dst,
                            *op,
                            *mode,
                            BinaryVariantOperands { lhs, rhs },
                        );
                    }
                    if !matches!(mode, NumericMode::Checked(NumericCoerceTarget::Single)) {
                        return Err(JitError::unsupported(format!(
                            "M4-4 lowers only checked Single add/sub/mul, got {op:?} {mode:?}",
                        )));
                    }
                    match op {
                        ArithOp::Add | ArithOp::Sub | ArithOp::Mul => {}
                        _ => {
                            return Err(JitError::unsupported(format!(
                                "M4-4 lowers only checked Single add/sub/mul, got {op:?} {mode:?}",
                            )));
                        }
                    }
                    if self
                        .numeric_coerce_requires_variant_helper(lhs, NumericCoerceTarget::Single)?
                        || self.numeric_coerce_requires_variant_helper(
                            rhs,
                            NumericCoerceTarget::Single,
                        )?
                    {
                        return self.emit_variant_arith_slot_call(
                            builder,
                            module,
                            *dst,
                            *op,
                            *mode,
                            BinaryVariantOperands { lhs, rhs },
                        );
                    }
                    let lhs = self.lower_operand_f32(builder, module, lhs)?;
                    let rhs = self.lower_operand_f32(builder, module, rhs)?;
                    let value = match op {
                        ArithOp::Add => builder.ins().fadd(lhs, rhs),
                        ArithOp::Sub => builder.ins().fsub(lhs, rhs),
                        ArithOp::Mul => builder.ins().fmul(lhs, rhs),
                        _ => unreachable!("checked Single op above"),
                    };
                    self.emit_overflow_if_not_finite(builder, module, value, true)?;
                    self.emit_store_f32(builder, module, *dst, value)
                }
                CalcTy::Double => {
                    // A Double For counter steps in the widening regime; the runtime computes and
                    // stores it as VM3 does.
                    if *mode == NumericMode::Widening {
                        return self.emit_variant_arith_slot_call(
                            builder,
                            module,
                            *dst,
                            *op,
                            *mode,
                            BinaryVariantOperands { lhs, rhs },
                        );
                    }
                    if !matches!(mode, NumericMode::Checked(NumericCoerceTarget::Double)) {
                        return Err(JitError::unsupported(format!(
                            "M4-4 lowers only checked Double add/sub/mul, got {op:?} {mode:?}",
                        )));
                    }
                    match op {
                        ArithOp::Add | ArithOp::Sub | ArithOp::Mul => {}
                        _ => {
                            return Err(JitError::unsupported(format!(
                                "M4-4 lowers only checked Double add/sub/mul, got {op:?} {mode:?}",
                            )));
                        }
                    }
                    if self
                        .numeric_coerce_requires_variant_helper(lhs, NumericCoerceTarget::Double)?
                        || self.numeric_coerce_requires_variant_helper(
                            rhs,
                            NumericCoerceTarget::Double,
                        )?
                    {
                        return self.emit_variant_arith_slot_call(
                            builder,
                            module,
                            *dst,
                            *op,
                            *mode,
                            BinaryVariantOperands { lhs, rhs },
                        );
                    }
                    let lhs = self.lower_operand_f64(builder, module, lhs)?;
                    let rhs = self.lower_operand_f64(builder, module, rhs)?;
                    let value = match op {
                        ArithOp::Add => builder.ins().fadd(lhs, rhs),
                        ArithOp::Sub => builder.ins().fsub(lhs, rhs),
                        ArithOp::Mul => builder.ins().fmul(lhs, rhs),
                        _ => unreachable!("checked Double op above"),
                    };
                    self.emit_store_f64(builder, module, *dst, value)?;
                    self.emit_overflow_if_not_finite(builder, module, value, false)
                }
                // Date arithmetic (`dd + 1`) computes in the runtime helper, which range-checks
                // the Date result.
                CalcTy::Date => self.emit_variant_arith_slot_call(
                    builder,
                    module,
                    *dst,
                    *op,
                    *mode,
                    BinaryVariantOperands { lhs, rhs },
                ),
                ty => Err(JitError::unsupported(format!(
                    "M4-4 lowers checked arithmetic only for current Long/Integer/Byte/LongLong/Currency/Single/Double/Date destinations, got {ty:?} at {dst:?}"
                ))),
            },
            CalcInst::Div { dst, lhs, rhs } => {
                self.ensure_double_place(*dst)?;
                self.emit_variant_arith_raw_slot_call(
                    builder,
                    module,
                    *dst,
                    RT_ARITH_DIV,
                    RT_NUMERIC_WIDENING,
                    BinaryVariantOperands { lhs, rhs },
                )
            }
            CalcInst::Pow { dst, lhs, rhs } => {
                self.ensure_double_place(*dst)?;
                self.emit_variant_arith_raw_slot_call(
                    builder,
                    module,
                    *dst,
                    RT_ARITH_POW,
                    RT_NUMERIC_WIDENING,
                    BinaryVariantOperands { lhs, rhs },
                )
            }
            CalcInst::Concat { dst, lhs, rhs } => {
                self.ensure_concat_destination_place(*dst)?;
                self.emit_variant_concat_slot_call(builder, module, *dst, lhs, rhs)
            }
            // A UDT field reaches `-u.l` through a Variant temp; the runtime negates it in the
            // statement's checked mode and stores it as VM3 does.
            CalcInst::Neg { dst, src, mode }
                if matches!(mode, NumericMode::Checked(_))
                    && matches!(src, CalcOperand::Use(place)
                        if matches!(place_ty(self.program, self.func, *place)?, CalcTy::Variant))
                    && matches!(
                        place_ty(self.program, self.func, *dst)?,
                        CalcTy::Long
                            | CalcTy::Integer
                            | CalcTy::Byte
                            | CalcTy::LongLong
                            | CalcTy::Currency
                            | CalcTy::Single
                    ) =>
            {
                self.emit_variant_neg_slot_call(builder, module, *dst, *mode, src)
            }
            CalcInst::Neg { dst, src, mode } => match place_ty(self.program, self.func, *dst)? {
                CalcTy::Long => {
                    if !matches!(mode, NumericMode::Checked(NumericCoerceTarget::Long)) {
                        return Err(JitError::unsupported(format!(
                            "M4-4 lowers only checked Long negation, got {mode:?}",
                        )));
                    }
                    let zero = builder.ins().iconst(types::I32, 0);
                    let src = self.lower_operand_i32(builder, module, src)?;
                    self.emit_checked_slot_call(
                        builder,
                        module,
                        *dst,
                        self.imports.sub_i32_slot,
                        zero,
                        src,
                    )
                }
                CalcTy::Integer => {
                    if !matches!(mode, NumericMode::Checked(NumericCoerceTarget::Integer)) {
                        return Err(JitError::unsupported(format!(
                            "M4-4 lowers only checked Integer negation, got {mode:?}",
                        )));
                    }
                    let zero = builder.ins().iconst(types::I32, 0);
                    let src = self.lower_operand_i16_i32(builder, module, src)?;
                    self.emit_checked_slot_call(
                        builder,
                        module,
                        *dst,
                        self.imports.sub_i16_slot,
                        zero,
                        src,
                    )
                }
                CalcTy::Byte => {
                    if !matches!(mode, NumericMode::Checked(NumericCoerceTarget::Byte)) {
                        return Err(JitError::unsupported(format!(
                            "M4-4 lowers only checked Byte negation, got {mode:?}",
                        )));
                    }
                    let zero = builder.ins().iconst(types::I32, 0);
                    let src = self.lower_operand_u8_i32(builder, module, src)?;
                    self.emit_checked_slot_call(
                        builder,
                        module,
                        *dst,
                        self.imports.sub_u8_slot,
                        zero,
                        src,
                    )
                }
                CalcTy::LongLong => {
                    if !matches!(mode, NumericMode::Checked(NumericCoerceTarget::LongLong)) {
                        return Err(JitError::unsupported(format!(
                            "M4-4 lowers only checked LongLong negation, got {mode:?}",
                        )));
                    }
                    let zero = builder.ins().iconst(types::I64, 0);
                    let src = self.lower_operand_i64(builder, module, src)?;
                    self.emit_checked_slot_call(
                        builder,
                        module,
                        *dst,
                        self.imports.sub_i64_slot,
                        zero,
                        src,
                    )
                }
                CalcTy::Currency => {
                    if !matches!(mode, NumericMode::Checked(NumericCoerceTarget::Currency)) {
                        return Err(JitError::unsupported(format!(
                            "M4-4 lowers only checked Currency negation, got {mode:?}",
                        )));
                    }
                    let zero = builder.ins().iconst(types::I64, 0);
                    let src = self.lower_operand_currency_i64(builder, module, src)?;
                    self.emit_checked_slot_call(
                        builder,
                        module,
                        *dst,
                        self.imports.sub_currency_slot,
                        zero,
                        src,
                    )
                }
                CalcTy::Single => {
                    if !matches!(mode, NumericMode::Checked(NumericCoerceTarget::Single)) {
                        return Err(JitError::unsupported(format!(
                            "M4-4 lowers only checked Single negation, got {mode:?}",
                        )));
                    }
                    let src = self.lower_operand_f32(builder, module, src)?;
                    let value = builder.ins().fneg(src);
                    self.emit_store_f32(builder, module, *dst, value)
                }
                CalcTy::Double => {
                    if !matches!(mode, NumericMode::Checked(NumericCoerceTarget::Double)) {
                        return Err(JitError::unsupported(format!(
                            "M4-4 lowers only checked Double negation, got {mode:?}",
                        )));
                    }
                    let src = self.lower_operand_f64(builder, module, src)?;
                    let value = builder.ins().fneg(src);
                    self.emit_store_f64(builder, module, *dst, value)
                }
                CalcTy::Variant => {
                    if !matches!(mode, NumericMode::Widening) {
                        return Err(JitError::unsupported(format!(
                            "M4-4 Variant negation lowering requires Widening mode, got {mode:?}",
                        )));
                    }
                    self.emit_variant_neg_slot_call(builder, module, *dst, *mode, src)
                }
                // `-dd` of a declared Date is a Date, computed and range-checked by the helper.
                CalcTy::Date => self.emit_variant_neg_slot_call(builder, module, *dst, *mode, src),
                ty => Err(JitError::unsupported(format!(
                    "M4-4 lowers checked scalar negation or Widening Variant negation only for Long/Integer/Byte/LongLong/Currency/Single/Double/Date/Variant destinations, got {ty:?} at {dst:?}"
                ))),
            },
            CalcInst::CallProc { dst, proc, args } => {
                self.lower_call_proc(builder, module, *dst, *proc, args)
            }
            CalcInst::CallExtern { dst, import, args } => {
                self.lower_call_extern(builder, module, *dst, *import, args)
            }
            CalcInst::CallNative { dst, callee, args } => {
                self.lower_call_native(builder, module, *dst, callee, args)
            }
            CalcInst::LoadProcRef { dst, proc } => {
                self.ensure_proc_ref_place(*dst)?;
                let (area, index) = place_addr(*dst);
                let area = builder.ins().iconst(types::I32, i64::from(area));
                let index = builder.ins().iconst(types::I32, index as i64);
                let proc = builder.ins().iconst(types::I32, proc.0 as i64);
                let callee = self.import(builder, module, self.imports.store_proc_ref);
                let call = builder.ins().call(callee, &[self.run, area, index, proc]);
                let status = builder.inst_results(call)[0];
                self.return_if_not_ok(builder, status);
                Ok(())
            }
            CalcInst::CallProcRef { dst, target, args } => {
                self.lower_call_proc_ref(builder, module, *dst, target, args)
            }
            CalcInst::CompareObjectIs { dst, lhs, rhs } => {
                self.emit_compare_object_is_slot_call(builder, module, *dst, lhs, rhs)
            }
            CalcInst::TypeOfIs {
                dst,
                object,
                type_name,
            } => self.lower_type_of_is(builder, module, *dst, object, type_name),
            CalcInst::Compare {
                dst,
                op,
                lhs,
                rhs,
                mode,
                coercion,
            } => match place_ty(self.program, self.func, *dst)? {
                CalcTy::Variant => self.emit_variant_compare_slot_call(
                    builder,
                    module,
                    *dst,
                    (*op, *mode, *coercion),
                    BinaryVariantOperands { lhs, rhs },
                ),
                CalcTy::Bool => {
                    if self.operand_is_static_string_source(lhs)?
                        || self.operand_is_static_string_source(rhs)?
                        || self.operand_is_object_source(lhs)?
                        || self.operand_is_object_source(rhs)?
                    {
                        return self.emit_variant_compare_slot_call(
                            builder,
                            module,
                            *dst,
                            (*op, *mode, *coercion),
                            BinaryVariantOperands { lhs, rhs },
                        );
                    }
                    let lhs_float_lane = self.compare_float_lane(lhs)?;
                    let rhs_float_lane = self.compare_float_lane(rhs)?;
                    if lhs_float_lane != rhs_float_lane
                        && (lhs_float_lane.is_some() || rhs_float_lane.is_some())
                    {
                        return self.emit_variant_compare_slot_call(
                            builder,
                            module,
                            *dst,
                            (*op, *mode, *coercion),
                            BinaryVariantOperands { lhs, rhs },
                        );
                    }
                    let lhs_lane = self.compare_i64_lane(lhs)?;
                    let rhs_lane = self.compare_i64_lane(rhs)?;
                    // Currency against an integer operand (`c > 0`, `c = l`) compares as the
                    // Variant compare does, the integer converted to Currency.
                    if lhs_lane != rhs_lane
                        && (lhs_lane == Some(I64CompareLane::Currency)
                            || rhs_lane == Some(I64CompareLane::Currency))
                    {
                        return self.emit_variant_compare_slot_call(
                            builder,
                            module,
                            *dst,
                            (*op, *mode, *coercion),
                            BinaryVariantOperands { lhs, rhs },
                        );
                    }
                    let cmp = if lhs_float_lane.is_some() || rhs_float_lane.is_some() {
                        match (lhs_float_lane, rhs_float_lane) {
                            (Some(FloatCompareLane::Single), Some(FloatCompareLane::Single)) => {
                                let lhs = self.lower_operand_f32(builder, module, lhs)?;
                                let rhs = self.lower_operand_f32(builder, module, rhs)?;
                                let ordered =
                                    builder
                                        .ins()
                                        .fcmp(ir::condcodes::FloatCC::Ordered, lhs, rhs);
                                self.emit_overflow_unless(builder, module, ordered)?;
                                builder.ins().fcmp(float_compare_cc(*op), lhs, rhs)
                            }
                            (Some(FloatCompareLane::Double), Some(FloatCompareLane::Double)) => {
                                let lhs = self.lower_operand_f64(builder, module, lhs)?;
                                let rhs = self.lower_operand_f64(builder, module, rhs)?;
                                let ordered =
                                    builder
                                        .ins()
                                        .fcmp(ir::condcodes::FloatCC::Ordered, lhs, rhs);
                                self.emit_overflow_unless(builder, module, ordered)?;
                                builder.ins().fcmp(float_compare_cc(*op), lhs, rhs)
                            }
                            (Some(FloatCompareLane::Date), Some(FloatCompareLane::Date)) => {
                                let lhs = self.lower_operand_date_f64(builder, module, lhs)?;
                                let rhs = self.lower_operand_date_f64(builder, module, rhs)?;
                                let ordered =
                                    builder
                                        .ins()
                                        .fcmp(ir::condcodes::FloatCC::Ordered, lhs, rhs);
                                self.emit_overflow_unless(builder, module, ordered)?;
                                builder.ins().fcmp(float_compare_cc(*op), lhs, rhs)
                            }
                            _ => {
                                return Err(JitError::unsupported(
                                    "M4-4 floating compare lowering requires both operands in the same Single, Double, or Date lane",
                                ));
                            }
                        }
                    } else if lhs_lane == Some(I64CompareLane::Currency) {
                        // Both Currency (mixed lanes took the Variant compare above).
                        let lhs = self.lower_operand_currency_i64(builder, module, lhs)?;
                        let rhs = self.lower_operand_currency_i64(builder, module, rhs)?;
                        builder.ins().icmp(int_compare_cc(*op), lhs, rhs)
                    } else if lhs_lane == Some(I64CompareLane::Plain)
                        || rhs_lane == Some(I64CompareLane::Plain)
                    {
                        let lhs = self.lower_operand_i64(builder, module, lhs)?;
                        let rhs = self.lower_operand_i64(builder, module, rhs)?;
                        builder.ins().icmp(int_compare_cc(*op), lhs, rhs)
                    } else {
                        let lhs = self.lower_operand_i32(builder, module, lhs)?;
                        let rhs = self.lower_operand_i32(builder, module, rhs)?;
                        builder.ins().icmp(int_compare_cc(*op), lhs, rhs)
                    };
                    let one = builder.ins().iconst(types::I32, 1);
                    let zero = builder.ins().iconst(types::I32, 0);
                    let value = builder.ins().select(cmp, one, zero);
                    self.emit_store_bool(builder, module, *dst, value)
                }
                ty => Err(JitError::unsupported(format!(
                    "M4-4 lowers only Variant/Bool Compare places, got {ty:?} at {dst:?}"
                ))),
            },
            CalcInst::Logical { dst, op, lhs, rhs } => {
                match place_ty(self.program, self.func, *dst)? {
                    CalcTy::Variant => {
                        self.emit_variant_logical_slot_call(builder, module, *dst, *op, lhs, rhs)
                    }
                    CalcTy::Bool => {
                        let lhs = self.lower_operand_bool_i32(builder, module, lhs)?;
                        let rhs = self.lower_operand_bool_i32(builder, module, rhs)?;
                        let value = self.emit_bool_logical(builder, *op, lhs, rhs);
                        self.emit_store_bool(builder, module, *dst, value)
                    }
                    CalcTy::Long => {
                        let lhs = self.lower_operand_i32(builder, module, lhs)?;
                        let rhs = self.lower_operand_i32(builder, module, rhs)?;
                        let value = self.emit_numeric_logical(builder, *op, lhs, rhs, types::I32);
                        self.emit_store_i32(builder, module, *dst, value)
                    }
                    CalcTy::Integer => {
                        let lhs = self.lower_operand_i16_i32(builder, module, lhs)?;
                        let rhs = self.lower_operand_i16_i32(builder, module, rhs)?;
                        let value = self.emit_numeric_logical(builder, *op, lhs, rhs, types::I32);
                        self.emit_store_i16(builder, module, *dst, value)
                    }
                    CalcTy::LongLong => {
                        let lhs = self.lower_operand_i64(builder, module, lhs)?;
                        let rhs = self.lower_operand_i64(builder, module, rhs)?;
                        let value = self.emit_numeric_logical(builder, *op, lhs, rhs, types::I64);
                        self.emit_store_i64(builder, module, *dst, value)
                    }
                    ty => Err(JitError::unsupported(format!(
                        "M4-4 lowers only Variant/Bool/Long/Integer/LongLong Logical places, got {ty:?} at {dst:?}"
                    ))),
                }
            }
            CalcInst::Not { dst, src } => match place_ty(self.program, self.func, *dst)? {
                CalcTy::Variant => self.emit_variant_not_slot_call(builder, module, *dst, src),
                CalcTy::Bool => {
                    let value = self.lower_operand_bool_i32(builder, module, src)?;
                    let zero = builder.ins().iconst(types::I32, 0);
                    let is_false = builder.ins().icmp(ir::condcodes::IntCC::Equal, value, zero);
                    let one = builder.ins().iconst(types::I32, 1);
                    let value = builder.ins().select(is_false, one, zero);
                    self.emit_store_bool(builder, module, *dst, value)
                }
                CalcTy::Long => {
                    let needs_variant_operand = match src {
                        CalcOperand::Const(
                            CalcConst::F64(_) | CalcConst::Str(_) | CalcConst::Currency(_),
                        ) => true,
                        // VBA's array allocation check (Not Not a) needs the array value, and
                        // a Double, Single, Currency, Date or String operand is Let to Long
                        // (half to even, 6 past Long) as the Variant Not does.
                        CalcOperand::Use(place) => !matches!(
                            place_ty(self.program, self.func, *place)?,
                            CalcTy::Long | CalcTy::Byte | CalcTy::Integer | CalcTy::Bool
                        ),
                        _ => false,
                    };
                    if needs_variant_operand {
                        return self.emit_variant_not_slot_call(builder, module, *dst, src);
                    }
                    let value = self.lower_operand_i32(builder, module, src)?;
                    let value = self.emit_numeric_not(builder, value, types::I32);
                    self.emit_store_i32(builder, module, *dst, value)
                }
                CalcTy::Integer => {
                    let value = self.lower_operand_i16_i32(builder, module, src)?;
                    let value = self.emit_numeric_not(builder, value, types::I32);
                    self.emit_store_i16(builder, module, *dst, value)
                }
                CalcTy::LongLong => {
                    let value = self.lower_operand_i64(builder, module, src)?;
                    let value = self.emit_numeric_not(builder, value, types::I64);
                    self.emit_store_i64(builder, module, *dst, value)
                }
                ty => Err(JitError::unsupported(format!(
                    "M4-4 lowers only Variant/Bool/Long/Integer/LongLong Not places, got {ty:?} at {dst:?}"
                ))),
            },
            CalcInst::Truthy { dst, src } => {
                self.ensure_bool_place(*dst)?;
                let use_variant_truthy = match src {
                    // `If s Then` converts a String's text as a Variant String does.
                    CalcOperand::Use(place) => matches!(
                        place_ty(self.program, self.func, *place)?,
                        CalcTy::Variant | CalcTy::Str | CalcTy::FixedStr(_)
                    ),
                    CalcOperand::Const(CalcConst::Empty | CalcConst::Null) => true,
                    _ => false,
                };
                if use_variant_truthy {
                    return self.emit_variant_truthy_slot_call(builder, module, *dst, src);
                }
                let raw = match src {
                    CalcOperand::Use(place)
                        if matches!(place_ty(self.program, self.func, *place)?, CalcTy::Bool) =>
                    {
                        self.lower_operand_bool_i32(builder, module, src)?
                    }
                    CalcOperand::Use(place)
                        if matches!(
                            place_ty(self.program, self.func, *place)?,
                            CalcTy::LongLong
                        ) =>
                    {
                        let value = self.lower_operand_i64(builder, module, src)?;
                        let zero = builder.ins().iconst(types::I64, 0);
                        let truthy =
                            builder
                                .ins()
                                .icmp(ir::condcodes::IntCC::NotEqual, value, zero);
                        let one = builder.ins().iconst(types::I32, 1);
                        let zero = builder.ins().iconst(types::I32, 0);
                        builder.ins().select(truthy, one, zero)
                    }
                    CalcOperand::Use(place)
                        if matches!(
                            place_ty(self.program, self.func, *place)?,
                            CalcTy::Currency
                        ) =>
                    {
                        let value = self.lower_operand_currency_i64(builder, module, src)?;
                        let zero = builder.ins().iconst(types::I64, 0);
                        let truthy =
                            builder
                                .ins()
                                .icmp(ir::condcodes::IntCC::NotEqual, value, zero);
                        let one = builder.ins().iconst(types::I32, 1);
                        let zero = builder.ins().iconst(types::I32, 0);
                        builder.ins().select(truthy, one, zero)
                    }
                    CalcOperand::Use(place)
                        if matches!(place_ty(self.program, self.func, *place)?, CalcTy::Single) =>
                    {
                        let value = self.lower_operand_f32(builder, module, src)?;
                        let zero = builder.ins().f32const(Ieee32::with_float(0.0));
                        let truthy =
                            builder
                                .ins()
                                .fcmp(ir::condcodes::FloatCC::NotEqual, value, zero);
                        let one = builder.ins().iconst(types::I32, 1);
                        let zero = builder.ins().iconst(types::I32, 0);
                        builder.ins().select(truthy, one, zero)
                    }
                    CalcOperand::Use(place)
                        if matches!(place_ty(self.program, self.func, *place)?, CalcTy::Double) =>
                    {
                        let value = self.lower_operand_f64(builder, module, src)?;
                        let zero = builder.ins().f64const(Ieee64::with_float(0.0));
                        let truthy =
                            builder
                                .ins()
                                .fcmp(ir::condcodes::FloatCC::NotEqual, value, zero);
                        let one = builder.ins().iconst(types::I32, 1);
                        let zero = builder.ins().iconst(types::I32, 0);
                        builder.ins().select(truthy, one, zero)
                    }
                    CalcOperand::Use(place)
                        if matches!(place_ty(self.program, self.func, *place)?, CalcTy::Date) =>
                    {
                        let value = self.lower_operand_date_f64(builder, module, src)?;
                        let zero = builder.ins().f64const(Ieee64::with_float(0.0));
                        let truthy =
                            builder
                                .ins()
                                .fcmp(ir::condcodes::FloatCC::NotEqual, value, zero);
                        let one = builder.ins().iconst(types::I32, 1);
                        let zero = builder.ins().iconst(types::I32, 0);
                        builder.ins().select(truthy, one, zero)
                    }
                    CalcOperand::Const(CalcConst::I64(_)) => {
                        let value = self.lower_operand_i64(builder, module, src)?;
                        let zero = builder.ins().iconst(types::I64, 0);
                        let truthy =
                            builder
                                .ins()
                                .icmp(ir::condcodes::IntCC::NotEqual, value, zero);
                        let one = builder.ins().iconst(types::I32, 1);
                        let zero = builder.ins().iconst(types::I32, 0);
                        builder.ins().select(truthy, one, zero)
                    }
                    CalcOperand::Const(CalcConst::Currency(_)) => {
                        let value = self.lower_operand_currency_i64(builder, module, src)?;
                        let zero = builder.ins().iconst(types::I64, 0);
                        let truthy =
                            builder
                                .ins()
                                .icmp(ir::condcodes::IntCC::NotEqual, value, zero);
                        let one = builder.ins().iconst(types::I32, 1);
                        let zero = builder.ins().iconst(types::I32, 0);
                        builder.ins().select(truthy, one, zero)
                    }
                    CalcOperand::Const(CalcConst::F32(_)) => {
                        let value = self.lower_operand_f32(builder, module, src)?;
                        let zero = builder.ins().f32const(Ieee32::with_float(0.0));
                        let truthy =
                            builder
                                .ins()
                                .fcmp(ir::condcodes::FloatCC::NotEqual, value, zero);
                        let one = builder.ins().iconst(types::I32, 1);
                        let zero = builder.ins().iconst(types::I32, 0);
                        builder.ins().select(truthy, one, zero)
                    }
                    CalcOperand::Const(CalcConst::F64(_)) => {
                        let value = self.lower_operand_f64(builder, module, src)?;
                        let zero = builder.ins().f64const(Ieee64::with_float(0.0));
                        let truthy =
                            builder
                                .ins()
                                .fcmp(ir::condcodes::FloatCC::NotEqual, value, zero);
                        let one = builder.ins().iconst(types::I32, 1);
                        let zero = builder.ins().iconst(types::I32, 0);
                        builder.ins().select(truthy, one, zero)
                    }
                    CalcOperand::Const(CalcConst::Date(_)) => {
                        let value = self.lower_operand_date_f64(builder, module, src)?;
                        let zero = builder.ins().f64const(Ieee64::with_float(0.0));
                        let truthy =
                            builder
                                .ins()
                                .fcmp(ir::condcodes::FloatCC::NotEqual, value, zero);
                        let one = builder.ins().iconst(types::I32, 1);
                        let zero = builder.ins().iconst(types::I32, 0);
                        builder.ins().select(truthy, one, zero)
                    }
                    _ => {
                        let value = self.lower_operand_i32(builder, module, src)?;
                        let zero = builder.ins().iconst(types::I32, 0);
                        let truthy =
                            builder
                                .ins()
                                .icmp(ir::condcodes::IntCC::NotEqual, value, zero);
                        let one = builder.ins().iconst(types::I32, 1);
                        builder.ins().select(truthy, one, zero)
                    }
                };
                self.emit_store_bool(builder, module, *dst, raw)
            }
            CalcInst::SetErrorHandler(handler) => {
                self.emit_set_error_handler(builder, module, handler)
            }
            CalcInst::ClearErr => self.emit_err_clear(builder, module, self.imports.err_clear),
            CalcInst::ClearErrOnExit => {
                self.emit_err_clear(builder, module, self.imports.err_clear_on_exit)
            }
            CalcInst::ErrFieldGet { dst, field } => {
                self.emit_err_field_get(builder, module, *dst, *field)
            }
            CalcInst::ErlGet { dst } => self.emit_erl_get(builder, module, *dst),
            CalcInst::ErrFieldSet { field, src } => {
                self.emit_err_field_set(builder, module, *field, src)
            }
            CalcInst::AddrOf {
                dst, base, path, ..
            }
            | CalcInst::MakeRef { dst, base, path } => {
                // The helper reads the path's shape from this instruction (the compiled
                // image borrows the OxProgram for its entire lifetime); the object and the
                // subscripts are evaluated here, in path order, as operand descriptors.
                let mut operands = Vec::new();
                if let calcvba_ir::CalcAddrBase::ObjectField { object, .. } = base {
                    operands.push(self.lower_variant_operand(builder, object)?);
                }
                for step in path {
                    if let calcvba_ir::CalcAddrStep::Index(indices) = step {
                        for index in indices {
                            operands.push(self.lower_variant_operand(builder, index)?);
                        }
                    }
                }
                let args = self.emit_variant_operand_descriptors(builder, module, &operands)?;
                let inst_ptr = builder.ins().iconst(
                    module.target_config().pointer_type(),
                    std::ptr::from_ref(inst) as i64,
                );
                let (area, index) = place_addr(*dst);
                let area = builder.ins().iconst(types::I32, i64::from(area));
                let index = builder.ins().iconst(types::I32, i64::from(index));
                let callee = self.import(builder, module, self.imports.addr_of_slot);
                let call = builder
                    .ins()
                    .call(callee, &[self.state, self.run, inst_ptr, args, area, index]);
                let status = builder.inst_results(call)[0];
                self.return_if_not_ok(builder, status);
                Ok(())
            }
            other => Err(JitError::unsupported(format!(
                "instruction not lowered in M4-4: {other:?}"
            ))),
        }
    }

    fn emit_set_error_handler(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        handler: &ErrorHandler,
    ) -> Result<(), JitError> {
        let (kind, block) = match handler {
            ErrorHandler::ResumeNext => (RT_ERROR_HANDLER_RESUME_NEXT, 0),
            ErrorHandler::Goto0 => (RT_ERROR_HANDLER_GOTO_0, 0),
            ErrorHandler::GotoMinus1 => (RT_ERROR_HANDLER_GOTO_MINUS_1, 0),
            ErrorHandler::GotoLabel(target) => (RT_ERROR_HANDLER_GOTO_LABEL, target.0),
        };
        let kind = builder.ins().iconst(types::I32, i64::from(kind));
        let block = builder.ins().iconst(types::I32, block as i64);
        let callee = self.import(builder, module, self.imports.set_error_handler);
        let call = builder.ins().call(callee, &[self.state, kind, block]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_err_clear(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        helper: ClifFuncId,
    ) -> Result<(), JitError> {
        let callee = self.import(builder, module, helper);
        let call = builder.ins().call(callee, &[self.state]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_err_field_get(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        field: ErrField,
    ) -> Result<(), JitError> {
        let raw_field = raw_err_field(field);
        let slot =
            builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 4, 2));
        let ptr_ty = module.target_config().pointer_type();
        let out = builder.ins().stack_addr(ptr_ty, slot, 0);
        match field {
            ErrField::Number | ErrField::HelpContext | ErrField::LastDllError => {
                let raw_field = builder.ins().iconst(types::I32, i64::from(raw_field));
                let callee = self.import(builder, module, self.imports.err_i32_field);
                let call = builder.ins().call(callee, &[self.state, raw_field, out]);
                let status = builder.inst_results(call)[0];
                self.return_if_not_ok(builder, status);
                let value = builder.ins().stack_load(types::I32, slot, 0);
                match place_ty(self.program, self.func, dst)? {
                    CalcTy::Long => self.emit_store_i32(builder, module, dst, value),
                    CalcTy::Variant => {
                        self.emit_store_i32_variant_value(builder, module, dst, value)
                    }
                    ty => Err(JitError::unsupported(format!(
                        "M4-4 Err numeric field read lowers only Long/Variant destinations, got {ty:?}"
                    ))),
                }
            }
            ErrField::Description | ErrField::Source | ErrField::HelpFile => {
                let ptr_slot = builder.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    8,
                    3,
                ));
                let len_slot = builder.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    4,
                    2,
                ));
                let ptr_out = builder.ins().stack_addr(ptr_ty, ptr_slot, 0);
                let len_out = builder.ins().stack_addr(ptr_ty, len_slot, 0);
                let raw_field = builder.ins().iconst(types::I32, i64::from(raw_field));
                let callee = self.import(builder, module, self.imports.err_string_field_utf16);
                let call = builder
                    .ins()
                    .call(callee, &[self.state, raw_field, ptr_out, len_out]);
                let status = builder.inst_results(call)[0];
                self.return_if_not_ok(builder, status);
                let ptr = builder.ins().stack_load(ptr_ty, ptr_slot, 0);
                let len = builder.ins().stack_load(types::I32, len_slot, 0);
                match place_ty(self.program, self.func, dst)? {
                    CalcTy::Str | CalcTy::Variant => {
                        self.emit_store_utf16_variant_value(builder, module, dst, ptr, len)
                    }
                    ty => Err(JitError::unsupported(format!(
                        "M4-4 Err string field read lowers only String/Variant destinations, got {ty:?}"
                    ))),
                }
            }
        }
    }

    fn emit_set_line_number(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        line: i32,
    ) -> Result<(), JitError> {
        let line = builder.ins().iconst(types::I32, i64::from(line));
        let callee = self.import(builder, module, self.imports.set_line_number);
        let call = builder.ins().call(callee, &[self.run, line]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_erl_get(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
    ) -> Result<(), JitError> {
        let slot =
            builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 4, 2));
        let ptr_ty = module.target_config().pointer_type();
        let out = builder.ins().stack_addr(ptr_ty, slot, 0);
        let callee = self.import(builder, module, self.imports.erl_get);
        let call = builder.ins().call(callee, &[self.state, out]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        let value = builder.ins().stack_load(types::I32, slot, 0);
        match place_ty(self.program, self.func, dst)? {
            CalcTy::Long => self.emit_store_i32(builder, module, dst, value),
            CalcTy::Variant => self.emit_store_i32_variant_value(builder, module, dst, value),
            ty => Err(JitError::unsupported(format!(
                "JIT Erl read lowers only Long/Variant destinations, got {ty:?}"
            ))),
        }
    }

    fn emit_err_field_set(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        field: ErrField,
        src: &CalcOperand,
    ) -> Result<(), JitError> {
        let operand = self.lower_variant_operand(builder, src)?;
        let callee = self.import(builder, module, self.imports.err_set_field);
        let field = builder
            .ins()
            .iconst(types::I32, i64::from(raw_err_field(field)));
        let call = builder.ins().call(
            callee,
            &[
                self.run,
                self.state,
                field,
                operand.kind,
                operand.value,
                operand.area,
                operand.index,
            ],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_store_i32_variant_value(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        value: Value,
    ) -> Result<(), JitError> {
        let zero = builder.ins().iconst(types::I32, 0);
        let operand = LoweredVariantOperand {
            kind: builder
                .ins()
                .iconst(types::I32, i64::from(JIT_VARIANT_OPERAND_I32)),
            value: builder.ins().sextend(types::I64, value),
            area: zero,
            index: zero,
        };
        let operand_ptr = self.emit_variant_operand_descriptors(builder, module, &[operand])?;
        let (area, index) = place_addr(dst);
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.store_variant);
        let call = builder
            .ins()
            .call(callee, &[self.state, self.run, operand_ptr, area, index]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_store_utf16_variant_value(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        ptr: Value,
        len: Value,
    ) -> Result<(), JitError> {
        let zero = builder.ins().iconst(types::I32, 0);
        let ptr_ty = module.target_config().pointer_type();
        let value = if ptr_ty == types::I64 {
            ptr
        } else {
            builder.ins().uextend(types::I64, ptr)
        };
        let operand = LoweredVariantOperand {
            kind: builder
                .ins()
                .iconst(types::I32, i64::from(JIT_VARIANT_OPERAND_STR_UTF16)),
            value,
            area: zero,
            index: len,
        };
        let operand_ptr = self.emit_variant_operand_descriptors(builder, module, &[operand])?;
        let (area, index) = place_addr(dst);
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.store_variant);
        let call = builder
            .ins()
            .call(callee, &[self.state, self.run, operand_ptr, area, index]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_bool_logical(
        &self,
        builder: &mut FunctionBuilder<'_>,
        op: LogicalOp,
        lhs: Value,
        rhs: Value,
    ) -> Value {
        match op {
            LogicalOp::And => builder.ins().band(lhs, rhs),
            LogicalOp::Or => builder.ins().bor(lhs, rhs),
            LogicalOp::Xor => builder.ins().bxor(lhs, rhs),
            LogicalOp::Eqv => {
                let eq = builder.ins().icmp(ir::condcodes::IntCC::Equal, lhs, rhs);
                let one = builder.ins().iconst(types::I32, 1);
                let zero = builder.ins().iconst(types::I32, 0);
                builder.ins().select(eq, one, zero)
            }
            LogicalOp::Imp => {
                let zero = builder.ins().iconst(types::I32, 0);
                let lhs_false = builder.ins().icmp(ir::condcodes::IntCC::Equal, lhs, zero);
                let one = builder.ins().iconst(types::I32, 1);
                builder.ins().select(lhs_false, one, rhs)
            }
        }
    }

    fn emit_numeric_logical(
        &self,
        builder: &mut FunctionBuilder<'_>,
        op: LogicalOp,
        lhs: Value,
        rhs: Value,
        ty: ir::Type,
    ) -> Value {
        match op {
            LogicalOp::And => builder.ins().band(lhs, rhs),
            LogicalOp::Or => builder.ins().bor(lhs, rhs),
            LogicalOp::Xor => builder.ins().bxor(lhs, rhs),
            LogicalOp::Eqv => {
                let xor = builder.ins().bxor(lhs, rhs);
                self.emit_numeric_not(builder, xor, ty)
            }
            LogicalOp::Imp => {
                let not_lhs = self.emit_numeric_not(builder, lhs, ty);
                builder.ins().bor(not_lhs, rhs)
            }
        }
    }

    fn emit_numeric_not(
        &self,
        builder: &mut FunctionBuilder<'_>,
        value: Value,
        ty: ir::Type,
    ) -> Value {
        let all_ones = builder.ins().iconst(ty, -1);
        builder.ins().bxor(value, all_ones)
    }

    fn compare_i64_lane(&self, operand: &CalcOperand) -> Result<Option<I64CompareLane>, JitError> {
        match operand {
            CalcOperand::Const(CalcConst::I64(_)) => Ok(Some(I64CompareLane::Plain)),
            CalcOperand::Const(CalcConst::Currency(_)) => Ok(Some(I64CompareLane::Currency)),
            CalcOperand::Use(place) => match place_ty(self.program, self.func, *place)? {
                CalcTy::LongLong => Ok(Some(I64CompareLane::Plain)),
                CalcTy::Currency => Ok(Some(I64CompareLane::Currency)),
                _ => Ok(None),
            },
            _ => Ok(None),
        }
    }

    fn compare_float_lane(
        &self,
        operand: &CalcOperand,
    ) -> Result<Option<FloatCompareLane>, JitError> {
        match operand {
            CalcOperand::Const(CalcConst::F32(_)) => Ok(Some(FloatCompareLane::Single)),
            CalcOperand::Const(CalcConst::F64(_)) => Ok(Some(FloatCompareLane::Double)),
            CalcOperand::Const(CalcConst::Date(_)) => Ok(Some(FloatCompareLane::Date)),
            CalcOperand::Use(place) => match place_ty(self.program, self.func, *place)? {
                CalcTy::Single => Ok(Some(FloatCompareLane::Single)),
                CalcTy::Double => Ok(Some(FloatCompareLane::Double)),
                CalcTy::Date => Ok(Some(FloatCompareLane::Date)),
                _ => Ok(None),
            },
            _ => Ok(None),
        }
    }

    fn numeric_coerce_requires_variant_helper(
        &self,
        operand: &CalcOperand,
        target: NumericCoerceTarget,
    ) -> Result<bool, JitError> {
        let direct = match target {
            NumericCoerceTarget::Long => match operand {
                CalcOperand::Const(CalcConst::I32(_))
                | CalcOperand::Const(CalcConst::I16(_))
                | CalcOperand::Const(CalcConst::Bool(_)) => true,
                CalcOperand::Use(place) => matches!(
                    place_ty(self.program, self.func, *place)?,
                    CalcTy::Long | CalcTy::Byte | CalcTy::Integer
                ),
                _ => false,
            },
            NumericCoerceTarget::LongLong => match operand {
                CalcOperand::Const(CalcConst::I64(_))
                | CalcOperand::Const(CalcConst::I32(_))
                | CalcOperand::Const(CalcConst::I16(_))
                | CalcOperand::Const(CalcConst::Bool(_)) => true,
                CalcOperand::Use(place) => matches!(
                    place_ty(self.program, self.func, *place)?,
                    CalcTy::LongLong | CalcTy::Long | CalcTy::Byte | CalcTy::Integer
                ),
                _ => false,
            },
            NumericCoerceTarget::Currency => match operand {
                CalcOperand::Const(CalcConst::Currency(_))
                | CalcOperand::Const(CalcConst::I32(_))
                | CalcOperand::Const(CalcConst::I16(_)) => true,
                CalcOperand::Use(place) => {
                    matches!(place_ty(self.program, self.func, *place)?, CalcTy::Currency)
                }
                _ => false,
            },
            NumericCoerceTarget::Double => match operand {
                CalcOperand::Const(CalcConst::F64(_))
                | CalcOperand::Const(CalcConst::I32(_))
                | CalcOperand::Const(CalcConst::I16(_)) => true,
                CalcOperand::Use(place) => {
                    matches!(place_ty(self.program, self.func, *place)?, CalcTy::Double)
                }
                _ => false,
            },
            // An integer constant stores directly only inside the Date range; the helper raises
            // Overflow for the rest (Excel: `dt = 3000000` raises 6).
            NumericCoerceTarget::Date => match operand {
                CalcOperand::Const(CalcConst::Date(_)) | CalcOperand::Const(CalcConst::I16(_)) => {
                    true
                }
                CalcOperand::Const(CalcConst::I32(value)) => {
                    calcvba_runtime::coerce::is_date_serial(f64::from(*value))
                }
                CalcOperand::Use(place) => {
                    matches!(place_ty(self.program, self.func, *place)?, CalcTy::Date)
                }
                _ => false,
            },
            NumericCoerceTarget::Single => match operand {
                CalcOperand::Const(CalcConst::F32(_))
                | CalcOperand::Const(CalcConst::F64(_))
                | CalcOperand::Const(CalcConst::I32(_))
                | CalcOperand::Const(CalcConst::I16(_)) => true,
                CalcOperand::Use(place) => {
                    matches!(place_ty(self.program, self.func, *place)?, CalcTy::Single)
                }
                _ => false,
            },
            NumericCoerceTarget::Byte | NumericCoerceTarget::Integer => match operand {
                CalcOperand::Const(CalcConst::I32(_)) | CalcOperand::Const(CalcConst::I16(_)) => {
                    true
                }
                // `True` is the Byte 255 (the helper converts it), but the Integer -1.
                CalcOperand::Const(CalcConst::Bool(_)) => target == NumericCoerceTarget::Integer,
                CalcOperand::Use(place) => matches!(
                    place_ty(self.program, self.func, *place)?,
                    CalcTy::Long | CalcTy::Byte | CalcTy::Integer
                ),
                _ => false,
            },
            NumericCoerceTarget::Boolean => match operand {
                CalcOperand::Const(CalcConst::Bool(_))
                | CalcOperand::Const(CalcConst::I32(_))
                | CalcOperand::Const(CalcConst::I16(_)) => true,
                CalcOperand::Use(place) => {
                    matches!(place_ty(self.program, self.func, *place)?, CalcTy::Bool)
                }
                _ => false,
            },
        };
        Ok(!direct)
    }

    fn operand_is_static_string_source(&self, operand: &CalcOperand) -> Result<bool, JitError> {
        match operand {
            CalcOperand::Const(CalcConst::Str(_) | CalcConst::NullStr) => Ok(true),
            CalcOperand::Use(place) => Ok(matches!(
                place_ty(self.program, self.func, *place)?,
                CalcTy::Str | CalcTy::FixedStr(_)
            )),
            CalcOperand::Const(_) => Ok(false),
        }
    }

    fn operand_is_object_source(&self, operand: &CalcOperand) -> Result<bool, JitError> {
        match operand {
            CalcOperand::Use(place) => Ok(matches!(
                place_ty(self.program, self.func, *place)?,
                CalcTy::Object(_)
            )),
            CalcOperand::Const(_) => Ok(false),
        }
    }

    fn operand_is_variant_source(&self, operand: &CalcOperand) -> Result<bool, JitError> {
        match operand {
            CalcOperand::Use(place) => Ok(matches!(
                place_ty(self.program, self.func, *place)?,
                CalcTy::Variant
            )),
            CalcOperand::Const(_) => Ok(false),
        }
    }

    fn ensure_numeric_target_place(
        &self,
        place: CalcPlace,
        target: NumericCoerceTarget,
    ) -> Result<(), JitError> {
        match target {
            NumericCoerceTarget::Byte => self.ensure_byte_place(place),
            NumericCoerceTarget::Integer => self.ensure_integer_place(place),
            NumericCoerceTarget::Long => self.ensure_long_place(place),
            NumericCoerceTarget::LongLong => self.ensure_longlong_place(place),
            NumericCoerceTarget::Single => self.ensure_single_place(place),
            NumericCoerceTarget::Double => self.ensure_double_place(place),
            NumericCoerceTarget::Currency => self.ensure_currency_place(place),
            NumericCoerceTarget::Date => self.ensure_date_place(place),
            NumericCoerceTarget::Boolean => self.ensure_bool_place(place),
        }
    }

    fn ensure_unbox_target_place(&self, place: CalcPlace, target: &CalcTy) -> Result<(), JitError> {
        match target {
            CalcTy::Long => self.ensure_long_place(place),
            CalcTy::LongLong => self.ensure_longlong_place(place),
            CalcTy::Currency => self.ensure_currency_place(place),
            CalcTy::Single => self.ensure_single_place(place),
            CalcTy::Double => self.ensure_double_place(place),
            CalcTy::Date => self.ensure_date_place(place),
            CalcTy::Byte => self.ensure_byte_place(place),
            CalcTy::Integer => self.ensure_integer_place(place),
            CalcTy::Bool => self.ensure_bool_place(place),
            CalcTy::Variant => self.ensure_variant_place(place),
            CalcTy::ProcRef => self.ensure_proc_ref_place(place),
            CalcTy::Decimal
            | CalcTy::Str
            | CalcTy::FixedStr(_)
            | CalcTy::Object(_)
            | CalcTy::Record(_)
            | CalcTy::Array(_, _) => {
                let actual = place_ty(self.program, self.func, place)?;
                if actual == target {
                    Ok(())
                } else {
                    Err(JitError::unsupported(format!(
                        "JIT Unbox destination type mismatch: got {actual:?} for {target:?} at {place:?}"
                    )))
                }
            }
        }
    }

    fn lower_variant_operand(
        &self,
        builder: &mut FunctionBuilder<'_>,
        operand: &CalcOperand,
    ) -> Result<LoweredVariantOperand, JitError> {
        let zero_i32 = builder.ins().iconst(types::I32, 0);
        let zero_i64 = builder.ins().iconst(types::I64, 0);
        let const_operand =
            |builder: &mut FunctionBuilder<'_>, kind: i32, value: i64| LoweredVariantOperand {
                kind: builder.ins().iconst(types::I32, i64::from(kind)),
                value: builder.ins().iconst(types::I64, value),
                area: zero_i32,
                index: zero_i32,
            };
        match operand {
            CalcOperand::Use(place) => {
                let ty = place_ty(self.program, self.func, *place)?;
                if !is_m4_4_variant_descriptor_operand_ty(ty) {
                    return Err(JitError::unsupported(format!(
                        "M4-4 Variant arithmetic operand does not support {ty:?} at {place:?}"
                    )));
                }
                let (area, index) = place_addr(*place);
                Ok(LoweredVariantOperand {
                    kind: builder
                        .ins()
                        .iconst(types::I32, i64::from(JIT_VARIANT_OPERAND_PLACE)),
                    value: zero_i64,
                    area: builder.ins().iconst(types::I32, i64::from(area)),
                    index: builder.ins().iconst(types::I32, index as i64),
                })
            }
            CalcOperand::Const(CalcConst::Empty) => {
                Ok(const_operand(builder, JIT_VARIANT_OPERAND_EMPTY, 0))
            }
            CalcOperand::Const(CalcConst::Null) => {
                Ok(const_operand(builder, JIT_VARIANT_OPERAND_NULL, 0))
            }
            CalcOperand::Const(CalcConst::Nothing) => {
                Ok(const_operand(builder, JIT_VARIANT_OPERAND_NOTHING, 0))
            }
            CalcOperand::Const(CalcConst::NullStr) => {
                Ok(const_operand(builder, JIT_VARIANT_OPERAND_NULL_STR, 0))
            }
            CalcOperand::Const(CalcConst::Missing) => {
                Ok(const_operand(builder, JIT_VARIANT_OPERAND_MISSING, 0))
            }
            CalcOperand::Const(CalcConst::Bool(value)) => Ok(const_operand(
                builder,
                JIT_VARIANT_OPERAND_BOOL,
                i64::from(u8::from(*value)),
            )),
            CalcOperand::Const(CalcConst::I16(value)) => Ok(const_operand(
                builder,
                JIT_VARIANT_OPERAND_I16,
                i64::from(*value),
            )),
            CalcOperand::Const(CalcConst::I32(value)) => Ok(const_operand(
                builder,
                JIT_VARIANT_OPERAND_I32,
                i64::from(*value),
            )),
            CalcOperand::Const(CalcConst::I64(value)) => {
                Ok(const_operand(builder, JIT_VARIANT_OPERAND_I64, *value))
            }
            CalcOperand::Const(CalcConst::F32(bits)) => Ok(const_operand(
                builder,
                JIT_VARIANT_OPERAND_F32,
                i64::from(*bits),
            )),
            CalcOperand::Const(CalcConst::F64(bits)) => Ok(const_operand(
                builder,
                JIT_VARIANT_OPERAND_F64,
                *bits as i64,
            )),
            CalcOperand::Const(CalcConst::Currency(value)) => {
                Ok(const_operand(builder, JIT_VARIANT_OPERAND_CURRENCY, *value))
            }
            CalcOperand::Const(CalcConst::Date(bits)) => Ok(const_operand(
                builder,
                JIT_VARIANT_OPERAND_DATE,
                *bits as i64,
            )),
            CalcOperand::Const(CalcConst::Str(value)) => {
                let len = i32::try_from(value.len()).map_err(|_| {
                    JitError::unsupported("M4-4 string literal operand length exceeds i32")
                })?;
                let ptr = i64::try_from(value.as_ptr() as usize).map_err(|_| {
                    JitError::unsupported("M4-4 string literal operand pointer exceeds i64")
                })?;
                Ok(LoweredVariantOperand {
                    kind: builder
                        .ins()
                        .iconst(types::I32, i64::from(JIT_VARIANT_OPERAND_STR_UTF8)),
                    value: builder.ins().iconst(types::I64, ptr),
                    area: zero_i32,
                    index: builder.ins().iconst(types::I32, i64::from(len)),
                })
            }
        }
    }

    fn emit_variant_operand_descriptors(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &impl Module,
        operands: &[LoweredVariantOperand],
    ) -> Result<Value, JitError> {
        let ptr_ty = module.target_config().pointer_type();
        if operands.is_empty() {
            return Ok(builder.ins().iconst(ptr_ty, 0));
        }
        let byte_size = operands
            .len()
            .checked_mul(JIT_CALL_ARG_DESC_SIZE as usize)
            .and_then(|size| i32::try_from(size).ok())
            .and_then(|size| u32::try_from(size).ok())
            .ok_or_else(|| JitError::unsupported("M4-4 Variant operand stack is too large"))?;
        let slot = builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            byte_size,
            3,
        ));
        for (index, operand) in operands.iter().enumerate() {
            let base = i32::try_from(index)
                .ok()
                .and_then(|index| index.checked_mul(JIT_CALL_ARG_DESC_SIZE as i32))
                .ok_or_else(|| JitError::unsupported("M4-4 Variant operand offset overflow"))?;
            builder.ins().stack_store(operand.kind, slot, base);
            builder
                .ins()
                .stack_store(operand.value, slot, base + JIT_CALL_ARG_VALUE_OFFSET);
            builder
                .ins()
                .stack_store(operand.area, slot, base + JIT_CALL_ARG_AREA_OFFSET);
            builder
                .ins()
                .stack_store(operand.index, slot, base + JIT_CALL_ARG_INDEX_OFFSET);
        }
        Ok(builder.ins().stack_addr(ptr_ty, slot, 0))
    }

    fn emit_i32_stack_values(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &impl Module,
        values: &[Value],
        label: &'static str,
    ) -> Result<Value, JitError> {
        let ptr_ty = module.target_config().pointer_type();
        if values.is_empty() {
            return Ok(builder.ins().iconst(ptr_ty, 0));
        }
        let byte_size = values
            .len()
            .checked_mul(JIT_I32_STACK_ELEM_SIZE as usize)
            .and_then(|size| i32::try_from(size).ok())
            .and_then(|size| u32::try_from(size).ok())
            .ok_or_else(|| JitError::unsupported(format!("M4-4 {label} stack is too large")))?;
        let slot = builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            byte_size,
            2,
        ));
        for (index, value) in values.iter().enumerate() {
            let base = i32::try_from(index)
                .ok()
                .and_then(|index| index.checked_mul(JIT_I32_STACK_ELEM_SIZE as i32))
                .ok_or_else(|| JitError::unsupported(format!("M4-4 {label} offset overflow")))?;
            builder.ins().stack_store(*value, slot, base);
        }
        Ok(builder.ins().stack_addr(ptr_ty, slot, 0))
    }

    fn emit_param_array_alias_descriptors(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &impl Module,
        aliases: &[Option<CalcPlace>],
    ) -> Result<Value, JitError> {
        let ptr_ty = module.target_config().pointer_type();
        if aliases.iter().all(Option::is_none) {
            return Ok(builder.ins().iconst(ptr_ty, 0));
        }
        let byte_size = aliases
            .len()
            .checked_mul(JIT_SLOT_ALIAS_DESC_SIZE as usize)
            .and_then(|size| i32::try_from(size).ok())
            .and_then(|size| u32::try_from(size).ok())
            .ok_or_else(|| JitError::unsupported("M4-4 ParamArray alias stack is too large"))?;
        let slot = builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            byte_size,
            3,
        ));
        for (index, alias) in aliases.iter().enumerate() {
            let base = i32::try_from(index)
                .ok()
                .and_then(|index| index.checked_mul(JIT_SLOT_ALIAS_DESC_SIZE as i32))
                .ok_or_else(|| JitError::unsupported("M4-4 ParamArray alias offset overflow"))?;
            let (area, slot_index) = match alias {
                Some(place) => {
                    let (area, index) = place_addr(*place);
                    (
                        builder.ins().iconst(types::I32, i64::from(area)),
                        builder.ins().iconst(types::I32, index as i64),
                    )
                }
                None => (
                    builder.ins().iconst(types::I32, -1),
                    builder.ins().iconst(types::I32, -1),
                ),
            };
            builder.ins().stack_store(area, slot, base);
            builder
                .ins()
                .stack_store(slot_index, slot, base + JIT_SLOT_ALIAS_INDEX_OFFSET);
        }
        Ok(builder.ins().stack_addr(ptr_ty, slot, 0))
    }

    fn lower_extern_args(
        &self,
        builder: &mut FunctionBuilder<'_>,
        args: &[CalcArg],
    ) -> Result<Vec<LoweredVariantOperand>, JitError> {
        crate::library::lower_arguments(builder, args, |builder, operand| {
            self.lower_variant_operand(builder, operand)
        })
    }

    fn lower_call_native_arg(
        &self,
        builder: &mut FunctionBuilder<'_>,
        arg: &CalcCallArg,
    ) -> Result<LoweredVariantOperand, JitError> {
        match arg {
            CalcCallArg::Operand(operand) => self.lower_variant_operand(builder, operand),
            CalcCallArg::Omitted => {
                self.lower_variant_operand(builder, &CalcOperand::Const(CalcConst::Empty))
            }
            CalcCallArg::Const(value) => {
                self.lower_variant_operand(builder, &CalcOperand::Const(CalcConst::I32(*value)))
            }
            other => Err(JitError::unsupported(format!(
                "M4-4 CallNative built-in subset lowers only ordinary operands and compiler-inserted integer constants, got {other:?}"
            ))),
        }
    }

    fn lower_call_native_args(
        &self,
        builder: &mut FunctionBuilder<'_>,
        args: &[CalcCallArg],
    ) -> Result<Vec<LoweredVariantOperand>, JitError> {
        let mut lowered = Vec::with_capacity(args.len());
        for arg in args {
            lowered.push(self.lower_call_native_arg(builder, arg)?);
        }
        Ok(lowered)
    }

    fn lower_project_call_arg<'b>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        arg: &'b CalcCallArg,
    ) -> Result<(LoweredCallArg, Option<&'b str>), JitError> {
        let zero_i32 = builder.ins().iconst(types::I32, 0);
        let zero_i64 = builder.ins().iconst(types::I64, 0);
        match arg {
            CalcCallArg::Operand(_) | CalcCallArg::Const(_) => {
                let operand = self.lower_call_native_arg(builder, arg)?;
                Ok((
                    LoweredCallArg {
                        kind: builder
                            .ins()
                            .iconst(types::I32, i64::from(JIT_CALL_ARG_BYVAL_VARIANT)),
                        aux: operand.kind,
                        value: operand.value,
                        area: operand.area,
                        index: operand.index,
                    },
                    None,
                ))
            }
            CalcCallArg::ByValOverride(operand) => {
                let operand = self.lower_variant_operand(builder, operand)?;
                Ok((
                    LoweredCallArg {
                        kind: builder
                            .ins()
                            .iconst(types::I32, i64::from(JIT_CALL_ARG_BYVAL_OVERRIDE)),
                        aux: operand.kind,
                        value: operand.value,
                        area: operand.area,
                        index: operand.index,
                    },
                    None,
                ))
            }
            CalcCallArg::Named {
                name,
                by_ref: Some(place),
                ..
            } => {
                let (area, index) = place_addr(*place);
                Ok((
                    LoweredCallArg {
                        kind: builder
                            .ins()
                            .iconst(types::I32, i64::from(JIT_CALL_ARG_BYREF_ALIAS)),
                        aux: zero_i32,
                        value: zero_i64,
                        area: builder.ins().iconst(types::I32, i64::from(area)),
                        index: builder.ins().iconst(types::I32, index as i64),
                    },
                    Some(name.as_str()),
                ))
            }
            CalcCallArg::Named {
                name,
                value,
                by_ref: None,
            } => {
                let operand = self.lower_variant_operand(builder, value)?;
                Ok((
                    LoweredCallArg {
                        kind: builder
                            .ins()
                            .iconst(types::I32, i64::from(JIT_CALL_ARG_BYVAL_VARIANT)),
                        aux: operand.kind,
                        value: operand.value,
                        area: operand.area,
                        index: operand.index,
                    },
                    Some(name.as_str()),
                ))
            }
            CalcCallArg::ByRef(place) => {
                let (area, index) = place_addr(*place);
                Ok((
                    LoweredCallArg {
                        kind: builder
                            .ins()
                            .iconst(types::I32, i64::from(JIT_CALL_ARG_BYREF_ALIAS)),
                        aux: zero_i32,
                        value: zero_i64,
                        area: builder.ins().iconst(types::I32, i64::from(area)),
                        index: builder.ins().iconst(types::I32, index as i64),
                    },
                    None,
                ))
            }
            CalcCallArg::Omitted => Ok((
                LoweredCallArg {
                    kind: builder
                        .ins()
                        .iconst(types::I32, i64::from(JIT_CALL_ARG_OMITTED)),
                    aux: zero_i32,
                    value: zero_i64,
                    area: zero_i32,
                    index: zero_i32,
                },
                None,
            )),
        }
    }

    fn lower_project_call_args<'b>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        args: &'b [CalcCallArg],
    ) -> Result<(Vec<LoweredCallArg>, Vec<Option<&'b str>>), JitError> {
        let mut lowered = Vec::with_capacity(args.len());
        let mut names = Vec::with_capacity(args.len());
        for arg in args {
            let (lowered_arg, name) = self.lower_project_call_arg(builder, arg)?;
            lowered.push(lowered_arg);
            names.push(name);
        }
        Ok((lowered, names))
    }

    fn emit_variant_arith_slot_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        op: ArithOp,
        mode: NumericMode,
        operands: BinaryVariantOperands<'_>,
    ) -> Result<(), JitError> {
        let op = raw_arith_op(op).ok_or_else(|| {
            JitError::unsupported(format!("M4-4 Variant arithmetic does not lower {op:?}"))
        })?;
        let mode = raw_numeric_mode(mode)?;
        self.emit_variant_arith_raw_slot_call(builder, module, dst, op, mode, operands)
    }

    fn emit_variant_arith_raw_slot_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        op: u32,
        mode: u32,
        operands: BinaryVariantOperands<'_>,
    ) -> Result<(), JitError> {
        let operands = [
            self.lower_variant_operand(builder, operands.lhs)?,
            self.lower_variant_operand(builder, operands.rhs)?,
        ];
        let operands_ptr = self.emit_variant_operand_descriptors(builder, module, &operands)?;
        let (area, index) = place_addr(dst);
        let op = builder.ins().iconst(types::I32, i64::from(op));
        let mode = builder.ins().iconst(types::I32, i64::from(mode));
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.arith_v_slot);
        let call = builder.ins().call(
            callee,
            &[self.state, self.run, op, mode, operands_ptr, area, index],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn ensure_concat_destination_place(&self, place: CalcPlace) -> Result<(), JitError> {
        let ty = place_ty(self.program, self.func, place)?;
        if !matches!(ty, CalcTy::Str | CalcTy::FixedStr(_) | CalcTy::Variant) {
            return Err(JitError::unsupported(format!(
                "M4-4 Concat lowering supports only String/FixedString/Variant destinations, got {ty:?} at {place:?}"
            )));
        }
        Ok(())
    }

    fn emit_variant_concat_slot_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        lhs: &CalcOperand,
        rhs: &CalcOperand,
    ) -> Result<(), JitError> {
        let operands = [
            self.lower_variant_operand(builder, lhs)?,
            self.lower_variant_operand(builder, rhs)?,
        ];
        let operands_ptr = self.emit_variant_operand_descriptors(builder, module, &operands)?;
        let (area, index) = place_addr(dst);
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.concat_v_slot);
        let call = builder
            .ins()
            .call(callee, &[self.state, self.run, operands_ptr, area, index]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_variant_neg_slot_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        mode: NumericMode,
        src: &CalcOperand,
    ) -> Result<(), JitError> {
        let mode = raw_numeric_mode(mode)?;
        let operands = [self.lower_variant_operand(builder, src)?];
        let operands_ptr = self.emit_variant_operand_descriptors(builder, module, &operands)?;
        let (area, index) = place_addr(dst);
        let mode = builder.ins().iconst(types::I32, i64::from(mode));
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.neg_v_slot);
        let call = builder.ins().call(
            callee,
            &[self.state, self.run, mode, operands_ptr, area, index],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_variant_compare_slot_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        comparison: (CmpOp, StringCompareMode, calcvba_bundle::ComparisonCoercion),
        operands: BinaryVariantOperands<'_>,
    ) -> Result<(), JitError> {
        let (op, mode, coercion) = comparison;
        let operands = [
            self.lower_variant_operand(builder, operands.lhs)?,
            self.lower_variant_operand(builder, operands.rhs)?,
        ];
        let operands_ptr = self.emit_variant_operand_descriptors(builder, module, &operands)?;
        let (area, index) = place_addr(dst);
        let op = builder
            .ins()
            .iconst(types::I32, i64::from(raw_compare_op(op)));
        let mode = builder
            .ins()
            .iconst(types::I32, i64::from(raw_string_compare_mode(mode)));
        let coercion = builder.ins().iconst(
            types::I32,
            match coercion {
                calcvba_bundle::ComparisonCoercion::Strict => 0,
                calcvba_bundle::ComparisonCoercion::String => 1,
                calcvba_bundle::ComparisonCoercion::Numeric => 2,
                calcvba_bundle::ComparisonCoercion::Variant => 3,
            },
        );
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.compare_v_slot);
        let call = builder.ins().call(
            callee,
            &[
                self.state,
                self.run,
                op,
                mode,
                coercion,
                operands_ptr,
                area,
                index,
            ],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_compare_object_is_slot_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        lhs: &CalcOperand,
        rhs: &CalcOperand,
    ) -> Result<(), JitError> {
        self.ensure_bool_place(dst)?;
        let operands = [
            self.lower_variant_operand(builder, lhs)?,
            self.lower_variant_operand(builder, rhs)?,
        ];
        let operands_ptr = self.emit_variant_operand_descriptors(builder, module, &operands)?;
        let (area, index) = place_addr(dst);
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.compare_object_is_slot);
        let call = builder
            .ins()
            .call(callee, &[self.state, self.run, operands_ptr, area, index]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn lower_type_of_is(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        object: &CalcOperand,
        type_name: &str,
    ) -> Result<(), JitError> {
        self.ensure_bool_place(dst)?;
        // A constant that is not Nothing is never an object, so `TypeOf <constant> Is <type>`
        // is False (as in VM3).
        if matches!(object, CalcOperand::Const(value) if *value != CalcConst::Nothing) {
            let false_value = builder.ins().iconst(types::I32, 0);
            return self.emit_store_bool(builder, module, dst, false_value);
        }
        let iid = self.program.named_interface_iid(type_name);
        let bare = type_name.rsplit('.').next().unwrap_or(type_name);
        let known = iid.is_some()
            || matches!(object, CalcOperand::Const(CalcConst::Nothing))
            || bare.eq_ignore_ascii_case("Collection")
            || calcvba_lib::objects::class_name(type_name).is_some()
            || bare.eq_ignore_ascii_case("Object")
            || cfg!(not(windows)) && calcvba_com::platform::portable::is_class_type(bare)
            || self.programs.iter().any(|program| {
                program
                    .classes
                    .iter()
                    .any(|class| class.name.eq_ignore_ascii_case(bare))
            });
        if !known
            && !is_project_object_static_ty(&operand_static_ty(self.program, self.func, object)?)
            && self.programs.len() == 1
        {
            return Err(JitError::unsupported(format!(
                "JIT project object/class instruction TypeOfIs is unsupported for {type_name}: no retained class or COM interface identity"
            )));
        }
        let iid = iid.unwrap_or([0; 16]);
        let iid_low = builder
            .ins()
            .iconst(types::I64, i64::from_le_bytes(iid[..8].try_into().unwrap()));
        let iid_high = builder
            .ins()
            .iconst(types::I64, i64::from_le_bytes(iid[8..].try_into().unwrap()));
        let operand = self.lower_variant_operand(builder, object)?;
        let operand_ptr = self.emit_variant_operand_descriptors(builder, module, &[operand])?;
        let ptr_ty = module.target_config().pointer_type();
        let name_ptr = builder.ins().iconst(ptr_ty, type_name.as_ptr() as i64);
        let name_len = i32::try_from(type_name.len())
            .map_err(|_| JitError::unsupported("JIT TypeOf type name is too long"))?;
        let name_len = builder.ins().iconst(types::I32, i64::from(name_len));
        let (area, index) = place_addr(dst);
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.type_of_is_slot);
        let call = builder.ins().call(
            callee,
            &[
                self.state,
                self.run,
                operand_ptr,
                name_ptr,
                name_len,
                iid_low,
                iid_high,
                area,
                index,
            ],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_variant_logical_slot_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        op: LogicalOp,
        lhs: &CalcOperand,
        rhs: &CalcOperand,
    ) -> Result<(), JitError> {
        let op = raw_logical_op(op);
        let operands = [
            self.lower_variant_operand(builder, lhs)?,
            self.lower_variant_operand(builder, rhs)?,
        ];
        let operands_ptr = self.emit_variant_operand_descriptors(builder, module, &operands)?;
        let (area, index) = place_addr(dst);
        let op = builder.ins().iconst(types::I32, i64::from(op));
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.logical_v_slot);
        let call = builder.ins().call(
            callee,
            &[self.state, self.run, op, operands_ptr, area, index],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_variant_not_slot_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        src: &CalcOperand,
    ) -> Result<(), JitError> {
        let operands = [self.lower_variant_operand(builder, src)?];
        let operand_ptr = self.emit_variant_operand_descriptors(builder, module, &operands)?;
        let (area, index) = place_addr(dst);
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.not_v_slot);
        let call = builder
            .ins()
            .call(callee, &[self.state, self.run, operand_ptr, area, index]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_variant_truthy_slot_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        src: &CalcOperand,
    ) -> Result<(), JitError> {
        let operands = [self.lower_variant_operand(builder, src)?];
        let operand_ptr = self.emit_variant_operand_descriptors(builder, module, &operands)?;
        let (area, index) = place_addr(dst);
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.truthy_v_slot);
        let call = builder
            .ins()
            .call(callee, &[self.state, self.run, operand_ptr, area, index]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_variant_changed_slot_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        current: &CalcOperand,
        original: &CalcOperand,
    ) -> Result<(), JitError> {
        let operands = [
            self.lower_variant_operand(builder, current)?,
            self.lower_variant_operand(builder, original)?,
        ];
        let operands_ptr = self.emit_variant_operand_descriptors(builder, module, &operands)?;
        let (area, index) = place_addr(dst);
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.variant_changed_slot);
        let call = builder
            .ins()
            .call(callee, &[self.run, operands_ptr, area, index]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_variant_numeric_coerce_slot_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        target: NumericCoerceTarget,
        src: &CalcOperand,
    ) -> Result<(), JitError> {
        let target = raw_numeric_target(target)?;
        let operands = [self.lower_variant_operand(builder, src)?];
        let operands_ptr = self.emit_variant_operand_descriptors(builder, module, &operands)?;
        let (area, index) = place_addr(dst);
        let target = builder.ins().iconst(types::I32, i64::from(target));
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.coerce_numeric_v_slot);
        let call = builder.ins().call(
            callee,
            &[self.state, self.run, target, operands_ptr, area, index],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_variant_string_coerce_slot_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        src: &CalcOperand,
    ) -> Result<(), JitError> {
        let operands = [self.lower_variant_operand(builder, src)?];
        let operand_ptr = self.emit_variant_operand_descriptors(builder, module, &operands)?;
        let (area, index) = place_addr(dst);
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.coerce_string_v_slot);
        let call = builder
            .ins()
            .call(callee, &[self.state, self.run, operand_ptr, area, index]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_variant_fixed_string_coerce_slot_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        len: u32,
        src: &CalcOperand,
    ) -> Result<(), JitError> {
        let operands = [self.lower_variant_operand(builder, src)?];
        let operand_ptr = self.emit_variant_operand_descriptors(builder, module, &operands)?;
        let (area, index) = place_addr(dst);
        let len = builder.ins().iconst(types::I32, i64::from(len));
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.coerce_fixed_string_v_slot);
        let call = builder.ins().call(
            callee,
            &[self.state, self.run, len, operand_ptr, area, index],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_store_variant(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        value: &CalcOperand,
    ) -> Result<(), JitError> {
        let operands = [self.lower_variant_operand(builder, value)?];
        let operand_ptr = self.emit_variant_operand_descriptors(builder, module, &operands)?;
        let (area, index) = place_addr(dst);
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.store_variant);
        let call = builder
            .ins()
            .call(callee, &[self.state, self.run, operand_ptr, area, index]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_as_new_register(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        place: CalcPlace,
        binding: &CalcAsNew,
    ) -> Result<(), JitError> {
        self.ensure_variant_carrier_place(place)?;
        match binding {
            CalcAsNew::ProjectClass { class } => {
                let class = i32::try_from(class.0)
                    .map_err(|_| JitError::unsupported("JIT AsNew class index is too large"))?;
                let (area, index) = place_addr(place);
                let area = builder.ins().iconst(types::I32, i64::from(area));
                let index = builder.ins().iconst(types::I32, index as i64);
                let class = builder.ins().iconst(types::I32, i64::from(class));
                let callee = self.import(builder, module, self.imports.as_new_project_class_slot);
                let call = builder.ins().call(callee, &[self.run, area, index, class]);
                let status = builder.inst_results(call)[0];
                self.return_if_not_ok(builder, status);
                Ok(())
            }
            CalcAsNew::ExternClass { import } if self.is_vba_collection_import(*import)? => {
                let (area, index) = place_addr(place);
                let area = builder.ins().iconst(types::I32, i64::from(area));
                let index = builder.ins().iconst(types::I32, index as i64);
                let program = i32::try_from(self.program_index).map_err(|_| {
                    JitError::unsupported("JIT AsNew Collection program index is too large")
                })?;
                let program = builder.ins().iconst(types::I32, i64::from(program));
                let callee = self.import(builder, module, self.imports.as_new_collection_slot);
                let call = builder
                    .ins()
                    .call(callee, &[self.run, area, index, program]);
                let status = builder.inst_results(call)[0];
                self.return_if_not_ok(builder, status);
                Ok(())
            }
            CalcAsNew::ComClass { prog_id } => {
                let (area, index) = place_addr(place);
                let area = builder.ins().iconst(types::I32, i64::from(area));
                let index = builder.ins().iconst(types::I32, index as i64);
                let name = builder.ins().iconst(
                    module.target_config().pointer_type(),
                    prog_id.as_ptr() as i64,
                );
                let len = builder.ins().iconst(types::I32, prog_id.len() as i64);
                let callee = self.import(builder, module, self.imports.as_new_com_class_slot);
                let call = builder
                    .ins()
                    .call(callee, &[self.run, area, index, name, len]);
                let status = builder.inst_results(call)[0];
                self.return_if_not_ok(builder, status);
                Ok(())
            }
            CalcAsNew::ExternClass { import } => {
                // The class must be linked; its instance is made at the first use.
                self.resolve_cross_project_class(*import)?;
                let import = i32::try_from(import.0)
                    .map_err(|_| JitError::unsupported("JIT AsNew import index is too large"))?;
                let (area, index) = place_addr(place);
                let area = builder.ins().iconst(types::I32, i64::from(area));
                let index = builder.ins().iconst(types::I32, index as i64);
                let import = builder.ins().iconst(types::I32, i64::from(import));
                let callee = self.import(builder, module, self.imports.as_new_extern_class_slot);
                let call = builder.ins().call(callee, &[self.run, area, index, import]);
                let status = builder.inst_results(call)[0];
                self.return_if_not_ok(builder, status);
                Ok(())
            }
        }
    }

    fn emit_new_object_to_slot(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        class_index: usize,
    ) -> Result<(), JitError> {
        self.ensure_variant_carrier_place(dst)?;
        let class_index = i32::try_from(class_index)
            .map_err(|_| JitError::unsupported("JIT NewObject class index is too large"))?;
        let (area, index) = place_addr(dst);
        let program = i32::try_from(self.program_index)
            .map_err(|_| JitError::unsupported("JIT program index is too large"))?;
        let program = builder.ins().iconst(types::I32, i64::from(program));
        let class = builder.ins().iconst(types::I32, i64::from(class_index));
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.new_object_slot);
        let call = builder
            .ins()
            .call(callee, &[self.state, self.run, program, class, area, index]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_new_extern_to_slot(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        import: calcvba_ir::ImportId,
    ) -> Result<(), JitError> {
        if self.is_vba_collection_import(import)? {
            self.ensure_variant_carrier_place(dst)?;
            let (area, index) = place_addr(dst);
            let area = builder.ins().iconst(types::I32, i64::from(area));
            let index = builder.ins().iconst(types::I32, index as i64);
            let program = i32::try_from(self.program_index).map_err(|_| {
                JitError::unsupported("JIT NewExtern Collection program index is too large")
            })?;
            let program = builder.ins().iconst(types::I32, i64::from(program));
            let callee = self.import(builder, module, self.imports.new_collection_slot);
            let call = builder
                .ins()
                .call(callee, &[self.state, self.run, area, index, program]);
            let status = builder.inst_results(call)[0];
            self.return_if_not_ok(builder, status);
            return Ok(());
        }
        let (program_index, class_index) = self.resolve_cross_project_class(import)?;
        self.emit_project_class_to_slot(
            builder,
            module,
            dst,
            ProjectClassTarget {
                program_index,
                class_index,
            },
            self.imports.new_object_slot,
            "NewExtern",
        )
    }

    fn emit_predeclared_to_slot(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        class_index: usize,
    ) -> Result<(), JitError> {
        self.ensure_variant_carrier_place(dst)?;
        let class_index = i32::try_from(class_index)
            .map_err(|_| JitError::unsupported("JIT Predeclared class index is too large"))?;
        let (area, index) = place_addr(dst);
        let program = i32::try_from(self.program_index)
            .map_err(|_| JitError::unsupported("JIT program index is too large"))?;
        let program = builder.ins().iconst(types::I32, i64::from(program));
        let class = builder.ins().iconst(types::I32, i64::from(class_index));
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.predeclared_slot);
        let call = builder
            .ins()
            .call(callee, &[self.state, self.run, program, class, area, index]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_predeclared_extern_to_slot(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        import: calcvba_ir::ImportId,
    ) -> Result<(), JitError> {
        let (program_index, class_index) = self.resolve_cross_project_class(import)?;
        self.emit_project_class_to_slot(
            builder,
            module,
            dst,
            ProjectClassTarget {
                program_index,
                class_index,
            },
            self.imports.predeclared_slot,
            "PredeclaredExtern",
        )
    }

    fn emit_project_class_to_slot(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        target: ProjectClassTarget,
        callee_id: ClifFuncId,
        label: &'static str,
    ) -> Result<(), JitError> {
        self.ensure_variant_carrier_place(dst)?;
        let program_index = i32::try_from(target.program_index).map_err(|_| {
            JitError::unsupported(format!("JIT {label} program index is too large"))
        })?;
        let class_index = i32::try_from(target.class_index)
            .map_err(|_| JitError::unsupported(format!("JIT {label} class index is too large")))?;
        let (area, index) = place_addr(dst);
        let program = builder.ins().iconst(types::I32, i64::from(program_index));
        let class = builder.ins().iconst(types::I32, i64::from(class_index));
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, callee_id);
        let call = builder
            .ins()
            .call(callee, &[self.state, self.run, program, class, area, index]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_predeclared_set(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        class_index: usize,
        value: &CalcOperand,
    ) -> Result<(), JitError> {
        let class_index = i32::try_from(class_index)
            .map_err(|_| JitError::unsupported("JIT PredeclaredSet class index is too large"))?;
        let operand = self.lower_variant_operand(builder, value)?;
        let operand_ptr = self.emit_variant_operand_descriptors(builder, module, &[operand])?;
        let program = i32::try_from(self.program_index)
            .map_err(|_| JitError::unsupported("JIT program index is too large"))?;
        let program = builder.ins().iconst(types::I32, i64::from(program));
        let class = builder.ins().iconst(types::I32, i64::from(class_index));
        let callee = self.import(builder, module, self.imports.predeclared_set);
        let call = builder
            .ins()
            .call(callee, &[self.state, self.run, program, class, operand_ptr]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_predeclared_extern_set(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        import: calcvba_ir::ImportId,
        value: &CalcOperand,
    ) -> Result<(), JitError> {
        let (program_index, class_index) = self.resolve_cross_project_class(import)?;
        let program_index = i32::try_from(program_index).map_err(|_| {
            JitError::unsupported("JIT PredeclaredExternSet program index is too large")
        })?;
        let class_index = i32::try_from(class_index).map_err(|_| {
            JitError::unsupported("JIT PredeclaredExternSet class index is too large")
        })?;
        let operand = self.lower_variant_operand(builder, value)?;
        let operand_ptr = self.emit_variant_operand_descriptors(builder, module, &[operand])?;
        let program = builder.ins().iconst(types::I32, i64::from(program_index));
        let class = builder.ins().iconst(types::I32, i64::from(class_index));
        let callee = self.import(builder, module, self.imports.predeclared_set);
        let call = builder
            .ins()
            .call(callee, &[self.state, self.run, program, class, operand_ptr]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    /// A referenced project's `Public` module variable: the owning program's index and the
    /// variable's global index there, as `i32` helper arguments.
    fn resolve_cross_project_global(
        &self,
        import: calcvba_ir::ImportId,
    ) -> Result<(i32, i32), JitError> {
        let imp = self.program.imports.get(import.0).ok_or_else(|| {
            JitError::Compile(format!("module variable import {} out of range", import.0))
        })?;
        let program_index = self
            .programs
            .iter()
            .position(|program| program.unit_name.eq_ignore_ascii_case(&imp.unit))
            .ok_or_else(|| {
                JitError::unsupported(format!(
                    "JIT module variable import names unresolved unit '{}'",
                    imp.unit
                ))
            })?;
        let program = self.programs[program_index];
        let global = program
            .exports
            .iter()
            .find(|export| export.token.matches(&imp.token))
            .and_then(|export| match export.target {
                ExportTarget::Global(global) if global < program.globals.len() => Some(global),
                _ => None,
            })
            .ok_or_else(|| {
                JitError::Compile(format!(
                    "module variable import {} has no matching variable in '{}'",
                    import.0, imp.unit
                ))
            })?;
        let program_index = i32::try_from(program_index)
            .map_err(|_| JitError::unsupported("JIT module variable program index is too large"))?;
        let global = i32::try_from(global)
            .map_err(|_| JitError::unsupported("JIT module variable index is too large"))?;
        Ok((program_index, global))
    }

    fn emit_extern_global_get_to_slot(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        import: calcvba_ir::ImportId,
    ) -> Result<(), JitError> {
        self.ensure_variant_carrier_place(dst)?;
        let (program_index, global) = self.resolve_cross_project_global(import)?;
        let (area, index) = place_addr(dst);
        let program = builder.ins().iconst(types::I32, i64::from(program_index));
        let global = builder.ins().iconst(types::I32, i64::from(global));
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.extern_global_get_slot);
        let call = builder.ins().call(
            callee,
            &[self.state, self.run, program, global, area, index],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_extern_global_set(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        import: calcvba_ir::ImportId,
        value: &CalcOperand,
    ) -> Result<(), JitError> {
        let (program_index, global) = self.resolve_cross_project_global(import)?;
        let operand = self.lower_variant_operand(builder, value)?;
        let operand_ptr = self.emit_variant_operand_descriptors(builder, module, &[operand])?;
        let program = builder.ins().iconst(types::I32, i64::from(program_index));
        let global = builder.ins().iconst(types::I32, i64::from(global));
        let callee = self.import(builder, module, self.imports.extern_global_set);
        let call = builder.ins().call(
            callee,
            &[self.state, self.run, program, global, operand_ptr],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn is_vba_collection_import(&self, import: calcvba_ir::ImportId) -> Result<bool, JitError> {
        let imp = self.program.imports.get(import.0).ok_or_else(|| {
            JitError::Compile(format!("NewExtern import {} out of range", import.0))
        })?;
        if !imp.unit.eq_ignore_ascii_case("VBA") {
            return Ok(false);
        }
        let lib = vba_library_bundle();
        let Some(export) = lib
            .exports
            .iter()
            .find(|export| export.token.matches(&imp.token))
        else {
            return Ok(false);
        };
        let ExportTarget::Class(class_index) = export.target else {
            return Ok(false);
        };
        Ok(lib
            .classes
            .get(class_index)
            .is_some_and(|class| class.name.eq_ignore_ascii_case("Collection")))
    }

    fn resolve_cross_project_class(
        &self,
        import: calcvba_ir::ImportId,
    ) -> Result<(usize, usize), JitError> {
        let imp = self.program.imports.get(import.0).ok_or_else(|| {
            JitError::Compile(format!("NewExtern import {} out of range", import.0))
        })?;
        if imp.unit.eq_ignore_ascii_case("VBA") {
            return Err(JitError::unsupported(
                "JIT NewExtern for imported VBA/COM library classes remains unsupported; referenced-project classes are supported",
            ));
        }
        let program_index = self
            .programs
            .iter()
            .position(|program| program.unit_name.eq_ignore_ascii_case(&imp.unit))
            .ok_or_else(|| {
                JitError::unsupported(format!(
                    "JIT cross-project class import names unresolved unit '{}'",
                    imp.unit
                ))
            })?;
        let program = self.programs[program_index];
        let export = program
            .exports
            .iter()
            .find(|export| export.token.matches(&imp.token))
            .ok_or_else(|| {
                JitError::unsupported(format!(
                    "JIT cross-project class import {} has no matching export in '{}'",
                    import.0, imp.unit
                ))
            })?;
        let ExportTarget::Class(class_index) = export.target else {
            return Err(JitError::unsupported(
                "JIT cross-project class import resolved to a non-class export",
            ));
        };
        if class_index >= program.classes.len() {
            return Err(JitError::unsupported(format!(
                "JIT cross-project class import {} resolved to out-of-range class {}",
                import.0, class_index
            )));
        }
        Ok((program_index, class_index))
    }

    fn emit_field_get_to_slot(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        object: &CalcOperand,
        field: i32,
    ) -> Result<(), JitError> {
        self.ensure_variant_carrier_place(dst)?;
        let object = self.lower_variant_operand(builder, object)?;
        let object_ptr = self.emit_variant_operand_descriptors(builder, module, &[object])?;
        let (area, index) = place_addr(dst);
        let field = builder.ins().iconst(types::I32, i64::from(field));
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.field_get_slot);
        let call = builder.ins().call(
            callee,
            &[self.state, self.run, object_ptr, field, area, index],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_field_set(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        object: &CalcOperand,
        field: i32,
        value: &CalcOperand,
    ) -> Result<(), JitError> {
        let object = self.lower_variant_operand(builder, object)?;
        let value = self.lower_variant_operand(builder, value)?;
        let operands = [object, value];
        let operands_ptr = self.emit_variant_operand_descriptors(builder, module, &operands)?;
        let field = builder.ins().iconst(types::I32, i64::from(field));
        let callee = self.import(builder, module, self.imports.field_set_slot);
        let call = builder
            .ins()
            .call(callee, &[self.state, self.run, operands_ptr, field]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_withevents_get_to_slot(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        owner: &CalcOperand,
        binding: i32,
    ) -> Result<(), JitError> {
        self.ensure_variant_carrier_place(dst)?;
        let owner = self.lower_variant_operand(builder, owner)?;
        let owner_ptr = self.emit_variant_operand_descriptors(builder, module, &[owner])?;
        let (area, index) = place_addr(dst);
        let binding = builder.ins().iconst(types::I32, i64::from(binding));
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.withevents_get_slot);
        let call = builder.ins().call(
            callee,
            &[self.state, self.run, owner_ptr, binding, area, index],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_withevents_set_to_slot(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        owner: &CalcOperand,
        binding: i32,
        value: &CalcOperand,
    ) -> Result<(), JitError> {
        self.ensure_variant_carrier_place(dst)?;
        let owner = self.lower_variant_operand(builder, owner)?;
        let value = self.lower_variant_operand(builder, value)?;
        let operands = [owner, value];
        let operands_ptr = self.emit_variant_operand_descriptors(builder, module, &operands)?;
        let (area, index) = place_addr(dst);
        let binding = builder.ins().iconst(types::I32, i64::from(binding));
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.withevents_set_slot);
        let call = builder.ins().call(
            callee,
            &[self.state, self.run, operands_ptr, binding, area, index],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_withevents_clear_owner_to_slot(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        owner: &CalcOperand,
    ) -> Result<(), JitError> {
        self.ensure_variant_carrier_place(dst)?;
        let owner = self.lower_variant_operand(builder, owner)?;
        let owner_ptr = self.emit_variant_operand_descriptors(builder, module, &[owner])?;
        let (area, index) = place_addr(dst);
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.withevents_clear_owner_slot);
        let call = builder
            .ins()
            .call(callee, &[self.state, self.run, owner_ptr, area, index]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_withevents_first_owner_to_slot(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        source: &CalcOperand,
        binding: i32,
    ) -> Result<(), JitError> {
        self.ensure_variant_carrier_place(dst)?;
        let source = self.lower_variant_operand(builder, source)?;
        let source_ptr = self.emit_variant_operand_descriptors(builder, module, &[source])?;
        let (area, index) = place_addr(dst);
        let binding = builder.ins().iconst(types::I32, i64::from(binding));
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.withevents_first_owner_slot);
        let call = builder.ins().call(
            callee,
            &[self.state, self.run, source_ptr, binding, area, index],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_withevents_next_owner_to_slot(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
    ) -> Result<(), JitError> {
        self.ensure_variant_carrier_place(dst)?;
        let (area, index) = place_addr(dst);
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.withevents_next_owner_slot);
        let call = builder
            .ins()
            .call(callee, &[self.state, self.run, area, index]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn lower_event_args(
        &self,
        builder: &mut FunctionBuilder<'_>,
        args: &[CalcArg],
    ) -> Result<Vec<LoweredCallArg>, JitError> {
        let mut lowered = Vec::with_capacity(args.len());
        let zero_i32 = builder.ins().iconst(types::I32, 0);
        let zero_i64 = builder.ins().iconst(types::I64, 0);
        for arg in args {
            match arg {
                CalcArg::ByVal(arg) => {
                    let operand = self.lower_variant_operand(builder, arg)?;
                    lowered.push(LoweredCallArg {
                        kind: builder
                            .ins()
                            .iconst(types::I32, i64::from(JIT_CALL_ARG_BYVAL_VARIANT)),
                        aux: operand.kind,
                        value: operand.value,
                        area: operand.area,
                        index: operand.index,
                    });
                }
                CalcArg::ByRef(place) => {
                    let (area, index) = place_addr(*place);
                    lowered.push(LoweredCallArg {
                        kind: builder
                            .ins()
                            .iconst(types::I32, i64::from(JIT_CALL_ARG_BYREF_ALIAS)),
                        aux: zero_i32,
                        value: zero_i64,
                        area: builder.ins().iconst(types::I32, i64::from(area)),
                        index: builder.ins().iconst(types::I32, index as i64),
                    });
                }
                CalcArg::Omitted => {
                    lowered.push(LoweredCallArg {
                        kind: builder
                            .ins()
                            .iconst(types::I32, i64::from(JIT_CALL_ARG_OMITTED)),
                        aux: zero_i32,
                        value: zero_i64,
                        area: zero_i32,
                        index: zero_i32,
                    });
                }
            }
        }
        Ok(lowered)
    }

    fn emit_raise_event(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        source: &CalcOperand,
        event: i32,
        args: &[CalcArg],
    ) -> Result<(), JitError> {
        let source = self.lower_variant_operand(builder, source)?;
        let source_ptr = self.emit_variant_operand_descriptors(builder, module, &[source])?;
        let lowered_args = self.lower_event_args(builder, args)?;
        let args_ptr = self.emit_call_arg_descriptors(builder, module, &lowered_args)?;
        let argc = i32::try_from(args.len())
            .map_err(|_| JitError::unsupported("JIT RaiseEvent argument count is too large"))?;
        let event = builder.ins().iconst(types::I32, i64::from(event));
        let argc = builder.ins().iconst(types::I32, i64::from(argc));
        let callee = self.import(builder, module, self.imports.raise_event);
        let call = builder.ins().call(
            callee,
            &[self.state, self.run, source_ptr, event, args_ptr, argc],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_project_member_call_to_slot(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: Option<CalcPlace>,
        inputs: ProjectMemberCallInputs<'_>,
    ) -> Result<(), JitError> {
        let ProjectMemberCallInputs {
            recv,
            name,
            early_member,
            default_member,
            invoke_kind,
            args,
        } = inputs;
        self.ensure_call_object_arguments(builder, module, args)?;
        if let Some(dst) = dst {
            self.ensure_variant_carrier_place(dst)?;
        }
        let internal_receiver = matches!(
            operand_static_ty(self.program, self.func, recv)?,
            CalcTy::Object(ObjClass::Class(_) | ObjClass::Iface(_))
        );
        let recv = self.lower_variant_operand(builder, recv)?;
        let recv_ptr = self.emit_variant_operand_descriptors(builder, module, &[recv])?;
        let (lowered_args, arg_names) = self.lower_project_call_args(builder, args)?;
        let args_ptr = self.emit_call_arg_descriptors(builder, module, &lowered_args)?;
        let arg_names_ptr = self.emit_call_arg_name_descriptors(builder, module, &arg_names)?;
        let argc = i32::try_from(args.len())
            .map_err(|_| JitError::unsupported("JIT project member argument count is too large"))?;
        let argc = builder.ins().iconst(types::I32, i64::from(argc));
        let ptr_ty = module.target_config().pointer_type();
        let member_name = if default_member { "" } else { name };
        let name_ptr = builder.ins().iconst(ptr_ty, member_name.as_ptr() as i64);
        let name_len = i32::try_from(member_name.len())
            .map_err(|_| JitError::unsupported("JIT project member name is too long"))?;
        let name_len = builder.ins().iconst(types::I32, i64::from(name_len));
        // The owning CompiledImage retains this immutable program metadata for
        // every session. A null pointer denotes a genuinely dynamic call.
        let early_member = builder.ins().iconst(
            ptr_ty,
            early_member
                .map(|member| member as *const _ as i64)
                .unwrap_or(0),
        );
        let invoke_kind = builder.ins().iconst(
            types::I32,
            i64::from(
                raw_member_invoke_kind(invoke_kind) | if internal_receiver { 0x100 } else { 0 },
            ),
        );
        let (area, index) = if let Some(dst) = dst {
            let (area, index) = place_addr(dst);
            (
                builder.ins().iconst(types::I32, i64::from(area)),
                builder.ins().iconst(types::I32, index as i64),
            )
        } else {
            (
                builder.ins().iconst(types::I32, -1),
                builder.ins().iconst(types::I32, -1),
            )
        };
        let callee = self.import(builder, module, self.imports.project_member_get_slot);
        let call = builder.ins().call(
            callee,
            &[
                self.state,
                self.run,
                recv_ptr,
                name_ptr,
                name_len,
                early_member,
                invoke_kind,
                argc,
                args_ptr,
                arg_names_ptr,
                area,
                index,
            ],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_call_by_name_to_slot(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: Option<CalcPlace>,
        inputs: CallByNameInputs<'_>,
    ) -> Result<(), JitError> {
        let CallByNameInputs {
            object,
            name,
            calltype,
            args,
        } = inputs;
        self.ensure_call_object_arguments(builder, module, args)?;
        if let Some(dst) = dst {
            self.ensure_variant_carrier_place(dst)?;
        }
        let object = self.lower_variant_operand(builder, object)?;
        let name = self.lower_variant_operand(builder, name)?;
        let calltype = self.lower_variant_operand(builder, calltype)?;
        let operands_ptr =
            self.emit_variant_operand_descriptors(builder, module, &[object, name, calltype])?;
        let (lowered_args, arg_names) = self.lower_project_call_args(builder, args)?;
        let args_ptr = self.emit_call_arg_descriptors(builder, module, &lowered_args)?;
        let arg_names_ptr = self.emit_call_arg_name_descriptors(builder, module, &arg_names)?;
        let argc = i32::try_from(args.len())
            .map_err(|_| JitError::unsupported("JIT CallByName argument count is too large"))?;
        let argc = builder.ins().iconst(types::I32, i64::from(argc));
        let (area, index) = if let Some(dst) = dst {
            let (area, index) = place_addr(dst);
            (
                builder.ins().iconst(types::I32, i64::from(area)),
                builder.ins().iconst(types::I32, index as i64),
            )
        } else {
            (
                builder.ins().iconst(types::I32, -1),
                builder.ins().iconst(types::I32, -1),
            )
        };
        let callee = self.import(builder, module, self.imports.call_by_name_slot);
        let call = builder.ins().call(
            callee,
            &[
                self.state,
                self.run,
                operands_ptr,
                argc,
                args_ptr,
                arg_names_ptr,
                area,
                index,
            ],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_project_type_name_to_slot(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        object: &CalcOperand,
    ) -> Result<(), JitError> {
        self.ensure_variant_carrier_place(dst)?;
        let operand = self.lower_variant_operand(builder, object)?;
        let operand_ptr = self.emit_variant_operand_descriptors(builder, module, &[operand])?;
        let (area, index) = place_addr(dst);
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.project_type_name_slot);
        let call = builder
            .ins()
            .call(callee, &[self.state, self.run, operand_ptr, area, index]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn should_route_project_type_name(&self, object: &CalcOperand) -> Result<bool, JitError> {
        let ty = operand_static_ty(self.program, self.func, object)?;
        // The runtime object may be a project instance even when its declared
        // place is Object or Variant. Preserve that identity through dispatch.
        Ok(matches!(ty, CalcTy::Object(_) | CalcTy::Variant))
    }

    fn emit_validate_assignment(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        src: &CalcOperand,
        intent: AssignmentIntent,
        target_kind: AssignmentTargetKind,
        target_type_name: &str,
    ) -> Result<(), JitError> {
        let operands = [self.lower_variant_operand(builder, src)?];
        let operand_ptr = self.emit_variant_operand_descriptors(builder, module, &operands)?;
        let variant_source = matches!(src, CalcOperand::Use(_))
            && operand_static_ty(self.program, self.func, src)? == CalcTy::Variant;
        let intent = builder.ins().iconst(
            types::I32,
            i64::from(raw_assignment_intent(intent) | if variant_source { 0x100 } else { 0 }),
        );
        let target_kind = builder.ins().iconst(
            types::I32,
            i64::from(raw_assignment_target_kind(target_kind)),
        );
        let ptr_ty = module.target_config().pointer_type();
        let target_type_ptr = if target_type_name.is_empty() {
            builder.ins().iconst(ptr_ty, 0)
        } else {
            builder
                .ins()
                .iconst(ptr_ty, target_type_name.as_ptr() as i64)
        };
        let target_type_len = i32::try_from(target_type_name.len())
            .map_err(|_| JitError::unsupported("JIT assignment target type name is too long"))?;
        let target_type_len = builder.ins().iconst(types::I32, i64::from(target_type_len));
        let callee = self.import(builder, module, self.imports.validate_assignment);
        let call = builder.ins().call(
            callee,
            &[
                self.state,
                self.run,
                operand_ptr,
                intent,
                target_kind,
                target_type_ptr,
                target_type_len,
            ],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_new_record_to_slot(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        fields: &[ArrayElementType],
    ) -> Result<(), JitError> {
        let dst_ty = place_ty(self.program, self.func, dst)?;
        if !matches!(dst_ty, CalcTy::Variant | CalcTy::Record(_)) {
            return Err(JitError::unsupported(format!(
                "M4-4 NewRecord lowers only Variant/Record destinations, got {dst_ty:?} at {dst:?}"
            )));
        }
        let fields_len = i32::try_from(fields.len())
            .map_err(|_| JitError::unsupported("M4-4 NewRecord field count exceeds i32"))?;
        let ptr_ty = module.target_config().pointer_type();
        let fields_ptr = if fields.is_empty() {
            0
        } else {
            i64::try_from(fields.as_ptr() as usize)
                .map_err(|_| JitError::unsupported("M4-4 NewRecord fields pointer exceeds i64"))?
        };
        let fields_ptr = builder.ins().iconst(ptr_ty, fields_ptr);
        let fields_len = builder.ins().iconst(types::I32, i64::from(fields_len));
        let (area, index) = place_addr(dst);
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.new_record_slot);
        let call = builder.ins().call(
            callee,
            &[self.state, self.run, fields_ptr, fields_len, area, index],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_record_get_to_slot(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        record: &CalcOperand,
        index: usize,
    ) -> Result<(), JitError> {
        self.ensure_variant_carrier_place(dst)?;
        let index = i32::try_from(index)
            .map_err(|_| JitError::unsupported("M4-4 RecordGet field index exceeds i32"))?;
        let record = self.lower_variant_operand(builder, record)?;
        let record_ptr = self.emit_variant_operand_descriptors(builder, module, &[record])?;
        let (area, slot) = place_addr(dst);
        let index = builder.ins().iconst(types::I32, i64::from(index));
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let slot = builder.ins().iconst(types::I32, i64::from(slot));
        let callee = self.import(builder, module, self.imports.record_get_slot);
        let call = builder.ins().call(
            callee,
            &[self.state, self.run, record_ptr, index, area, slot],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_record_set(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        record: CalcPlace,
        index: usize,
        value: &CalcOperand,
    ) -> Result<(), JitError> {
        self.ensure_variant_carrier_place(record)?;
        let index = i32::try_from(index)
            .map_err(|_| JitError::unsupported("M4-4 RecordSet field index exceeds i32"))?;
        let value = self.lower_variant_operand(builder, value)?;
        let value_ptr = self.emit_variant_operand_descriptors(builder, module, &[value])?;
        let (area, slot) = place_addr(record);
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let slot = builder.ins().iconst(types::I32, i64::from(slot));
        let index = builder.ins().iconst(types::I32, i64::from(index));
        let callee = self.import(builder, module, self.imports.record_set_slot);
        let call = builder.ins().call(
            callee,
            &[self.state, self.run, area, slot, index, value_ptr],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_record_lset(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        record: CalcPlace,
        value: &CalcOperand,
    ) -> Result<(), JitError> {
        self.ensure_variant_carrier_place(record)?;
        let value = self.lower_variant_operand(builder, value)?;
        let value_ptr = self.emit_variant_operand_descriptors(builder, module, &[value])?;
        let (area, slot) = place_addr(record);
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let slot = builder.ins().iconst(types::I32, slot as i64);
        let callee = self.import(builder, module, self.imports.record_lset_slot);
        let call = builder
            .ins()
            .call(callee, &[self.state, self.run, area, slot, value_ptr]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_record_array_get_to_slot(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        record: &CalcOperand,
        index: usize,
        indices: &[CalcOperand],
    ) -> Result<(), JitError> {
        self.ensure_variant_carrier_place(dst)?;
        if indices.is_empty() {
            return Err(JitError::unsupported(
                "M4-7 RecordArrayGet lowering requires at least one subscript",
            ));
        }
        let index = i32::try_from(index)
            .map_err(|_| JitError::unsupported("M4-7 RecordArrayGet field index exceeds i32"))?;
        let record = self.lower_variant_operand(builder, record)?;
        let record_ptr = self.emit_variant_operand_descriptors(builder, module, &[record])?;
        let indices_ptr =
            self.emit_lowered_i32_indices(builder, module, indices, "RecordArrayGet subscript")?;
        let dimensions = i32::try_from(indices.len()).map_err(|_| {
            JitError::unsupported("M4-7 RecordArrayGet subscript count is too large")
        })?;
        let dimensions = builder.ins().iconst(types::I32, i64::from(dimensions));
        let (dst_area, dst_slot) = place_addr(dst);
        let dst_area = builder.ins().iconst(types::I32, i64::from(dst_area));
        let dst_slot = builder.ins().iconst(types::I32, dst_slot as i64);
        let index = builder.ins().iconst(types::I32, i64::from(index));
        let callee = self.import(builder, module, self.imports.record_array_get_slot);
        let call = builder.ins().call(
            callee,
            &[
                self.state,
                self.run,
                record_ptr,
                index,
                indices_ptr,
                dimensions,
                dst_area,
                dst_slot,
            ],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_record_array_set(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        record: CalcPlace,
        index: usize,
        indices: &[CalcOperand],
        value: &CalcOperand,
    ) -> Result<(), JitError> {
        self.ensure_variant_carrier_place(record)?;
        if indices.is_empty() {
            return Err(JitError::unsupported(
                "M4-7 RecordArraySet lowering requires at least one subscript",
            ));
        }
        let index = i32::try_from(index)
            .map_err(|_| JitError::unsupported("M4-7 RecordArraySet field index exceeds i32"))?;
        let indices_ptr =
            self.emit_lowered_i32_indices(builder, module, indices, "RecordArraySet subscript")?;
        let dimensions = i32::try_from(indices.len()).map_err(|_| {
            JitError::unsupported("M4-7 RecordArraySet subscript count is too large")
        })?;
        let dimensions = builder.ins().iconst(types::I32, i64::from(dimensions));
        let value = self.lower_variant_operand(builder, value)?;
        let value_ptr = self.emit_variant_operand_descriptors(builder, module, &[value])?;
        let (area, slot) = place_addr(record);
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let slot = builder.ins().iconst(types::I32, slot as i64);
        let index = builder.ins().iconst(types::I32, i64::from(index));
        let callee = self.import(builder, module, self.imports.record_array_set_slot);
        let call = builder.ins().call(
            callee,
            &[
                self.state,
                self.run,
                area,
                slot,
                index,
                indices_ptr,
                dimensions,
                value_ptr,
            ],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_field_array_get_to_slot(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        object: &CalcOperand,
        field: i32,
        indices: &[CalcOperand],
    ) -> Result<(), JitError> {
        self.ensure_variant_carrier_place(dst)?;
        if indices.is_empty() {
            return Err(JitError::unsupported(
                "M4-8 FieldArrayGet lowering requires at least one subscript",
            ));
        }
        let object = self.lower_variant_operand(builder, object)?;
        let object_ptr = self.emit_variant_operand_descriptors(builder, module, &[object])?;
        let indices_ptr =
            self.emit_lowered_i32_indices(builder, module, indices, "FieldArrayGet subscript")?;
        let dimensions = i32::try_from(indices.len()).map_err(|_| {
            JitError::unsupported("M4-8 FieldArrayGet subscript count is too large")
        })?;
        let dimensions = builder.ins().iconst(types::I32, i64::from(dimensions));
        let field = builder.ins().iconst(types::I32, i64::from(field));
        let (dst_area, dst_slot) = place_addr(dst);
        let dst_area = builder.ins().iconst(types::I32, i64::from(dst_area));
        let dst_slot = builder.ins().iconst(types::I32, dst_slot as i64);
        let callee = self.import(builder, module, self.imports.field_array_get_slot);
        let call = builder.ins().call(
            callee,
            &[
                self.state,
                self.run,
                object_ptr,
                field,
                indices_ptr,
                dimensions,
                dst_area,
                dst_slot,
            ],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_field_array_set(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        object: &CalcOperand,
        field: i32,
        indices: &[CalcOperand],
        value: &CalcOperand,
    ) -> Result<(), JitError> {
        if indices.is_empty() {
            return Err(JitError::unsupported(
                "M4-8 FieldArraySet lowering requires at least one subscript",
            ));
        }
        let object = self.lower_variant_operand(builder, object)?;
        let object_ptr = self.emit_variant_operand_descriptors(builder, module, &[object])?;
        let indices_ptr =
            self.emit_lowered_i32_indices(builder, module, indices, "FieldArraySet subscript")?;
        let dimensions = i32::try_from(indices.len()).map_err(|_| {
            JitError::unsupported("M4-8 FieldArraySet subscript count is too large")
        })?;
        let dimensions = builder.ins().iconst(types::I32, i64::from(dimensions));
        let value = self.lower_variant_operand(builder, value)?;
        let value_ptr = self.emit_variant_operand_descriptors(builder, module, &[value])?;
        let field = builder.ins().iconst(types::I32, i64::from(field));
        let callee = self.import(builder, module, self.imports.field_array_set_slot);
        let call = builder.ins().call(
            callee,
            &[
                self.state,
                self.run,
                object_ptr,
                field,
                indices_ptr,
                dimensions,
                value_ptr,
            ],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_lowered_i32_indices(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        indices: &[CalcOperand],
        label: &'static str,
    ) -> Result<Value, JitError> {
        let mut index_values = Vec::with_capacity(indices.len());
        for index in indices {
            index_values.push(self.lower_operand_i32(builder, module, index)?);
        }
        self.emit_i32_stack_values(builder, module, &index_values, label)
    }

    fn emit_unbox_to_slot(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        src: &CalcOperand,
        to: &CalcTy,
        checked: bool,
    ) -> Result<(), JitError> {
        let target = raw_unbox_target(to).ok_or_else(|| {
            JitError::unsupported(format!("M4-4 Unbox target not lowered: {to:?}"))
        })?;
        let operands = [self.lower_variant_operand(builder, src)?];
        let operand_ptr = self.emit_variant_operand_descriptors(builder, module, &operands)?;
        let (area, index) = place_addr(dst);
        let target = builder.ins().iconst(types::I32, i64::from(target));
        let checked = builder
            .ins()
            .iconst(types::I32, i64::from(u8::from(checked)));
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.unbox_slot);
        let call = builder.ins().call(
            callee,
            &[
                self.state,
                self.run,
                target,
                checked,
                operand_ptr,
                area,
                index,
            ],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_checked_slot_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        helper: ClifFuncId,
        lhs: Value,
        rhs: Value,
    ) -> Result<(), JitError> {
        let (area, index) = place_addr(dst);
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, helper);
        let call = builder
            .ins()
            .call(callee, &[self.state, self.run, lhs, rhs, area, index]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    /// Seat Overflow (error 6) when a checked Single/Double arithmetic result is
    /// not finite. The f32/f64 fast paths compute with raw `fadd`/`fsub`/`fmul`,
    /// so an overflow produced Â±Inf silently; vm3 raises error 6 (its Single/Double
    /// coercion rejects a non-finite result). This restores parity: a finite
    /// result flows through; a non-finite one seats error 6 and routes to the
    /// active On Error handler (or returns the fault) via `return_if_not_ok`.
    fn emit_overflow_if_not_finite(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        value: Value,
        is_single: bool,
    ) -> Result<(), JitError> {
        let abs = builder.ins().fabs(value);
        // An ordered `|x| <= MAX` is false for both Inf and NaN, so it is exactly
        // the finiteness test.
        let max = if is_single {
            builder.ins().f32const(f32::MAX)
        } else {
            builder.ins().f64const(f64::MAX)
        };
        let is_finite = builder
            .ins()
            .fcmp(ir::condcodes::FloatCC::LessThanOrEqual, abs, max);
        self.emit_overflow_unless(builder, module, is_finite)
    }

    fn emit_overflow_unless(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        ok_cond: Value,
    ) -> Result<(), JitError> {
        let seat_block = builder.create_block();
        let merge_block = builder.create_block();
        builder.append_block_param(merge_block, types::I32);
        let ok_status = builder.ins().iconst(types::I32, i64::from(ST_OK));
        builder
            .ins()
            .brif(ok_cond, merge_block, &[ok_status.into()], seat_block, &[]);

        builder.switch_to_block(seat_block);
        builder.seal_block(seat_block);
        let callee = self.import(builder, module, self.imports.raise_error_number);
        let number = builder.ins().iconst(types::I32, 6);
        let inherit = builder.ins().iconst(types::I32, 0);
        let source_ptr_val = i64::try_from(self.program.unit_name.as_ptr() as usize)
            .map_err(|_| JitError::unsupported("unit name pointer exceeds i64"))?;
        let source_len_val = i32::try_from(self.program.unit_name.len())
            .map_err(|_| JitError::unsupported("unit name length exceeds i32"))?;
        let ptr_ty = module.target_config().pointer_type();
        let source_ptr = builder.ins().iconst(ptr_ty, source_ptr_val);
        let source_len = builder.ins().iconst(types::I32, i64::from(source_len_val));
        let call = builder.ins().call(
            callee,
            &[self.state, number, inherit, source_ptr, source_len],
        );
        let fault_status = builder.inst_results(call)[0];
        builder.ins().jump(merge_block, &[fault_status.into()]);

        builder.switch_to_block(merge_block);
        builder.seal_block(merge_block);
        let status = builder.block_params(merge_block)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn lower_long_call_arg(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        arg: &CalcArg,
    ) -> Result<LoweredCallArg, JitError> {
        let zero_i32 = builder.ins().iconst(types::I32, 0);
        let zero_i64 = builder.ins().iconst(types::I64, 0);
        match arg {
            CalcArg::ByVal(arg) => {
                let kind = builder
                    .ins()
                    .iconst(types::I32, i64::from(JIT_CALL_ARG_BYVAL_SCALAR));
                let value = self.lower_operand_i32(builder, module, arg)?;
                let value = builder.ins().sextend(types::I64, value);
                Ok(LoweredCallArg {
                    kind,
                    aux: zero_i32,
                    value,
                    area: zero_i32,
                    index: zero_i32,
                })
            }
            CalcArg::ByRef(place) => {
                self.ensure_long_place(*place)?;
                let (area, index) = place_addr(*place);
                let kind = builder
                    .ins()
                    .iconst(types::I32, i64::from(JIT_CALL_ARG_BYREF_ALIAS));
                let area = builder.ins().iconst(types::I32, i64::from(area));
                let index = builder.ins().iconst(types::I32, index as i64);
                Ok(LoweredCallArg {
                    kind,
                    aux: zero_i32,
                    value: zero_i64,
                    area,
                    index,
                })
            }
            other => Err(JitError::unsupported(format!(
                "M4-4 call subset lowers only ByVal/ByRef Long args, got {other:?}"
            ))),
        }
    }

    fn lower_unknown_long_call_arg(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        arg: &CalcArg,
    ) -> Result<LoweredCallArg, JitError> {
        if let CalcArg::ByVal(operand) = arg
            && self.operand_is_variant_source(operand)?
        {
            let operand = self.lower_variant_operand(builder, operand)?;
            let kind = builder
                .ins()
                .iconst(types::I32, i64::from(JIT_CALL_ARG_BYVAL_VARIANT));
            return Ok(LoweredCallArg {
                kind,
                aux: operand.kind,
                value: operand.value,
                area: operand.area,
                index: operand.index,
            });
        }
        self.lower_long_call_arg(builder, module, arg)
    }

    fn lower_long_call_args(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        args: &[CalcArg],
    ) -> Result<Vec<LoweredCallArg>, JitError> {
        let mut lowered = Vec::with_capacity(args.len());
        for arg in args {
            lowered.push(self.lower_unknown_long_call_arg(builder, module, arg)?);
        }
        Ok(lowered)
    }

    fn lower_static_scalar_call_arg_value(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        param_ty: &CalcTy,
        arg: &CalcOperand,
    ) -> Result<Value, JitError> {
        match param_ty {
            CalcTy::Long => {
                let value = self.lower_operand_i32(builder, module, arg)?;
                Ok(builder.ins().sextend(types::I64, value))
            }
            CalcTy::LongLong => self.lower_operand_i64(builder, module, arg),
            CalcTy::Currency => self.lower_operand_currency_i64(builder, module, arg),
            CalcTy::Single => {
                let value = self.lower_operand_f32(builder, module, arg)?;
                let callee = self.import(builder, module, self.imports.pack_f32_arg);
                let call = builder.ins().call(callee, &[value]);
                Ok(builder.inst_results(call)[0])
            }
            CalcTy::Double => {
                let value = self.lower_operand_f64(builder, module, arg)?;
                let callee = self.import(builder, module, self.imports.pack_f64_arg);
                let call = builder.ins().call(callee, &[value]);
                Ok(builder.inst_results(call)[0])
            }
            CalcTy::Date => {
                let value = self.lower_operand_date_f64(builder, module, arg)?;
                let callee = self.import(builder, module, self.imports.pack_f64_arg);
                let call = builder.ins().call(callee, &[value]);
                Ok(builder.inst_results(call)[0])
            }
            CalcTy::Byte => {
                let value = self.lower_operand_u8_i32(builder, module, arg)?;
                Ok(builder.ins().sextend(types::I64, value))
            }
            CalcTy::Integer => {
                let value = self.lower_operand_i16_i32(builder, module, arg)?;
                Ok(builder.ins().sextend(types::I64, value))
            }
            CalcTy::Bool => {
                let value = self.lower_operand_bool_i32(builder, module, arg)?;
                Ok(builder.ins().sextend(types::I64, value))
            }
            ty => Err(JitError::unsupported(format!(
                "JIT static scalar call path cannot lower {ty:?}"
            ))),
        }
    }

    fn lower_string_byval_call_arg(
        &self,
        builder: &mut FunctionBuilder<'_>,
        arg: &CalcOperand,
    ) -> Result<LoweredCallArg, JitError> {
        if !self.operand_is_static_string_source(arg)? {
            return Err(JitError::unsupported(format!(
                "M4-4 unknown-signature CallProcRef String ByVal subset lowers only String carriers, got {arg:?}"
            )));
        }
        let operand = self.lower_variant_operand(builder, arg)?;
        let kind = builder
            .ins()
            .iconst(types::I32, i64::from(JIT_CALL_ARG_BYVAL_VARIANT));
        Ok(LoweredCallArg {
            kind,
            aux: operand.kind,
            value: operand.value,
            area: operand.area,
            index: operand.index,
        })
    }

    fn lower_string_byval_candidate_call_arg(
        &self,
        builder: &mut FunctionBuilder<'_>,
        arg: &CalcOperand,
    ) -> Result<LoweredCallArg, JitError> {
        if !self.operand_is_static_string_source(arg)? && !self.operand_is_variant_source(arg)? {
            return Err(JitError::unsupported(format!(
                "M4-4 unknown-signature CallProcRef String ByVal candidate subset lowers only String or Variant carriers, got {arg:?}"
            )));
        }
        let operand = self.lower_variant_operand(builder, arg)?;
        let kind = builder
            .ins()
            .iconst(types::I32, i64::from(JIT_CALL_ARG_BYVAL_VARIANT));
        Ok(LoweredCallArg {
            kind,
            aux: operand.kind,
            value: operand.value,
            area: operand.area,
            index: operand.index,
        })
    }

    fn lower_string_candidate_call_arg(
        &self,
        builder: &mut FunctionBuilder<'_>,
        arg: &CalcArg,
    ) -> Result<LoweredCallArg, JitError> {
        let zero_i32 = builder.ins().iconst(types::I32, 0);
        let zero_i64 = builder.ins().iconst(types::I64, 0);
        match arg {
            CalcArg::ByVal(operand) => self.lower_string_byval_candidate_call_arg(builder, operand),
            CalcArg::ByRef(place) => {
                self.ensure_string_place(*place)?;
                let (area, index) = place_addr(*place);
                let kind = builder
                    .ins()
                    .iconst(types::I32, i64::from(JIT_CALL_ARG_BYREF_ALIAS));
                let area = builder.ins().iconst(types::I32, i64::from(area));
                let index = builder.ins().iconst(types::I32, index as i64);
                Ok(LoweredCallArg {
                    kind,
                    aux: zero_i32,
                    value: zero_i64,
                    area,
                    index,
                })
            }
            other => Err(JitError::unsupported(format!(
                "M4-4 unknown-signature CallProcRef String candidate subset lowers only ByVal String/Variant carriers or exact ByRef String aliases, got {other:?}"
            ))),
        }
    }

    fn lower_unknown_proc_ref_call_args(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        args: &[CalcArg],
    ) -> Result<(Vec<LoweredCallArg>, UnknownProcRefArgShape), JitError> {
        if args.is_empty() {
            return Ok((Vec::new(), UnknownProcRefArgShape::LongOnly));
        }
        let mut string_byval_only = true;
        for arg in args {
            let CalcArg::ByVal(operand) = arg else {
                string_byval_only = false;
                break;
            };
            if !self.operand_is_static_string_source(operand)? {
                string_byval_only = false;
                break;
            }
        }
        if string_byval_only {
            let mut lowered = Vec::with_capacity(args.len());
            for arg in args {
                let CalcArg::ByVal(operand) = arg else {
                    unreachable!("checked string ByVal-only shape above");
                };
                lowered.push(self.lower_string_byval_call_arg(builder, operand)?);
            }
            Ok((lowered, UnknownProcRefArgShape::StringByValOnly))
        } else {
            let mut variant_byval_only = true;
            for arg in args {
                let CalcArg::ByVal(operand) = arg else {
                    variant_byval_only = false;
                    break;
                };
                if !self.operand_is_variant_source(operand)? {
                    variant_byval_only = false;
                    break;
                }
            }
            if variant_byval_only {
                return self
                    .lower_long_call_args(builder, module, args)
                    .map(|args| (args, UnknownProcRefArgShape::VariantByValOnly));
            }
            let mut string_byval_candidate = true;
            for arg in args {
                let CalcArg::ByVal(operand) = arg else {
                    string_byval_candidate = false;
                    break;
                };
                if !self.operand_is_static_string_source(operand)?
                    && !self.operand_is_variant_source(operand)?
                {
                    string_byval_candidate = false;
                    break;
                }
            }
            if string_byval_candidate {
                let mut lowered = Vec::with_capacity(args.len());
                for arg in args {
                    let CalcArg::ByVal(operand) = arg else {
                        unreachable!("checked string ByVal candidate shape above");
                    };
                    lowered.push(self.lower_string_byval_candidate_call_arg(builder, operand)?);
                }
                return Ok((lowered, UnknownProcRefArgShape::StringByValCandidate));
            }
            let mut string_candidate = true;
            for arg in args {
                match arg {
                    CalcArg::ByVal(operand) => {
                        if !self.operand_is_static_string_source(operand)?
                            && !self.operand_is_variant_source(operand)?
                        {
                            string_candidate = false;
                            break;
                        }
                    }
                    CalcArg::ByRef(place) => {
                        if !matches!(place_ty(self.program, self.func, *place)?, CalcTy::Str) {
                            string_candidate = false;
                            break;
                        }
                    }
                    _ => {
                        string_candidate = false;
                        break;
                    }
                }
            }
            if string_candidate {
                let mut lowered = Vec::with_capacity(args.len());
                for arg in args {
                    lowered.push(self.lower_string_candidate_call_arg(builder, arg)?);
                }
                return Ok((lowered, UnknownProcRefArgShape::StringCandidate));
            }
            self.lower_long_call_args(builder, module, args)
                .map(|args| (args, UnknownProcRefArgShape::LongOnly))
        }
    }

    fn lower_array_literal(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        values: &[CalcOperand],
        aliases: &[Option<CalcPlace>],
        lower_bound: i32,
    ) -> Result<(), JitError> {
        if !aliases.is_empty() && aliases.len() != values.len() {
            return Err(JitError::Compile(format!(
                "ArrayLiteral alias count {} does not match value count {}",
                aliases.len(),
                values.len()
            )));
        }
        let dst_ty = place_ty(self.program, self.func, dst)?;
        if !is_m4_4_variant_array_carrier_ty(dst_ty) {
            return Err(JitError::unsupported(format!(
                "M4-4 ArrayLiteral lowers only Variant or dynamic Variant-array destinations, got {dst_ty:?} at {dst:?}"
            )));
        }
        let mut lowered = Vec::with_capacity(values.len());
        for value in values {
            lowered.push(self.lower_variant_operand(builder, value)?);
        }
        let operands_ptr = self.emit_variant_operand_descriptors(builder, module, &lowered)?;
        let aliases_ptr = self.emit_param_array_alias_descriptors(builder, module, aliases)?;
        let argc = i32::try_from(values.len())
            .map_err(|_| JitError::unsupported("M4-4 ArrayLiteral element count is too large"))?;
        let argc = builder.ins().iconst(types::I32, i64::from(argc));
        let lower_bound = builder.ins().iconst(types::I32, i64::from(lower_bound));
        let (area, index) = place_addr(dst);
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, i64::from(index));
        let callee = self.import(builder, module, self.imports.array_literal_slot);
        let call = builder.ins().call(
            callee,
            &[
                self.run,
                operands_ptr,
                aliases_ptr,
                argc,
                lower_bound,
                area,
                index,
            ],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn lower_array_redim(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        inputs: ArrayRedimInputs<'_>,
    ) -> Result<(), JitError> {
        let ArrayRedimInputs {
            upper_bounds,
            lower_bounds,
            element,
            preserve,
            fixed,
            explicit_element,
        } = inputs;
        let dst_ty = place_ty(self.program, self.func, dst)?;
        let supported_dst = if matches!(dst_ty, CalcTy::Variant) {
            true
        } else {
            // Constant bound expressions can retain a conservative Dynamic
            // shape. The operation's fixed flag still fixes the allocation.
            is_m4_4_array_ty_for_element(dst_ty, element)
                // `ReDim rec.items(n) As Udt` resizes a materialized record-field temp,
                // whose array carrier is typed as a dynamic Variant array.
                || (matches!(element, ArrayElementType::Record(_))
                    && is_m4_4_dynamic_variant_array_ty(dst_ty))
        };
        if !supported_dst {
            return Err(JitError::unsupported(format!(
                "M4-4 ArrayRedim lowers only selected array destinations matching the ReDim form, got {dst_ty:?} with {element:?} at {dst:?}"
            )));
        }
        if preserve && fixed {
            return Err(JitError::unsupported(
                "M4-4 ArrayRedim Preserve lowering supports only dynamic selected arrays",
            ));
        }
        if upper_bounds.is_empty() || lower_bounds.len() > upper_bounds.len() {
            return Err(JitError::unsupported(
                "M4-4 ArrayRedim lowering requires at least one upper bound and no extra lower bounds",
            ));
        }

        let mut upper_values = Vec::with_capacity(upper_bounds.len());
        let mut lower_values = Vec::with_capacity(upper_bounds.len());
        for (index, upper) in upper_bounds.iter().enumerate() {
            upper_values.push(self.lower_operand_i32(builder, module, upper)?);
            lower_values.push(match lower_bounds.get(index) {
                Some(lower) => self.lower_operand_i32(builder, module, lower)?,
                None => builder.ins().iconst(types::I32, 0),
            });
        }
        let upper_ptr =
            self.emit_i32_stack_values(builder, module, &upper_values, "ArrayRedim upper-bound")?;
        let lower_ptr =
            self.emit_i32_stack_values(builder, module, &lower_values, "ArrayRedim lower-bound")?;
        let dimensions = i32::try_from(upper_bounds.len())
            .map_err(|_| JitError::unsupported("M4-4 ArrayRedim dimension count is too large"))?;
        let dimensions = builder.ins().iconst(types::I32, i64::from(dimensions));
        let (area, index) = place_addr(dst);
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let fixed = builder.ins().iconst(types::I32, if fixed { 1 } else { 0 });
        let preserve = builder
            .ins()
            .iconst(types::I32, if preserve { 1 } else { 0 });
        // Bit 0: inherit the current element type; bit 1: the target is a Variant (a plain
        // `ReDim` of a Variant gets a new descriptor).
        let inherit_current = builder.ins().iconst(
            types::I32,
            i64::from(!explicit_element && matches!(dst_ty, CalcTy::Variant))
                | (i64::from(matches!(dst_ty, CalcTy::Variant)) << 1),
        );
        let element_ptr = self.emit_array_element_metadata_ptr(builder, module, element)?;
        let callee = self.import(builder, module, self.imports.array_redim_slot);
        let call = builder.ins().call(
            callee,
            &[
                self.state,
                self.run,
                lower_ptr,
                upper_ptr,
                dimensions,
                element_ptr,
                fixed,
                preserve,
                inherit_current,
                area,
                index,
            ],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn lower_array_get(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        array: &CalcOperand,
        indices: &[CalcOperand],
    ) -> Result<(), JitError> {
        let CalcOperand::Use(array_place) = array else {
            return Err(JitError::unsupported(format!(
                "M4-4 ArrayGet lowering requires a place-resident array operand, got {array:?}"
            )));
        };
        let array_ty = place_ty(self.program, self.func, *array_place)?;
        if !is_m4_4_array_index_carrier_ty(array_ty) {
            return Err(JitError::unsupported(format!(
                "M4-4 ArrayGet lowers only Variant or Variant-array receivers, got {array_ty:?} at {array_place:?}"
            )));
        }
        let dst_ty = place_ty(self.program, self.func, dst)?;
        if !is_m4_4_array_get_dst_ty_for_array(dst_ty, array_ty) {
            return Err(JitError::unsupported(format!(
                "M4-4 ArrayGet lowers only matching scalar/String/Variant destinations, got destination {dst_ty:?} for array {array_ty:?} at {dst:?}"
            )));
        }
        if indices.is_empty() {
            return Err(JitError::unsupported(
                "M4-4 ArrayGet lowering requires at least one subscript",
            ));
        }
        // Non-integer subscripts (`a(v)` with a Variant `v`) are converted by the helper, as
        // VM3 converts them.
        let direct_indices = indices
            .iter()
            .all(|index| self.can_lower_direct_i32_operand(index));
        if indices.len() == 1 && direct_indices && is_m4_4_long_array_ty(array_ty) {
            let index_value = self.lower_operand_i32(builder, module, &indices[0])?;
            let (array_area, array_index) = place_addr(*array_place);
            let array_area = builder.ins().iconst(types::I32, i64::from(array_area));
            let array_index = builder.ins().iconst(types::I32, array_index as i64);
            let (dst_area, dst_index) = place_addr(dst);
            let dst_area = builder.ins().iconst(types::I32, i64::from(dst_area));
            let dst_index = builder.ins().iconst(types::I32, dst_index as i64);
            let callee = self.import(builder, module, self.imports.array_get_i32_1d_slot);
            let call = builder.ins().call(
                callee,
                &[
                    self.state,
                    self.run,
                    array_area,
                    array_index,
                    index_value,
                    dst_area,
                    dst_index,
                ],
            );
            let status = builder.inst_results(call)[0];
            self.return_if_not_ok(builder, status);
            return Ok(());
        }

        let dynamic = *array_ty == CalcTy::Variant || !direct_indices;
        let indices_ptr = if dynamic {
            let operands = indices
                .iter()
                .map(|index| self.lower_variant_operand(builder, index))
                .collect::<Result<Vec<_>, _>>()?;
            self.emit_variant_operand_descriptors(builder, module, &operands)?
        } else {
            let mut index_values = Vec::with_capacity(indices.len());
            for index in indices {
                index_values.push(self.lower_operand_i32(builder, module, index)?);
            }
            self.emit_i32_stack_values(builder, module, &index_values, "ArrayGet subscript")?
        };
        let dimensions = i32::try_from(indices.len())
            .map_err(|_| JitError::unsupported("M4-4 ArrayGet subscript count is too large"))?;
        let dimensions = builder.ins().iconst(
            types::I32,
            i64::from(if dynamic { -dimensions } else { dimensions }),
        );
        let (array_area, array_index) = place_addr(*array_place);
        let array_area = builder.ins().iconst(types::I32, i64::from(array_area));
        let array_index = builder.ins().iconst(types::I32, array_index as i64);
        let (dst_area, dst_index) = place_addr(dst);
        let dst_area = builder.ins().iconst(types::I32, i64::from(dst_area));
        let dst_index = builder.ins().iconst(types::I32, dst_index as i64);
        let callee = self.import(builder, module, self.imports.array_get_slot);
        let call = builder.ins().call(
            callee,
            &[
                self.state,
                self.run,
                array_area,
                array_index,
                indices_ptr,
                dimensions,
                dst_area,
                dst_index,
            ],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn lower_array_erase(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        array: CalcPlace,
        element: &ArrayElementType,
    ) -> Result<(), JitError> {
        let array_ty = place_ty(self.program, self.func, array)?;
        if !matches!(array_ty, CalcTy::Variant) && !is_m4_4_array_ty_for_element(array_ty, element)
        {
            return Err(JitError::unsupported(format!(
                "M4-4 ArrayErase lowers only supported array places, got {array_ty:?} with element {element:?} at {array:?}"
            )));
        }

        let (area, index) = place_addr(array);
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let element_ptr = self.emit_array_element_metadata_ptr(builder, module, element)?;
        let callee = self.import(builder, module, self.imports.array_erase_slot);
        let call = builder
            .ins()
            .call(callee, &[self.state, self.run, area, index, element_ptr]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_array_element_metadata_ptr(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &impl Module,
        element: &ArrayElementType,
    ) -> Result<Value, JitError> {
        let ptr = i64::try_from(element as *const ArrayElementType as usize).map_err(|_| {
            JitError::unsupported("M4-4 ArrayElementType metadata pointer exceeds i64")
        })?;
        let ptr_ty = module.target_config().pointer_type();
        Ok(builder.ins().iconst(ptr_ty, ptr))
    }

    fn lower_array_set(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        array: CalcPlace,
        indices: &[CalcOperand],
        value: &CalcOperand,
    ) -> Result<(), JitError> {
        let array_ty = place_ty(self.program, self.func, array)?;
        if !is_m4_4_array_index_carrier_ty(array_ty) {
            return Err(JitError::unsupported(format!(
                "M4-4 ArraySet lowers only Variant or Variant-array receivers, got {array_ty:?} at {array:?}"
            )));
        }
        if indices.is_empty() {
            return Err(JitError::unsupported(
                "M4-4 ArraySet lowering requires at least one subscript",
            ));
        }
        let direct_indices = indices
            .iter()
            .all(|index| self.can_lower_direct_i32_operand(index));
        if indices.len() == 1
            && direct_indices
            && is_m4_4_long_array_ty(array_ty)
            && self.can_lower_direct_i32_operand(value)
        {
            let index_value = self.lower_operand_i32(builder, module, &indices[0])?;
            let value = self.lower_operand_i32(builder, module, value)?;
            let (array_area, array_index) = place_addr(array);
            let array_area = builder.ins().iconst(types::I32, i64::from(array_area));
            let array_index = builder.ins().iconst(types::I32, array_index as i64);
            let callee = self.import(builder, module, self.imports.array_set_i32_1d_slot);
            let call = builder.ins().call(
                callee,
                &[
                    self.state,
                    self.run,
                    array_area,
                    array_index,
                    index_value,
                    value,
                ],
            );
            let status = builder.inst_results(call)[0];
            self.return_if_not_ok(builder, status);
            return Ok(());
        }

        let dynamic = *array_ty == CalcTy::Variant || !direct_indices;
        let indices_ptr = if dynamic {
            let operands = indices
                .iter()
                .map(|index| self.lower_variant_operand(builder, index))
                .collect::<Result<Vec<_>, _>>()?;
            self.emit_variant_operand_descriptors(builder, module, &operands)?
        } else {
            let mut values = Vec::with_capacity(indices.len());
            for index in indices {
                values.push(self.lower_operand_i32(builder, module, index)?);
            }
            self.emit_i32_stack_values(builder, module, &values, "ArraySet subscript")?
        };
        let dimensions = i32::try_from(indices.len())
            .map_err(|_| JitError::unsupported("M4-4 ArraySet subscript count is too large"))?;
        let dimensions = builder.ins().iconst(
            types::I32,
            i64::from(if dynamic { -dimensions } else { dimensions }),
        );
        let value = self.lower_variant_operand(builder, value)?;
        let value_ptr = self.emit_variant_operand_descriptors(builder, module, &[value])?;
        let (array_area, array_index) = place_addr(array);
        let array_area = builder.ins().iconst(types::I32, i64::from(array_area));
        let array_index = builder.ins().iconst(types::I32, array_index as i64);
        let callee = self.import(builder, module, self.imports.array_set_slot);
        let call = builder.ins().call(
            callee,
            &[
                self.state,
                self.run,
                array_area,
                array_index,
                indices_ptr,
                dimensions,
                value_ptr,
            ],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn lower_bound(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: CalcPlace,
        which: BoundWhich,
        array: &CalcOperand,
        dimension: Option<&CalcOperand>,
    ) -> Result<(), JitError> {
        self.ensure_long_place(dst)?;
        let CalcOperand::Use(place) = array else {
            return Err(JitError::unsupported(format!(
                "M4-4 Bound lowering requires a Variant array carrier place operand, got {array:?}"
            )));
        };
        let ty = place_ty(self.program, self.func, *place)?;
        if !is_m4_4_array_index_carrier_ty(ty) {
            return Err(JitError::unsupported(format!(
                "M4-4 Bound lowering requires a Variant array carrier place operand, got {ty:?}"
            )));
        }
        let zero_i64 = builder.ins().iconst(types::I64, 0);
        let (operand_area, operand_index) = place_addr(*place);
        let operand = LoweredVariantOperand {
            kind: builder
                .ins()
                .iconst(types::I32, i64::from(JIT_VARIANT_OPERAND_PLACE)),
            value: zero_i64,
            area: builder.ins().iconst(types::I32, i64::from(operand_area)),
            index: builder.ins().iconst(types::I32, operand_index as i64),
        };
        let operand_ptr = self.emit_variant_operand_descriptors(builder, module, &[operand])?;
        let dimension = self.lower_variant_operand(
            builder,
            dimension.unwrap_or(&CalcOperand::Const(CalcConst::I32(1))),
        )?;
        let dimension = self.emit_variant_operand_descriptors(builder, module, &[dimension])?;
        let which = match which {
            BoundWhich::Lower => 0,
            BoundWhich::Upper => 1,
        };
        let which = builder.ins().iconst(types::I32, which);
        let (area, index) = place_addr(dst);
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.bound_slot);
        let call = builder.ins().call(
            callee,
            &[
                self.state,
                self.run,
                operand_ptr,
                which,
                dimension,
                area,
                index,
            ],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn lower_for_each_init(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        iter: CalcPlace,
        source: &CalcOperand,
    ) -> Result<(), JitError> {
        self.ensure_variant_place(iter)?;
        let CalcOperand::Use(source_place) = source else {
            return Err(JitError::unsupported(format!(
                "M4-4 ForEachInit lowers only place-resident array sources, got {source:?}"
            )));
        };
        let source_ty = place_ty(self.program, self.func, *source_place)?;
        if !is_m4_4_for_each_source_ty(source_ty) {
            return Err(JitError::unsupported(format!(
                "M4-4 ForEachInit lowers only descriptor-supported scalar, Variant, or Variant-array sources, got {source_ty:?} at {source_place:?}"
            )));
        }
        let source = self.lower_variant_operand(builder, source)?;
        let source_ptr = self.emit_variant_operand_descriptors(builder, module, &[source])?;
        let (iter_area, iter_index) = place_addr(iter);
        let iter_area = builder.ins().iconst(types::I32, i64::from(iter_area));
        let iter_index = builder.ins().iconst(types::I32, iter_index as i64);
        let callee = self.import(builder, module, self.imports.for_each_init_slot);
        let call = builder.ins().call(
            callee,
            &[self.state, self.run, source_ptr, iter_area, iter_index],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn lower_for_each_next(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        iter: CalcPlace,
        item: CalcPlace,
        has_value: CalcPlace,
    ) -> Result<(), JitError> {
        self.ensure_variant_place(iter)?;
        self.ensure_variant_place(item)?;
        self.ensure_bool_place(has_value)?;
        let (iter_area, iter_index) = place_addr(iter);
        let iter_area = builder.ins().iconst(types::I32, i64::from(iter_area));
        let iter_index = builder.ins().iconst(types::I32, iter_index as i64);
        let (item_area, item_index) = place_addr(item);
        let item_area = builder.ins().iconst(types::I32, i64::from(item_area));
        let item_index = builder.ins().iconst(types::I32, item_index as i64);
        let (has_area, has_index) = place_addr(has_value);
        let has_area = builder.ins().iconst(types::I32, i64::from(has_area));
        let has_index = builder.ins().iconst(types::I32, has_index as i64);
        let callee = self.import(builder, module, self.imports.for_each_next_slot);
        let call = builder.ins().call(
            callee,
            &[
                self.run, self.state, iter_area, iter_index, item_area, item_index, has_area,
                has_index,
            ],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn lower_static_call_arg(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        arg: &CalcArg,
        param: &CalcLocal,
    ) -> Result<LoweredCallArg, JitError> {
        let param_ty = &param.ty;
        let zero_i32 = builder.ins().iconst(types::I32, 0);
        let zero_i64 = builder.ins().iconst(types::I64, 0);
        match arg {
            CalcArg::ByVal(arg) => {
                if param.param.as_ref().is_some_and(|info| info.by_ref) {
                    // A computed argument gets a private ByRef cell. Preserve its
                    // runtime type so the callee can coerce property results and
                    // other Variant operands to the parameter type.
                    let operand = self.lower_variant_operand(builder, arg)?;
                    let kind = builder
                        .ins()
                        .iconst(types::I32, i64::from(JIT_CALL_ARG_BYREF_COPY));
                    return Ok(LoweredCallArg {
                        kind,
                        aux: operand.kind,
                        value: operand.value,
                        area: operand.area,
                        index: operand.index,
                    });
                }
                if param.param.as_ref().is_some_and(|info| info.variadic) {
                    let CalcOperand::Use(place) = arg else {
                        return Err(JitError::unsupported(format!(
                            "M4-4 ParamArray support requires a packed dynamic Variant-array carrier for {}, got {arg:?}",
                            param.name
                        )));
                    };
                    let actual = place_ty(self.program, self.func, *place)?;
                    if !is_m4_4_dynamic_variant_array_ty(actual) {
                        return Err(JitError::unsupported(format!(
                            "M4-4 ParamArray support requires a packed dynamic Variant-array carrier for {}, got {actual:?}",
                            param.name
                        )));
                    }
                    let operand = self.lower_variant_operand(builder, arg)?;
                    let kind = builder
                        .ins()
                        .iconst(types::I32, i64::from(JIT_CALL_ARG_BYVAL_VARIANT));
                    return Ok(LoweredCallArg {
                        kind,
                        aux: operand.kind,
                        value: operand.value,
                        area: operand.area,
                        index: operand.index,
                    });
                }
                if is_jit_variant_carrier_ty(param_ty)
                    || (numeric_call_target(param_ty).is_some()
                        && matches!(arg, CalcOperand::Use(place) if place_ty(self.program, self.func, *place)? == &CalcTy::Variant))
                {
                    let operand = self.lower_variant_operand(builder, arg)?;
                    let kind = builder
                        .ins()
                        .iconst(types::I32, i64::from(JIT_CALL_ARG_BYVAL_VARIANT));
                    return Ok(LoweredCallArg {
                        kind,
                        aux: operand.kind,
                        value: operand.value,
                        area: operand.area,
                        index: operand.index,
                    });
                }
                let kind = builder
                    .ins()
                    .iconst(types::I32, i64::from(JIT_CALL_ARG_BYVAL_SCALAR));
                let value =
                    self.lower_static_scalar_call_arg_value(builder, module, param_ty, arg)?;
                Ok(LoweredCallArg {
                    kind,
                    aux: zero_i32,
                    value,
                    area: zero_i32,
                    index: zero_i32,
                })
            }
            CalcArg::ByRef(place) => {
                let actual = place_ty(self.program, self.func, *place)?;
                // A fixed array passed to an array parameter is the same SAFEARRAY* cell; VBA
                // accepts it, and the callee cannot ReDim it (the descriptor is fixed-size).
                let same_array_element = matches!(
                    (actual, param_ty),
                    (CalcTy::Array(given, _), CalcTy::Array(wanted, _)) if given == wanted
                );
                // A typed variable bound to a ByRef Variant parameter becomes a `VT_BYREF`
                // reference when the frame is seeded (`byref_variant_reference`).
                let variant_reference =
                    *param_ty == CalcTy::Variant && actual.is_byref_variant_reference();
                // A class field or an element of an array it holds, and a record field, is passed
                // ByRef through a Variant-carried temp holding the value (written back after the
                // call). The binder has checked its declared type, and the slot is the same.
                let field_copy = matches!(place, CalcPlace::Temp(_)) && *actual == CalcTy::Variant;
                if actual != param_ty && !same_array_element && !variant_reference && !field_copy {
                    return Err(JitError::unsupported(format!(
                        "M4-4 static call subset requires exact ByRef type match, got {actual:?} for {param_ty:?} at {place:?}"
                    )));
                }
                let (area, index) = place_addr(*place);
                let kind = builder
                    .ins()
                    .iconst(types::I32, i64::from(JIT_CALL_ARG_BYREF_ALIAS));
                let area = builder.ins().iconst(types::I32, i64::from(area));
                let index = builder.ins().iconst(types::I32, index as i64);
                Ok(LoweredCallArg {
                    kind,
                    aux: zero_i32,
                    value: zero_i64,
                    area,
                    index,
                })
            }
            CalcArg::Omitted => {
                let kind = builder
                    .ins()
                    .iconst(types::I32, i64::from(JIT_CALL_ARG_OMITTED));
                Ok(LoweredCallArg {
                    kind,
                    aux: zero_i32,
                    value: zero_i64,
                    area: zero_i32,
                    index: zero_i32,
                })
            }
        }
    }

    fn lower_static_call_args(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        callee: &CalcFunc,
        args: &[CalcArg],
    ) -> Result<Vec<LoweredCallArg>, JitError> {
        let mut lowered = Vec::with_capacity(args.len());
        for (index, arg) in args.iter().enumerate() {
            let Some(param) = callee.locals.get(index) else {
                return Err(JitError::Compile(format!(
                    "callee {} has param_count without local {index}",
                    callee.name
                )));
            };
            lowered.push(self.lower_static_call_arg(builder, module, arg, param)?);
        }
        Ok(lowered)
    }

    fn emit_call_arg_descriptors(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &impl Module,
        args: &[LoweredCallArg],
    ) -> Result<Value, JitError> {
        let ptr_ty = module.target_config().pointer_type();
        if args.is_empty() {
            return Ok(builder.ins().iconst(ptr_ty, 0));
        }
        let byte_size = args
            .len()
            .checked_mul(JIT_CALL_ARG_DESC_SIZE as usize)
            .and_then(|size| i32::try_from(size).ok())
            .and_then(|size| u32::try_from(size).ok())
            .ok_or_else(|| JitError::unsupported("M4-4 call descriptor stack is too large"))?;
        let slot = builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            byte_size,
            3,
        ));
        for (index, arg) in args.iter().enumerate() {
            let base = i32::try_from(index)
                .ok()
                .and_then(|index| index.checked_mul(JIT_CALL_ARG_DESC_SIZE as i32))
                .ok_or_else(|| JitError::unsupported("M4-4 call descriptor offset overflow"))?;
            builder.ins().stack_store(arg.kind, slot, base);
            builder
                .ins()
                .stack_store(arg.aux, slot, base + JIT_CALL_ARG_AUX_OFFSET);
            builder
                .ins()
                .stack_store(arg.value, slot, base + JIT_CALL_ARG_VALUE_OFFSET);
            builder
                .ins()
                .stack_store(arg.area, slot, base + JIT_CALL_ARG_AREA_OFFSET);
            builder
                .ins()
                .stack_store(arg.index, slot, base + JIT_CALL_ARG_INDEX_OFFSET);
        }
        Ok(builder.ins().stack_addr(ptr_ty, slot, 0))
    }

    fn emit_call_arg_name_descriptors(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &impl Module,
        names: &[Option<&str>],
    ) -> Result<Value, JitError> {
        let ptr_ty = module.target_config().pointer_type();
        if names.is_empty() {
            return Ok(builder.ins().iconst(ptr_ty, 0));
        }
        let byte_size = names
            .len()
            .checked_mul(JIT_CALL_ARG_NAME_DESC_SIZE as usize)
            .and_then(|size| i32::try_from(size).ok())
            .and_then(|size| u32::try_from(size).ok())
            .ok_or_else(|| JitError::unsupported("M4-8 project call name stack is too large"))?;
        let slot = builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            byte_size,
            3,
        ));
        for (index, name) in names.iter().enumerate() {
            let base = i32::try_from(index)
                .ok()
                .and_then(|index| index.checked_mul(JIT_CALL_ARG_NAME_DESC_SIZE as i32))
                .ok_or_else(|| JitError::unsupported("M4-8 project call name offset overflow"))?;
            let (ptr, len) = if let Some(name) = name {
                let len = i32::try_from(name.len()).map_err(|_| {
                    JitError::unsupported("JIT project call argument name is too long")
                })?;
                (
                    builder.ins().iconst(ptr_ty, name.as_ptr() as i64),
                    builder.ins().iconst(types::I32, i64::from(len)),
                )
            } else {
                (
                    builder.ins().iconst(ptr_ty, 0),
                    builder.ins().iconst(types::I32, -1),
                )
            };
            builder.ins().stack_store(ptr, slot, base);
            builder
                .ins()
                .stack_store(len, slot, base + JIT_CALL_ARG_NAME_LEN_OFFSET);
        }
        Ok(builder.ins().stack_addr(ptr_ty, slot, 0))
    }

    fn lower_call_proc_ref(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: Option<CalcPlace>,
        target: &CalcOperand,
        args: &[calcvba_ir::CalcArg],
    ) -> Result<(), JitError> {
        let CalcOperand::Use(target_place) = target else {
            return Err(JitError::unsupported(format!(
                "M4-4 CallProcRef subset requires a ProcRef place target, got {target:?}"
            )));
        };
        self.ensure_proc_ref_place(*target_place)?;
        let (target_area, target_index) = place_addr(*target_place);
        let target_area = builder.ins().iconst(types::I32, i64::from(target_area));
        let target_index = builder.ins().iconst(types::I32, target_index as i64);
        let target_info = self
            .static_proc_refs
            .get(target_place)
            .copied()
            .unwrap_or(ProcRefStaticTarget::Unknown);
        if let ProcRefStaticTarget::Unique(proc) = target_info {
            let callee = self.program.funcs.get(proc.0).ok_or_else(|| {
                JitError::Compile(format!("proc-ref target {} out of range", proc.0))
            })?;
            self.validate_signature_known_proc_ref_call(callee, dst, args)?;
            let lowered_args = self.lower_static_call_args(builder, module, callee, args)?;
            let args_ptr = self.emit_call_arg_descriptors(builder, module, &lowered_args)?;
            self.lower_expect_proc_ref_target(builder, module, target_area, target_index, proc)?;
            return self.lower_direct_descriptor_static_call(
                builder,
                module,
                proc,
                args.len(),
                args_ptr,
                dst,
            );
        }
        let signature_proc = target_info.signature_proc();
        let expected_proc = target_info.expected_marker()?;
        let expected_proc_value = builder.ins().iconst(types::I32, i64::from(expected_proc));
        let (dst_area, dst_index, dynamic_ret_kind, lowered_args) = if let Some(proc) =
            signature_proc
        {
            let callee = self.program.funcs.get(proc.0).ok_or_else(|| {
                JitError::Compile(format!("proc-ref target {} out of range", proc.0))
            })?;
            self.validate_signature_known_proc_ref_call(callee, dst, args)?;
            let (dst_area, dst_index) = if let Some(dst) = dst {
                let (area, index) = place_addr(dst);
                (
                    builder.ins().iconst(types::I32, i64::from(area)),
                    builder.ins().iconst(types::I32, i64::from(index)),
                )
            } else {
                (
                    builder.ins().iconst(types::I32, -1),
                    builder.ins().iconst(types::I32, -1),
                )
            };
            let lowered_args = self.lower_static_call_args(builder, module, callee, args)?;
            (
                dst_area,
                dst_index,
                builder
                    .ins()
                    .iconst(types::I32, i64::from(JIT_PROC_REF_RET_NONE)),
                lowered_args,
            )
        } else {
            let (dst_area, dst_index, ret_kind) = if let Some(dst) = dst {
                let dst_ty = place_ty(self.program, self.func, dst)?;
                let ret_kind = match dst_ty {
                    CalcTy::Long => {
                        self.ensure_long_place(dst)?;
                        JIT_PROC_REF_RET_LONG
                    }
                    CalcTy::Str => {
                        self.ensure_string_place(dst)?;
                        JIT_PROC_REF_RET_STRING
                    }
                    CalcTy::Variant => {
                        self.ensure_variant_place(dst)?;
                        JIT_PROC_REF_RET_VARIANT
                    }
                    CalcTy::LongLong
                    | CalcTy::Currency
                    | CalcTy::Single
                    | CalcTy::Double
                    | CalcTy::Date
                    | CalcTy::Byte
                    | CalcTy::Integer
                    | CalcTy::Bool => unknown_proc_ref_exact_return_kind(dst_ty).ok_or_else(
                        || {
                            JitError::unsupported(format!(
                                "M4-4 unknown-signature CallProcRef cannot encode exact return kind for {dst_ty:?}"
                            ))
                        },
                    )?,
                    _ => {
                        return Err(JitError::unsupported(format!(
                            "M4-4 unknown-signature CallProcRef returns only Long into exact destinations with arguments, concrete scalar/String no-argument returns into exact destinations, or the current concrete/actual Variant return-to-Variant subset, got {dst_ty:?}"
                        )));
                    }
                };
                let (area, index) = place_addr(dst);
                (
                    builder.ins().iconst(types::I32, i64::from(area)),
                    builder.ins().iconst(types::I32, index as i64),
                    ret_kind,
                )
            } else {
                (
                    builder.ins().iconst(types::I32, -1),
                    builder.ins().iconst(types::I32, -1),
                    JIT_PROC_REF_RET_NONE,
                )
            };
            let (lowered_args, arg_shape) =
                self.lower_unknown_proc_ref_call_args(builder, module, args)?;
            let allowed = args.is_empty()
                || matches!(
                    (ret_kind, arg_shape),
                    (JIT_PROC_REF_RET_LONG, UnknownProcRefArgShape::LongOnly)
                        | (JIT_PROC_REF_RET_NONE, UnknownProcRefArgShape::LongOnly)
                        | (JIT_PROC_REF_RET_VARIANT, UnknownProcRefArgShape::LongOnly)
                        | (
                            JIT_PROC_REF_RET_NONE,
                            UnknownProcRefArgShape::StringByValOnly
                        )
                        | (
                            JIT_PROC_REF_RET_STRING,
                            UnknownProcRefArgShape::StringByValOnly
                        )
                        | (
                            JIT_PROC_REF_RET_VARIANT,
                            UnknownProcRefArgShape::StringByValOnly
                        )
                        | (
                            JIT_PROC_REF_RET_NONE,
                            UnknownProcRefArgShape::VariantByValOnly
                        )
                        | (
                            JIT_PROC_REF_RET_LONG,
                            UnknownProcRefArgShape::VariantByValOnly
                        )
                        | (
                            JIT_PROC_REF_RET_STRING,
                            UnknownProcRefArgShape::VariantByValOnly
                        )
                        | (
                            JIT_PROC_REF_RET_VARIANT,
                            UnknownProcRefArgShape::VariantByValOnly
                        )
                        | (
                            JIT_PROC_REF_RET_NONE,
                            UnknownProcRefArgShape::StringByValCandidate
                        )
                        | (
                            JIT_PROC_REF_RET_STRING,
                            UnknownProcRefArgShape::StringByValCandidate
                        )
                        | (
                            JIT_PROC_REF_RET_VARIANT,
                            UnknownProcRefArgShape::StringByValCandidate
                        )
                        | (
                            JIT_PROC_REF_RET_NONE,
                            UnknownProcRefArgShape::StringCandidate
                        )
                        | (
                            JIT_PROC_REF_RET_STRING,
                            UnknownProcRefArgShape::StringCandidate
                        )
                        | (
                            JIT_PROC_REF_RET_VARIANT,
                            UnknownProcRefArgShape::StringCandidate
                        )
                );
            if !allowed {
                return Err(JitError::unsupported(
                    "M4-4 unknown-signature CallProcRef non-empty fallback supports only Long-only calls or exact String ByVal-only calls with no destination, a matching concrete return, or an actual Variant return to a Variant destination",
                ));
            }
            let dynamic_ret_kind = builder.ins().iconst(types::I32, i64::from(ret_kind));
            (dst_area, dst_index, dynamic_ret_kind, lowered_args)
        };
        let args_ptr = self.emit_call_arg_descriptors(builder, module, &lowered_args)?;
        let argc = i32::try_from(args.len())
            .map_err(|_| JitError::unsupported("M4-4 call argument count is too large"))?;
        let argc = builder.ins().iconst(types::I32, i64::from(argc));
        let callee = self.import(builder, module, self.imports.call_proc_ref_i32);
        let call = builder.ins().call(
            callee,
            &[
                self.run,
                self.state,
                target_area,
                target_index,
                expected_proc_value,
                dynamic_ret_kind,
                argc,
                args_ptr,
                dst_area,
                dst_index,
            ],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn validate_signature_known_proc_ref_call(
        &self,
        callee: &CalcFunc,
        dst: Option<CalcPlace>,
        args: &[calcvba_ir::CalcArg],
    ) -> Result<(), JitError> {
        if let Some(dst) = dst {
            let Some(ret) = callee.return_local else {
                return Err(JitError::unsupported(format!(
                    "CallProcRef destination was requested for Sub {}",
                    callee.name
                )));
            };
            let Some(ret_ty) = callee.locals.get(ret.0).map(|local| &local.ty) else {
                return Err(JitError::Compile(format!(
                    "return local {} out of range in {}",
                    ret.0, callee.name
                )));
            };
            if !is_jit_static_call_ty(ret_ty) {
                return Err(JitError::unsupported(format!(
                    "JIT CallProcRef signature-known path accepts every supported scalar/carrier return in {}, got {ret_ty:?}",
                    callee.name
                )));
            }
            let dst_ty = place_ty(self.program, self.func, dst)?;
            if !is_m4_4_call_return_destination_ty(dst_ty, ret_ty) {
                return Err(JitError::unsupported(format!(
                    "M4-4 CallProcRef signature-known subset requires exact return destination type match or a Variant destination, got {dst_ty:?} for {ret_ty:?}"
                )));
            }
        }
        if args.len() != callee.param_count {
            return Err(JitError::unsupported(format!(
                "CallProcRef argument count {} does not match callee param_count {} for {}",
                args.len(),
                callee.param_count,
                callee.name
            )));
        }
        for (index, arg) in args.iter().enumerate() {
            validate_static_scalar_call_arg(callee, index, arg)?;
        }
        Ok(())
    }

    fn lower_expect_proc_ref_target(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        target_area: Value,
        target_index: Value,
        proc: FuncId,
    ) -> Result<(), JitError> {
        let expected_proc = builder.ins().iconst(types::I32, proc.0 as i64);
        let callee = self.import(builder, module, self.imports.expect_proc_ref_i32);
        let call = builder.ins().call(
            callee,
            &[
                self.run,
                self.state,
                target_area,
                target_index,
                expected_proc,
            ],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn can_lower_direct_noarg_sub_call(
        &self,
        callee: &CalcFunc,
        dst: Option<CalcPlace>,
        args: &[calcvba_ir::CalcArg],
    ) -> bool {
        dst.is_none() && args.is_empty() && callee.param_count == 0 && callee.return_local.is_none()
    }

    fn can_lower_direct_noarg_function_call(
        &self,
        callee: &CalcFunc,
        dst: CalcPlace,
        args: &[calcvba_ir::CalcArg],
    ) -> Result<bool, JitError> {
        if !args.is_empty() || callee.param_count != 0 {
            return Ok(false);
        }
        let Some(ret) = callee.return_local else {
            return Ok(false);
        };
        let Some(ret_ty) = callee.locals.get(ret.0).map(|local| &local.ty) else {
            return Err(JitError::Compile(format!(
                "return local {} out of range in {}",
                ret.0, callee.name
            )));
        };
        if !is_m4_4_call_scalar_ty(ret_ty) {
            return Ok(false);
        }
        let dst_ty = place_ty(self.program, self.func, dst)?;
        Ok(is_m4_4_call_return_destination_ty(dst_ty, ret_ty))
    }

    fn can_lower_direct_ignored_noarg_function_call(
        &self,
        callee: &CalcFunc,
        args: &[calcvba_ir::CalcArg],
    ) -> bool {
        args.is_empty() && callee.param_count == 0 && callee.return_local.is_some()
    }

    fn can_lower_direct_one_i32_sub_call(
        &self,
        callee: &CalcFunc,
        dst: Option<CalcPlace>,
        args: &[calcvba_ir::CalcArg],
    ) -> bool {
        if dst.is_some()
            || args.len() != 1
            || callee.param_count != 1
            || callee.return_local.is_some()
        {
            return false;
        }
        let Some(param) = callee.locals.first() else {
            return false;
        };
        matches!(param.ty, CalcTy::Long)
            && param
                .param
                .as_ref()
                .is_some_and(|info| !info.by_ref && !info.variadic)
            && matches!(
                args.first(),
                Some(CalcArg::ByVal(operand)) if self.can_lower_direct_i32_operand(operand)
            )
    }

    fn can_lower_direct_two_i32_sub_call(
        &self,
        callee: &CalcFunc,
        dst: Option<CalcPlace>,
        args: &[calcvba_ir::CalcArg],
    ) -> bool {
        dst.is_none()
            && callee.return_local.is_none()
            && self.can_lower_direct_i32_byval_args(callee, args, 2)
    }

    fn can_lower_direct_i32_operand(&self, operand: &CalcOperand) -> bool {
        match operand {
            CalcOperand::Const(CalcConst::I32(_) | CalcConst::I16(_) | CalcConst::Bool(_)) => true,
            CalcOperand::Use(place) => self.ensure_i32_numeric_place(*place).is_ok(),
            _ => false,
        }
    }

    fn can_lower_direct_i32_byval_args(
        &self,
        callee: &CalcFunc,
        args: &[calcvba_ir::CalcArg],
        count: usize,
    ) -> bool {
        if args.len() != count || callee.param_count != count {
            return false;
        }
        for (index, arg) in args.iter().enumerate() {
            let Some(param) = callee.locals.get(index) else {
                return false;
            };
            if !matches!(param.ty, CalcTy::Long)
                || !param
                    .param
                    .as_ref()
                    .is_some_and(|info| !info.by_ref && !info.variadic)
                || !matches!(arg, CalcArg::ByVal(operand) if self.can_lower_direct_i32_operand(operand))
            {
                return false;
            }
        }
        true
    }

    fn can_lower_direct_one_i32_byref_arg(
        &self,
        callee: &CalcFunc,
        args: &[calcvba_ir::CalcArg],
    ) -> bool {
        if args.len() != 1 || callee.param_count != 1 {
            return false;
        }
        let Some(param) = callee.locals.first() else {
            return false;
        };
        matches!(param.ty, CalcTy::Long)
            && param
                .param
                .as_ref()
                .is_some_and(|info| info.by_ref && !info.variadic)
            && matches!(
                args.first(),
                Some(CalcArg::ByRef(place)) if self.ensure_long_place(*place).is_ok()
            )
    }

    fn can_lower_direct_one_i32_byref_sub_call(
        &self,
        callee: &CalcFunc,
        dst: Option<CalcPlace>,
        args: &[calcvba_ir::CalcArg],
    ) -> bool {
        dst.is_none()
            && callee.return_local.is_none()
            && self.can_lower_direct_one_i32_byref_arg(callee, args)
    }

    fn can_lower_direct_one_i32_function_call(
        &self,
        callee: &CalcFunc,
        dst: CalcPlace,
        args: &[calcvba_ir::CalcArg],
    ) -> Result<bool, JitError> {
        if args.len() != 1 || callee.param_count != 1 {
            return Ok(false);
        }
        let Some(param) = callee.locals.first() else {
            return Ok(false);
        };
        if !matches!(param.ty, CalcTy::Long)
            || !param
                .param
                .as_ref()
                .is_some_and(|info| !info.by_ref && !info.variadic)
            || !matches!(
                args.first(),
                Some(CalcArg::ByVal(operand)) if self.can_lower_direct_i32_operand(operand)
            )
        {
            return Ok(false);
        }
        let Some(ret) = callee.return_local else {
            return Ok(false);
        };
        let Some(ret_ty) = callee.locals.get(ret.0).map(|local| &local.ty) else {
            return Err(JitError::Compile(format!(
                "return local {} out of range in {}",
                ret.0, callee.name
            )));
        };
        if !is_m4_4_call_scalar_ty(ret_ty) {
            return Ok(false);
        }
        let dst_ty = place_ty(self.program, self.func, dst)?;
        Ok(is_m4_4_call_return_destination_ty(dst_ty, ret_ty))
    }

    fn can_lower_direct_one_i32_byref_function_call(
        &self,
        callee: &CalcFunc,
        dst: CalcPlace,
        args: &[calcvba_ir::CalcArg],
    ) -> Result<bool, JitError> {
        if !self.can_lower_direct_one_i32_byref_arg(callee, args) {
            return Ok(false);
        }
        let Some(ret) = callee.return_local else {
            return Ok(false);
        };
        let Some(ret_ty) = callee.locals.get(ret.0).map(|local| &local.ty) else {
            return Err(JitError::Compile(format!(
                "return local {} out of range in {}",
                ret.0, callee.name
            )));
        };
        if !is_m4_4_call_scalar_ty(ret_ty) {
            return Ok(false);
        }
        let dst_ty = place_ty(self.program, self.func, dst)?;
        Ok(is_m4_4_call_return_destination_ty(dst_ty, ret_ty))
    }

    fn can_lower_direct_two_i32_function_call(
        &self,
        callee: &CalcFunc,
        dst: CalcPlace,
        args: &[calcvba_ir::CalcArg],
    ) -> Result<bool, JitError> {
        if !self.can_lower_direct_i32_byval_args(callee, args, 2) {
            return Ok(false);
        }
        let Some(ret) = callee.return_local else {
            return Ok(false);
        };
        let Some(ret_ty) = callee.locals.get(ret.0).map(|local| &local.ty) else {
            return Err(JitError::Compile(format!(
                "return local {} out of range in {}",
                ret.0, callee.name
            )));
        };
        if !is_m4_4_call_scalar_ty(ret_ty) {
            return Ok(false);
        }
        let dst_ty = place_ty(self.program, self.func, dst)?;
        Ok(is_m4_4_call_return_destination_ty(dst_ty, ret_ty))
    }

    fn can_lower_direct_ignored_one_i32_function_call(
        &self,
        callee: &CalcFunc,
        args: &[calcvba_ir::CalcArg],
    ) -> Result<bool, JitError> {
        if args.len() != 1 || callee.param_count != 1 {
            return Ok(false);
        }
        let Some(param) = callee.locals.first() else {
            return Ok(false);
        };
        if !matches!(param.ty, CalcTy::Long)
            || !param
                .param
                .as_ref()
                .is_some_and(|info| !info.by_ref && !info.variadic)
            || !matches!(
                args.first(),
                Some(CalcArg::ByVal(operand)) if self.can_lower_direct_i32_operand(operand)
            )
        {
            return Ok(false);
        }
        let Some(ret) = callee.return_local else {
            return Ok(false);
        };
        let Some(ret_ty) = callee.locals.get(ret.0).map(|local| &local.ty) else {
            return Err(JitError::Compile(format!(
                "return local {} out of range in {}",
                ret.0, callee.name
            )));
        };
        Ok(is_m4_4_call_scalar_ty(ret_ty))
    }

    fn can_lower_direct_ignored_one_i32_byref_function_call(
        &self,
        callee: &CalcFunc,
        args: &[calcvba_ir::CalcArg],
    ) -> Result<bool, JitError> {
        if !self.can_lower_direct_one_i32_byref_arg(callee, args) {
            return Ok(false);
        }
        let Some(ret) = callee.return_local else {
            return Ok(false);
        };
        let Some(ret_ty) = callee.locals.get(ret.0).map(|local| &local.ty) else {
            return Err(JitError::Compile(format!(
                "return local {} out of range in {}",
                ret.0, callee.name
            )));
        };
        Ok(is_m4_4_call_scalar_ty(ret_ty))
    }

    fn can_lower_direct_ignored_two_i32_function_call(
        &self,
        callee: &CalcFunc,
        args: &[calcvba_ir::CalcArg],
    ) -> Result<bool, JitError> {
        if !self.can_lower_direct_i32_byval_args(callee, args, 2) {
            return Ok(false);
        }
        let Some(ret) = callee.return_local else {
            return Ok(false);
        };
        let Some(ret_ty) = callee.locals.get(ret.0).map(|local| &local.ty) else {
            return Err(JitError::Compile(format!(
                "return local {} out of range in {}",
                ret.0, callee.name
            )));
        };
        Ok(is_m4_4_call_scalar_ty(ret_ty))
    }

    fn lower_direct_noarg_sub_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        proc: FuncId,
    ) -> Result<(), JitError> {
        let Some(callee_id) = self.clif_ids.get(proc.0).copied() else {
            return Err(JitError::Compile(format!(
                "direct call target {} out of range",
                proc.0
            )));
        };
        let proc_value = builder.ins().iconst(types::I32, proc.0 as i64);
        let enter = self.import(builder, module, self.imports.direct_enter_noarg_sub);
        let enter_call = builder
            .ins()
            .call(enter, &[self.run, self.state, proc_value]);
        let enter_status = builder.inst_results(enter_call)[0];
        self.return_if_not_ok(builder, enter_status);

        let callee = self.import(builder, module, callee_id);
        let body_call = builder.ins().call(callee, &[self.run, self.state]);
        let body_status = builder.inst_results(body_call)[0];

        let exit = self.import(builder, module, self.imports.direct_exit_noarg_sub);
        let exit_call = builder
            .ins()
            .call(exit, &[self.run, self.state, body_status]);
        let exit_status = builder.inst_results(exit_call)[0];
        self.return_if_not_ok(builder, exit_status);
        Ok(())
    }

    fn lower_direct_one_i32_sub_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        proc: FuncId,
        args: &[calcvba_ir::CalcArg],
    ) -> Result<(), JitError> {
        let Some(callee_id) = self.clif_ids.get(proc.0).copied() else {
            return Err(JitError::Compile(format!(
                "direct call target {} out of range",
                proc.0
            )));
        };
        let Some(CalcArg::ByVal(arg)) = args.first() else {
            return Err(JitError::Compile(
                "direct one-i32 Sub call was selected without a ByVal arg".to_string(),
            ));
        };
        let arg0 = self.lower_operand_i32(builder, module, arg)?;
        let proc_value = builder.ins().iconst(types::I32, proc.0 as i64);
        let enter = self.import(builder, module, self.imports.direct_enter_one_i32_sub);
        let enter_call = builder
            .ins()
            .call(enter, &[self.run, self.state, proc_value, arg0]);
        let enter_status = builder.inst_results(enter_call)[0];
        self.return_if_not_ok(builder, enter_status);

        let callee = self.import(builder, module, callee_id);
        let body_call = builder.ins().call(callee, &[self.run, self.state]);
        let body_status = builder.inst_results(body_call)[0];

        let exit = self.import(builder, module, self.imports.direct_exit_noarg_sub);
        let exit_call = builder
            .ins()
            .call(exit, &[self.run, self.state, body_status]);
        let exit_status = builder.inst_results(exit_call)[0];
        self.return_if_not_ok(builder, exit_status);
        Ok(())
    }

    fn lower_direct_one_i32_byref_sub_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        proc: FuncId,
        args: &[calcvba_ir::CalcArg],
    ) -> Result<(), JitError> {
        let Some(callee_id) = self.clif_ids.get(proc.0).copied() else {
            return Err(JitError::Compile(format!(
                "direct call target {} out of range",
                proc.0
            )));
        };
        let [CalcArg::ByRef(place)] = args else {
            return Err(JitError::Compile(
                "direct one-i32 ByRef Sub call was selected without one ByRef arg".to_string(),
            ));
        };
        let (arg_area, arg_index) = place_addr(*place);
        let arg_area = builder.ins().iconst(types::I32, i64::from(arg_area));
        let arg_index = builder.ins().iconst(types::I32, arg_index as i64);
        let proc_value = builder.ins().iconst(types::I32, proc.0 as i64);
        let enter = self.import(builder, module, self.imports.direct_enter_one_i32_byref_sub);
        let enter_call = builder.ins().call(
            enter,
            &[self.run, self.state, proc_value, arg_area, arg_index],
        );
        let enter_status = builder.inst_results(enter_call)[0];
        self.return_if_not_ok(builder, enter_status);

        let callee = self.import(builder, module, callee_id);
        let body_call = builder.ins().call(callee, &[self.run, self.state]);
        let body_status = builder.inst_results(body_call)[0];

        let exit = self.import(builder, module, self.imports.direct_exit_noarg_sub);
        let exit_call = builder
            .ins()
            .call(exit, &[self.run, self.state, body_status]);
        let exit_status = builder.inst_results(exit_call)[0];
        self.return_if_not_ok(builder, exit_status);
        Ok(())
    }

    fn lower_direct_two_i32_sub_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        proc: FuncId,
        args: &[calcvba_ir::CalcArg],
    ) -> Result<(), JitError> {
        let Some(callee_id) = self.clif_ids.get(proc.0).copied() else {
            return Err(JitError::Compile(format!(
                "direct call target {} out of range",
                proc.0
            )));
        };
        let [CalcArg::ByVal(arg0), CalcArg::ByVal(arg1)] = args else {
            return Err(JitError::Compile(
                "direct two-i32 Sub call was selected without two ByVal args".to_string(),
            ));
        };
        let arg0 = self.lower_operand_i32(builder, module, arg0)?;
        let arg1 = self.lower_operand_i32(builder, module, arg1)?;
        let proc_value = builder.ins().iconst(types::I32, proc.0 as i64);
        let enter = self.import(builder, module, self.imports.direct_enter_two_i32_sub);
        let enter_call = builder
            .ins()
            .call(enter, &[self.run, self.state, proc_value, arg0, arg1]);
        let enter_status = builder.inst_results(enter_call)[0];
        self.return_if_not_ok(builder, enter_status);

        let callee = self.import(builder, module, callee_id);
        let body_call = builder.ins().call(callee, &[self.run, self.state]);
        let body_status = builder.inst_results(body_call)[0];

        let exit = self.import(builder, module, self.imports.direct_exit_noarg_sub);
        let exit_call = builder
            .ins()
            .call(exit, &[self.run, self.state, body_status]);
        let exit_status = builder.inst_results(exit_call)[0];
        self.return_if_not_ok(builder, exit_status);
        Ok(())
    }

    fn lower_direct_one_i32_function_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        proc: FuncId,
        args: &[calcvba_ir::CalcArg],
        dst: CalcPlace,
    ) -> Result<(), JitError> {
        let Some(callee_id) = self.clif_ids.get(proc.0).copied() else {
            return Err(JitError::Compile(format!(
                "direct call target {} out of range",
                proc.0
            )));
        };
        let Some(CalcArg::ByVal(arg)) = args.first() else {
            return Err(JitError::Compile(
                "direct one-i32 Function call was selected without a ByVal arg".to_string(),
            ));
        };
        let arg0 = self.lower_operand_i32(builder, module, arg)?;
        let proc_value = builder.ins().iconst(types::I32, proc.0 as i64);
        let enter = self.import(builder, module, self.imports.direct_enter_one_i32_func);
        let enter_call = builder
            .ins()
            .call(enter, &[self.run, self.state, proc_value, arg0]);
        let enter_status = builder.inst_results(enter_call)[0];
        self.return_if_not_ok(builder, enter_status);

        let callee = self.import(builder, module, callee_id);
        let body_call = builder.ins().call(callee, &[self.run, self.state]);
        let body_status = builder.inst_results(body_call)[0];

        let (dst_area, dst_index) = place_addr(dst);
        let dst_area = builder.ins().iconst(types::I32, i64::from(dst_area));
        let dst_index = builder.ins().iconst(types::I32, dst_index as i64);
        let exit = self.import(builder, module, self.imports.direct_exit_noarg_func);
        let exit_call = builder.ins().call(
            exit,
            &[
                self.run,
                self.state,
                proc_value,
                body_status,
                dst_area,
                dst_index,
            ],
        );
        let exit_status = builder.inst_results(exit_call)[0];
        self.return_if_not_ok(builder, exit_status);
        Ok(())
    }

    fn lower_direct_one_i32_byref_function_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        proc: FuncId,
        args: &[calcvba_ir::CalcArg],
        dst: CalcPlace,
    ) -> Result<(), JitError> {
        let Some(callee_id) = self.clif_ids.get(proc.0).copied() else {
            return Err(JitError::Compile(format!(
                "direct call target {} out of range",
                proc.0
            )));
        };
        let [CalcArg::ByRef(place)] = args else {
            return Err(JitError::Compile(
                "direct one-i32 ByRef Function call was selected without one ByRef arg".to_string(),
            ));
        };
        let (arg_area, arg_index) = place_addr(*place);
        let arg_area = builder.ins().iconst(types::I32, i64::from(arg_area));
        let arg_index = builder.ins().iconst(types::I32, arg_index as i64);
        let proc_value = builder.ins().iconst(types::I32, proc.0 as i64);
        let enter = self.import(
            builder,
            module,
            self.imports.direct_enter_one_i32_byref_func,
        );
        let enter_call = builder.ins().call(
            enter,
            &[self.run, self.state, proc_value, arg_area, arg_index],
        );
        let enter_status = builder.inst_results(enter_call)[0];
        self.return_if_not_ok(builder, enter_status);

        let callee = self.import(builder, module, callee_id);
        let body_call = builder.ins().call(callee, &[self.run, self.state]);
        let body_status = builder.inst_results(body_call)[0];

        let (dst_area, dst_index) = place_addr(dst);
        let dst_area = builder.ins().iconst(types::I32, i64::from(dst_area));
        let dst_index = builder.ins().iconst(types::I32, dst_index as i64);
        let exit = self.import(builder, module, self.imports.direct_exit_noarg_func);
        let exit_call = builder.ins().call(
            exit,
            &[
                self.run,
                self.state,
                proc_value,
                body_status,
                dst_area,
                dst_index,
            ],
        );
        let exit_status = builder.inst_results(exit_call)[0];
        self.return_if_not_ok(builder, exit_status);
        Ok(())
    }

    fn lower_direct_two_i32_function_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        proc: FuncId,
        args: &[calcvba_ir::CalcArg],
        dst: CalcPlace,
    ) -> Result<(), JitError> {
        let Some(callee_id) = self.clif_ids.get(proc.0).copied() else {
            return Err(JitError::Compile(format!(
                "direct call target {} out of range",
                proc.0
            )));
        };
        let [CalcArg::ByVal(arg0), CalcArg::ByVal(arg1)] = args else {
            return Err(JitError::Compile(
                "direct two-i32 Function call was selected without two ByVal args".to_string(),
            ));
        };
        let arg0 = self.lower_operand_i32(builder, module, arg0)?;
        let arg1 = self.lower_operand_i32(builder, module, arg1)?;
        let proc_value = builder.ins().iconst(types::I32, proc.0 as i64);
        let enter = self.import(builder, module, self.imports.direct_enter_two_i32_func);
        let enter_call = builder
            .ins()
            .call(enter, &[self.run, self.state, proc_value, arg0, arg1]);
        let enter_status = builder.inst_results(enter_call)[0];
        self.return_if_not_ok(builder, enter_status);

        let callee = self.import(builder, module, callee_id);
        let body_call = builder.ins().call(callee, &[self.run, self.state]);
        let body_status = builder.inst_results(body_call)[0];

        let (dst_area, dst_index) = place_addr(dst);
        let dst_area = builder.ins().iconst(types::I32, i64::from(dst_area));
        let dst_index = builder.ins().iconst(types::I32, dst_index as i64);
        let exit = self.import(builder, module, self.imports.direct_exit_noarg_func);
        let exit_call = builder.ins().call(
            exit,
            &[
                self.run,
                self.state,
                proc_value,
                body_status,
                dst_area,
                dst_index,
            ],
        );
        let exit_status = builder.inst_results(exit_call)[0];
        self.return_if_not_ok(builder, exit_status);
        Ok(())
    }

    fn lower_direct_ignored_noarg_function_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        proc: FuncId,
    ) -> Result<(), JitError> {
        let Some(callee_id) = self.clif_ids.get(proc.0).copied() else {
            return Err(JitError::Compile(format!(
                "direct call target {} out of range",
                proc.0
            )));
        };
        let proc_value = builder.ins().iconst(types::I32, proc.0 as i64);
        let enter = self.import(builder, module, self.imports.direct_enter_noarg_func);
        let enter_call = builder
            .ins()
            .call(enter, &[self.run, self.state, proc_value]);
        let enter_status = builder.inst_results(enter_call)[0];
        self.return_if_not_ok(builder, enter_status);

        let callee = self.import(builder, module, callee_id);
        let body_call = builder.ins().call(callee, &[self.run, self.state]);
        let body_status = builder.inst_results(body_call)[0];

        let exit = self.import(builder, module, self.imports.direct_exit_noarg_sub);
        let exit_call = builder
            .ins()
            .call(exit, &[self.run, self.state, body_status]);
        let exit_status = builder.inst_results(exit_call)[0];
        self.return_if_not_ok(builder, exit_status);
        Ok(())
    }

    fn lower_direct_ignored_one_i32_function_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        proc: FuncId,
        args: &[calcvba_ir::CalcArg],
    ) -> Result<(), JitError> {
        let Some(callee_id) = self.clif_ids.get(proc.0).copied() else {
            return Err(JitError::Compile(format!(
                "direct call target {} out of range",
                proc.0
            )));
        };
        let Some(CalcArg::ByVal(arg)) = args.first() else {
            return Err(JitError::Compile(
                "direct ignored one-i32 Function call was selected without a ByVal arg".to_string(),
            ));
        };
        let arg0 = self.lower_operand_i32(builder, module, arg)?;
        let proc_value = builder.ins().iconst(types::I32, proc.0 as i64);
        let enter = self.import(builder, module, self.imports.direct_enter_one_i32_func);
        let enter_call = builder
            .ins()
            .call(enter, &[self.run, self.state, proc_value, arg0]);
        let enter_status = builder.inst_results(enter_call)[0];
        self.return_if_not_ok(builder, enter_status);

        let callee = self.import(builder, module, callee_id);
        let body_call = builder.ins().call(callee, &[self.run, self.state]);
        let body_status = builder.inst_results(body_call)[0];

        let exit = self.import(builder, module, self.imports.direct_exit_noarg_sub);
        let exit_call = builder
            .ins()
            .call(exit, &[self.run, self.state, body_status]);
        let exit_status = builder.inst_results(exit_call)[0];
        self.return_if_not_ok(builder, exit_status);
        Ok(())
    }

    fn lower_direct_ignored_one_i32_byref_function_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        proc: FuncId,
        args: &[calcvba_ir::CalcArg],
    ) -> Result<(), JitError> {
        let Some(callee_id) = self.clif_ids.get(proc.0).copied() else {
            return Err(JitError::Compile(format!(
                "direct call target {} out of range",
                proc.0
            )));
        };
        let [CalcArg::ByRef(place)] = args else {
            return Err(JitError::Compile(
                "direct ignored one-i32 ByRef Function call was selected without one ByRef arg"
                    .to_string(),
            ));
        };
        let (arg_area, arg_index) = place_addr(*place);
        let arg_area = builder.ins().iconst(types::I32, i64::from(arg_area));
        let arg_index = builder.ins().iconst(types::I32, arg_index as i64);
        let proc_value = builder.ins().iconst(types::I32, proc.0 as i64);
        let enter = self.import(
            builder,
            module,
            self.imports.direct_enter_one_i32_byref_func,
        );
        let enter_call = builder.ins().call(
            enter,
            &[self.run, self.state, proc_value, arg_area, arg_index],
        );
        let enter_status = builder.inst_results(enter_call)[0];
        self.return_if_not_ok(builder, enter_status);

        let callee = self.import(builder, module, callee_id);
        let body_call = builder.ins().call(callee, &[self.run, self.state]);
        let body_status = builder.inst_results(body_call)[0];

        let exit = self.import(builder, module, self.imports.direct_exit_noarg_sub);
        let exit_call = builder
            .ins()
            .call(exit, &[self.run, self.state, body_status]);
        let exit_status = builder.inst_results(exit_call)[0];
        self.return_if_not_ok(builder, exit_status);
        Ok(())
    }

    fn lower_direct_ignored_two_i32_function_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        proc: FuncId,
        args: &[calcvba_ir::CalcArg],
    ) -> Result<(), JitError> {
        let Some(callee_id) = self.clif_ids.get(proc.0).copied() else {
            return Err(JitError::Compile(format!(
                "direct call target {} out of range",
                proc.0
            )));
        };
        let [CalcArg::ByVal(arg0), CalcArg::ByVal(arg1)] = args else {
            return Err(JitError::Compile(
                "direct ignored two-i32 Function call was selected without two ByVal args"
                    .to_string(),
            ));
        };
        let arg0 = self.lower_operand_i32(builder, module, arg0)?;
        let arg1 = self.lower_operand_i32(builder, module, arg1)?;
        let proc_value = builder.ins().iconst(types::I32, proc.0 as i64);
        let enter = self.import(builder, module, self.imports.direct_enter_two_i32_func);
        let enter_call = builder
            .ins()
            .call(enter, &[self.run, self.state, proc_value, arg0, arg1]);
        let enter_status = builder.inst_results(enter_call)[0];
        self.return_if_not_ok(builder, enter_status);

        let callee = self.import(builder, module, callee_id);
        let body_call = builder.ins().call(callee, &[self.run, self.state]);
        let body_status = builder.inst_results(body_call)[0];

        let exit = self.import(builder, module, self.imports.direct_exit_noarg_sub);
        let exit_call = builder
            .ins()
            .call(exit, &[self.run, self.state, body_status]);
        let exit_status = builder.inst_results(exit_call)[0];
        self.return_if_not_ok(builder, exit_status);
        Ok(())
    }

    fn lower_direct_noarg_function_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        proc: FuncId,
        dst: CalcPlace,
    ) -> Result<(), JitError> {
        let Some(callee_id) = self.clif_ids.get(proc.0).copied() else {
            return Err(JitError::Compile(format!(
                "direct call target {} out of range",
                proc.0
            )));
        };
        let proc_value = builder.ins().iconst(types::I32, proc.0 as i64);
        let enter = self.import(builder, module, self.imports.direct_enter_noarg_func);
        let enter_call = builder
            .ins()
            .call(enter, &[self.run, self.state, proc_value]);
        let enter_status = builder.inst_results(enter_call)[0];
        self.return_if_not_ok(builder, enter_status);

        let callee = self.import(builder, module, callee_id);
        let body_call = builder.ins().call(callee, &[self.run, self.state]);
        let body_status = builder.inst_results(body_call)[0];

        let (dst_area, dst_index) = place_addr(dst);
        let dst_area = builder.ins().iconst(types::I32, i64::from(dst_area));
        let dst_index = builder.ins().iconst(types::I32, dst_index as i64);
        let exit = self.import(builder, module, self.imports.direct_exit_noarg_func);
        let exit_call = builder.ins().call(
            exit,
            &[
                self.run,
                self.state,
                proc_value,
                body_status,
                dst_area,
                dst_index,
            ],
        );
        let exit_status = builder.inst_results(exit_call)[0];
        self.return_if_not_ok(builder, exit_status);
        Ok(())
    }

    fn lower_direct_descriptor_static_call(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        proc: FuncId,
        args_len: usize,
        args_ptr: Value,
        dst: Option<CalcPlace>,
    ) -> Result<(), JitError> {
        let Some(callee_id) = self.clif_ids.get(proc.0).copied() else {
            return Err(JitError::Compile(format!(
                "direct call target {} out of range",
                proc.0
            )));
        };
        let proc_value = builder.ins().iconst(types::I32, proc.0 as i64);
        let argc = i32::try_from(args_len)
            .map_err(|_| JitError::unsupported("M4-4 call argument count is too large"))?;
        let argc = builder.ins().iconst(types::I32, i64::from(argc));
        let enter = self.import(builder, module, self.imports.direct_enter_proc_i32);
        let enter_call = builder
            .ins()
            .call(enter, &[self.run, self.state, proc_value, argc, args_ptr]);
        let enter_status = builder.inst_results(enter_call)[0];
        self.return_if_not_ok(builder, enter_status);

        let callee = self.import(builder, module, callee_id);
        let body_call = builder.ins().call(callee, &[self.run, self.state]);
        let body_status = builder.inst_results(body_call)[0];

        if let Some(dst) = dst {
            let (dst_area, dst_index) = place_addr(dst);
            let dst_area = builder.ins().iconst(types::I32, i64::from(dst_area));
            let dst_index = builder.ins().iconst(types::I32, dst_index as i64);
            let exit = self.import(builder, module, self.imports.direct_exit_noarg_func);
            let exit_call = builder.ins().call(
                exit,
                &[
                    self.run,
                    self.state,
                    proc_value,
                    body_status,
                    dst_area,
                    dst_index,
                ],
            );
            let exit_status = builder.inst_results(exit_call)[0];
            self.return_if_not_ok(builder, exit_status);
        } else {
            let exit = self.import(builder, module, self.imports.direct_exit_noarg_sub);
            let exit_call = builder
                .ins()
                .call(exit, &[self.run, self.state, body_status]);
            let exit_status = builder.inst_results(exit_call)[0];
            self.return_if_not_ok(builder, exit_status);
        }
        Ok(())
    }

    fn ensure_call_object_arguments(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        args: &[CalcCallArg],
    ) -> Result<(), JitError> {
        let places = args.iter().filter_map(|argument| match argument {
            CalcCallArg::ByRef(place)
            | CalcCallArg::Operand(CalcOperand::Use(place))
            | CalcCallArg::ByValOverride(CalcOperand::Use(place))
            | CalcCallArg::Named {
                value: CalcOperand::Use(place),
                ..
            } => Some(*place),
            _ => None,
        });
        self.ensure_object_places(builder, module, places)
    }
    fn ensure_object_places(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        places: impl IntoIterator<Item = CalcPlace>,
    ) -> Result<(), JitError> {
        for place in places {
            if !matches!(place_ty(self.program, self.func, place)?, CalcTy::Object(_)) {
                continue;
            }
            // Only As New storage and possible caller aliases need activation
            // before argument descriptors are read. Ordinary object arguments
            // do not need an extra owning copy into their existing slot.
            let caller_alias = matches!(place,CalcPlace::Local(id) if self.func.locals[id.0].param.as_ref().is_some_and(|parameter|parameter.by_ref));
            let global = matches!(place, CalcPlace::Global(_));
            let local_binding=self.func.blocks.iter().flat_map(|block|&block.instrs).any(|instruction|matches!(instruction,CalcInst::AsNew {place:registered,..} if *registered==place));
            if !(caller_alias || global || local_binding) {
                continue;
            }
            let operand = self.lower_variant_operand(builder, &CalcOperand::Use(place))?;
            let pointer = self.emit_variant_operand_descriptors(builder, module, &[operand])?;
            let (area, index) = place_addr(place);
            let area = builder.ins().iconst(types::I32, i64::from(area));
            let index = builder.ins().iconst(types::I32, index as i64);
            let callee = self.import(builder, module, self.imports.store_variant);
            let call = builder
                .ins()
                .call(callee, &[self.state, self.run, pointer, area, index]);
            let status = builder.inst_results(call)[0];
            self.return_if_not_ok(builder, status);
        }
        Ok(())
    }

    fn lower_call_proc(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: Option<CalcPlace>,
        proc: FuncId,
        args: &[calcvba_ir::CalcArg],
    ) -> Result<(), JitError> {
        self.ensure_object_places(
            builder,
            module,
            args.iter().filter_map(|arg| match arg {
                calcvba_ir::CalcArg::ByVal(CalcOperand::Use(place))
                | calcvba_ir::CalcArg::ByRef(place) => Some(*place),
                _ => None,
            }),
        )?;
        let callee = self
            .program
            .funcs
            .get(proc.0)
            .ok_or_else(|| JitError::Compile(format!("call target {} out of range", proc.0)))?;
        if self.can_lower_direct_noarg_sub_call(callee, dst, args) {
            return self.lower_direct_noarg_sub_call(builder, module, proc);
        }
        if self.can_lower_direct_one_i32_sub_call(callee, dst, args) {
            return self.lower_direct_one_i32_sub_call(builder, module, proc, args);
        }
        if self.can_lower_direct_one_i32_byref_sub_call(callee, dst, args) {
            return self.lower_direct_one_i32_byref_sub_call(builder, module, proc, args);
        }
        if self.can_lower_direct_two_i32_sub_call(callee, dst, args) {
            return self.lower_direct_two_i32_sub_call(builder, module, proc, args);
        }
        if dst.is_none() && self.can_lower_direct_ignored_noarg_function_call(callee, args) {
            return self.lower_direct_ignored_noarg_function_call(builder, module, proc);
        }
        if dst.is_none() && self.can_lower_direct_ignored_one_i32_function_call(callee, args)? {
            return self.lower_direct_ignored_one_i32_function_call(builder, module, proc, args);
        }
        if dst.is_none()
            && self.can_lower_direct_ignored_one_i32_byref_function_call(callee, args)?
        {
            return self
                .lower_direct_ignored_one_i32_byref_function_call(builder, module, proc, args);
        }
        if dst.is_none() && self.can_lower_direct_ignored_two_i32_function_call(callee, args)? {
            return self.lower_direct_ignored_two_i32_function_call(builder, module, proc, args);
        }
        if let Some(dst) = dst
            && self.can_lower_direct_noarg_function_call(callee, dst, args)?
        {
            return self.lower_direct_noarg_function_call(builder, module, proc, dst);
        }
        if let Some(dst) = dst
            && self.can_lower_direct_one_i32_function_call(callee, dst, args)?
        {
            return self.lower_direct_one_i32_function_call(builder, module, proc, args, dst);
        }
        if let Some(dst) = dst
            && self.can_lower_direct_one_i32_byref_function_call(callee, dst, args)?
        {
            return self.lower_direct_one_i32_byref_function_call(builder, module, proc, args, dst);
        }
        if let Some(dst) = dst
            && self.can_lower_direct_two_i32_function_call(callee, dst, args)?
        {
            return self.lower_direct_two_i32_function_call(builder, module, proc, args, dst);
        }
        if let Some(dst) = dst {
            let Some(ret) = callee.return_local else {
                return Err(JitError::unsupported(format!(
                    "call destination was requested for Sub {}",
                    callee.name
                )));
            };
            let Some(ret_ty) = callee.locals.get(ret.0).map(|local| &local.ty) else {
                return Err(JitError::Compile(format!(
                    "return local {} out of range in {}",
                    ret.0, callee.name
                )));
            };
            if !is_jit_static_call_ty(ret_ty) {
                return Err(JitError::unsupported(format!(
                    "JIT static call path accepts every supported scalar/carrier return in {}, got {ret_ty:?}",
                    callee.name
                )));
            }
            let dst_ty = place_ty(self.program, self.func, dst)?;
            if !is_m4_4_call_return_destination_ty(dst_ty, ret_ty) {
                return Err(JitError::unsupported(format!(
                    "M4-4 static call subset requires exact return destination type match or a Variant destination, got {dst_ty:?} for {ret_ty:?}"
                )));
            }
        }
        if args.len() != callee.param_count {
            return Err(JitError::unsupported(format!(
                "call argument count {} does not match callee param_count {} for {}",
                args.len(),
                callee.param_count,
                callee.name
            )));
        }
        for (index, arg) in args.iter().enumerate() {
            validate_static_scalar_call_arg(callee, index, arg)?;
        }
        let lowered_args = self.lower_static_call_args(builder, module, callee, args)?;
        let args_ptr = self.emit_call_arg_descriptors(builder, module, &lowered_args)?;

        self.lower_direct_descriptor_static_call(builder, module, proc, args.len(), args_ptr, dst)
    }

    fn lower_call_extern(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: Option<CalcPlace>,
        import: calcvba_ir::ImportId,
        args: &[calcvba_ir::CalcArg],
    ) -> Result<(), JitError> {
        if let Some((target_program, target_proc)) =
            resolve_cross_project_proc_import(self.programs, self.program, import)?
        {
            return self.lower_cross_project_call_extern(
                builder,
                module,
                dst,
                target_program,
                target_proc,
                args,
            );
        }
        let (native_id, native_impl, string_typed_alias) =
            resolve_vba_library_import(self.program, import)?;
        if native_impl == NativeImplId::TypeName
            && let Some(dst) = dst
            && let [CalcArg::ByVal(object)] = args
            && self.should_route_project_type_name(object)?
        {
            return self.emit_project_type_name_to_slot(builder, module, dst, object);
        }
        self.validate_call_extern_library_shape(dst, args, native_impl)?;
        if let Some(dst) = dst {
            let dst_ty = place_ty(self.program, self.func, dst)?;
            if !is_m4_4_call_extern_destination_ty(dst_ty) {
                return Err(JitError::unsupported(format!(
                    "M4-4 CallExtern library subset lowers only scalar/Variant destinations, got {dst_ty:?}"
                )));
            }
        }
        let lowered_args = self.lower_extern_args(builder, args)?;
        let args_ptr = self.emit_variant_operand_descriptors(builder, module, &lowered_args)?;
        let argc = i32::try_from(args.len())
            .map_err(|_| JitError::unsupported("M4-4 CallExtern argument count is too large"))?;
        let (dst_area, dst_index) = if let Some(dst) = dst {
            let (area, index) = place_addr(dst);
            (
                builder.ins().iconst(types::I32, i64::from(area)),
                builder.ins().iconst(types::I32, i64::from(index)),
            )
        } else {
            (
                builder.ins().iconst(types::I32, -1),
                builder.ins().iconst(types::I32, -1),
            )
        };
        let native_id = builder.ins().iconst(types::I32, i64::from(native_id));
        let mut library_flags = if string_typed_alias {
            JIT_LIBRARY_STRING_ALIAS
        } else {
            0
        };
        if native_impl == NativeImplId::StrConv {
            library_flags |= JIT_LIBRARY_PUBLIC_STRCONV;
        }
        let library_flags = builder.ins().iconst(types::I32, i64::from(library_flags));
        let argc = builder.ins().iconst(types::I32, i64::from(argc));
        let callee = self.import(builder, module, self.imports.lib_invoke_slot);
        let call = builder.ins().call(
            callee,
            &[
                self.state,
                self.run,
                native_id,
                library_flags,
                args_ptr,
                argc,
                dst_area,
                dst_index,
            ],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn lower_cross_project_call_extern(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: Option<CalcPlace>,
        target_program: usize,
        target_proc: FuncId,
        args: &[calcvba_ir::CalcArg],
    ) -> Result<(), JitError> {
        let callee = self
            .programs
            .get(target_program)
            .and_then(|program| program.funcs.get(target_proc.0))
            .ok_or_else(|| {
                JitError::Compile(format!(
                    "cross-project CallExtern target {}:{} out of range",
                    target_program, target_proc.0
                ))
            })?;
        if let Some(dst) = dst {
            let Some(ret) = callee.return_local else {
                return Err(JitError::unsupported(format!(
                    "cross-project CallExtern destination was requested for Sub {}",
                    callee.name
                )));
            };
            let Some(ret_ty) = callee.locals.get(ret.0).map(|local| &local.ty) else {
                return Err(JitError::Compile(format!(
                    "return local {} out of range in {}",
                    ret.0, callee.name
                )));
            };
            if !is_jit_static_call_ty(ret_ty) {
                return Err(JitError::unsupported(format!(
                    "JIT cross-project CallExtern accepts supported scalar/carrier returns in {}, got {ret_ty:?}",
                    callee.name
                )));
            }
            let dst_ty = place_ty(self.program, self.func, dst)?;
            if !is_m4_4_call_return_destination_ty(dst_ty, ret_ty) {
                return Err(JitError::unsupported(format!(
                    "M4-4 cross-project CallExtern requires exact return destination type match or a Variant destination, got {dst_ty:?} for {ret_ty:?}"
                )));
            }
        }
        if args.len() > callee.param_count {
            return Err(JitError::unsupported(format!(
                "cross-project CallExtern argument count {} does not match callee param_count {} for {}",
                args.len(),
                callee.param_count,
                callee.name
            )));
        }
        // The binder can trim trailing Missing markers on imported calls.
        // Retain one checked native descriptor per formal parameter, including
        // private omitted ByRef Variant cells.
        let mut prepared_args = args.to_vec();
        prepared_args.resize(callee.param_count, CalcArg::Omitted);
        let args = prepared_args.as_slice();
        for (index, arg) in args.iter().enumerate() {
            validate_static_scalar_call_arg(callee, index, arg)?;
        }
        let lowered_args = self.lower_static_call_args(builder, module, callee, args)?;
        let args_ptr = self.emit_call_arg_descriptors(builder, module, &lowered_args)?;
        let argc = i32::try_from(args.len()).map_err(|_| {
            JitError::unsupported("M4-4 cross-project CallExtern argument count is too large")
        })?;
        let target_program = i32::try_from(target_program)
            .map_err(|_| JitError::unsupported("JIT target program index is too large"))?;
        let target_proc = i32::try_from(target_proc.0)
            .map_err(|_| JitError::unsupported("JIT target proc index is too large"))?;
        let target_program = builder.ins().iconst(types::I32, i64::from(target_program));
        let target_proc = builder.ins().iconst(types::I32, i64::from(target_proc));
        let argc = builder.ins().iconst(types::I32, i64::from(argc));
        let (dst_area, dst_index) = if let Some(dst) = dst {
            let (area, index) = place_addr(dst);
            (
                builder.ins().iconst(types::I32, i64::from(area)),
                builder.ins().iconst(types::I32, i64::from(index)),
            )
        } else {
            (
                builder.ins().iconst(types::I32, -1),
                builder.ins().iconst(types::I32, -1),
            )
        };
        let callee = self.import(builder, module, self.imports.call_extern_proc_i32);
        let call = builder.ins().call(
            callee,
            &[
                self.run,
                self.state,
                target_program,
                target_proc,
                argc,
                args_ptr,
                dst_area,
                dst_index,
            ],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn lower_call_native(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: Option<CalcPlace>,
        callee: &CalcNativeCallee,
        args: &[CalcCallArg],
    ) -> Result<(), JitError> {
        match callee {
            CalcNativeCallee::Builtin(native_impl) => {
                self.lower_call_native_builtin(builder, module, dst, *native_impl, args)
            }
            CalcNativeCallee::Declare { descriptor_id } => {
                self.lower_call_native_declare(builder, module, dst, *descriptor_id, args)
            }
        }
    }

    fn lower_call_native_builtin(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: Option<CalcPlace>,
        native_impl: NativeImplId,
        args: &[CalcCallArg],
    ) -> Result<(), JitError> {
        self.ensure_call_object_arguments(builder, module, args)?;
        if native_impl == NativeImplId::TypeName
            && let Some(dst) = dst
            && let [CalcCallArg::Operand(object)] = args
            && self.should_route_project_type_name(object)?
        {
            return self.emit_project_type_name_to_slot(builder, module, dst, object);
        }
        self.validate_call_native_builtin_shape(dst, args, native_impl)?;
        if let Some(dst) = dst {
            let dst_ty = place_ty(self.program, self.func, dst)?;
            if !is_m4_4_call_extern_destination_ty(dst_ty) {
                return Err(JitError::unsupported(format!(
                    "M4-4 CallNative built-in subset lowers only scalar/String/Variant destinations, got {dst_ty:?}"
                )));
            }
        }
        let lowered_args = self.lower_call_native_args(builder, args)?;
        let args_ptr = self.emit_variant_operand_descriptors(builder, module, &lowered_args)?;
        let argc = i32::try_from(args.len())
            .map_err(|_| JitError::unsupported("M4-4 CallNative argument count is too large"))?;
        let (dst_area, dst_index) = if let Some(dst) = dst {
            let (area, index) = place_addr(dst);
            (
                builder.ins().iconst(types::I32, i64::from(area)),
                builder.ins().iconst(types::I32, i64::from(index)),
            )
        } else {
            (
                builder.ins().iconst(types::I32, -1),
                builder.ins().iconst(types::I32, -1),
            )
        };
        let native_id = builder
            .ins()
            .iconst(types::I32, i64::from(native_impl_index(native_impl)?));
        let string_typed_alias = builder.ins().iconst(types::I32, 0);
        let argc = builder.ins().iconst(types::I32, i64::from(argc));
        let callee = self.import(builder, module, self.imports.lib_invoke_slot);
        let call = builder.ins().call(
            callee,
            &[
                self.state,
                self.run,
                native_id,
                string_typed_alias,
                args_ptr,
                argc,
                dst_area,
                dst_index,
            ],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn lower_call_native_declare(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        dst: Option<CalcPlace>,
        descriptor_id: u32,
        args: &[CalcCallArg],
    ) -> Result<(), JitError> {
        // Every platform lowers the call; the runtime helper verifies the plan and the host
        // dynlink policy decides at run time (off Windows or x64 it raises, as the interpreter does).
        if let Some(dst) = dst {
            self.ensure_variant_carrier_place(dst)?;
        }
        let (lowered_args, _arg_names) = self.lower_project_call_args(builder, args)?;
        let args_ptr = self.emit_call_arg_descriptors(builder, module, &lowered_args)?;
        let argc = i32::try_from(args.len())
            .map_err(|_| JitError::unsupported("JIT Declare argument count is too large"))?;
        let argc = builder.ins().iconst(types::I32, i64::from(argc));
        let descriptor_id = builder.ins().iconst(types::I32, i64::from(descriptor_id));
        let (dst_area, dst_index) = if let Some(dst) = dst {
            let (area, index) = place_addr(dst);
            (
                builder.ins().iconst(types::I32, i64::from(area)),
                builder.ins().iconst(types::I32, index as i64),
            )
        } else {
            (
                builder.ins().iconst(types::I32, -1),
                builder.ins().iconst(types::I32, -1),
            )
        };
        let callee = self.import(builder, module, self.imports.declare_call_slot);
        let call = builder.ins().call(
            callee,
            &[
                self.state,
                self.run,
                descriptor_id,
                argc,
                args_ptr,
                dst_area,
                dst_index,
            ],
        );
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    /// The library ABI passes every argument as a Variant and the library body applies VBA's
    /// arity, coercion and Null rules, so a pure library built-in with a Variant destination
    /// is admitted in any shape the typed shape checks below do not name.
    fn validate_call_extern_library_shape(
        &self,
        dst: Option<CalcPlace>,
        args: &[calcvba_ir::CalcArg],
        native_impl: NativeImplId,
    ) -> Result<(), JitError> {
        use calcvba_bundle::native::LibraryModule as M;
        match self.validate_call_extern_library_shape_typed(dst, args, native_impl) {
            Ok(()) => Ok(()),
            Err(error) => {
                let pure_module = matches!(
                    native_impl.module(),
                    M::Strings
                        | M::Math
                        | M::DateTime
                        | M::Conversion
                        | M::Financial
                        | M::Information
                );
                let variant_destination = match dst {
                    None => true,
                    Some(dst) => {
                        matches!(place_ty(self.program, self.func, dst), Ok(CalcTy::Variant))
                    }
                };
                // A record argument has no Variant form the native library ABI can carry (the
                // typed checks name the record shapes they lower); keep their refusal.
                let record_argument = args.iter().any(|arg| match arg {
                    calcvba_ir::CalcArg::ByRef(place)
                    | calcvba_ir::CalcArg::ByVal(CalcOperand::Use(place)) => matches!(
                        place_ty(self.program, self.func, *place),
                        Ok(CalcTy::Record(_))
                    ),
                    _ => false,
                });
                if pure_module && variant_destination && !record_argument {
                    Ok(())
                } else {
                    Err(error)
                }
            }
        }
    }

    fn validate_call_extern_library_shape_typed(
        &self,
        dst: Option<CalcPlace>,
        args: &[calcvba_ir::CalcArg],
        native_impl: NativeImplId,
    ) -> Result<(), JitError> {
        // File expressions and parser-bound file statements use the existing
        // Variant library ABI, including zero-argument FreeFile. The runtime
        // library performs its normal arity/coercion and host-policy checks.
        // Host-sensitive Interaction built-ins (Shell, Environ, Dir, ...) take the same path: the
        // runtime library applies the host policy and the argument checks.
        if matches!(
            native_impl.module(),
            calcvba_bundle::native::LibraryModule::FileIo
                | calcvba_bundle::native::LibraryModule::Interaction
        ) {
            return Ok(());
        }
        // The clock built-ins take no argument; the runtime library reads the host clock.
        if args.is_empty()
            && matches!(
                native_impl,
                NativeImplId::Now
                    | NativeImplId::DateNow
                    | NativeImplId::TimeNow
                    | NativeImplId::DateNowText
                    | NativeImplId::TimeNowText
                    | NativeImplId::Timer
            )
        {
            return Ok(());
        }
        // Format's value, format string and calendar options all use the
        // ordinary Variant library ABI; the binder has checked their names.
        if native_impl == NativeImplId::Format && (1..=4).contains(&args.len()) {
            return Ok(());
        }
        if let Some(shape) = scalar_optional_fixed_call_extern_shape(native_impl)
            && args.len() > 1
        {
            return self.validate_call_extern_scalar_optional_fixed_shape(
                dst,
                args,
                native_impl,
                shape,
            );
        }
        if let Some(shape) = date_part_optional_fixed_call_extern_shape(native_impl)
            && args.len() > 1
        {
            return self.validate_call_extern_date_part_optional_fixed_shape(
                dst,
                args,
                native_impl,
                shape,
            );
        }
        if let Some(shape) = date_name_optional_call_extern_shape(native_impl)
            && args.len() > 1
        {
            return self.validate_call_extern_date_name_optional_shape(
                dst,
                args,
                native_impl,
                shape,
            );
        }
        if let Some(shape) = random_call_extern_shape(native_impl) {
            return self.validate_call_extern_random_shape(dst, args, native_impl, shape);
        }
        if let Some(shape) = scalar_unary_call_extern_shape(native_impl) {
            return self.validate_call_extern_scalar_unary_shape(dst, args, native_impl, shape);
        }
        if let Some(shape) = scalar_double_call_extern_shape(native_impl) {
            return self.validate_call_extern_scalar_double_shape(dst, args, native_impl, shape);
        }
        if args.len() == 2
            && let Some(shape) = variant_double_call_extern_shape(native_impl)
        {
            return self.validate_call_extern_variant_double_shape(dst, args, native_impl, shape);
        }
        if args.len() == 3
            && let Some(shape) = variant_triple_call_extern_shape(native_impl)
        {
            return self.validate_call_extern_variant_triple_shape(dst, args, native_impl, shape);
        }
        if args.len() == 4
            && let Some(shape) = variant_quad_call_extern_shape(native_impl)
        {
            return self.validate_call_extern_variant_quad_shape(dst, args, shape);
        }
        if let Some(shape) = variant_string_optional_call_extern_shape(native_impl) {
            return self.validate_call_extern_variant_string_optional_shape(
                dst,
                args,
                native_impl,
                shape,
            );
        }
        if args.len() == 2
            && let Some(shape) = variant_fixed_double_call_extern_shape(native_impl)
        {
            return self.validate_call_extern_variant_fixed_double_shape(
                dst,
                args,
                native_impl,
                shape,
            );
        }
        if let Some(shape) = variant_fixed_triple_call_extern_shape(native_impl) {
            return self.validate_call_extern_variant_fixed_triple_shape(
                dst,
                args,
                native_impl,
                shape,
            );
        }
        if let Some(shape) = date_interval_call_extern_shape(native_impl) {
            return self.validate_call_extern_date_interval_shape(dst, args, native_impl, shape);
        }
        if let Some(shape) = scalar_triple_call_extern_shape(native_impl) {
            return self.validate_call_extern_scalar_triple_shape(dst, args, native_impl, shape);
        }
        Err(JitError::unsupported(format!(
            "M4-4 CallExtern library subset currently lowers only scalar one-argument, fixed-integer two-argument, scalar/fixed-integer two-argument, selected optional date-part, selected optional date-name, selected random, variant two-argument, variant three-argument, selected variant four-argument, selected optional string-search/replacement, variant/fixed-integer two-argument, variant/fixed-integer three-argument, selected DateAdd/DateDiff, or fixed-integer three-argument built-ins, got {native_impl:?}"
        )))
    }

    fn validate_call_native_builtin_shape(
        &self,
        dst: Option<CalcPlace>,
        args: &[CalcCallArg],
        native_impl: NativeImplId,
    ) -> Result<(), JitError> {
        // Bound library builtins use this same runtime entry regardless of
        // whether their source spelling produced CallExtern or CallNative.
        if !matches!(
            native_impl,
            NativeImplId::Like
                | NativeImplId::MidStmt
                | NativeImplId::CreateObject
                | NativeImplId::GetObject
                | NativeImplId::DebugPrint
        ) {
            return Ok(());
        }
        let shape = match native_impl {
            NativeImplId::Like => "Like(Variant, Variant, compare-const)",
            NativeImplId::MidStmt => "MidStmt(target, start[, count], value)",
            NativeImplId::CreateObject => "CreateObject",
            NativeImplId::GetObject => "GetObject",
            NativeImplId::DebugPrint => "Debug.Print(value)",
            _ => {
                return Err(JitError::unsupported(format!(
                    "M4-4 CallNative built-in subset currently lowers only Like, MidStmt, CreateObject, GetObject, and Debug.Print, got {native_impl:?}"
                )));
            }
        };
        match native_impl {
            NativeImplId::Like => {
                self.validate_call_extern_variant_destination(dst, shape)?;
                if args.len() != 3 {
                    return Err(JitError::unsupported(format!(
                        "M4-4 CallNative {shape} subset requires exactly three arguments, got {}",
                        args.len()
                    )));
                }
                for arg in &args[..2] {
                    let CalcCallArg::Operand(operand) = arg else {
                        return Err(JitError::unsupported(format!(
                            "M4-4 CallNative {shape} subset lowers only Variant operands followed by a compare constant"
                        )));
                    };
                    // A typed number, Date or Boolean goes to the library as a Variant of its
                    // type, which matches its text (`l Like "3*"`), as on VM3.
                    let typed_scalar = match operand {
                        CalcOperand::Use(place) => matches!(
                            place_ty(self.program, self.func, *place)?,
                            CalcTy::Long
                                | CalcTy::LongLong
                                | CalcTy::Currency
                                | CalcTy::Single
                                | CalcTy::Double
                                | CalcTy::Date
                                | CalcTy::Byte
                                | CalcTy::Integer
                                | CalcTy::Bool
                        ),
                        _ => false,
                    };
                    if !typed_scalar && !self.is_supported_variant_extern_operand(operand)? {
                        return Err(JitError::unsupported(format!(
                            "M4-4 CallNative {shape} subset lowers only supported Variant, String and typed scalar operands, got {operand:?}"
                        )));
                    }
                }
                match args[2] {
                    CalcCallArg::Const(0 | 1) => Ok(()),
                    ref other => Err(JitError::unsupported(format!(
                        "M4-4 CallNative {shape} subset requires a binary/text compare constant, got {other:?}"
                    ))),
                }
            }
            NativeImplId::MidStmt => {
                self.validate_call_native_mid_stmt_destination(dst, shape)?;
                if !(args.len() == 3 || args.len() == 4) {
                    return Err(JitError::unsupported(format!(
                        "M4-4 CallNative {shape} subset requires three or four arguments, got {}",
                        args.len()
                    )));
                }
                for arg in args {
                    let CalcCallArg::Operand(operand) = arg else {
                        return Err(JitError::unsupported(format!(
                            "M4-4 CallNative {shape} subset lowers only ordinary operands"
                        )));
                    };
                    if !self.is_supported_call_native_mid_stmt_operand(operand)? {
                        return Err(JitError::unsupported(format!(
                            "M4-4 CallNative {shape} subset lowers only supported string/scalar operands, got {operand:?}"
                        )));
                    }
                }
                Ok(())
            }
            NativeImplId::CreateObject | NativeImplId::GetObject => {
                // Called as a statement, either makes the object and drops it.
                if dst.is_some() {
                    self.validate_call_extern_variant_destination(dst, shape)?;
                }
                let minimum = usize::from(native_impl == NativeImplId::CreateObject);
                if !(minimum..=2).contains(&args.len()) {
                    return Err(JitError::unsupported(format!(
                        "CallNative {shape} requires {minimum} to two arguments"
                    )));
                }
                // The Variant descriptor ABI supports scalar/object/array operands; the
                // library applies VBA coercion. Names have already been ordered by the binder.
                for arg in args {
                    if !matches!(arg, CalcCallArg::Operand(_) | CalcCallArg::Omitted) {
                        return Err(JitError::unsupported(format!(
                            "CallNative {shape} requires operands or omitted arguments, got {arg:?}"
                        )));
                    }
                }
                Ok(())
            }
            NativeImplId::DebugPrint => {
                if dst.is_some() {
                    return Err(JitError::unsupported(format!(
                        "M4-4 CallNative {shape} subset lowers only statement destinations"
                    )));
                }
                for arg in args {
                    let CalcCallArg::Operand(operand) = arg else {
                        return Err(JitError::unsupported(format!(
                            "M4-4 CallNative {shape} subset lowers only ordinary operands"
                        )));
                    };
                    if !self.is_supported_variant_extern_operand(operand)?
                        && !self
                            .is_supported_conversion_extern_operand(operand, NativeImplId::CVar)?
                    {
                        return Err(JitError::unsupported(format!(
                            "M4-4 CallNative {shape} subset lowers only supported scalar/String/Variant operands, got {operand:?}"
                        )));
                    }
                }
                Ok(())
            }
            _ => unreachable!("validated CallNative built-in shape above"),
        }
    }

    fn validate_call_native_mid_stmt_destination(
        &self,
        dst: Option<CalcPlace>,
        shape: &'static str,
    ) -> Result<(), JitError> {
        let Some(dst) = dst else {
            return Err(JitError::unsupported(format!(
                "M4-4 CallNative {shape} subset requires a destination"
            )));
        };
        let dst_ty = place_ty(self.program, self.func, dst)?;
        if !matches!(dst_ty, CalcTy::Str | CalcTy::FixedStr(_) | CalcTy::Variant) {
            return Err(JitError::unsupported(format!(
                "M4-4 CallNative {shape} subset requires a String/FixedString/Variant destination, got {dst_ty:?}"
            )));
        }
        Ok(())
    }

    fn is_supported_call_native_mid_stmt_operand(
        &self,
        operand: &CalcOperand,
    ) -> Result<bool, JitError> {
        match operand {
            CalcOperand::Const(
                CalcConst::Empty
                | CalcConst::Null
                | CalcConst::Bool(_)
                | CalcConst::I16(_)
                | CalcConst::I32(_)
                | CalcConst::I64(_)
                | CalcConst::F32(_)
                | CalcConst::F64(_)
                | CalcConst::Currency(_)
                | CalcConst::Date(_),
            ) => Ok(true),
            CalcOperand::Const(CalcConst::NullStr) => Ok(true),
            CalcOperand::Const(CalcConst::Str(value)) => Ok(i32::try_from(value.len()).is_ok()),
            CalcOperand::Use(place) => Ok(is_m4_4_variant_descriptor_operand_ty(place_ty(
                self.program,
                self.func,
                *place,
            )?)),
            _ => Ok(false),
        }
    }

    fn validate_call_extern_variant_destination(
        &self,
        dst: Option<CalcPlace>,
        shape: &'static str,
    ) -> Result<(), JitError> {
        let Some(dst) = dst else {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset requires a Variant destination"
            )));
        };
        let dst_ty = place_ty(self.program, self.func, dst)?;
        if !matches!(dst_ty, CalcTy::Variant) {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset requires a Variant destination, got {dst_ty:?}"
            )));
        }
        Ok(())
    }

    fn validate_call_extern_scalar_unary_shape(
        &self,
        dst: Option<CalcPlace>,
        args: &[calcvba_ir::CalcArg],
        native_impl: NativeImplId,
        shape: &'static str,
    ) -> Result<(), JitError> {
        self.validate_call_extern_variant_destination(dst, shape)?;
        if args.len() != 1 {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset requires exactly one argument, got {}",
                args.len()
            )));
        }
        let CalcArg::ByVal(arg) = &args[0] else {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset lowers only supported ByVal scalar arguments"
            )));
        };
        if !self.is_supported_scalar_unary_extern_operand(arg, native_impl)? {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset lowers only supported ByVal scalar arguments, got {arg:?}"
            )));
        }
        Ok(())
    }

    fn validate_call_extern_scalar_double_shape(
        &self,
        dst: Option<CalcPlace>,
        args: &[calcvba_ir::CalcArg],
        native_impl: NativeImplId,
        shape: &'static str,
    ) -> Result<(), JitError> {
        self.validate_call_extern_variant_destination(dst, shape)?;
        if args.len() != 2 {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset requires exactly two arguments, got {}",
                args.len()
            )));
        }
        for arg in args {
            let CalcArg::ByVal(operand) = arg else {
                return Err(JitError::unsupported(format!(
                    "M4-4 CallExtern {shape} subset lowers only supported ByVal scalar, String, or Variant arguments"
                )));
            };
            if !self.is_supported_scalar_double_extern_operand(operand, native_impl)? {
                return Err(JitError::unsupported(format!(
                    "M4-4 CallExtern {shape} subset lowers only supported ByVal scalar, String, or Variant arguments, got {operand:?}"
                )));
            }
        }
        Ok(())
    }

    fn validate_call_extern_scalar_optional_fixed_shape(
        &self,
        dst: Option<CalcPlace>,
        args: &[calcvba_ir::CalcArg],
        native_impl: NativeImplId,
        shape: &'static str,
    ) -> Result<(), JitError> {
        self.validate_call_extern_variant_destination(dst, shape)?;
        if args.len() != 2 {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset requires exactly two arguments, got {}",
                args.len()
            )));
        }
        let CalcArg::ByVal(value) = &args[0] else {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset lowers only a ByVal scalar numeric argument"
            )));
        };
        if !self.is_supported_scalar_optional_fixed_value(value, native_impl)? {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset lowers only supported ByVal scalar numeric arguments, got {value:?}"
            )));
        }
        self.validate_call_extern_byval_fixed_integer_operand(&args[1], shape, "optional digits")
    }

    fn validate_call_extern_date_name_optional_shape(
        &self,
        dst: Option<CalcPlace>,
        args: &[calcvba_ir::CalcArg],
        native_impl: NativeImplId,
        shape: &'static str,
    ) -> Result<(), JitError> {
        self.validate_call_extern_variant_destination(dst, shape)?;
        match native_impl {
            NativeImplId::MonthName => {
                if args.len() != 2 {
                    return Err(JitError::unsupported(format!(
                        "M4-4 CallExtern {shape} subset requires exactly two arguments, got {}",
                        args.len()
                    )));
                }
                self.validate_call_extern_byval_fixed_integer_operand(&args[0], shape, "month")?;
                self.validate_call_extern_byval_bool_operand(&args[1], shape, "abbreviate")?;
            }
            NativeImplId::WeekdayName => {
                if args.len() != 3 {
                    return Err(JitError::unsupported(format!(
                        "M4-4 CallExtern {shape} subset requires exactly three arguments, got {}",
                        args.len()
                    )));
                }
                self.validate_call_extern_byval_fixed_integer_operand(&args[0], shape, "weekday")?;
                self.validate_call_extern_byval_bool_operand(&args[1], shape, "abbreviate")?;
                self.validate_call_extern_byval_fixed_integer_operand(&args[2], shape, "firstday")?;
            }
            _ => {
                return Err(JitError::unsupported(format!(
                    "M4-4 CallExtern optional date-name subset does not cover {native_impl:?}"
                )));
            }
        }
        Ok(())
    }

    fn validate_call_extern_date_part_optional_fixed_shape(
        &self,
        dst: Option<CalcPlace>,
        args: &[calcvba_ir::CalcArg],
        native_impl: NativeImplId,
        shape: &'static str,
    ) -> Result<(), JitError> {
        self.validate_call_extern_variant_destination(dst, shape)?;
        if args.len() != 2 {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset requires exactly two arguments, got {}",
                args.len()
            )));
        }
        if !matches!(native_impl, NativeImplId::Weekday) {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern optional date-part subset does not cover {native_impl:?}"
            )));
        }
        let CalcArg::ByVal(date) = &args[0] else {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset lowers only a ByVal Date first argument"
            )));
        };
        if !self.is_supported_date_part_extern_operand(date)? {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset lowers only supported Date first arguments, got {date:?}"
            )));
        }
        self.validate_call_extern_byval_fixed_integer_operand(&args[1], shape, "firstday")
    }

    fn validate_call_extern_random_shape(
        &self,
        dst: Option<CalcPlace>,
        args: &[calcvba_ir::CalcArg],
        native_impl: NativeImplId,
        shape: &'static str,
    ) -> Result<(), JitError> {
        if let Some(dst) = dst {
            self.validate_call_extern_variant_destination(Some(dst), shape)?;
        }
        if args.len() > 1 {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset accepts at most one argument, got {}",
                args.len()
            )));
        }
        if let Some(arg) = args.first() {
            let CalcArg::ByVal(operand) = arg else {
                return Err(JitError::unsupported(format!(
                    "M4-4 CallExtern {shape} subset lowers only an optional ByVal Variant argument"
                )));
            };
            if !self.is_supported_random_extern_operand(operand, native_impl)? {
                return Err(JitError::unsupported(format!(
                    "M4-4 CallExtern {shape} subset lowers only supported optional ByVal Variant arguments, got {operand:?}"
                )));
            }
        }
        Ok(())
    }

    fn validate_call_extern_variant_double_shape(
        &self,
        dst: Option<CalcPlace>,
        args: &[calcvba_ir::CalcArg],
        native_impl: NativeImplId,
        shape: &'static str,
    ) -> Result<(), JitError> {
        self.validate_call_extern_variant_destination(dst, shape)?;
        if args.len() != 2 {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset requires exactly two arguments, got {}",
                args.len()
            )));
        }
        for arg in args {
            let CalcArg::ByVal(operand) = arg else {
                return Err(JitError::unsupported(format!(
                    "M4-4 CallExtern {shape} subset lowers only supported ByVal Variant arguments"
                )));
            };
            // Join's first argument is the array to join (a String or Variant array local).
            let join_array = native_impl == NativeImplId::Join
                && std::ptr::eq(arg, &args[0])
                && matches!(operand, CalcOperand::Use(place)
                    if matches!(place_ty(self.program, self.func, *place)?, CalcTy::Array(_, _)));
            if !join_array && !self.is_supported_variant_extern_operand(operand)? {
                return Err(JitError::unsupported(format!(
                    "M4-4 CallExtern {shape} subset lowers only supported ByVal Variant arguments, got {operand:?}"
                )));
            }
        }
        Ok(())
    }

    fn validate_call_extern_variant_triple_shape(
        &self,
        dst: Option<CalcPlace>,
        args: &[calcvba_ir::CalcArg],
        native_impl: NativeImplId,
        shape: &'static str,
    ) -> Result<(), JitError> {
        self.validate_call_extern_variant_destination(dst, shape)?;
        if args.len() != 3 {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset requires exactly three arguments, got {}",
                args.len()
            )));
        }
        for arg in args {
            let CalcArg::ByVal(operand) = arg else {
                return Err(JitError::unsupported(format!(
                    "M4-4 CallExtern {shape} subset lowers only supported ByVal Variant arguments"
                )));
            };
            if !self.is_supported_variant_triple_extern_operand(operand, native_impl)? {
                return Err(JitError::unsupported(format!(
                    "M4-4 CallExtern {shape} subset lowers only supported ByVal Variant/scalar arguments, got {operand:?}"
                )));
            }
        }
        Ok(())
    }

    fn validate_call_extern_variant_quad_shape(
        &self,
        dst: Option<CalcPlace>,
        args: &[calcvba_ir::CalcArg],
        shape: &'static str,
    ) -> Result<(), JitError> {
        self.validate_call_extern_variant_destination(dst, shape)?;
        if args.len() != 4 {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset requires exactly four arguments, got {}",
                args.len()
            )));
        }
        for arg in args {
            let CalcArg::ByVal(operand) = arg else {
                return Err(JitError::unsupported(format!(
                    "M4-4 CallExtern {shape} subset lowers only supported ByVal Variant arguments"
                )));
            };
            if !self.is_supported_variant_extern_operand(operand)? {
                return Err(JitError::unsupported(format!(
                    "M4-4 CallExtern {shape} subset lowers only supported ByVal Variant arguments, got {operand:?}"
                )));
            }
        }
        Ok(())
    }

    fn validate_call_extern_variant_string_optional_shape(
        &self,
        dst: Option<CalcPlace>,
        args: &[calcvba_ir::CalcArg],
        native_impl: NativeImplId,
        shape: &'static str,
    ) -> Result<(), JitError> {
        self.validate_call_extern_variant_destination(dst, shape)?;
        match native_impl {
            NativeImplId::InStr => {
                if !(3..=4).contains(&args.len()) {
                    return Err(JitError::unsupported(format!(
                        "M4-4 CallExtern {shape} subset requires three or four arguments, got {}",
                        args.len()
                    )));
                }
                self.validate_call_extern_byval_fixed_integer_operand(&args[0], shape, "start")?;
                self.validate_call_extern_byval_string_operand(&args[1], shape, "string1")?;
                self.validate_call_extern_byval_string_operand(&args[2], shape, "string2")?;
                if args.len() == 4 {
                    self.validate_call_extern_byval_fixed_integer_operand(
                        &args[3], shape, "compare",
                    )?;
                }
            }
            NativeImplId::InStrRev => {
                if !(3..=4).contains(&args.len()) {
                    return Err(JitError::unsupported(format!(
                        "M4-4 CallExtern {shape} subset requires three or four arguments, got {}",
                        args.len()
                    )));
                }
                self.validate_call_extern_byval_string_operand(&args[0], shape, "stringcheck")?;
                self.validate_call_extern_byval_string_operand(&args[1], shape, "stringmatch")?;
                self.validate_call_extern_optional_fixed_integer_operand(&args[2], shape, "start")?;
                if args.len() == 4 {
                    self.validate_call_extern_byval_fixed_integer_operand(
                        &args[3], shape, "compare",
                    )?;
                }
            }
            NativeImplId::StrComp => {
                if args.len() != 3 {
                    return Err(JitError::unsupported(format!(
                        "M4-4 CallExtern {shape} subset requires exactly three arguments, got {}",
                        args.len()
                    )));
                }
                self.validate_call_extern_byval_string_operand(&args[0], shape, "string1")?;
                self.validate_call_extern_byval_string_operand(&args[1], shape, "string2")?;
                self.validate_call_extern_byval_fixed_integer_operand(&args[2], shape, "compare")?;
            }
            NativeImplId::Split => {
                if !(3..=4).contains(&args.len()) {
                    return Err(JitError::unsupported(format!(
                        "M4-4 CallExtern {shape} subset requires three or four arguments, got {}",
                        args.len()
                    )));
                }
                self.validate_call_extern_byval_string_operand(&args[0], shape, "expression")?;
                self.validate_call_extern_byval_string_operand(&args[1], shape, "delimiter")?;
                self.validate_call_extern_optional_fixed_integer_operand(&args[2], shape, "limit")?;
                if args.len() == 4 {
                    self.validate_call_extern_byval_fixed_integer_operand(
                        &args[3], shape, "compare",
                    )?;
                }
            }
            NativeImplId::Replace => {
                if !(4..=6).contains(&args.len()) {
                    return Err(JitError::unsupported(format!(
                        "M4-4 CallExtern {shape} subset requires four to six arguments, got {}",
                        args.len()
                    )));
                }
                self.validate_call_extern_byval_string_operand(&args[0], shape, "expression")?;
                self.validate_call_extern_byval_string_operand(&args[1], shape, "find")?;
                self.validate_call_extern_byval_string_operand(&args[2], shape, "replace")?;
                self.validate_call_extern_optional_fixed_integer_operand(&args[3], shape, "start")?;
                if args.len() >= 5 {
                    self.validate_call_extern_optional_fixed_integer_operand(
                        &args[4], shape, "count",
                    )?;
                }
                if args.len() == 6 {
                    self.validate_call_extern_byval_fixed_integer_operand(
                        &args[5], shape, "compare",
                    )?;
                }
            }
            _ => {
                return Err(JitError::unsupported(format!(
                    "M4-4 CallExtern optional string subset does not cover {native_impl:?}"
                )));
            }
        }
        Ok(())
    }

    fn validate_call_extern_variant_fixed_double_shape(
        &self,
        dst: Option<CalcPlace>,
        args: &[calcvba_ir::CalcArg],
        native_impl: NativeImplId,
        shape: &'static str,
    ) -> Result<(), JitError> {
        self.validate_call_extern_variant_destination(dst, shape)?;
        if args.len() != 2 {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset requires exactly two arguments, got {}",
                args.len()
            )));
        }
        let CalcArg::ByVal(source) = &args[0] else {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset lowers only a ByVal descriptor-supported Variant/string source"
            )));
        };
        if !self.is_supported_variant_extern_operand(source)? {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset lowers only a ByVal descriptor-supported Variant/string source, got {source:?}"
            )));
        }
        let CalcArg::ByVal(count) = &args[1] else {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset lowers only a ByVal fixed-integer index/count operand"
            )));
        };
        if !self.is_supported_variant_fixed_double_extern_count(count, native_impl)? {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset lowers only a ByVal fixed-integer index/count operand, got {count:?}"
            )));
        }
        Ok(())
    }

    fn validate_call_extern_variant_fixed_triple_shape(
        &self,
        dst: Option<CalcPlace>,
        args: &[calcvba_ir::CalcArg],
        native_impl: NativeImplId,
        shape: &'static str,
    ) -> Result<(), JitError> {
        self.validate_call_extern_variant_destination(dst, shape)?;
        if args.len() != 3 {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset requires exactly three arguments, got {}",
                args.len()
            )));
        }
        let CalcArg::ByVal(source) = &args[0] else {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset lowers only a ByVal descriptor-supported Variant/string source"
            )));
        };
        if !self.is_supported_variant_extern_operand(source)? {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset lowers only a ByVal descriptor-supported Variant/string source, got {source:?}"
            )));
        }
        for arg in &args[1..] {
            let CalcArg::ByVal(count) = arg else {
                return Err(JitError::unsupported(format!(
                    "M4-4 CallExtern {shape} subset lowers only ByVal fixed-integer index/count operands"
                )));
            };
            if !self.is_supported_variant_fixed_triple_extern_operand(count, native_impl)? {
                return Err(JitError::unsupported(format!(
                    "M4-4 CallExtern {shape} subset lowers only ByVal fixed-integer index/count operands, got {count:?}"
                )));
            }
        }
        Ok(())
    }

    fn validate_call_extern_date_interval_shape(
        &self,
        dst: Option<CalcPlace>,
        args: &[calcvba_ir::CalcArg],
        native_impl: NativeImplId,
        shape: &'static str,
    ) -> Result<(), JitError> {
        self.validate_call_extern_variant_destination(dst, shape)?;
        match native_impl {
            NativeImplId::DateAdd => {
                if args.len() != 3 {
                    return Err(JitError::unsupported(format!(
                        "M4-4 CallExtern {shape} subset requires exactly three arguments, got {}",
                        args.len()
                    )));
                }
                self.validate_call_extern_byval_string_operand(&args[0], shape, "interval")?;
                // The count may also be a fixed-integer local (`DateAdd("s", seconds, Now)`).
                if self
                    .validate_call_extern_byval_fixed_integer_operand(&args[1], shape, "number")
                    .is_err()
                {
                    self.validate_call_extern_byval_variant_operand(&args[1], shape, "number")?;
                }
                self.validate_call_extern_byval_date_operand(&args[2], shape, "date")?;
            }
            NativeImplId::DateDiff => {
                if args.len() != 3 {
                    return Err(JitError::unsupported(format!(
                        "M4-4 CallExtern {shape} subset requires exactly three arguments, got {}",
                        args.len()
                    )));
                }
                self.validate_call_extern_byval_string_operand(&args[0], shape, "interval")?;
                self.validate_call_extern_byval_date_operand(&args[1], shape, "date1")?;
                self.validate_call_extern_byval_date_operand(&args[2], shape, "date2")?;
            }
            _ => {
                return Err(JitError::unsupported(format!(
                    "M4-4 CallExtern date-interval subset does not cover {native_impl:?}"
                )));
            }
        }
        Ok(())
    }

    fn validate_call_extern_byval_string_operand(
        &self,
        arg: &CalcArg,
        shape: &'static str,
        role: &'static str,
    ) -> Result<(), JitError> {
        let CalcArg::ByVal(operand) = arg else {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset lowers only ByVal descriptor-supported string operands for {role}"
            )));
        };
        if !self.is_supported_variant_extern_operand(operand)? {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset lowers only descriptor-supported string operands for {role}, got {operand:?}"
            )));
        }
        Ok(())
    }

    fn validate_call_extern_byval_variant_operand(
        &self,
        arg: &CalcArg,
        shape: &'static str,
        role: &'static str,
    ) -> Result<(), JitError> {
        let CalcArg::ByVal(operand) = arg else {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset lowers only ByVal descriptor-supported Variant operands for {role}"
            )));
        };
        if !self.is_supported_variant_extern_operand(operand)? {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset lowers only descriptor-supported Variant operands for {role}, got {operand:?}"
            )));
        }
        Ok(())
    }

    fn validate_call_extern_byval_date_operand(
        &self,
        arg: &CalcArg,
        shape: &'static str,
        role: &'static str,
    ) -> Result<(), JitError> {
        let CalcArg::ByVal(operand) = arg else {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset lowers only ByVal Date/Variant operands for {role}"
            )));
        };
        if !self.is_supported_date_part_extern_operand(operand)? {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset lowers only Date/Variant operands for {role}, got {operand:?}"
            )));
        }
        Ok(())
    }

    fn validate_call_extern_byval_fixed_integer_operand(
        &self,
        arg: &CalcArg,
        shape: &'static str,
        role: &'static str,
    ) -> Result<(), JitError> {
        let CalcArg::ByVal(operand) = arg else {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset lowers only ByVal fixed-integer operands for {role}"
            )));
        };
        if !self.is_supported_fixed_integer_extern_operand(operand)? {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset lowers only fixed-integer operands for {role}, got {operand:?}"
            )));
        }
        Ok(())
    }

    fn validate_call_extern_byval_bool_operand(
        &self,
        arg: &CalcArg,
        shape: &'static str,
        role: &'static str,
    ) -> Result<(), JitError> {
        let CalcArg::ByVal(operand) = arg else {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset lowers only ByVal Boolean operands for {role}"
            )));
        };
        if !self.is_supported_bool_extern_operand(operand)? {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset lowers only Boolean operands for {role}, got {operand:?}"
            )));
        }
        Ok(())
    }

    fn validate_call_extern_optional_fixed_integer_operand(
        &self,
        arg: &CalcArg,
        shape: &'static str,
        role: &'static str,
    ) -> Result<(), JitError> {
        if matches!(arg, CalcArg::Omitted) {
            return Ok(());
        }
        self.validate_call_extern_byval_fixed_integer_operand(arg, shape, role)
    }

    fn validate_call_extern_scalar_triple_shape(
        &self,
        dst: Option<CalcPlace>,
        args: &[calcvba_ir::CalcArg],
        native_impl: NativeImplId,
        shape: &'static str,
    ) -> Result<(), JitError> {
        self.validate_call_extern_variant_destination(dst, shape)?;
        if args.len() != 3 {
            return Err(JitError::unsupported(format!(
                "M4-4 CallExtern {shape} subset requires exactly three arguments, got {}",
                args.len()
            )));
        }
        for arg in args {
            let CalcArg::ByVal(operand) = arg else {
                return Err(JitError::unsupported(format!(
                    "M4-4 CallExtern {shape} subset lowers only supported ByVal fixed-integer scalar arguments"
                )));
            };
            if !self.is_supported_scalar_triple_extern_operand(operand, native_impl)? {
                return Err(JitError::unsupported(format!(
                    "M4-4 CallExtern {shape} subset lowers only supported ByVal fixed-integer scalar arguments, got {operand:?}"
                )));
            }
        }
        Ok(())
    }

    fn is_supported_scalar_unary_extern_operand(
        &self,
        operand: &CalcOperand,
        native_impl: NativeImplId,
    ) -> Result<bool, JitError> {
        match native_impl {
            NativeImplId::Abs => self.is_supported_numeric_unary_extern_operand(operand, false),
            NativeImplId::Int | NativeImplId::Fix => {
                self.is_supported_numeric_or_variant_unary_extern_operand(operand, true)
            }
            NativeImplId::Sgn => {
                self.is_supported_numeric_or_variant_unary_extern_operand(operand, false)
            }
            NativeImplId::CVErr => self.is_supported_numeric_unary_extern_operand(operand, false),
            NativeImplId::Hex | NativeImplId::Oct | NativeImplId::Str => {
                // A Byte (an element of a Byte array) takes the same runtime path as Integer.
                if let CalcOperand::Use(place) = operand
                    && matches!(place_ty(self.program, self.func, *place)?, CalcTy::Byte)
                {
                    return Ok(true);
                }
                self.is_supported_non_null_numeric_unary_extern_operand(operand)
            }
            NativeImplId::Round
            | NativeImplId::Sqr
            | NativeImplId::Sin
            | NativeImplId::Cos
            | NativeImplId::Log
            | NativeImplId::Exp
            | NativeImplId::Atn
            | NativeImplId::Tan => self.is_supported_non_null_numeric_unary_extern_operand(operand),
            NativeImplId::Year
            | NativeImplId::Month
            | NativeImplId::Day
            | NativeImplId::Weekday
            | NativeImplId::Hour
            | NativeImplId::Minute
            | NativeImplId::Second => self.is_supported_date_part_extern_operand(operand),
            NativeImplId::DateValue | NativeImplId::TimeValue => {
                self.is_supported_date_value_time_value_extern_operand(operand)
            }
            NativeImplId::MonthName | NativeImplId::WeekdayName => {
                self.is_supported_fixed_integer_extern_operand(operand)
            }
            NativeImplId::QbColor => self.is_supported_fixed_integer_extern_operand(operand),
            NativeImplId::ErrorText => self.is_supported_fixed_integer_extern_operand(operand),
            NativeImplId::Chr | NativeImplId::ChrW | NativeImplId::Space => {
                self.is_supported_fixed_integer_extern_operand(operand)
            }
            NativeImplId::Asc | NativeImplId::AscW => {
                self.is_supported_variant_extern_operand(operand)
            }
            NativeImplId::LCase | NativeImplId::UCase => {
                self.is_supported_variant_extern_operand(operand)
            }
            NativeImplId::Trim | NativeImplId::LTrim | NativeImplId::RTrim => {
                self.is_supported_variant_extern_operand(operand)
            }
            NativeImplId::StrReverse => self.is_supported_variant_extern_operand(operand),
            NativeImplId::Val => self.is_supported_variant_extern_operand(operand),
            NativeImplId::Len | NativeImplId::LenB => {
                // A UDT or typed scalar variable is a runtime cell here, read by the same
                // library helper as on VM3 (VBA's `Len`/`LenB` of a UDT, `LenB(p)` of a
                // `LongPtr` is 8).
                Ok(self.is_supported_variant_extern_operand(operand)?
                    || matches!(operand, CalcOperand::Use(place)
                    if matches!(
                        place_ty(self.program, self.func, *place)?,
                        CalcTy::Record(_)
                            | CalcTy::Long
                            | CalcTy::LongLong
                            | CalcTy::Integer
                            | CalcTy::Byte
                            | CalcTy::Bool
                            | CalcTy::Single
                            | CalcTy::Double
                            | CalcTy::Currency
                            | CalcTy::Date
                    )))
            }
            NativeImplId::Format => self.is_supported_variant_extern_operand(operand),
            NativeImplId::IsArray
            | NativeImplId::VarType
            | NativeImplId::TypeName
            | NativeImplId::IsNumeric
            | NativeImplId::IsDate
            | NativeImplId::IsObject
            | NativeImplId::IsNull
            | NativeImplId::IsEmpty
            | NativeImplId::IsError
            | NativeImplId::IsMissing => {
                self.is_supported_information_extern_operand(operand, native_impl)
            }
            NativeImplId::CStr
            | NativeImplId::CDate
            | NativeImplId::CVDate
            | NativeImplId::CBool
            | NativeImplId::CByte
            | NativeImplId::CInt
            | NativeImplId::CLng
            | NativeImplId::CLngLng
            | NativeImplId::CLngPtr
            | NativeImplId::CSng
            | NativeImplId::CDbl
            | NativeImplId::CCur
            | NativeImplId::CDec
            | NativeImplId::CVar => {
                self.is_supported_conversion_extern_operand(operand, native_impl)
            }
            _ => Ok(false),
        }
    }

    fn is_supported_scalar_double_extern_operand(
        &self,
        operand: &CalcOperand,
        native_impl: NativeImplId,
    ) -> Result<bool, JitError> {
        match native_impl {
            NativeImplId::StringRepeat => Ok(self
                .is_supported_fixed_integer_extern_operand(operand)?
                || self.is_supported_variant_extern_operand(operand)?),
            _ => Ok(false),
        }
    }

    fn is_supported_scalar_optional_fixed_value(
        &self,
        operand: &CalcOperand,
        native_impl: NativeImplId,
    ) -> Result<bool, JitError> {
        match native_impl {
            NativeImplId::Round => self.is_supported_non_null_numeric_unary_extern_operand(operand),
            _ => Ok(false),
        }
    }

    fn is_supported_bool_extern_operand(&self, operand: &CalcOperand) -> Result<bool, JitError> {
        match operand {
            CalcOperand::Const(CalcConst::Bool(_)) => Ok(true),
            CalcOperand::Use(place) => Ok(matches!(
                place_ty(self.program, self.func, *place)?,
                CalcTy::Bool
            )),
            _ => Ok(false),
        }
    }

    fn is_supported_variant_fixed_double_extern_count(
        &self,
        operand: &CalcOperand,
        native_impl: NativeImplId,
    ) -> Result<bool, JitError> {
        match native_impl {
            NativeImplId::Left
            | NativeImplId::LeftB
            | NativeImplId::Right
            | NativeImplId::RightB
            | NativeImplId::Mid
            | NativeImplId::StrConv => self.is_supported_fixed_integer_extern_operand(operand),
            _ => Ok(false),
        }
    }

    fn is_supported_variant_fixed_triple_extern_operand(
        &self,
        operand: &CalcOperand,
        native_impl: NativeImplId,
    ) -> Result<bool, JitError> {
        match native_impl {
            NativeImplId::Mid => self.is_supported_fixed_integer_extern_operand(operand),
            _ => Ok(false),
        }
    }

    fn is_supported_scalar_triple_extern_operand(
        &self,
        operand: &CalcOperand,
        native_impl: NativeImplId,
    ) -> Result<bool, JitError> {
        match native_impl {
            NativeImplId::DateSerial | NativeImplId::TimeSerial | NativeImplId::Rgb => {
                self.is_supported_fixed_integer_extern_operand(operand)
            }
            _ => Ok(false),
        }
    }

    fn is_supported_variant_triple_extern_operand(
        &self,
        operand: &CalcOperand,
        native_impl: NativeImplId,
    ) -> Result<bool, JitError> {
        match native_impl {
            NativeImplId::Rate | NativeImplId::NPer => {
                self.is_supported_non_null_numeric_unary_extern_operand(operand)
            }
            _ => self.is_supported_variant_extern_operand(operand),
        }
    }

    fn is_supported_random_extern_operand(
        &self,
        operand: &CalcOperand,
        native_impl: NativeImplId,
    ) -> Result<bool, JitError> {
        match native_impl {
            // A Byte, Date or Boolean variable goes to the library as a Variant of its type
            // (Rnd(True) is Rnd(-1)), as on VM3.
            NativeImplId::Rnd | NativeImplId::Randomize => Ok(self
                .is_supported_non_null_numeric_unary_extern_operand(operand)?
                || self.is_supported_variant_extern_operand(operand)?
                || matches!(operand, CalcOperand::Use(place) if matches!(
                    place_ty(self.program, self.func, *place)?,
                    CalcTy::Byte | CalcTy::Date | CalcTy::Bool
                ))),
            _ => Ok(false),
        }
    }

    fn is_supported_conversion_extern_operand(
        &self,
        operand: &CalcOperand,
        native_impl: NativeImplId,
    ) -> Result<bool, JitError> {
        if native_impl == NativeImplId::CVar && self.is_supported_variant_extern_operand(operand)? {
            return Ok(true);
        }
        match operand {
            CalcOperand::Const(CalcConst::Str(_) | CalcConst::NullStr) => {
                Ok(native_impl != NativeImplId::CVar)
            }
            CalcOperand::Const(
                CalcConst::Null
                | CalcConst::Empty
                | CalcConst::Bool(_)
                | CalcConst::I16(_)
                | CalcConst::I32(_)
                | CalcConst::I64(_)
                | CalcConst::F32(_)
                | CalcConst::F64(_)
                | CalcConst::Currency(_)
                | CalcConst::Date(_),
            ) => Ok(true),
            CalcOperand::Use(place) => {
                let ty = place_ty(self.program, self.func, *place)?;
                Ok(is_m4_4_variant_operand_ty(ty)
                    || matches!(ty, CalcTy::Object(_))
                    || (native_impl != NativeImplId::CVar && matches!(ty, CalcTy::Str)))
            }
            _ => Ok(false),
        }
    }

    fn is_supported_numeric_unary_extern_operand(
        &self,
        operand: &CalcOperand,
        allow_date: bool,
    ) -> Result<bool, JitError> {
        match operand {
            CalcOperand::Const(
                CalcConst::Null
                | CalcConst::Empty
                | CalcConst::Bool(_)
                | CalcConst::I16(_)
                | CalcConst::I32(_)
                | CalcConst::I64(_)
                | CalcConst::F32(_)
                | CalcConst::F64(_)
                | CalcConst::Currency(_),
            ) => Ok(true),
            CalcOperand::Const(CalcConst::Date(_)) => Ok(allow_date),
            CalcOperand::Use(place) => {
                let ty = place_ty(self.program, self.func, *place)?;
                Ok(matches!(
                    ty,
                    CalcTy::Bool
                        | CalcTy::Integer
                        | CalcTy::Long
                        | CalcTy::LongLong
                        | CalcTy::Single
                        | CalcTy::Double
                        | CalcTy::Currency
                ) || (allow_date && matches!(ty, CalcTy::Date)))
            }
            _ => Ok(false),
        }
    }

    fn is_supported_non_null_numeric_unary_extern_operand(
        &self,
        operand: &CalcOperand,
    ) -> Result<bool, JitError> {
        match operand {
            CalcOperand::Const(
                CalcConst::I16(_)
                | CalcConst::I32(_)
                | CalcConst::I64(_)
                | CalcConst::F32(_)
                | CalcConst::F64(_)
                | CalcConst::Currency(_),
            ) => Ok(true),
            CalcOperand::Use(place) => {
                let ty = place_ty(self.program, self.func, *place)?;
                Ok(matches!(
                    ty,
                    CalcTy::Integer
                        | CalcTy::Long
                        | CalcTy::LongLong
                        | CalcTy::Single
                        | CalcTy::Double
                        | CalcTy::Currency
                        // A Variant temp (a nested expression or a library result such as
                        // CInt) goes through the same runtime coercion as VM3.
                        | CalcTy::Variant
                ))
            }
            _ => Ok(false),
        }
    }

    fn is_supported_numeric_or_variant_unary_extern_operand(
        &self,
        operand: &CalcOperand,
        allow_date: bool,
    ) -> Result<bool, JitError> {
        if self.is_supported_numeric_unary_extern_operand(operand, allow_date)? {
            return Ok(true);
        }
        match operand {
            CalcOperand::Use(place) => Ok(matches!(
                place_ty(self.program, self.func, *place)?,
                CalcTy::Variant
            )),
            _ => Ok(false),
        }
    }

    fn is_supported_date_part_extern_operand(
        &self,
        operand: &CalcOperand,
    ) -> Result<bool, JitError> {
        match operand {
            CalcOperand::Const(CalcConst::Date(_)) => Ok(true),
            CalcOperand::Use(place) => Ok(matches!(
                place_ty(self.program, self.func, *place)?,
                CalcTy::Date | CalcTy::Variant
            )),
            _ => Ok(false),
        }
    }

    fn is_supported_date_value_time_value_extern_operand(
        &self,
        operand: &CalcOperand,
    ) -> Result<bool, JitError> {
        match operand {
            CalcOperand::Const(CalcConst::NullStr) => Ok(true),
            CalcOperand::Const(CalcConst::Str(value)) => Ok(i32::try_from(value.len()).is_ok()),
            _ => self.is_supported_date_part_extern_operand(operand),
        }
    }

    fn is_supported_fixed_integer_extern_operand(
        &self,
        operand: &CalcOperand,
    ) -> Result<bool, JitError> {
        match operand {
            CalcOperand::Const(CalcConst::I16(_) | CalcConst::I32(_) | CalcConst::I64(_)) => {
                Ok(true)
            }
            // A Variant temp (Len(x) - 1, CInt(..)) is coerced by the runtime library as in VM3.
            CalcOperand::Use(place) => Ok(matches!(
                place_ty(self.program, self.func, *place)?,
                CalcTy::Byte | CalcTy::Integer | CalcTy::Long | CalcTy::LongLong | CalcTy::Variant
            )),
            _ => Ok(false),
        }
    }

    fn is_supported_variant_extern_operand(&self, operand: &CalcOperand) -> Result<bool, JitError> {
        match operand {
            CalcOperand::Const(
                CalcConst::Empty
                | CalcConst::Null
                | CalcConst::Bool(_)
                | CalcConst::I16(_)
                | CalcConst::I32(_)
                | CalcConst::I64(_)
                | CalcConst::F32(_)
                | CalcConst::F64(_)
                | CalcConst::Currency(_)
                | CalcConst::Date(_),
            ) => Ok(true),
            CalcOperand::Const(CalcConst::NullStr) => Ok(true),
            CalcOperand::Const(CalcConst::Str(value)) => Ok(i32::try_from(value.len()).is_ok()),
            CalcOperand::Use(place) => Ok(matches!(
                place_ty(self.program, self.func, *place)?,
                CalcTy::Variant | CalcTy::Str | CalcTy::FixedStr(_)
            )),
            _ => Ok(false),
        }
    }

    fn is_supported_information_extern_operand(
        &self,
        operand: &CalcOperand,
        native_impl: NativeImplId,
    ) -> Result<bool, JitError> {
        if self.is_supported_conversion_extern_operand(operand, NativeImplId::CVar)? {
            return Ok(true);
        }
        match operand {
            CalcOperand::Const(CalcConst::NullStr) => Ok(true),
            CalcOperand::Const(CalcConst::Str(value)) => Ok(i32::try_from(value.len()).is_ok()),
            CalcOperand::Use(place) => {
                let ty = place_ty(self.program, self.func, *place)?;
                Ok((matches!(ty, CalcTy::Object(_))
                    && matches!(
                        native_impl,
                        NativeImplId::TypeName | NativeImplId::IsObject | NativeImplId::VarType
                    ))
                    || matches!(ty, CalcTy::Array(_, _)))
            }
            _ => Ok(false),
        }
    }

    fn lower_terminator(
        &mut self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        term: &CalcTerminator,
    ) -> Result<(), JitError> {
        match term {
            CalcTerminator::Jump(target) => {
                builder.ins().jump(self.clif_block(*target)?, &[]);
                Ok(())
            }
            CalcTerminator::Return => {
                let ok = builder.ins().iconst(types::I32, i64::from(ST_OK));
                builder.ins().return_(&[ok]);
                Ok(())
            }
            CalcTerminator::Halt => {
                let halt = builder.ins().iconst(types::I32, i64::from(ST_HALT));
                builder.ins().return_(&[halt]);
                Ok(())
            }
            CalcTerminator::Branch {
                cond,
                then_blk,
                else_blk,
            } => {
                let cond = self.lower_operand_bool_i32(builder, module, cond)?;
                let zero = builder.ins().iconst(types::I32, 0);
                let taken = builder
                    .ins()
                    .icmp(ir::condcodes::IntCC::NotEqual, cond, zero);
                builder.ins().brif(
                    taken,
                    self.clif_block(*then_blk)?,
                    &[],
                    self.clif_block(*else_blk)?,
                    &[],
                );
                Ok(())
            }
            CalcTerminator::FaultDispatch {
                resume,
                resume_next,
            } => {
                let dispatch_slot = builder.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    4,
                    2,
                ));
                let block_slot = builder.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    4,
                    2,
                ));
                let ptr_ty = module.target_config().pointer_type();
                let dispatch_out = builder.ins().stack_addr(ptr_ty, dispatch_slot, 0);
                let block_out = builder.ins().stack_addr(ptr_ty, block_slot, 0);
                let resume = builder.ins().iconst(types::I32, resume.0 as i64);
                let resume_next_raw = builder.ins().iconst(types::I32, resume_next.0 as i64);
                let current_line_callee = self.import(builder, module, self.imports.current_line);
                let current_line_call = builder.ins().call(current_line_callee, &[self.run]);
                let current_line = builder.inst_results(current_line_call)[0];
                let callee = self.import(builder, module, self.imports.route_fault);
                let call = builder.ins().call(
                    callee,
                    &[
                        self.state,
                        resume,
                        resume_next_raw,
                        current_line,
                        dispatch_out,
                        block_out,
                    ],
                );
                let status = builder.inst_results(call)[0];
                let ok =
                    builder
                        .ins()
                        .icmp_imm(ir::condcodes::IntCC::Equal, status, i64::from(ST_OK));
                let read_dispatch_block = builder.create_block();
                let route_failed_block = builder.create_block();
                builder
                    .ins()
                    .brif(ok, read_dispatch_block, &[], route_failed_block, &[]);

                builder.switch_to_block(route_failed_block);
                builder.ins().return_(&[status]);

                builder.switch_to_block(read_dispatch_block);
                let dispatch = builder.ins().stack_load(types::I32, dispatch_slot, 0);
                if !self.has_label_error_handler {
                    let resume_next_dispatch = builder.ins().icmp_imm(
                        ir::condcodes::IntCC::Equal,
                        dispatch,
                        i64::from(RT_FAULT_DISP_RESUME_NEXT),
                    );
                    let resume_next_block = builder.create_block();
                    let fault_block = builder.create_block();
                    builder.ins().brif(
                        resume_next_dispatch,
                        resume_next_block,
                        &[],
                        fault_block,
                        &[],
                    );

                    builder.switch_to_block(resume_next_block);
                    builder.ins().jump(self.clif_block(*resume_next)?, &[]);

                    builder.switch_to_block(fault_block);
                    let fault = builder.ins().iconst(types::I32, i64::from(ST_FAULT));
                    builder.ins().return_(&[fault]);
                    return Ok(());
                }

                let unwind = builder.ins().icmp_imm(
                    ir::condcodes::IntCC::Equal,
                    dispatch,
                    i64::from(RT_FAULT_DISP_UNWIND),
                );
                let unwind_block = builder.create_block();
                let routed_block = builder.create_block();
                let check_handler_block = builder.create_block();
                let bad_dispatch_block = builder.create_block();
                builder
                    .ins()
                    .brif(unwind, unwind_block, &[], check_handler_block, &[]);

                builder.switch_to_block(unwind_block);
                let fault = builder.ins().iconst(types::I32, i64::from(ST_FAULT));
                builder.ins().return_(&[fault]);

                builder.switch_to_block(check_handler_block);
                let resume_next = builder.ins().icmp_imm(
                    ir::condcodes::IntCC::Equal,
                    dispatch,
                    i64::from(RT_FAULT_DISP_RESUME_NEXT),
                );
                builder
                    .ins()
                    .brif(resume_next, routed_block, &[], bad_dispatch_block, &[]);

                builder.switch_to_block(bad_dispatch_block);
                let handler = builder.ins().icmp_imm(
                    ir::condcodes::IntCC::Equal,
                    dispatch,
                    i64::from(RT_FAULT_DISP_HANDLER),
                );
                let invalid_block = builder.create_block();
                builder
                    .ins()
                    .brif(handler, routed_block, &[], invalid_block, &[]);

                builder.switch_to_block(invalid_block);
                let fault = builder.ins().iconst(types::I32, i64::from(ST_FAULT));
                builder.ins().return_(&[fault]);

                builder.switch_to_block(routed_block);
                let block = builder.ins().stack_load(types::I32, block_slot, 0);
                self.jump_to_runtime_block(builder, block);
                Ok(())
            }
            CalcTerminator::Resume => self.emit_resume(builder, module, RT_RESUME_SAME, 0),
            CalcTerminator::ResumeNext => self.emit_resume(builder, module, RT_RESUME_NEXT, 0),
            CalcTerminator::ResumeLabel(label) => {
                self.emit_resume(builder, module, RT_RESUME_LABEL, label.0)
            }
            CalcTerminator::GoSub { target, ret } => {
                let ret = builder.ins().iconst(types::I32, ret.0 as i64);
                let callee = self.import(builder, module, self.imports.gosub_push);
                let call = builder.ins().call(callee, &[self.run, ret]);
                let status = builder.inst_results(call)[0];
                self.return_if_not_ok(builder, status);
                builder.ins().jump(self.clif_block(*target)?, &[]);
                Ok(())
            }
            CalcTerminator::GoSubReturn => self.emit_gosub_return(builder, module),
            CalcTerminator::Raise {
                number,
                source,
                description,
                help_file,
                help_context,
                inherit,
            } => {
                let empty = CalcOperand::Const(CalcConst::Empty);
                let fields = [
                    Some(number),
                    source.as_ref(),
                    description.as_ref(),
                    help_file.as_ref(),
                    help_context.as_ref(),
                ];
                let mut mask = 0u32;
                let mut operands = Vec::with_capacity(fields.len());
                for (i, operand) in fields.into_iter().enumerate() {
                    if operand.is_some() {
                        mask |= 1 << i;
                    }
                    operands.push(self.lower_variant_operand(builder, operand.unwrap_or(&empty))?);
                }
                let operands = self.emit_variant_operand_descriptors(builder, module, &operands)?;
                let ptr_ty = module.target_config().pointer_type();
                let mut signature = module.make_signature();
                signature.params = vec![AbiParam::new(ptr_ty); 3];
                signature.params.extend([AbiParam::new(types::I32); 2]);
                signature.returns.push(AbiParam::new(types::I32));
                let signature = builder.import_signature(signature);
                let address = builder
                    .ins()
                    .iconst(ptr_ty, helpers::raise_values as *const u8 as i64);
                let mask = builder.ins().iconst(types::I32, i64::from(mask));
                let inherit = builder
                    .ins()
                    .iconst(types::I32, i64::from(u8::from(*inherit)));
                let call = builder.ins().call_indirect(
                    signature,
                    address,
                    &[self.state, self.run, operands, mask, inherit],
                );
                let status = builder.inst_results(call)[0];
                self.return_if_not_ok(builder, status);
                let ok = builder.ins().iconst(types::I32, i64::from(ST_OK));
                builder.ins().return_(&[ok]);
                Ok(())
            }
            other => Err(JitError::unsupported(format!(
                "terminator not lowered in M4-4: {other:?}"
            ))),
        }
    }

    fn emit_resume(
        &mut self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        target_kind: u32,
        label: usize,
    ) -> Result<(), JitError> {
        let block_slot =
            builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 4, 2));
        let ptr_ty = module.target_config().pointer_type();
        let block_out = builder.ins().stack_addr(ptr_ty, block_slot, 0);
        let target = builder.ins().iconst(types::I32, i64::from(target_kind));
        let label = builder.ins().iconst(types::I32, label as i64);
        let callee = self.import(builder, module, self.imports.resume);
        let call = builder
            .ins()
            .call(callee, &[self.state, target, label, block_out]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        let block = builder.ins().stack_load(types::I32, block_slot, 0);
        self.jump_to_runtime_block(builder, block);
        Ok(())
    }

    fn emit_gosub_return(
        &mut self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
    ) -> Result<(), JitError> {
        let block_slot =
            builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 4, 2));
        let ptr_ty = module.target_config().pointer_type();
        let block_out = builder.ins().stack_addr(ptr_ty, block_slot, 0);
        let callee = self.import(builder, module, self.imports.gosub_pop);
        let call = builder
            .ins()
            .call(callee, &[self.state, self.run, block_out]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        let block = builder.ins().stack_load(types::I32, block_slot, 0);
        self.jump_to_runtime_block(builder, block);
        Ok(())
    }

    fn jump_to_runtime_block(&mut self, builder: &mut FunctionBuilder<'_>, target: Value) {
        // Fault dispatch, Resume and Return use the same table of procedure blocks.
        let dispatch = *self.runtime_dispatch.get_or_insert_with(|| {
            let dispatch = builder.create_block();
            builder.append_block_param(dispatch, types::I32);
            dispatch
        });
        builder.ins().jump(dispatch, &[target.into()]);
    }

    fn lower_operand_i32(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        operand: &CalcOperand,
    ) -> Result<Value, JitError> {
        match operand {
            CalcOperand::Const(CalcConst::I32(value)) => {
                Ok(builder.ins().iconst(types::I32, i64::from(*value)))
            }
            CalcOperand::Const(CalcConst::I16(value)) => {
                Ok(builder.ins().iconst(types::I32, i64::from(*value)))
            }
            CalcOperand::Const(CalcConst::Bool(value)) => {
                let raw = if *value { -1 } else { 0 };
                Ok(builder.ins().iconst(types::I32, raw))
            }
            CalcOperand::Use(place) => {
                self.ensure_i32_numeric_place(*place)?;
                let (area, index) = place_addr(*place);
                let area = builder.ins().iconst(types::I32, i64::from(area));
                let index = builder.ins().iconst(types::I32, index as i64);
                let callee = self.import(builder, module, self.imports.load_i32);
                let call = builder.ins().call(callee, &[self.run, area, index]);
                Ok(builder.inst_results(call)[0])
            }
            other => Err(JitError::unsupported(format!(
                "i32 operand not lowered in M4-4: {other:?}"
            ))),
        }
    }

    fn lower_operand_i64(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        operand: &CalcOperand,
    ) -> Result<Value, JitError> {
        match operand {
            CalcOperand::Const(CalcConst::I64(value)) => {
                Ok(builder.ins().iconst(types::I64, *value))
            }
            CalcOperand::Const(CalcConst::I32(value)) => {
                Ok(builder.ins().iconst(types::I64, i64::from(*value)))
            }
            CalcOperand::Const(CalcConst::I16(value)) => {
                Ok(builder.ins().iconst(types::I64, i64::from(*value)))
            }
            CalcOperand::Const(CalcConst::Bool(value)) => {
                let raw = if *value { -1 } else { 0 };
                Ok(builder.ins().iconst(types::I64, raw))
            }
            CalcOperand::Use(place) => {
                self.ensure_i64_numeric_place(*place)?;
                let (area, index) = place_addr(*place);
                let area = builder.ins().iconst(types::I32, i64::from(area));
                let index = builder.ins().iconst(types::I32, index as i64);
                let callee = self.import(builder, module, self.imports.load_i64);
                let call = builder.ins().call(callee, &[self.run, area, index]);
                Ok(builder.inst_results(call)[0])
            }
            other => Err(JitError::unsupported(format!(
                "i64 operand not lowered in M4-4: {other:?}"
            ))),
        }
    }

    fn lower_operand_currency_i64(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        operand: &CalcOperand,
    ) -> Result<Value, JitError> {
        match operand {
            CalcOperand::Const(CalcConst::Currency(value)) => {
                Ok(builder.ins().iconst(types::I64, *value))
            }
            CalcOperand::Const(CalcConst::I32(value)) => {
                Ok(builder.ins().iconst(types::I64, i64::from(*value) * 10_000))
            }
            CalcOperand::Const(CalcConst::I16(value)) => {
                Ok(builder.ins().iconst(types::I64, i64::from(*value) * 10_000))
            }
            CalcOperand::Use(place) => {
                self.ensure_currency_place(*place)?;
                let (area, index) = place_addr(*place);
                let area = builder.ins().iconst(types::I32, i64::from(area));
                let index = builder.ins().iconst(types::I32, index as i64);
                let callee = self.import(builder, module, self.imports.load_i64);
                let call = builder.ins().call(callee, &[self.run, area, index]);
                Ok(builder.inst_results(call)[0])
            }
            other => Err(JitError::unsupported(format!(
                "Currency operand not lowered in M4-4: {other:?}"
            ))),
        }
    }

    fn lower_operand_f64(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        operand: &CalcOperand,
    ) -> Result<Value, JitError> {
        match operand {
            CalcOperand::Const(CalcConst::F64(bits)) => {
                Ok(builder.ins().f64const(Ieee64::with_bits(*bits)))
            }
            CalcOperand::Const(CalcConst::I32(value)) => Ok(builder
                .ins()
                .f64const(Ieee64::with_float(f64::from(*value)))),
            CalcOperand::Const(CalcConst::I16(value)) => Ok(builder
                .ins()
                .f64const(Ieee64::with_float(f64::from(*value)))),
            CalcOperand::Use(place) => {
                self.ensure_double_place(*place)?;
                let (area, index) = place_addr(*place);
                let area = builder.ins().iconst(types::I32, i64::from(area));
                let index = builder.ins().iconst(types::I32, index as i64);
                let callee = self.import(builder, module, self.imports.load_f64);
                let call = builder.ins().call(callee, &[self.run, area, index]);
                Ok(builder.inst_results(call)[0])
            }
            other => Err(JitError::unsupported(format!(
                "f64 operand not lowered in M4-4: {other:?}"
            ))),
        }
    }

    fn lower_operand_date_f64(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        operand: &CalcOperand,
    ) -> Result<Value, JitError> {
        match operand {
            CalcOperand::Const(CalcConst::Date(bits)) => {
                Ok(builder.ins().f64const(Ieee64::with_bits(*bits)))
            }
            CalcOperand::Const(CalcConst::I32(value)) => Ok(builder
                .ins()
                .f64const(Ieee64::with_float(f64::from(*value)))),
            CalcOperand::Const(CalcConst::I16(value)) => Ok(builder
                .ins()
                .f64const(Ieee64::with_float(f64::from(*value)))),
            CalcOperand::Use(place) => {
                self.ensure_date_place(*place)?;
                let (area, index) = place_addr(*place);
                let area = builder.ins().iconst(types::I32, i64::from(area));
                let index = builder.ins().iconst(types::I32, index as i64);
                let callee = self.import(builder, module, self.imports.load_f64);
                let call = builder.ins().call(callee, &[self.run, area, index]);
                Ok(builder.inst_results(call)[0])
            }
            other => Err(JitError::unsupported(format!(
                "Date operand not lowered in M4-4: {other:?}"
            ))),
        }
    }

    fn lower_operand_f32(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        operand: &CalcOperand,
    ) -> Result<Value, JitError> {
        match operand {
            CalcOperand::Const(CalcConst::F32(bits)) => {
                Ok(builder.ins().f32const(Ieee32::with_bits(*bits)))
            }
            CalcOperand::Const(CalcConst::F64(bits)) => {
                let value = f64::from_bits(*bits) as f32;
                Ok(builder.ins().f32const(Ieee32::with_float(value)))
            }
            CalcOperand::Const(CalcConst::I32(value)) => {
                Ok(builder.ins().f32const(Ieee32::with_float(*value as f32)))
            }
            CalcOperand::Const(CalcConst::I16(value)) => Ok(builder
                .ins()
                .f32const(Ieee32::with_float(f32::from(*value)))),
            CalcOperand::Use(place) => {
                self.ensure_single_place(*place)?;
                let (area, index) = place_addr(*place);
                let area = builder.ins().iconst(types::I32, i64::from(area));
                let index = builder.ins().iconst(types::I32, index as i64);
                let callee = self.import(builder, module, self.imports.load_f32);
                let call = builder.ins().call(callee, &[self.run, area, index]);
                Ok(builder.inst_results(call)[0])
            }
            other => Err(JitError::unsupported(format!(
                "f32 operand not lowered in M4-4: {other:?}"
            ))),
        }
    }

    fn lower_operand_i16_i32(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        operand: &CalcOperand,
    ) -> Result<Value, JitError> {
        match operand {
            CalcOperand::Const(CalcConst::I16(value)) => {
                Ok(builder.ins().iconst(types::I32, i64::from(*value)))
            }
            CalcOperand::Const(CalcConst::I32(value)) => {
                Ok(builder.ins().iconst(types::I32, i64::from(*value)))
            }
            CalcOperand::Use(place) => {
                match place_ty(self.program, self.func, *place)? {
                    CalcTy::Byte | CalcTy::Integer => {}
                    ty => {
                        return Err(JitError::unsupported(format!(
                            "M4-4 Integer operand lowering accepts only Byte/Integer places, got {ty:?} at {place:?}"
                        )));
                    }
                }
                self.lower_operand_i32(builder, module, operand)
            }
            other => Err(JitError::unsupported(format!(
                "Integer operand not lowered in M4-4: {other:?}"
            ))),
        }
    }

    fn lower_operand_u8_i32(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        operand: &CalcOperand,
    ) -> Result<Value, JitError> {
        match operand {
            CalcOperand::Const(CalcConst::I16(value)) => {
                Ok(builder.ins().iconst(types::I32, i64::from(*value)))
            }
            CalcOperand::Const(CalcConst::I32(value)) => {
                Ok(builder.ins().iconst(types::I32, i64::from(*value)))
            }
            CalcOperand::Use(place) => {
                self.ensure_byte_place(*place)?;
                self.lower_operand_i32(builder, module, operand)
            }
            other => Err(JitError::unsupported(format!(
                "Byte operand not lowered in M4-4: {other:?}"
            ))),
        }
    }

    fn lower_operand_bool_i32(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        operand: &CalcOperand,
    ) -> Result<Value, JitError> {
        match operand {
            CalcOperand::Const(CalcConst::Bool(value)) => Ok(builder
                .ins()
                .iconst(types::I32, i64::from(u8::from(*value)))),
            CalcOperand::Const(CalcConst::I32(value)) => Ok(builder
                .ins()
                .iconst(types::I32, i64::from(u8::from(*value != 0)))),
            CalcOperand::Const(CalcConst::I16(value)) => Ok(builder
                .ins()
                .iconst(types::I32, i64::from(u8::from(*value != 0)))),
            CalcOperand::Use(place) => {
                self.ensure_bool_place(*place)?;
                let (area, index) = place_addr(*place);
                let area = builder.ins().iconst(types::I32, i64::from(area));
                let index = builder.ins().iconst(types::I32, index as i64);
                let callee = self.import(builder, module, self.imports.load_bool);
                let call = builder.ins().call(callee, &[self.run, area, index]);
                Ok(builder.inst_results(call)[0])
            }
            other => Err(JitError::unsupported(format!(
                "bool operand not lowered in M4-4: {other:?}"
            ))),
        }
    }

    fn emit_store_i32(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        place: CalcPlace,
        value: Value,
    ) -> Result<(), JitError> {
        let (area, index) = place_addr(place);
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.store_i32);
        let call = builder.ins().call(callee, &[self.run, area, index, value]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_store_i64(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        place: CalcPlace,
        value: Value,
    ) -> Result<(), JitError> {
        let (area, index) = place_addr(place);
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.store_i64);
        let call = builder.ins().call(callee, &[self.run, area, index, value]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_store_currency_i64(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        place: CalcPlace,
        value: Value,
    ) -> Result<(), JitError> {
        let (area, index) = place_addr(place);
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.store_currency_i64);
        let call = builder.ins().call(callee, &[self.run, area, index, value]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_store_f64(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        place: CalcPlace,
        value: Value,
    ) -> Result<(), JitError> {
        let (area, index) = place_addr(place);
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.store_f64);
        let call = builder.ins().call(callee, &[self.run, area, index, value]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_store_date_f64(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        place: CalcPlace,
        value: Value,
    ) -> Result<(), JitError> {
        let (area, index) = place_addr(place);
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.store_date_f64);
        let call = builder.ins().call(callee, &[self.run, area, index, value]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_store_f32(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        place: CalcPlace,
        value: Value,
    ) -> Result<(), JitError> {
        let (area, index) = place_addr(place);
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.store_f32);
        let call = builder.ins().call(callee, &[self.run, area, index, value]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_store_i16(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        place: CalcPlace,
        value: Value,
    ) -> Result<(), JitError> {
        let (area, index) = place_addr(place);
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.store_i16);
        let call = builder.ins().call(callee, &[self.run, area, index, value]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_store_u8(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        place: CalcPlace,
        value: Value,
    ) -> Result<(), JitError> {
        let (area, index) = place_addr(place);
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.store_u8);
        let call = builder.ins().call(callee, &[self.run, area, index, value]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_store_bool(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        place: CalcPlace,
        value: Value,
    ) -> Result<(), JitError> {
        let (area, index) = place_addr(place);
        let area = builder.ins().iconst(types::I32, i64::from(area));
        let index = builder.ins().iconst(types::I32, index as i64);
        let callee = self.import(builder, module, self.imports.store_bool);
        let call = builder.ins().call(callee, &[self.run, area, index, value]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_stmt_boundary(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        clear_temps_from: usize,
    ) -> Result<(), JitError> {
        let state = self.state;
        let clear_temps_from = builder.ins().iconst(types::I32, clear_temps_from as i64);
        let callee = self.import(builder, module, self.imports.stmt_boundary);
        let call = builder
            .ins()
            .call(callee, &[self.run, state, clear_temps_from]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_drain_terminations(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
    ) -> Result<(), JitError> {
        let callee = self.import(builder, module, self.imports.drain_terminations);
        let call = builder.ins().call(callee, &[self.run, self.state]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_add_ref(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        object: &CalcOperand,
    ) -> Result<(), JitError> {
        let operand = self.lower_variant_operand(builder, object)?;
        let operand_ptr = self.emit_variant_operand_descriptors(builder, module, &[operand])?;
        let callee = self.import(builder, module, self.imports.add_ref);
        let call = builder
            .ins()
            .call(callee, &[self.run, self.state, operand_ptr]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn emit_release(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        object: &CalcOperand,
    ) -> Result<(), JitError> {
        let operand = self.lower_variant_operand(builder, object)?;
        let operand_ptr = self.emit_variant_operand_descriptors(builder, module, &[operand])?;
        let callee = self.import(builder, module, self.imports.release);
        let call = builder
            .ins()
            .call(callee, &[self.run, self.state, operand_ptr]);
        let status = builder.inst_results(call)[0];
        self.return_if_not_ok(builder, status);
        Ok(())
    }

    fn return_if_not_ok(&self, builder: &mut FunctionBuilder<'_>, status: Value) {
        let ok = builder
            .ins()
            .icmp_imm(ir::condcodes::IntCC::Equal, status, i64::from(ST_OK));
        let cont = builder.create_block();
        let ret = builder.create_block();
        builder.append_block_param(ret, types::I32);
        if let Some(fault_target) = self.current_fault_target {
            let dispatch = builder.create_block();
            builder.ins().brif(ok, cont, &[], dispatch, &[]);
            builder.switch_to_block(dispatch);
            let is_fault =
                builder
                    .ins()
                    .icmp_imm(ir::condcodes::IntCC::Equal, status, i64::from(ST_FAULT));
            builder
                .ins()
                .brif(is_fault, fault_target, &[], ret, &[status.into()]);
        } else {
            builder.ins().brif(ok, cont, &[], ret, &[status.into()]);
        }

        builder.switch_to_block(ret);
        let code = builder.block_params(ret)[0];
        builder.ins().return_(&[code]);

        builder.switch_to_block(cont);
    }

    fn import(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        id: ClifFuncId,
    ) -> ir::FuncRef {
        module.declare_func_in_func(id, builder.func)
    }

    fn ensure_long_place(&self, place: CalcPlace) -> Result<(), JitError> {
        let ty = place_ty(self.program, self.func, place)?;
        if matches!(ty, CalcTy::Long) {
            Ok(())
        } else {
            Err(JitError::unsupported(format!(
                "M4-4 lowers only Long places for this operation, got {ty:?} at {place:?}"
            )))
        }
    }

    fn ensure_longlong_place(&self, place: CalcPlace) -> Result<(), JitError> {
        let ty = place_ty(self.program, self.func, place)?;
        if matches!(ty, CalcTy::LongLong) {
            Ok(())
        } else {
            Err(JitError::unsupported(format!(
                "M4-4 lowers only LongLong places for this operation, got {ty:?} at {place:?}"
            )))
        }
    }

    fn ensure_currency_place(&self, place: CalcPlace) -> Result<(), JitError> {
        let ty = place_ty(self.program, self.func, place)?;
        if matches!(ty, CalcTy::Currency) {
            Ok(())
        } else {
            Err(JitError::unsupported(format!(
                "M4-4 lowers only Currency places for this operation, got {ty:?} at {place:?}"
            )))
        }
    }

    fn ensure_double_place(&self, place: CalcPlace) -> Result<(), JitError> {
        let ty = place_ty(self.program, self.func, place)?;
        if matches!(ty, CalcTy::Double) {
            Ok(())
        } else {
            Err(JitError::unsupported(format!(
                "M4-4 lowers only Double places for this operation, got {ty:?} at {place:?}"
            )))
        }
    }

    fn ensure_date_place(&self, place: CalcPlace) -> Result<(), JitError> {
        let ty = place_ty(self.program, self.func, place)?;
        if matches!(ty, CalcTy::Date) {
            Ok(())
        } else {
            Err(JitError::unsupported(format!(
                "M4-4 lowers only Date places for this operation, got {ty:?} at {place:?}"
            )))
        }
    }

    fn ensure_single_place(&self, place: CalcPlace) -> Result<(), JitError> {
        let ty = place_ty(self.program, self.func, place)?;
        if matches!(ty, CalcTy::Single) {
            Ok(())
        } else {
            Err(JitError::unsupported(format!(
                "M4-4 lowers only Single places for this operation, got {ty:?} at {place:?}"
            )))
        }
    }

    fn ensure_integer_place(&self, place: CalcPlace) -> Result<(), JitError> {
        let ty = place_ty(self.program, self.func, place)?;
        if matches!(ty, CalcTy::Integer) {
            Ok(())
        } else {
            Err(JitError::unsupported(format!(
                "M4-4 lowers only Integer places for this operation, got {ty:?} at {place:?}"
            )))
        }
    }

    fn ensure_byte_place(&self, place: CalcPlace) -> Result<(), JitError> {
        let ty = place_ty(self.program, self.func, place)?;
        if matches!(ty, CalcTy::Byte) {
            Ok(())
        } else {
            Err(JitError::unsupported(format!(
                "M4-4 lowers only Byte places for this operation, got {ty:?} at {place:?}"
            )))
        }
    }

    fn ensure_i32_numeric_place(&self, place: CalcPlace) -> Result<(), JitError> {
        let ty = place_ty(self.program, self.func, place)?;
        if matches!(
            ty,
            CalcTy::Long | CalcTy::Byte | CalcTy::Integer | CalcTy::Bool
        ) {
            Ok(())
        } else {
            Err(JitError::unsupported(format!(
                "M4-4 lowers only Long/Byte/Integer/Bool places for this operation, got {ty:?} at {place:?}"
            )))
        }
    }

    fn ensure_i64_numeric_place(&self, place: CalcPlace) -> Result<(), JitError> {
        let ty = place_ty(self.program, self.func, place)?;
        if matches!(
            ty,
            CalcTy::LongLong | CalcTy::Long | CalcTy::Byte | CalcTy::Integer
        ) {
            Ok(())
        } else {
            Err(JitError::unsupported(format!(
                "M4-4 lowers only LongLong/Long/Byte/Integer places for this operation, got {ty:?} at {place:?}"
            )))
        }
    }

    fn ensure_bool_place(&self, place: CalcPlace) -> Result<(), JitError> {
        let ty = place_ty(self.program, self.func, place)?;
        if matches!(ty, CalcTy::Bool) {
            Ok(())
        } else {
            Err(JitError::unsupported(format!(
                "M4-4 lowers only Bool places for this operation, got {ty:?} at {place:?}"
            )))
        }
    }

    fn ensure_variant_place(&self, place: CalcPlace) -> Result<(), JitError> {
        let ty = place_ty(self.program, self.func, place)?;
        if matches!(ty, CalcTy::Variant) {
            Ok(())
        } else {
            Err(JitError::unsupported(format!(
                "M4-4 lowers only Variant places for this operation, got {ty:?} at {place:?}"
            )))
        }
    }

    fn ensure_variant_carrier_place(&self, place: CalcPlace) -> Result<(), JitError> {
        let ty = place_ty(self.program, self.func, place)?;
        if is_jit_variant_carrier_ty(ty) {
            Ok(())
        } else {
            Err(JitError::unsupported(format!(
                "JIT object lowering requires a Variant-backed carrier place, got {ty:?} at {place:?}"
            )))
        }
    }

    fn ensure_string_place(&self, place: CalcPlace) -> Result<(), JitError> {
        let ty = place_ty(self.program, self.func, place)?;
        if matches!(ty, CalcTy::Str) {
            Ok(())
        } else {
            Err(JitError::unsupported(format!(
                "M4-4 lowers only String places for this operation, got {ty:?} at {place:?}"
            )))
        }
    }

    fn ensure_fixed_string_place(&self, place: CalcPlace, len: u32) -> Result<(), JitError> {
        let ty = place_ty(self.program, self.func, place)?;
        if matches!(ty, CalcTy::FixedStr(actual) if *actual == len) {
            Ok(())
        } else {
            Err(JitError::unsupported(format!(
                "M4-4 lowers only matching fixed-length String places for this operation, got {ty:?} at {place:?}"
            )))
        }
    }

    fn ensure_proc_ref_place(&self, place: CalcPlace) -> Result<(), JitError> {
        let ty = place_ty(self.program, self.func, place)?;
        if matches!(ty, CalcTy::ProcRef) {
            Ok(())
        } else {
            Err(JitError::unsupported(format!(
                "M4-4 lowers only ProcRef places for this operation, got {ty:?} at {place:?}"
            )))
        }
    }
}

pub(crate) fn declare_program_functions(
    module: &mut impl Module,
    program_index: usize,
    program: &CalcProgram,
) -> Result<Vec<ClifFuncId>, JitError> {
    let sig = entry_signature(module);
    program
        .funcs
        .iter()
        .enumerate()
        .map(|(index, func)| {
            let name = format!(
                "ox$p{program_index}$f{index}${}",
                sanitize_symbol(&func.name)
            );
            module
                .declare_function(&name, Linkage::Local, &sig)
                .map_err(module_err)
        })
        .collect()
}

pub(crate) fn entry_signature(module: &mut impl Module) -> ir::Signature {
    let ptr_ty = module.target_config().pointer_type();
    let mut sig = module.make_signature();
    sig.params.push(AbiParam::new(ptr_ty));
    sig.params.push(AbiParam::new(ptr_ty));
    sig.returns.push(AbiParam::new(types::I32));
    sig
}

pub(crate) fn sanitize_symbol(name: &str) -> String {
    let mut out = String::with_capacity(name.len().max(1));
    for ch in name.chars() {
        if ch == '_' || ch.is_ascii_alphanumeric() {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() { "_".to_string() } else { out }
}

pub(crate) fn collect_static_proc_refs(
    program: &CalcProgram,
    func: &CalcFunc,
) -> HashMap<CalcPlace, ProcRefStaticTarget> {
    let mut refs = HashMap::new();
    for block in &func.blocks {
        for inst in &block.instrs {
            if let CalcInst::LoadProcRef { dst, proc } = inst {
                match refs.get_mut(dst) {
                    None => {
                        refs.insert(*dst, ProcRefStaticTarget::Unique(*proc));
                    }
                    Some(slot) => {
                        *slot = merge_proc_ref_static_target(program, *slot, *proc);
                    }
                }
            }
        }
    }
    refs
}

pub(crate) fn func_has_label_error_handler(func: &CalcFunc) -> bool {
    func.blocks.iter().any(|block| {
        block
            .instrs
            .iter()
            .any(|inst| matches!(inst, CalcInst::SetErrorHandler(ErrorHandler::GotoLabel(_))))
    })
}

pub(crate) fn merge_proc_ref_static_target(
    program: &CalcProgram,
    current: ProcRefStaticTarget,
    next: FuncId,
) -> ProcRefStaticTarget {
    match current {
        ProcRefStaticTarget::Unique(existing) if existing == next => current,
        ProcRefStaticTarget::Unique(existing) | ProcRefStaticTarget::SameSignature(existing)
            if proc_ref_signatures_match(program, existing, next) =>
        {
            ProcRefStaticTarget::SameSignature(existing)
        }
        ProcRefStaticTarget::SameSignature(_) | ProcRefStaticTarget::Unknown => {
            ProcRefStaticTarget::Unknown
        }
        ProcRefStaticTarget::Unique(_) => ProcRefStaticTarget::Unknown,
    }
}

pub(crate) fn proc_ref_signatures_match(program: &CalcProgram, lhs: FuncId, rhs: FuncId) -> bool {
    let (Some(lhs), Some(rhs)) = (program.funcs.get(lhs.0), program.funcs.get(rhs.0)) else {
        return false;
    };
    if lhs.param_count != rhs.param_count {
        return false;
    }
    for index in 0..lhs.param_count {
        let (Some(lhs_param), Some(rhs_param)) = (lhs.locals.get(index), rhs.locals.get(index))
        else {
            return false;
        };
        if lhs_param.ty != rhs_param.ty {
            return false;
        }
        match (lhs_param.param.as_ref(), rhs_param.param.as_ref()) {
            (Some(lhs_info), Some(rhs_info)) => {
                if lhs_info.by_ref != rhs_info.by_ref || lhs_info.variadic != rhs_info.variadic {
                    return false;
                }
            }
            _ => return false,
        }
    }
    proc_return_ty(lhs) == proc_return_ty(rhs)
}

pub(crate) fn proc_return_ty(func: &CalcFunc) -> Option<&CalcTy> {
    func.return_local
        .and_then(|ret| func.locals.get(ret.0).map(|local| &local.ty))
}

pub(crate) fn resolve_vba_library_import(
    program: &CalcProgram,
    import: calcvba_ir::ImportId,
) -> Result<(u32, NativeImplId, bool), JitError> {
    let resolved =
        calcvba_rt_abi::library::resolve_import(program, import).map_err(JitError::unsupported)?;
    Ok((
        resolved.index,
        resolved.implementation,
        resolved.string_typed_alias,
    ))
}

pub(crate) fn resolve_cross_project_proc_import(
    programs: &[&CalcProgram],
    program: &CalcProgram,
    import: calcvba_ir::ImportId,
) -> Result<Option<(usize, FuncId)>, JitError> {
    let imp = program
        .imports
        .get(import.0)
        .ok_or_else(|| JitError::Compile(format!("CallExtern import {} out of range", import.0)))?;
    if imp.unit.eq_ignore_ascii_case("VBA") {
        return Ok(None);
    }
    let Some((program_index, target_program)) = programs
        .iter()
        .enumerate()
        .find(|(_, candidate)| candidate.unit_name.eq_ignore_ascii_case(&imp.unit))
    else {
        return Err(JitError::unsupported(format!(
            "JIT cross-project CallExtern could not resolve unit '{}'",
            imp.unit
        )));
    };
    let export = target_program
        .exports
        .iter()
        .find(|export| export.token.matches(&imp.token))
        .ok_or_else(|| {
            JitError::unsupported(format!(
                "JIT cross-project CallExtern could not resolve export in unit '{}'",
                imp.unit
            ))
        })?;
    let ExportTarget::Proc(proc) = export.target else {
        return Err(JitError::unsupported(
            "JIT cross-project CallExtern resolved to a non-procedure export",
        ));
    };
    Ok(Some((program_index, FuncId(proc))))
}

pub(crate) fn native_impl_index(id: NativeImplId) -> Result<u32, JitError> {
    NativeImplId::ALL
        .iter()
        .position(|candidate| *candidate == id)
        .and_then(|index| u32::try_from(index).ok())
        .ok_or_else(|| {
            JitError::Compile(format!("VBA library id {id:?} is not in NativeImplId::ALL"))
        })
}

pub(crate) fn module_err(err: impl std::fmt::Display) -> JitError {
    JitError::Compile(err.to_string())
}

pub(crate) fn int_compare_cc(op: CmpOp) -> ir::condcodes::IntCC {
    match op {
        CmpOp::Eq => ir::condcodes::IntCC::Equal,
        CmpOp::Ne => ir::condcodes::IntCC::NotEqual,
        CmpOp::Lt => ir::condcodes::IntCC::SignedLessThan,
        CmpOp::Le => ir::condcodes::IntCC::SignedLessThanOrEqual,
        CmpOp::Gt => ir::condcodes::IntCC::SignedGreaterThan,
        CmpOp::Ge => ir::condcodes::IntCC::SignedGreaterThanOrEqual,
    }
}

pub(crate) fn float_compare_cc(op: CmpOp) -> ir::condcodes::FloatCC {
    match op {
        CmpOp::Eq => ir::condcodes::FloatCC::Equal,
        CmpOp::Ne => ir::condcodes::FloatCC::NotEqual,
        CmpOp::Lt => ir::condcodes::FloatCC::LessThan,
        CmpOp::Le => ir::condcodes::FloatCC::LessThanOrEqual,
        CmpOp::Gt => ir::condcodes::FloatCC::GreaterThan,
        CmpOp::Ge => ir::condcodes::FloatCC::GreaterThanOrEqual,
    }
}

#[cfg(all(test, target_os = "windows"))]
mod ownership_tests {
    use super::*;
    /// Native-only: observe Windows virtual-memory mappings in an isolated test process.
    #[test]
    fn unpublished_code_is_freed_on_error_and_unwind() {
        if std::env::var_os("CALCVBA_TEST_UNPUBLISHED_MEMORY").is_none() {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "lowering::ownership_tests::unpublished_code_is_freed_on_error_and_unwind",
                    "--nocapture",
                ])
                .env("CALCVBA_TEST_UNPUBLISHED_MEMORY", "1")
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}{}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
            return;
        }
        for unwind in [false, true] {
            let mut owner = UnpublishedModule(Some(JITModule::new(
                JitConfiguration::native().unwrap().builder(),
            )));
            let mut context = owner.make_context();
            context
                .func
                .signature
                .returns
                .push(AbiParam::new(types::I32));
            let id = owner
                .declare_function("UnpublishedProbe", Linkage::Local, &context.func.signature)
                .unwrap();
            let mut function_context = FunctionBuilderContext::new();
            {
                let mut function = FunctionBuilder::new(&mut context.func, &mut function_context);
                let block = function.create_block();
                function.switch_to_block(block);
                function.seal_all_blocks();
                let value = function.ins().iconst(types::I32, 42);
                function.ins().return_(&[value]);
                function.finalize();
            }
            owner.define_function(id, &mut context).unwrap();
            owner.finalize_definitions().unwrap();
            let pointer = owner.get_finalized_function(id);
            assert!(region::query(pointer).unwrap().is_executable());
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _owned = owner;
                if unwind {
                    panic!("deliberate compiler-unwind probe");
                }
                Err::<(), _>(JitError::unsupported("deliberate late decline"))
            }));
            if unwind {
                assert!(outcome.is_err());
            } else {
                assert!(outcome.unwrap().is_err());
            }
            assert!(
                !region::query(pointer).is_ok_and(|region| region.is_committed()),
                "unpublished generated memory remained mapped"
            );
        }
    }
}
