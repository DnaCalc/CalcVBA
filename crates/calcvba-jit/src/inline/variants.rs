//! Operators on Variants that hold numbers.
//!
//! A Variant says in its first word what it holds. Code here tests for the types that numbers
//! mostly have (Double, Long and Integer, and Boolean for a condition) and computes on them
//! itself. Everything else goes to the helpers: other types, texts, objects, a result that
//! overflows, a comparison with a NaN. The rules are those of `arith::number_pair`.

use super::*;
use calcvba_rt_abi::{RT_NUMERIC_CHECKED_DOUBLE, RT_NUMERIC_WIDENING};
use ir::condcodes::{FloatCC, IntCC};

const INTEGER: i64 = VarType::Integer as i64;
const LONG: i64 = VarType::Long as i64;
const DOUBLE: i64 = VarType::Double as i64;
const BOOLEAN: i64 = VarType::Boolean as i64;
const STRING: i64 = VarType::String as i64;

/// An operand that may be a number.
#[derive(Clone, Copy)]
enum Operand {
    Known(Number),
    /// The cell of a Variant, or of a Double temporary, which can hold something else.
    Cell(Value),
}

#[derive(Clone, Copy)]
enum Number {
    Double(Value),
    /// A Long, or an Integer when `short` is not zero, as 32 bits.
    Whole {
        value: Value,
        short: Value,
    },
}

/// Where an operator leaves its result.
#[derive(Clone, Copy)]
enum Target {
    /// A typed variable in a register.
    Register(Lane),
    /// A cell, which owns nothing unless it is a Variant's or a String's.
    Cell { cell: Value, may_own: bool },
}

impl LowerFunc<'_> {
    /// `None` when the operand never is a number this module computes with.
    fn number_operand(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &impl Module,
        operand: &CalcOperand,
    ) -> Result<Option<Operand>, JitError> {
        let known = match operand {
            CalcOperand::Const(value) => constant_scalar(builder, value),
            CalcOperand::Use(place) => {
                if self.is_reference(*place) {
                    return Ok(None);
                }
                match self.place_lane(*place)? {
                    Some(Lane::Integer | Lane::Long) => {
                        self.load_scalar(builder, module, *place)?
                    }
                    Some(Lane::Double) if self.register(*place).is_some() => {
                        self.load_scalar(builder, module, *place)?
                    }
                    None if *self.place_ty(*place)? != CalcTy::Variant => None,
                    None | Some(Lane::Double) => {
                        return Ok(self.slot_cell(builder, *place)?.map(Operand::Cell));
                    }
                    Some(_) => None,
                }
            }
        };
        Ok(known.and_then(|(value, lane)| {
            Some(Operand::Known(match lane {
                Lane::Double => Number::Double(value),
                Lane::Integer | Lane::Long => Number::Whole {
                    value,
                    short: builder
                        .ins()
                        .iconst(types::I8, i64::from(lane == Lane::Integer)),
                },
                _ => return None,
            }))
        }))
    }

    /// Emit `then` for each type of number `operand` can have. Control goes to `other` when it
    /// holds something else. `then` ends its block.
    fn for_each_number(
        &self,
        builder: &mut FunctionBuilder<'_>,
        operand: Operand,
        other: ir::Block,
        mut then: impl FnMut(&mut FunctionBuilder<'_>, Number),
    ) {
        let cell = match operand {
            Operand::Known(number) => return then(builder, number),
            Operand::Cell(cell) => cell,
        };
        let held = builder.ins().load(types::I16, trusted(), cell, 0);
        let is_double = builder.ins().icmp_imm(IntCC::Equal, held, DOUBLE);
        let [double, not_double, whole] = self.branches(builder);
        builder.ins().brif(is_double, double, &[], not_double, &[]);
        self.enter(builder, double);
        let value = builder.ins().load(types::F64, trusted(), cell, PAYLOAD);
        then(builder, Number::Double(value));
        self.enter(builder, not_double);
        // Integer is 2 and Long 3.
        let kind = builder.ins().band_imm(held, !1 & 0xFFFF);
        let is_whole = builder.ins().icmp_imm(IntCC::Equal, kind, INTEGER);
        builder.ins().brif(is_whole, whole, &[], other, &[]);
        self.enter(builder, whole);
        let short = builder.ins().icmp_imm(IntCC::Equal, held, INTEGER);
        let long = builder.ins().load(types::I32, trusted(), cell, PAYLOAD);
        let integer = builder.ins().load(types::I16, trusted(), cell, PAYLOAD);
        let integer = builder.ins().sextend(types::I32, integer);
        let value = builder.ins().select(short, integer, long);
        then(builder, Number::Whole { value, short });
    }

    /// Emit `doubles` for two Doubles or a Double and a whole number, and `wholes` for two whole
    /// numbers: blocks that take the operands, and for `wholes` whether both are Integers.
    fn split_number_pair(
        &self,
        builder: &mut FunctionBuilder<'_>,
        (left, right): (Operand, Operand),
        other: ir::Block,
        (doubles, wholes): (ir::Block, Option<ir::Block>),
    ) {
        let as_double = |builder: &mut FunctionBuilder<'_>, number: Number| match number {
            Number::Double(value) => value,
            Number::Whole { value, .. } => builder.ins().fcvt_from_sint(types::F64, value),
        };
        self.for_each_number(builder, left, other, |builder, left| {
            self.for_each_number(builder, right, other, |builder, right| {
                if let Some(wholes) = wholes
                    && let Number::Whole {
                        value: left,
                        short: left_short,
                    } = left
                    && let Number::Whole {
                        value: right,
                        short: right_short,
                    } = right
                {
                    let short = builder.ins().band(left_short, right_short);
                    let arguments = [left.into(), right.into(), short.into()];
                    builder.ins().jump(wholes, &arguments);
                    return;
                }
                let left = as_double(builder, left);
                let right = as_double(builder, right);
                builder.ins().jump(doubles, &[left.into(), right.into()]);
            });
        });
    }

    fn target(
        &self,
        builder: &mut FunctionBuilder<'_>,
        dst: CalcPlace,
    ) -> Result<Option<Target>, JitError> {
        if self.inline.is_none() || self.frameless().is_some() {
            return Ok(None);
        }
        if let Some((_, lane)) = self.register(dst) {
            return Ok(Some(Target::Register(lane)));
        }
        let may_own = self.place_lane(dst)?.is_none();
        Ok(self
            .slot_cell(builder, dst)?
            .map(|cell| Target::Cell { cell, may_own }))
    }

    /// Leave for `other` when the target holds something a number cannot simply replace.
    fn require_free(&self, builder: &mut FunctionBuilder<'_>, target: Target, other: ir::Block) {
        let Target::Cell {
            cell,
            may_own: true,
        } = target
        else {
            return;
        };
        let held = builder.ins().load(types::I16, trusted(), cell, 0);
        let free = builder
            .ins()
            .icmp_imm(IntCC::UnsignedLessThan, held, STRING);
        // A Boolean owns nothing either; conditions keep one.
        let condition = builder.ins().icmp_imm(IntCC::Equal, held, BOOLEAN);
        let free = builder.ins().bor(free, condition);
        let next = builder.create_block();
        builder.ins().brif(free, next, &[], other, &[]);
        self.enter(builder, next);
    }

    fn store_target(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        (dst, target): (CalcPlace, Target),
        lane: Lane,
        value: Value,
    ) -> Result<(), JitError> {
        match target {
            Target::Register(_) => {
                self.store_scalar(builder, module, dst, lane, value)?;
            }
            Target::Cell { cell, .. } => self.store_cell(builder, cell, 0, lane, value),
        }
        Ok(())
    }

    /// The path through the helpers, and the end of both.
    fn finish_with_helper<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        (dst, target): (CalcPlace, Target),
        [other, next]: [ir::Block; 2],
        general: impl FnOnce(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<(), JitError> {
        let in_memory = self.inline_state().steps_in_memory.get();
        self.enter_cold(builder, other);
        general(builder, module)?;
        if let Target::Register(lane) = target {
            self.settle_slot(builder, module, dst, lane)?;
            self.reload(builder, dst)?;
        }
        self.rejoin(builder, in_memory, next);
        Ok(())
    }

    /// `+`, `-`, `*` and `/` when an operand's type is only known at run time. False when the
    /// helpers have to do it all.
    pub(super) fn emit_number_arith<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        dst: CalcPlace,
        (op, mode): (u32, u32),
        operands: [&CalcOperand; 2],
        general: impl FnOnce(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<bool, JitError> {
        let divides = op == RT_ARITH_DIV;
        let gives_double = divides || mode == RT_NUMERIC_CHECKED_DOUBLE;
        if !(divides || matches!(op, RT_ARITH_ADD | RT_ARITH_SUB | RT_ARITH_MUL))
            || !(gives_double || mode == RT_NUMERIC_WIDENING)
        {
            return Ok(false);
        }
        let Some(target) = self.target(builder, dst)? else {
            return Ok(false);
        };
        if matches!(target, Target::Register(lane) if lane != Lane::Double) {
            return Ok(false);
        }
        let Some(pair) = self.number_pair(builder, module, operands, !gives_double)? else {
            return Ok(false);
        };
        let [other, next, doubles] = self.branches(builder);
        for _ in operands {
            builder.append_block_param(doubles, types::F64);
        }
        let wholes = (!gives_double).then(|| {
            let wholes = builder.create_block();
            for ty in [types::I32, types::I32, types::I8] {
                builder.append_block_param(wholes, ty);
            }
            wholes
        });
        self.require_free(builder, target, other);
        self.split_number_pair(builder, pair, other, (doubles, wholes));

        self.enter(builder, doubles);
        let &[left, right] = builder.block_params(doubles) else {
            unreachable!("two operands");
        };
        let value = match op {
            RT_ARITH_ADD => builder.ins().fadd(left, right),
            RT_ARITH_SUB => builder.ins().fsub(left, right),
            RT_ARITH_MUL => builder.ins().fmul(left, right),
            _ => builder.ins().fdiv(left, right),
        };
        let magnitude = builder.ins().fabs(value);
        let largest = builder.ins().f64const(f64::MAX);
        // False for a NaN too.
        let finite = builder
            .ins()
            .fcmp(FloatCC::LessThanOrEqual, magnitude, largest);
        let store = builder.create_block();
        builder.ins().brif(finite, store, &[], other, &[]);
        self.enter(builder, store);
        self.store_target(builder, module, (dst, target), Lane::Double, value)?;
        builder.ins().jump(next, &[]);

        if let Some(wholes) = wholes {
            self.enter(builder, wholes);
            let &[left, right, short] = builder.block_params(wholes) else {
                unreachable!("two operands and their size");
            };
            if let Target::Cell { cell, .. } = target {
                let left = builder.ins().sextend(types::I64, left);
                let right = builder.ins().sextend(types::I64, right);
                let value = match op {
                    RT_ARITH_ADD => builder.ins().iadd(left, right),
                    RT_ARITH_SUB => builder.ins().isub(left, right),
                    _ => builder.ins().imul(left, right),
                };
                // Two Integers give an Integer, other pairs a Long. A larger result goes to the
                // helper, which takes the next type.
                let narrow = builder.ins().ireduce(types::I16, value);
                let narrow = builder.ins().sextend(types::I64, narrow);
                let long = builder.ins().ireduce(types::I32, value);
                let long = builder.ins().sextend(types::I64, long);
                let kept = builder.ins().select(short, narrow, long);
                let fits = builder.ins().icmp(IntCC::Equal, kept, value);
                let store = builder.create_block();
                builder.ins().brif(fits, store, &[], other, &[]);
                self.enter(builder, store);
                let integer = builder.ins().iconst(types::I64, INTEGER);
                let header = builder.ins().iconst(types::I64, LONG);
                let header = builder.ins().select(short, integer, header);
                let word = builder.ins().band_imm(value, 0xFFFF);
                let double_word = builder.ins().band_imm(value, 0xFFFF_FFFF);
                let payload = builder.ins().select(short, word, double_word);
                builder.ins().store(trusted(), header, cell, 0);
                builder.ins().store(trusted(), payload, cell, PAYLOAD);
                builder.ins().jump(next, &[]);
            } else {
                builder.ins().jump(other, &[]);
            }
        }
        self.finish_with_helper(builder, module, (dst, target), [other, next], general)?;
        Ok(true)
    }

    /// Both operands, when each may be a number. Unless `open`, the type of one is only known
    /// at run time.
    fn number_pair(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &impl Module,
        [left, right]: [&CalcOperand; 2],
        open: bool,
    ) -> Result<Option<(Operand, Operand)>, JitError> {
        let Some(left) = self.number_operand(builder, module, left)? else {
            return Ok(None);
        };
        let Some(right) = self.number_operand(builder, module, right)? else {
            return Ok(None);
        };
        let open = open || matches!((left, right), (Operand::Cell(_), _) | (_, Operand::Cell(_)));
        Ok(open.then_some((left, right)))
    }

    /// A comparison when an operand's type is only known at run time. False when the helpers
    /// have to do it all.
    pub(super) fn emit_number_compare<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        dst: CalcPlace,
        op: CmpOp,
        operands: [&CalcOperand; 2],
        general: impl FnOnce(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<bool, JitError> {
        let Some(target) = self.target(builder, dst)? else {
            return Ok(false);
        };
        if !matches!(self.place_lane(dst)?, None | Some(Lane::Bool)) {
            return Ok(false);
        }
        let Some(pair) = self.number_pair(builder, module, operands, false)? else {
            return Ok(false);
        };
        let [other, next, doubles, wholes, store] = self.branches(builder);
        for _ in operands {
            builder.append_block_param(doubles, types::F64);
        }
        for ty in [types::I32, types::I32, types::I8] {
            builder.append_block_param(wholes, ty);
        }
        builder.append_block_param(store, types::I8);
        self.require_free(builder, target, other);
        self.split_number_pair(builder, pair, other, (doubles, Some(wholes)));

        self.enter(builder, doubles);
        let &[left, right] = builder.block_params(doubles) else {
            unreachable!("two operands");
        };
        let answer = builder.ins().fcmp(float_compare_cc(op), left, right);
        let ordered = builder.ins().fcmp(FloatCC::Ordered, left, right);
        builder
            .ins()
            .brif(ordered, store, &[answer.into()], other, &[]);

        self.enter(builder, wholes);
        let &[left, right, _] = builder.block_params(wholes) else {
            unreachable!("two operands and their size");
        };
        let answer = builder.ins().icmp(int_compare_cc(op), left, right);
        builder.ins().jump(store, &[answer.into()]);

        self.enter(builder, store);
        let answer = builder.block_params(store)[0];
        self.store_target(builder, module, (dst, target), Lane::Bool, answer)?;
        builder.ins().jump(next, &[]);
        self.finish_with_helper(builder, module, (dst, target), [other, next], general)?;
        Ok(true)
    }

    /// Whether a Variant is a true condition. False when the helpers have to do it all.
    pub(super) fn emit_number_truthy<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        dst: CalcPlace,
        src: &CalcOperand,
        general: impl FnOnce(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<bool, JitError> {
        let Some(target) = self.target(builder, dst)? else {
            return Ok(false);
        };
        if self.place_lane(dst)? != Some(Lane::Bool) {
            return Ok(false);
        }
        let Some(source @ Operand::Cell(cell)) = self.number_operand(builder, module, src)? else {
            return Ok(false);
        };
        let [other, next, condition, number, store] = self.branches(builder);
        builder.append_block_param(store, types::I8);
        let held = builder.ins().load(types::I16, trusted(), cell, 0);
        let is_condition = builder.ins().icmp_imm(IntCC::Equal, held, BOOLEAN);
        builder
            .ins()
            .brif(is_condition, condition, &[], number, &[]);
        self.enter(builder, condition);
        let value = builder.ins().load(types::I16, trusted(), cell, PAYLOAD);
        let answer = builder.ins().icmp_imm(IntCC::NotEqual, value, 0);
        builder.ins().jump(store, &[answer.into()]);
        self.enter(builder, number);
        self.for_each_number(builder, source, other, |builder, number| match number {
            Number::Double(value) => {
                let zero = builder.ins().f64const(0.0);
                let answer = builder.ins().fcmp(FloatCC::NotEqual, value, zero);
                let ordered = builder.ins().fcmp(FloatCC::Ordered, value, zero);
                builder
                    .ins()
                    .brif(ordered, store, &[answer.into()], other, &[]);
            }
            Number::Whole { value, .. } => {
                let answer = builder.ins().icmp_imm(IntCC::NotEqual, value, 0);
                builder.ins().jump(store, &[answer.into()]);
            }
        });
        self.enter(builder, store);
        let answer = builder.block_params(store)[0];
        self.store_target(builder, module, (dst, target), Lane::Bool, answer)?;
        builder.ins().jump(next, &[]);
        self.finish_with_helper(builder, module, (dst, target), [other, next], general)?;
        Ok(true)
    }

    /// Convert a Variant to a Double, Long or Integer. False when the helpers have to do it all.
    pub(super) fn emit_number_conversion<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        dst: CalcPlace,
        lane: Lane,
        src: &CalcOperand,
        general: impl FnOnce(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<bool, JitError> {
        let Some(target) = self.target(builder, dst)? else {
            return Ok(false);
        };
        if self.place_lane(dst)? != Some(lane) {
            return Ok(false);
        }
        let Some(source @ Operand::Cell(cell)) = self.number_operand(builder, module, src)? else {
            return Ok(false);
        };
        let [other, next, store] = self.branches(builder);
        builder.append_block_param(store, lane.register());
        let mut double = None;
        self.for_each_number(builder, source, other, |builder, number| {
            let (value, fits) = match (number, lane) {
                (Number::Double(value), Lane::Double) => {
                    // Its header may carry a workbook observation, which the copy keeps.
                    let block = builder.create_block();
                    builder.append_block_param(block, types::F64);
                    builder.ins().jump(block, &[value.into()]);
                    double = Some(block);
                    return;
                }
                (Number::Double(value), _) => {
                    let (whole, fits) = round_to_whole(builder, value, lane);
                    (whole, Some(fits))
                }
                (Number::Whole { value, .. }, Lane::Double) => {
                    (builder.ins().fcvt_from_sint(types::F64, value), None)
                }
                (Number::Whole { value, .. }, Lane::Integer) => {
                    let narrow = builder.ins().ireduce(types::I16, value);
                    let narrow = builder.ins().sextend(types::I32, narrow);
                    let fits = builder.ins().icmp(IntCC::Equal, narrow, value);
                    (value, Some(fits))
                }
                (Number::Whole { value, .. }, _) => (value, None),
            };
            match fits {
                Some(fits) => {
                    builder.ins().brif(fits, store, &[value.into()], other, &[]);
                }
                None => {
                    builder.ins().jump(store, &[value.into()]);
                }
            }
        });
        if let Some(double) = double {
            self.enter(builder, double);
            let value = builder.block_params(double)[0];
            let header = builder.ins().load(types::I64, trusted(), cell, 0);
            self.store_target(builder, module, (dst, target), lane, value)?;
            self.set_header(builder, dst, header)?;
            builder.ins().jump(next, &[]);
        }
        self.enter(builder, store);
        let value = builder.block_params(store)[0];
        self.store_target(builder, module, (dst, target), lane, value)?;
        builder.ins().jump(next, &[]);
        self.finish_with_helper(builder, module, (dst, target), [other, next], general)?;
        Ok(true)
    }

    /// `IsEmpty`, `IsNull`, `IsObject`, `IsArray`, `IsError`, `IsNumeric` and `VarType` of a
    /// Variant that holds a number, a text, a Boolean, an array or nothing. False when the helpers have
    /// to do it all.
    pub(crate) fn emit_type_question<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        dst: CalcPlace,
        question: NativeImplId,
        src: &CalcOperand,
        general: impl FnOnce(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<bool, JitError> {
        let lane = match question {
            NativeImplId::VarType => Lane::Long,
            NativeImplId::IsEmpty
            | NativeImplId::IsNull
            | NativeImplId::IsObject
            | NativeImplId::IsArray
            | NativeImplId::IsError
            | NativeImplId::IsNumeric => Lane::Bool,
            _ => return Ok(false),
        };
        let Some(target) = self.target(builder, dst)? else {
            return Ok(false);
        };
        if self.place_lane(dst)?.is_some_and(|given| given != lane) {
            return Ok(false);
        }
        let CalcOperand::Use(place) = src else {
            return Ok(false);
        };
        if *self.place_ty(*place)? != CalcTy::Variant {
            return Ok(false);
        }
        let Some(cell) = self.slot_cell(builder, *place)? else {
            return Ok(false);
        };
        let [other, next, simple] = self.branches(builder);
        let held = builder.ins().load(types::I16, trusted(), cell, 0);
        // Whether a text is a number is for the library.
        let last = if question == NativeImplId::IsNumeric {
            IntCC::UnsignedLessThan
        } else {
            IntCC::UnsignedLessThanOrEqual
        };
        let is_simple = builder.ins().icmp_imm(last, held, STRING);
        let is_condition = builder.ins().icmp_imm(IntCC::Equal, held, BOOLEAN);
        let mut is_simple = builder.ins().bor(is_simple, is_condition);
        // A whole array, not a reference to one. What it is made of is for the library.
        let is_array =
            (!matches!(question, NativeImplId::VarType | NativeImplId::IsNumeric)).then(|| {
                let kind = builder.ins().band_imm(held, 0xF000);
                builder.ins().icmp_imm(IntCC::Equal, kind, 0x2000)
            });
        if let Some(is_array) = is_array {
            is_simple = builder.ins().bor(is_simple, is_array);
        }
        builder.ins().brif(is_simple, simple, &[], other, &[]);
        self.enter(builder, simple);
        self.require_free(builder, target, other);
        let is = |builder: &mut FunctionBuilder<'_>, vartype: VarType| {
            builder.ins().icmp_imm(IntCC::Equal, held, vartype as i64)
        };
        let answer = match question {
            NativeImplId::VarType => builder.ins().uextend(types::I32, held),
            NativeImplId::IsEmpty => is(builder, VarType::Empty),
            NativeImplId::IsNull => is(builder, VarType::Null),
            NativeImplId::IsNumeric => {
                let null = is(builder, VarType::Null);
                let date = is(builder, VarType::Date);
                let neither = builder.ins().bor(null, date);
                builder.ins().icmp_imm(IntCC::Equal, neither, 0)
            }
            NativeImplId::IsArray => is_array.expect("asked above"),
            _ => builder.ins().iconst(types::I8, 0),
        };
        self.store_target(builder, module, (dst, target), lane, answer)?;
        builder.ins().jump(next, &[]);
        self.finish_with_helper(builder, module, (dst, target), [other, next], general)?;
        Ok(true)
    }
}

/// Round halves to the even neighbour, and whether the result fits an Integer or Long.
pub(crate) fn round_to_whole(
    builder: &mut FunctionBuilder<'_>,
    value: Value,
    lane: Lane,
) -> (Value, Value) {
    let rounded = builder.ins().nearest(value);
    let (least, greatest) = match lane {
        Lane::Integer => (f64::from(i16::MIN), f64::from(i16::MAX)),
        _ => (f64::from(i32::MIN), f64::from(i32::MAX)),
    };
    let least = builder.ins().f64const(least);
    let greatest = builder.ins().f64const(greatest);
    // Both are false for a NaN.
    let above = builder
        .ins()
        .fcmp(FloatCC::GreaterThanOrEqual, rounded, least);
    let below = builder
        .ins()
        .fcmp(FloatCC::LessThanOrEqual, rounded, greatest);
    let fits = builder.ins().band(above, below);
    let whole = builder.ins().fcvt_to_sint_sat(types::I32, rounded);
    (whole, fits)
}
