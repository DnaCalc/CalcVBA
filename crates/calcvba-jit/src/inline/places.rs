//! Elements and fields inside arrays and records, reached where they are: `r.Values(i)`,
//! `UBound(r.Values)`, and `a(i)`, `a(i).f` or `r.Values(i)` passed ByRef.

use super::*;
use calcvba_ir::{BoundWhich, CalcAddrBase, CalcAddrStep};
use calcvba_runtime::VbaRecordFieldKind as Kind;
use calcvba_runtime::safe_array::{SafeArrayBound, VT_DISPATCH_VALUE, VT_VARIANT_VALUE};

/// One step of a path whose types are known.
enum Step<'a> {
    /// An element of `size` bytes in an array variable that holds elements of `vartype`, or in
    /// the array a slot points at.
    Element {
        vartype: Option<u16>,
        size: u32,
        subscripts: &'a [CalcOperand],
    },
    /// An element of an array that lies in its record.
    Inside {
        bounds: Vec<SafeArrayBound>,
        size: u32,
        subscripts: &'a [CalcOperand],
    },
    Field(usize),
}

/// A path from a variable, and what it leads to.
pub(crate) struct Way<'a> {
    place: CalcPlace,
    steps: Vec<Step<'a>>,
    kind: Kind,
}

/// Where a path led.
struct Found {
    address: Value,
    /// The descriptors of the arrays on the path.
    arrays: Vec<Value>,
}

fn size_of_element(kind: &Kind) -> Option<u32> {
    let (size, align) = kind.storage_shape().ok()?;
    u32::try_from(size.next_multiple_of(align)).ok()
}

/// The `VARTYPE` of storage that holds `kind`.
fn vartype(kind: &Kind) -> Option<u16> {
    Some(match kind {
        Kind::String => VarType::String as u16,
        Kind::Variant => VT_VARIANT_VALUE,
        Kind::Object => VT_DISPATCH_VALUE,
        Kind::Record(_) => VarType::Record as u16,
        Kind::DynamicArray { element } if !matches!(**element, Kind::Record(_)) => {
            calcvba_automation::abi::VT_ARRAY | element.array_element_vartype().ok()?
        }
        kind => field_lane(kind)?.vartype(),
    })
}

/// Whether these instructions start with a reference to a field that is released right away, or
/// that only `LBound` or `UBound` sees.
pub(crate) fn reference_in_passing(insts: &[CalcInst]) -> bool {
    let [
        CalcInst::MakeRef {
            dst: made, path, ..
        },
        rest @ ..,
    ] = insts
    else {
        return false;
    };
    match rest {
        [CalcInst::ReleaseRef { src }, ..] => {
            src == made
                && path
                    .iter()
                    .all(|step| matches!(step, CalcAddrStep::Field(_)))
        }
        [
            CalcInst::Bound {
                array: CalcOperand::Use(array),
                ..
            },
            CalcInst::ReleaseRef { src },
            ..,
        ] => array == made && src == made,
        _ => false,
    }
}

impl LowerFunc<'_> {
    pub(crate) fn kind_of(&self, ty: &CalcTy) -> Option<Kind> {
        Some(match ty {
            CalcTy::Bool => Kind::Boolean,
            CalcTy::Byte => Kind::Byte,
            CalcTy::Integer => Kind::Integer,
            CalcTy::Long => Kind::Long,
            CalcTy::LongLong => Kind::LongLong,
            CalcTy::Single => Kind::Single,
            CalcTy::Double => Kind::Double,
            CalcTy::Currency => Kind::Currency,
            CalcTy::Date => Kind::Date,
            CalcTy::Str => Kind::String,
            CalcTy::Variant => Kind::Variant,
            CalcTy::Object(_) => Kind::Object,
            CalcTy::Record(id) => Kind::Record(
                calcvba_rt_abi::vba_record_layout_for_program_record(self.program, *id).ok()?,
            ),
            _ => return None,
        })
    }

    /// What a path from a variable leads to, when compiled code can walk it.
    pub(crate) fn kind_at(
        &self,
        place: CalcPlace,
        path: &[CalcAddrStep],
    ) -> Result<Option<Kind>, JitError> {
        let path = path.iter().map(|step| match step {
            CalcAddrStep::Field(index) => Ok(*index),
            CalcAddrStep::Index(indices) => Err(indices.as_slice()),
        });
        Ok(self.way(place, path)?.map(|way| way.kind))
    }

    /// The way from a variable along `path`, when compiled code can walk it.
    fn way<'o>(
        &self,
        place: CalcPlace,
        path: impl Iterator<Item = Result<usize, &'o [CalcOperand]>>,
    ) -> Result<Option<Way<'o>>, JitError> {
        if self.inline.is_none()
            || self.frameless().is_some() && self.reference(place).is_none()
            || matches!(place, CalcPlace::Temp(_))
        {
            return Ok(None);
        }
        let ty = self.declared_ty(place)?;
        let by_ref = self.is_reference(place);
        if by_ref && self.reference(place).is_none() {
            return Ok(None);
        }
        let mut steps = Vec::new();
        let mut kind = None;
        for step in path {
            let (step, next) = match (step, kind) {
                (Err(subscripts), before) => {
                    if subscripts.is_empty()
                        || !subscripts
                            .iter()
                            .all(|index| self.can_lower_direct_i32_operand(index))
                    {
                        return Ok(None);
                    }
                    let element = match (&before, ty) {
                        (None, CalcTy::Array(element, _)) => self.kind_of(element),
                        (None, CalcTy::Variant) if !by_ref => Some(Kind::Variant),
                        (
                            Some(Kind::DynamicArray { element } | Kind::FixedArray { element, .. }),
                            _,
                        ) => Some((**element).clone()),
                        _ => None,
                    };
                    let Some((element, size)) =
                        element.and_then(|kind| size_of_element(&kind).map(|size| (kind, size)))
                    else {
                        return Ok(None);
                    };
                    let step = match before {
                        Some(Kind::FixedArray { bounds, .. })
                            if bounds.len() == subscripts.len() =>
                        {
                            Step::Inside {
                                bounds,
                                size,
                                subscripts,
                            }
                        }
                        Some(Kind::FixedArray { .. }) => return Ok(None),
                        before => {
                            let held = vartype(&element);
                            if before.is_none() && held.is_none() {
                                return Ok(None);
                            }
                            Step::Element {
                                vartype: held.filter(|_| before.is_none()),
                                size,
                                subscripts,
                            }
                        }
                    };
                    (step, element)
                }
                (Ok(index), before) => {
                    let layout = match (before, ty) {
                        (None, ty @ CalcTy::Record(_)) => self.kind_of(ty),
                        (before, _) => before,
                    };
                    let Some(Kind::Record(layout)) = layout else {
                        return Ok(None);
                    };
                    let Some(field) = layout.fields().get(index) else {
                        return Ok(None);
                    };
                    (Step::Field(field.offset()), field.kind().clone())
                }
            };
            steps.push(step);
            kind = Some(next);
        }
        Ok(kind.map(|kind| Way { place, steps, kind }))
    }

    /// The address of a record's fields, for a variable or a ByRef parameter that holds one.
    pub(crate) fn emit_record_data(
        &self,
        builder: &mut FunctionBuilder<'_>,
        record: CalcPlace,
        other: ir::Block,
    ) -> Result<Value, JitError> {
        // A frameless procedure gets the address itself.
        if self.frameless().is_some()
            && let Some(reference) = self.reference(record)
        {
            return Ok(reference.payload);
        }
        let Some(view) = self.view(record, None, 0) else {
            return self.emit_held_record(builder, record, other);
        };
        let known = view.data(builder);
        let [unknown, found] = self.branches(builder);
        let data = builder.append_block_param(found, POINTER);
        builder
            .ins()
            .brif(known, found, &[known.into()], unknown, &[]);
        self.enter_cold(builder, unknown);
        let held = self.emit_held_record(builder, record, other)?;
        view.keep(builder, held, &[]);
        builder.ins().jump(found, &[held.into()]);
        self.enter(builder, found);
        Ok(data)
    }

    /// The same as the variable's cell has it.
    fn emit_held_record(
        &self,
        builder: &mut FunctionBuilder<'_>,
        record: CalcPlace,
        other: ir::Block,
    ) -> Result<Value, JitError> {
        // A ByRef parameter's cell leads to the caller's.
        let cell = match self.reference(record) {
            Some(Reference { payload, header }) => {
                let held = builder.create_block();
                builder.ins().brif(payload, held, &[], other, &[]);
                self.enter(builder, held);
                header
            }
            None if self.is_reference(record) => {
                return Err(JitError::Compile(
                    "a record parameter has no reference".into(),
                ));
            }
            None => {
                let (base, offset) = self.slot_address(record)?;
                builder.ins().iadd_imm(base, i64::from(offset))
            }
        };
        let vartype = builder.ins().load(types::I16, trusted(), cell, 0);
        let vartype = builder.ins().icmp_imm(
            ir::condcodes::IntCC::Equal,
            vartype,
            i64::from(VarType::Record as u16),
        );
        let [record, owned] = self.branches(builder);
        builder.ins().brif(vartype, record, &[], other, &[]);
        self.enter(builder, record);
        // A record of another program has its description in the second pointer.
        let info = calcvba_automation::abi::RECINFO_OFFSET as i32;
        let info = builder.ins().load(POINTER, trusted(), cell, info);
        builder.ins().brif(info, other, &[], owned, &[]);
        self.enter(builder, owned);
        let held = builder.ins().load(POINTER, trusted(), cell, PAYLOAD);
        let start = calcvba_automation::vba_record::VbaRecord::START_OFFSET as i32;
        Ok(builder.ins().load(POINTER, trusted(), held, start))
    }

    /// Walk to where `way` leads. Control goes to `other` for an array that is not allocated or
    /// has another shape, a subscript outside its bounds or a variable that holds something else.
    fn emit_way(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        way: &Way<'_>,
        other: ir::Block,
    ) -> Result<Value, JitError> {
        Ok(self
            .emit_way_from(builder, module, way, other, false)?
            .address)
    }

    /// The same, with the descriptors of the arrays on the way if `described`.
    fn emit_way_from(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        way: &Way<'_>,
        other: ir::Block,
        described: bool,
    ) -> Result<Found, JitError> {
        let mut at = None;
        let mut arrays = Vec::new();
        let mut steps = way.steps.as_slice();
        if let [
            Step::Field(field),
            Step::Element {
                size, subscripts, ..
            },
            rest @ ..,
        ] = steps
            && !described
            && let Some(view) = self.view(way.place, Some(*field), subscripts.len())
        {
            steps = rest;
            let subscripts = self.lower_subscripts(builder, module, subscripts)?;
            at = Some(self.emit_viewed_element(
                builder,
                module,
                view,
                *size,
                &subscripts,
                |builder, module| {
                    let record = self.emit_record_data(builder, way.place, other)?;
                    let slot = (record, *field as i32);
                    self.emit_element_in(builder, module, slot, *size, &subscripts, other)
                },
            )?);
        }
        for step in steps {
            at = Some(match step {
                Step::Field(offset) => {
                    let record = match at {
                        None => self.emit_record_data(builder, way.place, other)?,
                        Some(at) => at,
                    };
                    builder.ins().iadd_imm(record, *offset as i64)
                }
                Step::Element {
                    vartype,
                    size,
                    subscripts,
                } => {
                    let subscripts = self.lower_subscripts(builder, module, subscripts)?;
                    let element = match (at, vartype) {
                        (None, Some(vartype)) => self.emit_described_element(
                            builder,
                            module,
                            ArrayAt::Variable(way.place),
                            (*vartype, *size),
                            &subscripts,
                            other,
                        )?,
                        (Some(at), _) => self.emit_element_in(
                            builder,
                            module,
                            (at, 0),
                            *size,
                            &subscripts,
                            other,
                        )?,
                        (None, None) => {
                            return Err(JitError::Compile("an array has an element type".into()));
                        }
                    };
                    arrays.push(element.descriptor);
                    element.address
                }
                Step::Inside {
                    bounds,
                    size,
                    subscripts,
                } => {
                    let subscripts = self.lower_subscripts(builder, module, subscripts)?;
                    // As a descriptor has them, the last dimension first.
                    let bounds: Vec<_> = bounds
                        .iter()
                        .rev()
                        .map(|bound| {
                            let lower = i64::from(bound.lower);
                            let count = i64::from(bound.count);
                            (
                                builder.ins().iconst(types::I32, lower),
                                builder.ins().iconst(types::I32, count),
                            )
                        })
                        .collect();
                    let pointer = module.target_config().pointer_type();
                    let position =
                        self.emit_position(builder, pointer, &bounds, &subscripts, other)?;
                    let distance = builder.ins().imul_imm(position, i64::from(*size));
                    let at = at.ok_or_else(|| {
                        JitError::Compile("an array inside a record has a record".into())
                    })?;
                    builder.ins().iadd(at, distance)
                }
            });
        }
        let address = at.ok_or_else(|| JitError::Compile("a way has a step".into()))?;
        Ok(Found { address, arrays })
    }

    /// Read an element of an array in a record.
    pub(crate) fn emit_record_array_get<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        dst: CalcPlace,
        record: &CalcOperand,
        (field, indices): (usize, &[CalcOperand]),
        general: impl Fn(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<(), JitError> {
        let way = match record {
            CalcOperand::Use(place) => self.way(*place, [Ok(field), Err(indices)].into_iter())?,
            CalcOperand::Const(_) => None,
        };
        let Some(way) = way else {
            return general(builder, module);
        };
        let lane = field_lane(&way.kind);
        let cell = match (lane, &way.kind, self.place_ty(dst)?) {
            (Some(lane), ..) if self.place_lane(dst)? == Some(lane) && !self.is_reference(dst) => {
                None
            }
            (None, Kind::String, CalcTy::Variant | CalcTy::Str)
            | (None, Kind::Variant, CalcTy::Variant) => {
                let Some(out) = self.slot_cell(builder, dst)? else {
                    return general(builder, module);
                };
                Some(out)
            }
            _ => return general(builder, module),
        };
        let in_memory = self.inline_state().steps_in_memory.get();
        let [other, next] = self.ways_on(builder);
        let element = self.emit_way(builder, module, &way, other)?;
        match (lane, cell) {
            (Some(lane), _) => {
                let value = self.load_payload(builder, lane, element, 0);
                self.store_scalar(builder, module, dst, lane, value)?;
            }
            (None, Some(out)) if matches!(way.kind, Kind::String) => {
                let address = helper!(plain::rt_jit_plain_text_element_get);
                self.emit_plain(builder, module, address, &[element, out], &general)?;
            }
            (None, Some(out)) => {
                self.emit_copy_cell(builder, module, (element, out), plain::COPY, &general)?;
            }
            (None, None) => unreachable!("a value that is no number has a cell"),
        }
        builder.ins().jump(next, &[]);
        if self.frameless().is_some() {
            self.enter(builder, next);
            return Ok(());
        }
        self.enter_cold(builder, other);
        general(builder, module)?;
        if let Some(lane) = lane {
            if self.is_settled(dst, lane) {
                self.settle_slot(builder, module, dst, lane)?;
            }
            self.reload(builder, dst)?;
        }
        self.rejoin(builder, in_memory, next);
        Ok(())
    }

    /// Write an element of an array in a record.
    pub(crate) fn emit_record_array_set<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        record: CalcPlace,
        (field, indices): (usize, &[CalcOperand]),
        value: &CalcOperand,
        general: impl Fn(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<(), JitError> {
        let Some(way) = self.way(record, [Ok(field), Err(indices)].into_iter())? else {
            return general(builder, module);
        };
        let lane = field_lane(&way.kind);
        let scalar = match (lane, value) {
            (Some(lane), CalcOperand::Use(place)) if self.place_lane(*place)? == Some(lane) => {
                self.load_scalar(builder, module, *place)?
            }
            (Some(lane), CalcOperand::Const(value)) => {
                constant_scalar(builder, value).filter(|(_, given)| *given == lane)
            }
            _ => None,
        };
        let source = match way.kind {
            Kind::String | Kind::Variant => self.read_cell(builder, module, value, 0)?,
            _ => None,
        };
        if scalar.is_none() && source.is_none() {
            return general(builder, module);
        }
        let in_memory = self.inline_state().steps_in_memory.get();
        let [other, next] = self.ways_on(builder);
        let element = self.emit_way(builder, module, &way, other)?;
        let how = self.takes(value);
        match (scalar, source) {
            (Some((value, lane)), _) => {
                self.keep_for_undo(builder, lane, element)?;
                self.store_payload(builder, lane, value, element);
            }
            (None, Some(source)) if matches!(way.kind, Kind::String) => {
                let take = builder.ins().iconst(types::I32, i64::from(how));
                let address = helper!(plain::rt_jit_plain_text_element_set);
                let args = [source, element, take];
                self.emit_plain(builder, module, address, &args, &general)?;
            }
            (None, Some(source)) => {
                self.emit_copy_cell(builder, module, (source, element), how, &general)?;
            }
            (None, None) => unreachable!("a value to write"),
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

    /// Read an element of an array of any type that a Variant variable or parameter holds.
    pub(crate) fn emit_any_element_get<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        (dst, array, indices): (CalcPlace, &CalcOperand, &[CalcOperand]),
        general: impl FnOnce(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<(), JitError> {
        let CalcOperand::Use(place @ (CalcPlace::Local(_) | CalcPlace::Global(_))) = array else {
            return general(builder, module);
        };
        if self.inline.is_none()
            || self.frameless().is_some()
            || *self.declared_ty(*place)? != CalcTy::Variant
            || *self.place_ty(dst)? != CalcTy::Variant
            || indices.is_empty()
            || !indices
                .iter()
                .all(|index| self.can_lower_direct_i32_operand(index))
        {
            return general(builder, module);
        }
        let Some(out) = self.slot_cell(builder, dst)? else {
            return general(builder, module);
        };
        let subscripts = self.lower_subscripts(builder, module, indices)?;
        let count = u32::try_from(subscripts.len())
            .map_err(|_| JitError::unsupported("an array has too many dimensions"))?;
        let list = builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            count * 4,
            2,
        ));
        for (nth, subscript) in (0i32..).zip(subscripts) {
            builder.ins().stack_store(subscript, list, nth * 4);
        }
        let list = builder.ins().stack_addr(POINTER, list, 0);
        let (area, index) = place_addr(*place);
        let [area, index, count] = [i64::from(area), i64::from(index), i64::from(count)]
            .map(|value| builder.ins().iconst(types::I32, value));
        let address = helper!(plain::rt_jit_plain_any_element);
        let args = [self.run, area, index, list, count, out];
        self.emit_plain(builder, module, address, &args, general)
    }

    /// The next element of a `For Each` loop over the array in a variable.
    pub(crate) fn emit_for_each_next<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        (iterator, item, has_value): (CalcPlace, CalcPlace, CalcPlace),
        general: impl FnOnce(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<(), JitError> {
        let CalcPlace::Temp(iterator) = iterator else {
            return general(builder, module);
        };
        if self.inline.is_none()
            || *self.place_ty(item)? != CalcTy::Variant
            || *self.place_ty(has_value)? != CalcTy::Bool
        {
            return general(builder, module);
        }
        let (Some(item), Some(has_value)) = (
            self.slot_cell(builder, item)?,
            self.slot_cell(builder, has_value)?,
        ) else {
            return general(builder, module);
        };
        let iterator = builder.ins().iconst(types::I32, iterator.0 as i64);
        let address = helper!(plain::rt_jit_plain_for_each);
        let args = [self.run, iterator, item, has_value];
        self.emit_plain(builder, module, address, &args, general)
    }

    /// The address `way` leads to.
    pub(crate) fn emit_way_to(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        way: &Way<'_>,
        other: ir::Block,
    ) -> Result<Value, JitError> {
        self.emit_way(builder, module, way, other)
    }

    /// Call the frameless form of a procedure with elements or fields as ByRef arguments, for
    /// which the IR makes references just before. Answers how many instructions that covered.
    pub(crate) fn emit_call_with_elements(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        at: (usize, usize),
        insts: &[CalcInst],
    ) -> Result<usize, JitError> {
        let mut made = Vec::new();
        for inst in insts {
            let CalcInst::MakeRef {
                dst: CalcPlace::Temp(temp),
                base: CalcAddrBase::Place(place),
                path,
            } = inst
            else {
                break;
            };
            let path = path.iter().map(|step| match step {
                CalcAddrStep::Field(index) => Ok(*index),
                CalcAddrStep::Index(indices) => Err(indices.as_slice()),
            });
            // Another reference to the same temporary, or one that needs the runtime.
            if made.iter().any(|(known, _)| known == temp) {
                return Ok(0);
            }
            let Some(way) = self.way(*place, path)? else {
                return Ok(0);
            };
            // An array of another element type can stand in for none.
            if vartype(&way.kind).is_none() {
                return Ok(0);
            }
            made.push((*temp, way));
        }
        let count = made.len();
        let released = |temp: &calcvba_ir::TempId| {
            insts.iter().skip(count + 1).take(count).any(|inst| {
                matches!(inst, CalcInst::ReleaseRef { src: CalcPlace::Temp(released) }
                    if released == temp)
            })
        };
        let Some(call @ CalcInst::CallProc { dst, proc, args }) = insts.get(count) else {
            return Ok(0);
        };
        if count == 0 || !made.iter().all(|(temp, _)| released(temp)) {
            return Ok(0);
        }
        let covered = 2 * count + 1;
        self.forget_stored();
        let called = self.emit_frameless_call(
            builder,
            module,
            *dst,
            *proc,
            args,
            made,
            |builder, module| {
                for (offset, inst) in insts[..covered].iter().enumerate() {
                    if offset == count {
                        self.at.set((at.0, at.1 + offset));
                        self.begin_inst(builder, call)?;
                        self.lower_ordinary_call(builder, module, *dst, *proc, args)?;
                        self.settle_writes(builder, module, call)?;
                    } else {
                        self.lower_block_inst(builder, module, (at.0, at.1 + offset), inst)?;
                    }
                }
                // It is in its place already.
                if let Some(dst) = dst {
                    self.mark_stored(*dst);
                }
                Ok(())
            },
        )?;
        Ok(if called { covered } else { 0 })
    }

    /// `MakeRef`: let a temporary name an element or a field while a call has it.
    pub(crate) fn emit_reference<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        dst: CalcPlace,
        (base, path): (&CalcAddrBase, &[CalcAddrStep]),
        general: impl Fn(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<(), JitError> {
        let (CalcAddrBase::Place(place), CalcPlace::Temp(temp)) = (base, dst) else {
            return general(builder, module);
        };
        let path = path.iter().map(|step| match step {
            CalcAddrStep::Field(index) => Ok(*index),
            CalcAddrStep::Index(indices) => Err(indices.as_slice()),
        });
        let Some(way) = self.way(*place, path)? else {
            return general(builder, module);
        };
        let locked = way
            .steps
            .iter()
            .filter(|step| matches!(step, Step::Element { .. }))
            .count();
        let Some(vartype) = vartype(&way.kind).filter(|_| locked <= 2) else {
            return general(builder, module);
        };
        let layout = match &way.kind {
            Kind::Record(layout) => self.literals.layout(self.symbols, builder, layout),
            _ => builder.ins().iconst(POINTER, 0),
        };
        let in_memory = self.inline_state().steps_in_memory.get();
        let [other, next] = self.branches(builder);
        let found = self.emit_way_from(builder, module, &way, other, true)?;
        let none = builder.ins().iconst(POINTER, 0);
        let array = |nth: usize| found.arrays.get(nth).copied().unwrap_or(none);
        let args = [
            self.run,
            builder.ins().iconst(types::I32, temp.0 as i64),
            builder.ins().iconst(types::I32, i64::from(vartype)),
            found.address,
            array(0),
            array(1),
            layout,
        ];
        let address = helper!(plain::rt_jit_plain_reference);
        self.emit_plain(builder, module, address, &args, &general)?;
        builder.ins().jump(next, &[]);
        self.enter_cold(builder, other);
        general(builder, module)?;
        self.rejoin(builder, in_memory, next);
        Ok(())
    }

    /// `LBound` and `UBound` of an array in a variable, or of one in a record or an array for
    /// which the IR makes a reference. Answers how many instructions that covered.
    pub(crate) fn emit_bound_in_place(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        at: (usize, usize),
        insts: &[CalcInst],
    ) -> Result<usize, JitError> {
        // `With record.Field` may end up making a reference that nothing uses.
        if let [
            CalcInst::MakeRef {
                base: CalcAddrBase::Place(place),
                path,
                ..
            },
            CalcInst::ReleaseRef { .. },
            ..,
        ] = insts
            && reference_in_passing(insts)
        {
            let path = path.iter().map(|step| match step {
                CalcAddrStep::Field(index) => Ok(*index),
                CalcAddrStep::Index(indices) => Err(indices.as_slice()),
            });
            return Ok(if self.way(*place, path)?.is_some() {
                2
            } else {
                0
            });
        }
        let (way, bound, used) = match insts {
            [
                CalcInst::MakeRef {
                    dst: CalcPlace::Temp(made),
                    base: CalcAddrBase::Place(place),
                    path,
                },
                bound @ CalcInst::Bound {
                    array: CalcOperand::Use(CalcPlace::Temp(array)),
                    ..
                },
                CalcInst::ReleaseRef {
                    src: CalcPlace::Temp(released),
                },
                ..,
            ] if made == array && made == released => {
                let path = path.iter().map(|step| match step {
                    CalcAddrStep::Field(index) => Ok(*index),
                    CalcAddrStep::Index(indices) => Err(indices.as_slice()),
                });
                (self.way(*place, path)?, bound, 3)
            }
            [bound @ CalcInst::Bound { .. }, ..] => (None, bound, 1),
            _ => return Ok(0),
        };
        let CalcInst::Bound {
            dst,
            which,
            array,
            dimension,
        } = bound
        else {
            return Ok(0);
        };
        let dimension = match dimension {
            None => 1,
            Some(CalcOperand::Const(CalcConst::I16(number))) if *number > 0 => i64::from(*number),
            Some(CalcOperand::Const(CalcConst::I32(number))) if *number > 0 => i64::from(*number),
            Some(_) => return Ok(0),
        };
        if self.inline.is_none() || self.place_lane(*dst)? != Some(Lane::Long) {
            return Ok(0);
        }
        let in_memory = self.inline_state().steps_in_memory.get();
        let [other, next] = self.ways_on(builder);
        let require = |builder: &mut FunctionBuilder<'_>, condition: Value| {
            let [next] = self.branches(builder);
            builder.ins().brif(condition, next, &[], other, &[]);
            self.enter(builder, next);
        };
        let (cell, offset) = match (&way, array) {
            (Some(way), _) if matches!(way.kind, Kind::DynamicArray { .. }) => {
                (self.emit_way(builder, module, way, other)?, 0)
            }
            (Some(_), _) => return Ok(0),
            (None, CalcOperand::Use(place @ (CalcPlace::Local(_) | CalcPlace::Global(_))))
                if used == 1 =>
            {
                let typed = matches!(self.declared_ty(*place)?, CalcTy::Array(..));
                match self.reference(*place) {
                    Some(reference) if typed => {
                        require(builder, reference.payload);
                        (reference.payload, 0)
                    }
                    None if !self.is_reference(*place)
                        && (typed || matches!(self.declared_ty(*place)?, CalcTy::Variant)) =>
                    {
                        let (base, offset) = self.slot_address(*place)?;
                        let held = builder.ins().load(types::I16, trusted(), base, offset);
                        let kind = builder.ins().band_imm(held, 0xF000);
                        let is_array = builder.ins().icmp_imm(
                            ir::condcodes::IntCC::Equal,
                            kind,
                            i64::from(calcvba_automation::abi::VT_ARRAY),
                        );
                        require(builder, is_array);
                        (base, offset + PAYLOAD)
                    }
                    _ => return Ok(0),
                }
            }
            _ => return Ok(0),
        };
        use calcvba_automation::safe_array::layout;
        let descriptor = builder.ins().load(POINTER, trusted(), cell, offset);
        require(builder, descriptor);
        let rank = builder
            .ins()
            .uload16(POINTER, trusted(), descriptor, layout::DIMENSIONS as i32);
        // The descriptor has the last dimension first.
        let entry = builder.ins().iadd_imm(rank, -dimension);
        let exists = builder
            .ins()
            .icmp(ir::condcodes::IntCC::UnsignedLessThan, entry, rank);
        require(builder, exists);
        let distance = builder.ins().imul_imm(entry, layout::BOUND_SIZE as i64);
        let entry = builder.ins().iadd(descriptor, distance);
        let mut value =
            builder
                .ins()
                .load(types::I32, trusted(), entry, layout::LOWER_BOUND as i32);
        if *which == BoundWhich::Upper {
            let count = builder
                .ins()
                .load(types::I32, trusted(), entry, layout::COUNT as i32);
            value = builder.ins().iadd(value, count);
            value = builder.ins().iadd_imm(value, -1);
        }
        self.store_scalar(builder, module, *dst, Lane::Long, value)?;
        builder.ins().jump(next, &[]);
        if self.frameless().is_some() {
            self.enter(builder, next);
            return Ok(used);
        }
        self.enter_cold(builder, other);
        for (offset, inst) in insts[..used].iter().enumerate() {
            self.lower_block_inst(builder, module, (at.0, at.1 + offset), inst)?;
        }
        self.rejoin(builder, in_memory, next);
        Ok(used)
    }
}
