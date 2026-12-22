//! Typed floating expressions, and the order in which a statement runs its calls.
//!
//! Excel VBA keeps the left side of a floating operation waiting while it works out the right
//! side. It never keeps one waiting across a call: such calls run before the statement's other
//! work, in the order they are written, each after the calls in its own arguments. At most eight
//! values can wait; one more is error 16. Measured in
//! `conformance/excel-measurements/extended-precision/` (order-excel.tsv).

use super::*;
use calcvba_bundle::{BundleImport, ExportToken, NativeImplId, REAL_DEPTH, RealStep};

/// The library functions that work on a waiting value in place, without a call.
fn works_in_place(member: &str) -> bool {
    [
        "Abs", "Int", "Fix", "Sgn", "CBool", "CByte", "CInt", "CLng", "CLngLng", "CLngPtr", "CSng",
        "CDbl", "CCur", "CDate",
    ]
    .iter()
    .any(|name| name.eq_ignore_ascii_case(member))
}

pub(super) fn import_works_in_place(import: &BundleImport) -> bool {
    import.unit.eq_ignore_ascii_case("VBA")
        && matches!(&import.token, ExportToken::ModuleFunc { member, .. } if works_in_place(member))
}

fn native_works_in_place(id: NativeImplId) -> bool {
    id.library_member()
        .is_some_and(|(_, member)| works_in_place(member))
}

/// The step that loads an operand of type `ty`.
fn load_step(ty: &CalcTy) -> Option<RealStep> {
    Some(match ty {
        CalcTy::Double | CalcTy::Date => RealStep::LoadDouble,
        CalcTy::Single => RealStep::LoadSingle,
        CalcTy::Bool | CalcTy::Byte | CalcTy::Integer | CalcTy::Long => RealStep::LoadLong,
        CalcTy::LongLong => RealStep::LoadLongLong,
        CalcTy::Currency => RealStep::LoadCurrency,
        _ => return None,
    })
}

/// The expressions directly inside `value`, in the order they are written.
fn each_part<'v>(value: &'v CoreValue, f: &mut dyn FnMut(&'v CoreValue)) {
    match value {
        CoreValue::Load(place) => each_part_of_place(place, f),
        CoreValue::Unary { expr: inner, .. }
        | CoreValue::Coerce { value: inner, .. }
        | CoreValue::LetValue(inner)
        | CoreValue::TypeOfIs { object: inner, .. }
        | CoreValue::RecordFieldOf { record: inner, .. } => f(inner),
        CoreValue::Binary { lhs, rhs, .. } => {
            f(lhs);
            f(rhs);
        }
        CoreValue::Real { lhs, rhs, .. } => {
            f(lhs);
            rhs.iter().for_each(|rhs| f(rhs));
        }
        CoreValue::Call { args, .. } => args.iter().for_each(|arg| each_part_of_arg(arg, f)),
        CoreValue::Ptr { operand, .. } => match operand {
            coreir::CorePtrOperand::Place(place) => each_part_of_place(place, f),
            coreir::CorePtrOperand::Value(value) => f(value),
        },
        CoreValue::ArrayLiteral { elems, .. } => elems.iter().for_each(f),
        CoreValue::Bound {
            array, dimension, ..
        } => {
            f(array);
            dimension.iter().for_each(|dimension| f(dimension));
        }
        CoreValue::Index { array, indices } => {
            f(array);
            indices.iter().for_each(f);
        }
        CoreValue::Const(_)
        | CoreValue::WithTemp(_)
        | CoreValue::New(_)
        | CoreValue::NewRecord { .. }
        | CoreValue::ErrField(_)
        | CoreValue::Erl
        | CoreValue::AddressOf(_)
        | CoreValue::NewExtern { .. }
        | CoreValue::Predeclared { .. }
        | CoreValue::PredeclaredExtern { .. } => {}
    }
}

fn each_part_of_place<'v>(place: &'v coreir::CorePlace, f: &mut dyn FnMut(&'v CoreValue)) {
    match place {
        coreir::CorePlace::Field { object: value, .. }
        | coreir::CorePlace::WithEvents { owner: value, .. } => f(value),
        coreir::CorePlace::Index { array, indices } => {
            each_part_of_place(array, f);
            indices.iter().for_each(f);
        }
        coreir::CorePlace::RecordField { base, .. } => each_part_of_place(base, f),
        _ => {}
    }
}

fn each_part_of_arg<'v>(arg: &'v CoreArg, f: &mut dyn FnMut(&'v CoreValue)) {
    match arg {
        CoreArg::ByVal(value) | CoreArg::ByValOverride(value) => f(value),
        CoreArg::ByRef(place)
        | CoreArg::Named {
            by_ref: Some(place),
            ..
        } => each_part_of_place(place, f),
        CoreArg::Named { value, .. } => f(value),
        CoreArg::Omitted => {}
    }
}

/// Whether evaluating `value` calls something other than the runtime itself.
fn has_call(value: &CoreValue) -> bool {
    if let CoreValue::Call { callee, .. } = value
        && !matches!(callee, coreir::CoreCallee::Native(_))
    {
        return true;
    }
    let mut found = false;
    each_part(value, &mut |part| found = found || has_call(part));
    found
}

/// Whether `value` passes the variable `place`, or a part of it, ByRef.
fn passes_by_ref(value: &CoreValue, place: &coreir::CorePlace) -> bool {
    fn root(place: &coreir::CorePlace) -> &coreir::CorePlace {
        match place {
            coreir::CorePlace::Index { array: base, .. }
            | coreir::CorePlace::RecordField { base, .. } => root(base),
            place => place,
        }
    }
    if let CoreValue::Call { args, .. } = value
        && args.iter().any(|arg| {
            matches!(arg, CoreArg::ByRef(passed) | CoreArg::Named { by_ref: Some(passed), .. }
                if root(passed) == place)
        })
    {
        return true;
    }
    let mut found = false;
    each_part(value, &mut |part| {
        found = found || passes_by_ref(part, place)
    });
    found
}

impl Lowerer<'_> {
    // ── The order of a statement's calls ─────────────────────────────────────

    /// Lower one of a statement's own expressions, the calls that run first before the rest.
    pub(super) fn lower_whole_value(&mut self, value: &CoreValue) -> Result<(CalcOperand, CalcTy)> {
        self.run_early_calls(None, value)?;
        self.lower_value(value)
    }

    /// Run the calls that cannot wait for their turn in `value`, and those that index `target`,
    /// the array element it is assigned to. [`Self::lower_value`] then finds their results.
    pub(super) fn run_early_calls(
        &mut self,
        target: Option<&coreir::CorePlace>,
        value: &CoreValue,
    ) -> Result<()> {
        self.ready.clear();
        self.waiting = 0;
        let mut calls = Vec::new();
        let mut indices = Vec::new();
        if let Some(target @ coreir::CorePlace::Index { .. }) = target {
            each_part_of_place(target, &mut |index| {
                if has_call(index) {
                    indices.push(index);
                }
            });
        }
        for index in &indices {
            self.early_calls(index, false, &mut calls);
        }
        self.early_calls(value, false, &mut calls);
        for call in calls {
            let CoreValue::Call { callee, args } = call else {
                unreachable!("only calls are collected");
            };
            let result = self.lower_call(callee, args)?;
            self.ready.insert(std::ptr::from_ref(call), result);
        }
        for index in indices {
            let result = self.lower_value(index)?;
            self.ready.insert(std::ptr::from_ref(index), result);
        }
        Ok(())
    }

    /// Add to `calls` those in `value` that run early, in their order. `waiting`: a floating
    /// value waits for this one.
    fn early_calls<'v>(&self, value: &'v CoreValue, waiting: bool, calls: &mut Vec<&'v CoreValue>) {
        match value {
            CoreValue::Real { lhs, rhs, .. } => {
                self.early_calls(lhs, waiting, calls);
                if let Some(rhs) = rhs {
                    self.early_calls(rhs, true, calls);
                }
            }
            CoreValue::Binary { op, lhs, rhs, .. }
                if *op == CoreBinOp::Pow || bin_cmp(*op).is_some() =>
            {
                self.early_calls(lhs, waiting, calls);
                let holds = self.is_floating_value(lhs) && !self.is_variant_value(rhs);
                self.early_calls(rhs, waiting || holds, calls);
            }
            CoreValue::Call { callee, args } if !self.runs_in_place(callee) => {
                // Procedure arguments are worked out from the last to the first.
                let last = args.len().saturating_sub(1);
                let backwards = matches!(callee, coreir::CoreCallee::VbaProc { .. });
                for (i, arg) in args.iter().enumerate() {
                    let waiting = waiting || (backwards && i < last);
                    each_part_of_arg(arg, &mut |part| self.early_calls(part, waiting, calls));
                }
                if waiting {
                    calls.push(value);
                }
            }
            other => each_part(other, &mut |part| self.early_calls(part, waiting, calls)),
        }
    }

    fn runs_in_place(&self, callee: &coreir::CoreCallee) -> bool {
        match callee {
            coreir::CoreCallee::Native(id) => native_works_in_place(*id),
            coreir::CoreCallee::ExternProc { import } => {
                self.resolver.in_place_imports.contains(import)
            }
            _ => false,
        }
    }

    /// The type of `value` where its form alone tells it.
    fn static_type(&self, value: &CoreValue) -> Option<CalcTy> {
        match value {
            CoreValue::Const(c) => Some(const_type(c)),
            CoreValue::Real { ty, .. }
            | CoreValue::Coerce {
                to: coreir::CoerceTarget::Numeric(ty),
                ..
            } => Some(numeric_coerce_type(*ty)),
            CoreValue::Load(place) => match self.place_shape(place, true)? {
                PlaceShape::Ty(ty) => Some(ty),
                PlaceShape::Field(element) => Some(self.ox_ty_for_array_element(&element)),
            },
            CoreValue::Binary {
                op: CoreBinOp::Pow, ..
            } => Some(CalcTy::Double),
            CoreValue::Binary { num, .. } | CoreValue::Unary { num, .. } => match num {
                NumericMode::Checked(ty) => Some(numeric_coerce_type(*ty)),
                NumericMode::Widening => None,
            },
            CoreValue::Call {
                callee: coreir::CoreCallee::VbaProc { proc },
                ..
            } => self.proc_return_types.get(proc.0)?.clone(),
            _ => None,
        }
    }

    fn is_floating_value(&self, value: &CoreValue) -> bool {
        self.static_type(value)
            .is_some_and(|ty| is_floating_ty(&ty))
    }

    fn is_variant_value(&self, value: &CoreValue) -> bool {
        self.static_type(value).is_none_or(|ty| ty.is_variant())
    }

    /// The left side of an operation on whole numbers is read before a call on the right side
    /// can change it, and a Variant one after it.
    pub(super) fn lower_operand_pair(
        &mut self,
        lhs: &CoreValue,
        rhs: &CoreValue,
    ) -> Result<[(CalcOperand, CalcTy); 2]> {
        if let CoreValue::LetValue(inner) = lhs
            && matches!(inner.as_ref(), CoreValue::Load(place) if Self::is_simple_place(place))
            && has_call(rhs)
        {
            let r = self.lower_value(rhs)?;
            return Ok([self.lower_value(lhs)?, r]);
        }
        let (mut l, l_ty) = self.lower_value(lhs)?;
        if let CoreValue::Load(place) = lhs
            && matches!(
                l_ty,
                CalcTy::Bool | CalcTy::Byte | CalcTy::Integer | CalcTy::Long | CalcTy::LongLong
            )
            && has_call(rhs)
            && (matches!(l, CalcOperand::Use(CalcPlace::Global(_))) || passes_by_ref(rhs, place))
        {
            let held = CalcPlace::Temp(self.new_temp(l_ty.clone()));
            self.emit(CalcInst::Assign {
                dst: held,
                value: l,
            });
            l = CalcOperand::Use(held);
        }
        Ok([(l, l_ty), self.lower_value(rhs)?])
    }

    // ── Floating expressions ─────────────────────────────────────────────────

    /// Lower a [`CoreValue::Real`] into `dst`, or a new temp, converted to `to`.
    pub(super) fn lower_real(
        &mut self,
        value: &CoreValue,
        dst: Option<CalcPlace>,
        to: NumericCoerceTarget,
        quiet: bool,
    ) -> Result<(CalcOperand, CalcTy)> {
        let waiting = self.waiting;
        let (mut steps, mut operands) = (Vec::new(), Vec::new());
        self.real_steps(value, waiting, &mut steps, &mut operands)?;
        self.waiting = waiting;
        let ty = numeric_coerce_type(to);
        let dst = match dst {
            Some(dst) => dst,
            None => CalcPlace::Temp(self.new_temp(ty.clone())),
        };
        if steps.contains(&RealStep::TooComplex) {
            steps = vec![RealStep::TooComplex];
            operands.clear();
        }
        self.emit(match (&steps[..], &operands[..]) {
            ([RealStep::LoadDouble, RealStep::Neg], [src]) if to == NumericCoerceTarget::Double => {
                CalcInst::Neg {
                    dst,
                    src: src.clone(),
                    mode: NumericMode::Checked(to),
                }
            }
            _ => CalcInst::Real {
                dst,
                to,
                quiet,
                steps,
                operands,
            },
        });
        Ok((CalcOperand::Use(dst), ty))
    }

    /// Append the steps of `value`, for which `waiting` values wait.
    fn real_steps(
        &mut self,
        value: &CoreValue,
        waiting: usize,
        steps: &mut Vec<RealStep>,
        operands: &mut Vec<CalcOperand>,
    ) -> Result<()> {
        if let CoreValue::Real { op, lhs, rhs, .. } = value {
            self.real_steps(lhs, waiting, steps, operands)?;
            if let Some(rhs) = rhs {
                self.real_steps(rhs, waiting + 1, steps, operands)?;
            }
            steps.push(*op);
            return Ok(());
        }
        self.waiting = waiting;
        let (operand, ty) = match value {
            // The binder gives each operand its declared type; often it is read as that already.
            CoreValue::Coerce { value, to } if !matches!(**value, CoreValue::Real { .. }) => {
                let (operand, ty) = self.lower_value(value)?;
                match to {
                    coreir::CoerceTarget::Numeric(to) if numeric_coerce_type(*to) != ty => {
                        self.converted(operand, *to)
                    }
                    _ => (operand, ty),
                }
            }
            _ => self.lower_value(value)?,
        };
        let (operand, step) = match load_step(&ty) {
            Some(step) => (operand, step),
            None => (
                self.converted(operand, NumericCoerceTarget::Double).0,
                RealStep::LoadDouble,
            ),
        };
        steps.push(if waiting < REAL_DEPTH {
            step
        } else {
            RealStep::TooComplex
        });
        operands.push(operand);
        Ok(())
    }

    /// `operand` converted into a new temp.
    pub(super) fn converted(
        &mut self,
        operand: CalcOperand,
        to: NumericCoerceTarget,
    ) -> (CalcOperand, CalcTy) {
        let ty = numeric_coerce_type(to);
        let dst = self.new_temp(ty.clone());
        self.emit(CalcInst::Coerce {
            dst: CalcPlace::Temp(dst),
            src: operand,
            target: CalcCoerceTarget::Numeric(to),
        });
        (CalcOperand::temp(dst), ty)
    }

    /// Lower `value`, a floating expression straight to `to`.
    pub(super) fn lower_value_to(
        &mut self,
        value: &CoreValue,
        to: NumericCoerceTarget,
    ) -> Result<(CalcOperand, CalcTy)> {
        match value {
            CoreValue::Real { .. } => self.lower_real(value, None, to, false),
            _ => self.lower_value(value),
        }
    }

    /// Lower an operand of a comparison with `other`. Beside a declared number a floating
    /// expression may be past the range of its type.
    pub(super) fn lower_compared(
        &mut self,
        value: &CoreValue,
        beside_a_number: bool,
    ) -> Result<(CalcOperand, CalcTy)> {
        match value {
            CoreValue::Real { ty, .. } => self.lower_real(value, None, *ty, beside_a_number),
            _ => self.lower_value(value),
        }
    }

    pub(super) fn is_number_value(&self, value: &CoreValue) -> bool {
        self.static_type(value).is_some_and(|ty| is_number_ty(&ty))
    }

    /// `counter + step` into `dst`.
    pub(super) fn emit_sum(
        &mut self,
        dst: CalcPlace,
        to: NumericCoerceTarget,
        counter: (CalcOperand, &CalcTy),
        step: (TempId, &CalcTy),
    ) {
        let step_operand = CalcOperand::temp(step.0);
        let load = |ty: &CalcTy| load_step(ty).unwrap_or(RealStep::LoadDouble);
        self.emit(CalcInst::Real {
            dst,
            to,
            quiet: false,
            steps: vec![load(counter.1), load(step.1), RealStep::Add],
            operands: vec![counter.0, step_operand],
        });
    }

    /// A power needs a place for its base and one for its exponent. Without the second the
    /// expression is too complex; without the first Excel raises Overflow.
    pub(super) fn too_deep_power(&mut self) -> Option<(CalcOperand, CalcTy)> {
        if self.waiting + 2 <= REAL_DEPTH {
            return None;
        }
        let (steps, operands) = if self.waiting + 1 <= REAL_DEPTH {
            (vec![RealStep::TooComplex], Vec::new())
        } else {
            let zero = CalcOperand::Const(CalcConst::I16(0));
            // 0 / 0 is an Overflow.
            (
                vec![RealStep::LoadLong, RealStep::LoadLong, RealStep::Div],
                vec![zero.clone(), zero],
            )
        };
        let dst = CalcPlace::Temp(self.new_temp(CalcTy::Double));
        self.emit(CalcInst::Real {
            dst,
            to: NumericCoerceTarget::Double,
            quiet: false,
            steps,
            operands,
        });
        Some((CalcOperand::Use(dst), CalcTy::Double))
    }

    /// `Next` for a floating counter: how `counter + step` compares with `limit` before it is
    /// rounded, as -1, 0 or 1. `None` for another counter.
    pub(super) fn floating_next(
        &mut self,
        counter: &CalcOperand,
        counter_ty: &CalcTy,
        widest: &CalcTy,
        [step, limit]: [(CalcOperand, CalcTy); 2],
    ) -> Option<CalcOperand> {
        if !is_floating_ty(widest) {
            return None;
        }
        let counter = if counter_ty.is_variant() {
            self.converted(counter.clone(), NumericCoerceTarget::Double)
                .0
        } else {
            counter.clone()
        };
        let widest = if counter_ty.is_variant() {
            &CalcTy::Double
        } else {
            widest
        };
        let steps = vec![
            load_step(widest)?,
            load_step(&step.1)?,
            RealStep::Add,
            load_step(&limit.1)?,
            RealStep::Sub,
            RealStep::Sgn,
        ];
        let beyond = CalcPlace::Temp(self.new_temp(CalcTy::Integer));
        self.emit(CalcInst::Real {
            dst: beyond,
            to: NumericCoerceTarget::Integer,
            quiet: true,
            steps,
            operands: vec![counter, step.0, limit.0],
        });
        Some(CalcOperand::Use(beyond))
    }
}
