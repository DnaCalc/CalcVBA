//! Which procedures certainly lower, decided from their instructions alone.
//!
//! Preparing an image reports every shape the JIT refuses, so a procedure may wait for its
//! first call only when nothing in it can be refused. This check is narrower than the lowering:
//! what it does not know is lowered at preparation. Each arm states what the instruction's
//! lowering accepts, and a debug build lowers the admitted procedures to compare the two.

use super::*;

/// A procedure with more slots than this, or an instruction with more operands or characters, is
/// left to the lowering, which knows what a frame, a descriptor list and a helper argument hold.
const MAX_SLOTS: usize = 1 << 20;

/// By program and procedure, whether it certainly lowers.
pub(super) fn surely_lowers(programs: &[&CalcProgram], imports: Imports) -> Vec<Vec<bool>> {
    let literals = Literals::default();
    programs
        .iter()
        .enumerate()
        .map(|(program_index, program)| {
            let globals = program.globals.len() < MAX_SLOTS
                && program
                    .globals
                    .iter()
                    .all(|global| is_jit_supported_slot_ty(&global.ty));
            program
                .funcs
                .iter()
                .map(|func| {
                    // Only the parts that read the program are used; nothing is emitted.
                    let lower = LowerFunc {
                        programs,
                        program_index,
                        program,
                        func,
                        imports,
                        entries: std::ptr::null(),
                        frameless_entries: std::ptr::null(),
                        candidates: None,
                        literals: &literals,
                        blocks: HashMap::new(),
                        static_proc_refs: HashMap::new(),
                        has_label_error_handler: false,
                        run: Value::from_u32(0),
                        state: Value::from_u32(0),
                        current_fault_target: None,
                        runtime_dispatch: None,
                        after_fault: HashMap::new(),
                        site: None,
                        inline: None,
                    };
                    globals && lower.admits_func().unwrap_or(false)
                })
                .collect()
        })
        .collect()
}

impl LowerFunc<'_> {
    fn admits_func(&self) -> Result<bool, JitError> {
        let func = self.func;
        validate_func_shape(func)?;
        let slots = func.locals.len() < MAX_SLOTS
            && func.temps.len() < MAX_SLOTS
            && func
                .locals
                .iter()
                .all(|local| is_jit_supported_slot_ty(&local.ty))
            && func.temps.iter().all(is_jit_supported_slot_ty);
        if !slots || !self.has_block(func.entry) {
            return Ok(false);
        }
        let references: std::collections::HashSet<CalcPlace> = func
            .blocks
            .iter()
            .flat_map(|block| &block.instrs)
            .filter_map(|inst| match inst {
                CalcInst::MakeRef { dst, .. } => Some(*dst),
                _ => None,
            })
            .collect();
        let mut instrs = func.blocks.iter().flat_map(|block| &block.instrs);
        if !instrs.all(|inst| self.has_places(inst)) {
            return Ok(false);
        }
        let narrowed: std::collections::HashSet<CalcPlace> = func
            .blocks
            .iter()
            .flat_map(|block| &block.instrs)
            .filter(|inst| !self.leaves_variant(inst))
            .flat_map(calcvba_ir::analysis::written_places)
            .filter(|place| {
                matches!(place, CalcPlace::Temp(_)) && self.is_variant(*place).unwrap_or(true)
            })
            .collect();
        for block in &func.blocks {
            if !self.has_block(block.id)
                || !block
                    .fault_target
                    .is_none_or(|target| self.has_block(target))
                || !self.admits_terminator(&block.terminator)?
            {
                return Ok(false);
            }
            for (index, inst) in block.instrs.iter().enumerate() {
                if !has_plain_sizes(inst)
                    || replaces_reference(inst, &references)
                    || needs_declared_types(self.func, inst)
                        .iter()
                        .any(|place| narrowed.contains(place) && !self.keeps_variant(inst, place))
                    || !self.admits(inst, &block.instrs[index + 1..], &narrowed)?
                {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    fn has_block(&self, id: BlockId) -> bool {
        self.func
            .blocks
            .get(id.0)
            .is_some_and(|block| block.id == id)
    }

    /// Every place exists. Its type is then one a runtime descriptor can name, which is what
    /// the general path of each instruction needs.
    fn has_places(&self, inst: &CalcInst) -> bool {
        let known = |place| place_ty(self.program, self.func, place).is_ok();
        calcvba_ir::analysis::operands(inst)
            .into_iter()
            .all(|operand| !matches!(operand, CalcOperand::Use(place) if !known(*place)))
            && calcvba_ir::analysis::written_places(inst)
                .into_iter()
                .all(known)
    }

    fn admits_terminator(&self, terminator: &CalcTerminator) -> Result<bool, JitError> {
        Ok(match terminator {
            CalcTerminator::Jump(target) => self.has_block(*target),
            CalcTerminator::Return
            | CalcTerminator::Halt
            | CalcTerminator::Resume
            | CalcTerminator::ResumeNext
            | CalcTerminator::GoSubReturn => true,
            CalcTerminator::ResumeLabel(label) => self.has_block(*label),
            CalcTerminator::GoSub { target, ret } => {
                self.has_block(*target) && self.has_block(*ret)
            }
            CalcTerminator::Raise { .. } => {
                let operands = calcvba_ir::inst::terminator_operands(terminator);
                operands.iter().all(|operand| match operand {
                    CalcOperand::Use(place) => self.ty(*place).is_ok(),
                    CalcOperand::Const(_) => has_plain_text(operand),
                })
            }
            CalcTerminator::Branch {
                cond,
                then_blk,
                else_blk,
            } => {
                self.has_block(*then_blk)
                    && self.has_block(*else_blk)
                    && self.reads(Lane::Bool, cond)?
            }
            CalcTerminator::FaultDispatch {
                resume,
                resume_next,
            } => self.has_block(*resume) && self.has_block(*resume_next),
            _ => false,
        })
    }

    fn ty(&self, place: CalcPlace) -> Result<&CalcTy, JitError> {
        place_ty(self.program, self.func, place)
    }

    fn is_lane(&self, place: CalcPlace, lane: Lane) -> Result<bool, JitError> {
        Ok(Lane::of(self.ty(place)?) == Some(lane))
    }

    fn is_variant(&self, place: CalcPlace) -> Result<bool, JitError> {
        Ok(*self.ty(place)? == CalcTy::Variant)
    }

    fn is_carrier(&self, place: CalcPlace) -> Result<bool, JitError> {
        Ok(is_jit_variant_carrier_ty(self.ty(place)?))
    }

    /// Whether `lower_lane_operand` reads this operand.
    fn reads(&self, lane: Lane, operand: &CalcOperand) -> Result<bool, JitError> {
        use CalcConst as C;
        let place = match operand {
            CalcOperand::Use(place) => Lane::of(self.ty(*place)?),
            CalcOperand::Const(value) => {
                return Ok(match lane {
                    Lane::Bool | Lane::Integer | Lane::Long => {
                        matches!(value, C::I32(_) | C::I16(_) | C::Bool(_))
                    }
                    Lane::Byte => matches!(value, C::I32(_) | C::I16(_)),
                    Lane::LongLong => {
                        matches!(value, C::I64(_) | C::I32(_) | C::I16(_) | C::Bool(_))
                    }
                    Lane::Single => {
                        matches!(value, C::F32(_) | C::F64(_) | C::I32(_) | C::I16(_))
                    }
                    Lane::Double => matches!(value, C::F64(_) | C::I32(_) | C::I16(_)),
                    Lane::Currency => matches!(value, C::Currency(_) | C::I32(_) | C::I16(_)),
                    Lane::Date => matches!(value, C::Date(_) | C::I32(_) | C::I16(_)),
                });
            }
        };
        let Some(place) = place else {
            return Ok(false);
        };
        Ok(match lane {
            Lane::Integer => matches!(place, Lane::Byte | Lane::Integer | Lane::Bool),
            Lane::Long => matches!(place, Lane::Long | Lane::Byte | Lane::Integer | Lane::Bool),
            Lane::LongLong => {
                matches!(
                    place,
                    Lane::LongLong | Lane::Long | Lane::Byte | Lane::Integer
                )
            }
            same => place == same,
        })
    }

    fn all_read(&self, lane: Lane, operands: &[CalcOperand]) -> Result<bool, JitError> {
        for operand in operands {
            if !self.reads(lane, operand)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// `next`: the instructions after this one in its block. `narrowed`: the Variant temporaries
    /// that compiled code may give a type of their own.
    fn admits(
        &self,
        inst: &CalcInst,
        next: &[CalcInst],
        narrowed: &std::collections::HashSet<CalcPlace>,
    ) -> Result<bool, JitError> {
        let both = |lane, lhs, rhs| Ok(self.reads(lane, lhs)? && self.reads(lane, rhs)?);
        Ok(match inst {
            CalcInst::StmtBoundary { .. }
            | CalcInst::SetLineNumber { .. }
            | CalcInst::DrainTerminations
            | CalcInst::AddRef { .. }
            | CalcInst::Release { .. }
            | CalcInst::ValidateAssignment { .. }
            | CalcInst::FieldSet { .. }
            | CalcInst::ErrFieldSet { .. }
            | CalcInst::ClearErr
            | CalcInst::ClearErrOnExit => true,
            CalcInst::SetErrorHandler(handler) => match handler {
                ErrorHandler::GotoLabel(target) => self.has_block(*target),
                ErrorHandler::ResumeNext | ErrorHandler::Goto0 | ErrorHandler::GotoMinus1 => true,
            },
            CalcInst::ForEachEnd { iter: temp } | CalcInst::ReleaseRef { src: temp } => {
                matches!(temp, CalcPlace::Temp(_))
            }

            CalcInst::Assign { dst, value } => {
                let ty = self.ty(*dst)?;
                match Lane::of(ty) {
                    Some(lane) => self.reads(lane, value)?,
                    None => is_jit_variant_carrier_ty(ty),
                }
            }
            CalcInst::Box { dst, from, .. } => {
                self.is_variant(*dst)? && is_jit_supported_slot_ty(from)
            }
            CalcInst::Unbox { dst, to, .. } => {
                self.ensure_unbox_target_place(*dst, to)?;
                raw_unbox_target(to).is_some()
            }
            CalcInst::Coerce { dst, src, target } => match target {
                CalcCoerceTarget::Numeric(target) => {
                    if self.is_variant(*dst)? {
                        return Ok(true);
                    }
                    self.ensure_numeric_target_place(*dst, *target)?;
                    if self.numeric_coerce_requires_variant_helper(src, *target)? {
                        return Ok(true);
                    }
                    let lane = match target {
                        NumericCoerceTarget::Byte
                        | NumericCoerceTarget::Integer
                        | NumericCoerceTarget::Long => Lane::Long,
                        NumericCoerceTarget::LongLong => Lane::LongLong,
                        NumericCoerceTarget::Currency => Lane::Currency,
                        NumericCoerceTarget::Double => Lane::Double,
                        NumericCoerceTarget::Date => Lane::Date,
                        NumericCoerceTarget::Single => Lane::Single,
                        NumericCoerceTarget::Boolean => Lane::Bool,
                    };
                    self.reads(lane, src)?
                        || lane == Lane::Double
                            && matches!(src, CalcOperand::Use(place)
                                if self.is_whole_number(*place)?)
                }
                CalcCoerceTarget::Str => *self.ty(*dst)? == CalcTy::Str,
                CalcCoerceTarget::FixedStr(len) => {
                    self.ensure_fixed_string_place(*dst, *len)?;
                    true
                }
                _ => false,
            },
            CalcInst::Truthy { dst, src } => {
                self.is_lane(*dst, Lane::Bool)?
                    && match src {
                        CalcOperand::Use(place) => {
                            let ty = self.ty(*place)?;
                            Lane::of(ty).is_some()
                                || matches!(
                                    ty,
                                    CalcTy::Variant
                                        | CalcTy::Str
                                        | CalcTy::FixedStr(_)
                                        | CalcTy::Object(_)
                                )
                        }
                        CalcOperand::Const(value) => !matches!(
                            value,
                            CalcConst::Nothing
                                | CalcConst::Missing
                                | CalcConst::Str(_)
                                | CalcConst::NullStr
                        ),
                    }
            }
            CalcInst::LoadProcRef { dst, .. } => *self.ty(*dst)? == CalcTy::ProcRef,
            CalcInst::VariantChanged { dst, .. }
            | CalcInst::CompareObjectIs { dst, .. }
            | CalcInst::TypeOfIs { dst, .. } => self.is_lane(*dst, Lane::Bool)?,

            CalcInst::Arith {
                dst,
                op,
                lhs,
                rhs,
                mode,
            } => self.admits_arith(*dst, *op, *mode, [lhs, rhs])?,
            CalcInst::Div { dst, .. } => {
                matches!(self.ty(*dst)?, CalcTy::Variant | CalcTy::Double)
            }
            CalcInst::Pow { dst, .. } => self.is_lane(*dst, Lane::Double)?,
            // Reads any number, plainly or in the general helper; the plain result is a Double.
            CalcInst::Real {
                dst, to, failed, ..
            } => {
                let number = match failed {
                    Some(failed) => self.is_lane(*failed, Lane::Long)?,
                    None => true,
                };
                number
                    && match Lane::of(self.ty(*dst)?) {
                        Some(Lane::Double) => true,
                        lane => lane.is_some() && *to != NumericCoerceTarget::Double,
                    }
            }
            CalcInst::RaiseNumber { number } => match number {
                CalcOperand::Use(place) => self.is_lane(*place, Lane::Long)?,
                CalcOperand::Const(_) => false,
            },
            CalcInst::Concat { dst, .. } => matches!(
                self.ty(*dst)?,
                CalcTy::Str | CalcTy::FixedStr(_) | CalcTy::Variant
            ),
            CalcInst::Neg { dst, src, mode } => {
                let ty = self.ty(*dst)?;
                let target = match ty {
                    CalcTy::Variant => return Ok(*mode == NumericMode::Widening),
                    CalcTy::Date => return Ok(true),
                    CalcTy::Long => NumericCoerceTarget::Long,
                    CalcTy::Integer => NumericCoerceTarget::Integer,
                    CalcTy::Byte => NumericCoerceTarget::Byte,
                    CalcTy::LongLong => NumericCoerceTarget::LongLong,
                    CalcTy::Currency => NumericCoerceTarget::Currency,
                    CalcTy::Single => NumericCoerceTarget::Single,
                    CalcTy::Double => NumericCoerceTarget::Double,
                    _ => return Ok(false),
                };
                let lane = Lane::of(ty).expect("a numeric type");
                *mode == NumericMode::Checked(target) && self.reads(lane, src)?
            }
            CalcInst::Compare { dst, lhs, rhs, .. } => match self.ty(*dst)? {
                CalcTy::Variant if !matches!(dst, CalcPlace::Temp(_)) => true,
                // Compiled code may know that a Variant temporary gets a Boolean.
                CalcTy::Bool | CalcTy::Variant => {
                    let is_narrowed = |operand: &CalcOperand| matches!(operand, CalcOperand::Use(place) if narrowed.contains(place));
                    for (operand, other) in [(lhs, rhs), (rhs, lhs)] {
                        if is_narrowed(operand) {
                            return Ok(!is_narrowed(other) && self.compares_with_any(other)?);
                        }
                    }
                    for operand in [lhs, rhs] {
                        if self.operand_is_variant_source(operand)?
                            || self.operand_is_static_string_source(operand)?
                            || self.operand_is_object_source(operand)?
                        {
                            return Ok(true);
                        }
                    }
                    let float = self.compare_float_lane(lhs)?;
                    if float != self.compare_float_lane(rhs)? {
                        return Ok(true);
                    }
                    let lanes = [self.compare_i64_lane(lhs)?, self.compare_i64_lane(rhs)?];
                    if lanes[0] != lanes[1] && lanes.contains(&Some(I64CompareLane::Currency)) {
                        return Ok(true);
                    }
                    let lane = match (float, lanes) {
                        (Some(FloatCompareLane::Single), _) => Lane::Single,
                        (Some(FloatCompareLane::Double), _) => Lane::Double,
                        (Some(FloatCompareLane::Date), _) => Lane::Date,
                        (None, [Some(I64CompareLane::Currency), _]) => Lane::Currency,
                        (None, [None, None]) => Lane::Long,
                        (None, _) => Lane::LongLong,
                    };
                    both(lane, lhs, rhs)?
                }
                _ => false,
            },
            CalcInst::Logical { dst, lhs, rhs, .. } => match self.ty(*dst)? {
                CalcTy::Variant => true,
                CalcTy::Bool => both(Lane::Bool, lhs, rhs)?,
                CalcTy::Long => both(Lane::Long, lhs, rhs)?,
                CalcTy::Integer => both(Lane::Integer, lhs, rhs)?,
                CalcTy::LongLong => both(Lane::LongLong, lhs, rhs)?,
                _ => false,
            },
            CalcInst::Not { dst, src } => match (self.ty(*dst)?, src) {
                (CalcTy::Variant, _) => true,
                (CalcTy::Bool, _) => self.reads(Lane::Bool, src)?,
                (CalcTy::Integer, _) => self.reads(Lane::Integer, src)?,
                (CalcTy::LongLong, _) => self.reads(Lane::LongLong, src)?,
                // What does not read as a Long goes to the Variant Not.
                (CalcTy::Long, CalcOperand::Use(_)) => true,
                (CalcTy::Long, CalcOperand::Const(value)) => {
                    matches!(
                        value,
                        CalcConst::F64(_) | CalcConst::Str(_) | CalcConst::Currency(_)
                    ) || self.reads(Lane::Long, src)?
                }
                _ => false,
            },

            CalcInst::CallProc { dst, proc, args } => self.admits_call(*dst, *proc, args)?,
            CalcInst::CallExtern { dst, import, args } => {
                if resolve_cross_project_proc_import(self.programs, self.program, *import)?
                    .is_some()
                {
                    return Ok(false);
                }
                let (_, native, _) = resolve_vba_library_import(self.program, *import)?;
                if native == NativeImplId::TypeName
                    && let Some(dst) = dst
                    && let [CalcArg::ByVal(object)] = &args[..]
                    && self.should_route_project_type_name(object)?
                {
                    return self.is_carrier(*dst);
                }
                self.validate_call_extern_library_shape(*dst, args, native)?;
                self.is_library_destination(*dst)?
            }
            CalcInst::CallNative {
                dst,
                callee: CalcNativeCallee::Builtin(native),
                args,
            } => {
                if *native == NativeImplId::TypeName
                    && let Some(dst) = dst
                    && let [CalcCallArg::Operand(object)] = &args[..]
                    && self.should_route_project_type_name(object)?
                {
                    return self.is_carrier(*dst);
                }
                self.validate_call_native_builtin_shape(*dst, args, *native)?;
                self.is_library_destination(*dst)?
                    && args.iter().all(|arg| {
                        matches!(
                            arg,
                            CalcCallArg::Operand(_) | CalcCallArg::Omitted | CalcCallArg::Const(_)
                        )
                    })
            }
            CalcInst::ComCallEarly { dst, method, .. } => {
                self.program
                    .com_method(*method)
                    .is_some_and(|member| member.name.len() < MAX_SLOTS)
                    && self.is_member_destination(*dst)?
            }
            CalcInst::ComCallLate { dst, .. } | CalcInst::CallByName { dst, .. } => {
                self.is_member_destination(*dst)?
            }

            CalcInst::AsNew { place, binding } => {
                self.is_carrier(*place)?
                    && match binding {
                        CalcAsNew::ProjectClass { class } => fits(class.0),
                        CalcAsNew::ComClass { prog_id } => prog_id.len() < MAX_SLOTS,
                        CalcAsNew::ExternClass { import } => {
                            fits(import.0) && self.has_class(*import)?
                        }
                    }
            }
            CalcInst::NewExtern { dst, import } => {
                self.is_carrier(*dst)? && self.has_class(*import)?
            }
            CalcInst::NewObject { dst, class } | CalcInst::Predeclared { dst, class } => {
                fits(class.0) && self.is_carrier(*dst)?
            }
            CalcInst::FieldGet { dst, .. } | CalcInst::RecordGet { dst, .. } => {
                self.is_carrier(*dst)?
            }
            CalcInst::RecordSet { record, index, .. } => {
                fits(*index) && self.is_carrier(*record)?
            }
            CalcInst::NewRecord { dst, .. } => {
                matches!(self.ty(*dst)?, CalcTy::Variant | CalcTy::Record(_))
            }
            CalcInst::RecordArrayGet {
                dst: place,
                index,
                indices,
                ..
            }
            | CalcInst::RecordArraySet {
                record: place,
                index,
                indices,
                ..
            } => {
                fits(*index)
                    && self.is_carrier(*place)?
                    && !indices.is_empty()
                    && self.all_read(Lane::Long, indices)?
            }
            CalcInst::FieldArrayGet { dst, indices, .. } => {
                self.is_carrier(*dst)? && !indices.is_empty()
            }
            CalcInst::FieldArraySet { indices, .. } => !indices.is_empty(),

            CalcInst::ArrayLiteral {
                dst,
                values,
                aliases,
                ..
            } => {
                (aliases.is_empty() || aliases.len() == values.len())
                    && is_m4_4_variant_array_carrier_ty(self.ty(*dst)?)
            }
            CalcInst::ArrayRedim {
                dst,
                upper_bounds,
                lower_bounds,
                element,
                preserve,
                fixed,
                ..
            } => {
                let ty = self.ty(*dst)?;
                (*ty == CalcTy::Variant || is_m4_4_array_ty_for_element(ty, element))
                    && !(*preserve && *fixed)
                    && !upper_bounds.is_empty()
                    && lower_bounds.len() <= upper_bounds.len()
                    && self.all_read(Lane::Long, upper_bounds)?
                    && self.all_read(Lane::Long, lower_bounds)?
            }
            CalcInst::ArrayGet {
                dst,
                array: CalcOperand::Use(array),
                indices,
            } => {
                let ty = self.ty(*array)?;
                is_m4_4_array_index_carrier_ty(ty)
                    && is_m4_4_array_get_dst_ty_for_array(self.ty(*dst)?, ty)
                    && !indices.is_empty()
                    && self.admits_record_element(ty, next)?
            }
            CalcInst::ArraySet { array, indices, .. } => {
                is_m4_4_array_index_carrier_ty(self.ty(*array)?) && !indices.is_empty()
            }
            CalcInst::ArrayErase { array, element } => {
                let ty = self.ty(*array)?;
                *ty == CalcTy::Variant || is_m4_4_array_ty_for_element(ty, element)
            }
            CalcInst::Bound {
                dst,
                array: CalcOperand::Use(array),
                ..
            } => {
                self.is_lane(*dst, Lane::Long)? && is_m4_4_array_index_carrier_ty(self.ty(*array)?)
            }
            CalcInst::ForEachInit {
                iter,
                source: CalcOperand::Use(_),
            } => self.is_variant(*iter)?,
            CalcInst::ForEachNext {
                iter,
                item,
                has_value,
            } => {
                self.is_variant(*iter)?
                    && self.is_variant(*item)?
                    && self.is_lane(*has_value, Lane::Bool)?
            }
            CalcInst::AddrOf { base, .. } | CalcInst::MakeRef { base, .. } => match base {
                calcvba_ir::CalcAddrBase::Place(place) => self.ty(*place).is_ok(),
                calcvba_ir::CalcAddrBase::ObjectField { .. }
                | calcvba_ir::CalcAddrBase::ExternGlobal(_) => true,
            },
            CalcInst::ErrFieldGet { dst, field } => match field {
                ErrField::Number | ErrField::HelpContext | ErrField::LastDllError => {
                    matches!(self.ty(*dst)?, CalcTy::Long | CalcTy::Variant)
                }
                ErrField::Description | ErrField::Source | ErrField::HelpFile => {
                    matches!(self.ty(*dst)?, CalcTy::Str | CalcTy::Variant)
                }
            },
            CalcInst::ErlGet { dst } => {
                matches!(self.ty(*dst)?, CalcTy::Long | CalcTy::Variant)
            }
            _ => false,
        })
    }

    fn admits_arith(
        &self,
        dst: CalcPlace,
        op: ArithOp,
        mode: NumericMode,
        operands: [&CalcOperand; 2],
    ) -> Result<bool, JitError> {
        let simple = matches!(op, ArithOp::Add | ArithOp::Sub | ArithOp::Mul);
        Ok(match self.ty(dst)? {
            CalcTy::Variant | CalcTy::Date => true,
            CalcTy::Long => mode == NumericMode::Checked(NumericCoerceTarget::Long),
            CalcTy::LongLong => mode == NumericMode::Checked(NumericCoerceTarget::LongLong),
            CalcTy::Byte => mode == NumericMode::Checked(NumericCoerceTarget::Byte),
            CalcTy::Integer => {
                let target = NumericCoerceTarget::Integer;
                let mut long = false;
                for operand in operands {
                    if self.numeric_coerce_requires_variant_helper(operand, target)? {
                        return Ok(mode == NumericMode::Checked(target));
                    }
                    long |= matches!(operand, CalcOperand::Use(place)
                        if self.is_lane(*place, Lane::Long)?);
                }
                // A Long that no helper converts is read only when it is a known constant.
                mode == NumericMode::Checked(target) && !long
            }
            CalcTy::Currency => {
                mode == NumericMode::Widening
                    || simple && mode == NumericMode::Checked(NumericCoerceTarget::Currency)
            }
            CalcTy::Single => {
                mode == NumericMode::Widening
                    || simple && mode == NumericMode::Checked(NumericCoerceTarget::Single)
            }
            // `\` and `Mod` give a whole number, which the lowering does not put in a Double.
            CalcTy::Double => {
                simple
                    && matches!(
                        mode,
                        NumericMode::Widening | NumericMode::Checked(NumericCoerceTarget::Double)
                    )
            }
            _ => false,
        })
    }

    fn admits_call(
        &self,
        dst: Option<CalcPlace>,
        proc: FuncId,
        args: &[CalcArg],
    ) -> Result<bool, JitError> {
        let Some(callee) = self.program.funcs.get(proc.0) else {
            return Ok(false);
        };
        if let Some(dst) = dst {
            let Some(ret) = callee.return_local.and_then(|ret| callee.locals.get(ret.0)) else {
                return Ok(false);
            };
            if !is_jit_static_call_ty(&ret.ty)
                || !is_m4_4_call_return_destination_ty(self.ty(dst)?, &ret.ty)
            {
                return Ok(false);
            }
        }
        if args.len() != callee.param_count || callee.locals.len() >= MAX_SLOTS {
            return Ok(false);
        }
        for (index, arg) in args.iter().enumerate() {
            validate_static_scalar_call_arg(callee, index, arg)?;
            let param = &callee.locals[index];
            let info = param.param.as_ref().expect("a validated parameter");
            let admitted = match arg {
                CalcArg::Omitted => true,
                CalcArg::ByVal(CalcOperand::Use(place)) if info.variadic => {
                    is_m4_4_dynamic_variant_array_ty(self.ty(*place)?)
                }
                CalcArg::ByVal(_) if info.variadic => false,
                CalcArg::ByVal(_) if info.by_ref => true,
                CalcArg::ByVal(operand) => match Lane::of(&param.ty) {
                    Some(lane) => self.reads(lane, operand)?,
                    None => is_jit_variant_carrier_ty(&param.ty),
                },
                CalcArg::ByRef(place) => {
                    let given = self.ty(*place)?;
                    *given == param.ty
                        || matches!((given, &param.ty),
                            (CalcTy::Array(given, _), CalcTy::Array(wanted, _))
                                if given == wanted)
                        || param.ty == CalcTy::Variant && given.is_byref_variant_reference()
                        || matches!(place, CalcPlace::Temp(_)) && *given == CalcTy::Variant
                }
            };
            if !admitted {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Whether a comparison lowers with this operand on one side and a number of any type on the
    /// other. A Boolean and a LongLong have no common form.
    fn compares_with_any(&self, operand: &CalcOperand) -> Result<bool, JitError> {
        Ok(match operand {
            CalcOperand::Use(place) => {
                let ty = self.ty(*place)?;
                !matches!(Lane::of(ty), Some(Lane::Bool | Lane::LongLong))
                    && (Lane::of(ty).is_some()
                        || matches!(
                            ty,
                            CalcTy::Variant | CalcTy::Str | CalcTy::FixedStr(_) | CalcTy::Object(_)
                        ))
            }
            CalcOperand::Const(value) => matches!(
                value,
                CalcConst::I16(_)
                    | CalcConst::I32(_)
                    | CalcConst::F32(_)
                    | CalcConst::F64(_)
                    | CalcConst::Date(_)
                    | CalcConst::Currency(_)
                    | CalcConst::Str(_)
                    | CalcConst::NullStr
            ),
        })
    }

    /// Whether `refine` never gives a Variant temporary this instruction writes a type of its
    /// own. What is not listed may.
    fn leaves_variant(&self, inst: &CalcInst) -> bool {
        let numbers =
            |ty: &CalcTy| matches!(ty, CalcTy::Array(element, _) if Lane::of(element).is_some());
        match inst {
            CalcInst::RecordGet { .. }
            | CalcInst::RecordSet { .. }
            | CalcInst::RecordArrayGet { .. }
            | CalcInst::RecordArraySet { .. }
            | CalcInst::NewRecord { .. }
            | CalcInst::ComCallEarly { .. }
            | CalcInst::ComCallLate { .. }
            | CalcInst::CallByName { .. }
            | CalcInst::ArrayLiteral { .. }
            | CalcInst::ArrayRedim { .. }
            | CalcInst::ArraySet { .. }
            | CalcInst::ArrayErase { .. }
            | CalcInst::ForEachInit { .. }
            | CalcInst::ForEachNext { .. }
            | CalcInst::MakeRef { .. } => true,
            CalcInst::ArrayGet {
                array: CalcOperand::Use(array),
                ..
            } => self.ty(*array).is_ok_and(|ty| !numbers(ty)),
            CalcInst::FieldGet { object, field, .. }
            | CalcInst::FieldArrayGet { object, field, .. } => {
                crate::refine::own_field(self.program, self.func, object, *field)
                    .is_none_or(|own| Lane::of(&own.ty).is_none() && !numbers(&own.ty))
            }
            CalcInst::CallProc { proc, .. } => {
                let returned = self
                    .program
                    .funcs
                    .get(proc.0)
                    .and_then(|callee| callee.locals.get(callee.return_local?.0));
                returned.is_some_and(|local| Lane::of(&local.ty).is_none())
            }
            CalcInst::CallExtern { import, .. } => matches!(
                resolve_vba_library_import(self.program, *import),
                Ok((_, NativeImplId::Split | NativeImplId::Filter, _))
            ),
            _ => false,
        }
    }

    /// Whether `inst` itself writes this Variant temporary, and in a way that keeps `refine` from
    /// giving it another type. A block no path reaches is not lowered.
    fn keeps_variant(&self, inst: &CalcInst, place: &CalcPlace) -> bool {
        self.leaves_variant(inst) && calcvba_ir::analysis::written_places(inst).contains(place)
    }

    /// The lowering reads or writes a field of a record element in place, by its offset.
    fn admits_record_element(&self, array: &CalcTy, next: &[CalcInst]) -> Result<bool, JitError> {
        let CalcTy::Array(element, _) = array else {
            return Ok(true);
        };
        let CalcTy::Record(record) = element.as_ref() else {
            return Ok(true);
        };
        let layout = calcvba_rt_abi::vba_record_layout_for_program_record(self.program, *record)
            .map_err(JitError::Compile)?;
        let fields = layout.fields().len();
        Ok(u32::try_from(layout.size()).is_ok()
            && next.iter().take(2).all(|inst| match inst {
                CalcInst::RecordGet { index, .. } | CalcInst::RecordSet { index, .. } => {
                    *index < fields
                }
                _ => true,
            }))
    }

    fn is_library_destination(&self, dst: Option<CalcPlace>) -> Result<bool, JitError> {
        dst.map_or(Ok(true), |dst| {
            Ok(is_m4_4_call_extern_destination_ty(self.ty(dst)?))
        })
    }

    fn is_member_destination(&self, dst: Option<CalcPlace>) -> Result<bool, JitError> {
        dst.map_or(Ok(true), |dst| self.is_carrier(dst))
    }

    fn has_class(&self, import: calcvba_ir::ImportId) -> Result<bool, JitError> {
        if !is_vba_collection_import(self.program, import)? {
            resolve_cross_project_class(self.programs, self.program, import)?;
        }
        Ok(true)
    }
}

/// Whether scalar code would store into a place that holds a `MakeRef` reference anywhere in the
/// procedure: the plan gives such a temporary no scalar lane.
fn replaces_reference(inst: &CalcInst, references: &std::collections::HashSet<CalcPlace>) -> bool {
    matches!(inst,
        CalcInst::Arith { dst, .. } | CalcInst::Neg { dst, .. } | CalcInst::Coerce { dst, .. }
            if references.contains(dst))
}

/// The places an arm of [`LowerFunc::admits`] judges by their declared types. Compiled code may
/// give a Variant temporary a number's type (`refine.rs`), which these instructions do not take
/// or lower in another way. The others lower for every type their operands can have.
fn needs_declared_types(func: &CalcFunc, inst: &CalcInst) -> Vec<CalcPlace> {
    let used = |operands: [&CalcOperand; 2]| {
        let places = operands.into_iter().filter_map(|operand| match operand {
            CalcOperand::Use(place) => Some(*place),
            CalcOperand::Const(_) => None,
        });
        places.collect()
    };
    let is_integer = |place: CalcPlace| {
        let ty = match place {
            CalcPlace::Local(id) => func.locals.get(id.0).map(|local| &local.ty),
            CalcPlace::Temp(id) => func.temps.get(id.0),
            CalcPlace::Global(_) => None,
        };
        ty.is_none_or(|ty| *ty == CalcTy::Integer)
    };
    match inst {
        CalcInst::ArrayGet {
            array: CalcOperand::Use(place),
            ..
        }
        | CalcInst::Bound {
            array: CalcOperand::Use(place),
            ..
        }
        | CalcInst::ArraySet { array: place, .. }
        | CalcInst::ArrayErase { array: place, .. }
        | CalcInst::ArrayRedim { dst: place, .. }
        | CalcInst::RecordSet { record: place, .. }
        | CalcInst::RecordArraySet { record: place, .. } => vec![*place],
        CalcInst::Arith { dst, lhs, rhs, .. } if is_integer(*dst) => used([lhs, rhs]),
        _ => Vec::new(),
    }
}

/// An index the helper ABI passes as an `i32`.
fn fits(index: usize) -> bool {
    i32::try_from(index).is_ok()
}

/// Every operand list and text of the instruction is of ordinary size.
fn has_plain_sizes(inst: &CalcInst) -> bool {
    let operands = calcvba_ir::analysis::operands(inst);
    let counts = match inst {
        CalcInst::CallProc { args, .. } | CalcInst::CallExtern { args, .. } => args.len(),
        CalcInst::CallNative { args, .. }
        | CalcInst::CallByName { args, .. }
        | CalcInst::ComCallEarly { args, .. }
        | CalcInst::ComCallLate { args, .. } => args.len(),
        CalcInst::ArrayLiteral { aliases, .. } => aliases.len(),
        CalcInst::NewRecord { fields, .. } => fields.len(),
        _ => 0,
    };
    let text = match inst {
        CalcInst::TypeOfIs { type_name, .. } => type_name.len(),
        CalcInst::ValidateAssignment {
            target_type_name, ..
        } => target_type_name.len(),
        CalcInst::ComCallLate { name, .. } => name.len(),
        _ => 0,
    };
    let names = match inst {
        CalcInst::CallByName { args, .. }
        | CalcInst::ComCallEarly { args, .. }
        | CalcInst::ComCallLate { args, .. } => args
            .iter()
            .all(|arg| !matches!(arg, CalcCallArg::Named { name, .. } if name.len() >= MAX_SLOTS)),
        _ => true,
    };
    operands.len().max(counts).max(text) < MAX_SLOTS
        && names
        && operands.into_iter().all(has_plain_text)
}

fn has_plain_text(operand: &CalcOperand) -> bool {
    !matches!(operand, CalcOperand::Const(CalcConst::Str(text)) if text.len() >= MAX_SLOTS)
}
