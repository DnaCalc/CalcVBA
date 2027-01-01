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
        "CDbl", "CCur", "CDate", "CStr", "Len",
    ]
    .iter()
    .any(|name| name.eq_ignore_ascii_case(member))
}

/// Does `inst` run other code, which must not see an error that waits?
pub(super) fn is_call(inst: &CalcInst) -> bool {
    matches!(
        inst,
        CalcInst::CallProc { .. }
            | CalcInst::CallProcRef { .. }
            | CalcInst::CallExtern { .. }
            | CalcInst::CallNative { .. }
            | CalcInst::CallByName { .. }
            | CalcInst::ComCallEarly { .. }
            | CalcInst::ComCallLate { .. }
            | CalcInst::RaiseEvent { .. }
            | CalcInst::NewObject { .. }
            | CalcInst::NewExtern { .. }
    )
}

/// How a call stands in the order of its statement.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CallOrder {
    /// It runs before the values that would wait for it.
    Early,
    /// It is no call: it works on a waiting value.
    InPlace,
    /// `IIf` or a member of a library's class: it runs early, but the calls in its arguments run
    /// in the order written.
    Written,
}

/// A member of a class of the project.
pub(super) struct ClassMethod {
    class: ClassId,
    name: String,
    kind: calcvba_bundle::ProjectMemberKind,
    /// Its place in the program's procedures.
    proc: usize,
}

pub(super) fn class_methods(program: &CoreProgram) -> Vec<ClassMethod> {
    let members = |(class, declared): (usize, &coreir::CoreClass)| {
        (declared.methods.iter())
            .map(|method| ClassMethod {
                class: ClassId(class),
                name: method.name.clone(),
                kind: method.kind,
                proc: method.proc.0,
            })
            .collect::<Vec<_>>()
    };
    program
        .classes
        .iter()
        .enumerate()
        .flat_map(members)
        .collect()
}

fn library_order(member: &str) -> CallOrder {
    if works_in_place(member) {
        CallOrder::InPlace
    } else {
        CallOrder::Early
    }
}

pub(super) fn import_order(import: &BundleImport) -> CallOrder {
    match &import.token {
        ExportToken::ModuleFunc { member, .. } if import.unit.eq_ignore_ascii_case("VBA") => {
            library_order(member)
        }
        _ => CallOrder::Early,
    }
}

fn native_order(id: NativeImplId) -> CallOrder {
    if id == NativeImplId::IIf {
        return CallOrder::Written;
    }
    id.library_member()
        .map_or(CallOrder::Early, |(_, member)| library_order(member))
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

/// The array indexes and objects in `place` that call something, in the order they are written.
fn calls_in_place(place: &coreir::CorePlace) -> Vec<&CoreValue> {
    let mut found = Vec::new();
    each_part_of_place(place, &mut |part| {
        if has_call(part) {
            found.push(part);
        }
    });
    found
}

/// The array indexes and objects in `place` that a call may change: all but constants.
fn changing_in_place(place: &coreir::CorePlace) -> Vec<&CoreValue> {
    let mut found = Vec::new();
    each_part_of_place(place, &mut |part| {
        if !matches!(part, CoreValue::Const(_)) {
            found.push(part);
        }
    });
    found
}

/// Whether evaluating `value` calls something other than the runtime itself.
pub(super) fn has_call(value: &CoreValue) -> bool {
    if let CoreValue::Call { callee, .. } = value
        && !matches!(callee, coreir::CoreCallee::Native(_))
    {
        return true;
    }
    let mut found = false;
    each_part(value, &mut |part| found = found || has_call(part));
    found
}

/// Whether an index or object in `place` calls something ([`has_call`]).
pub(super) fn place_has_call(place: &coreir::CorePlace) -> bool {
    let mut found = false;
    each_part_of_place(place, &mut |part| found = found || has_call(part));
    found
}

/// Whether `place` is an array element or a part of one.
fn is_element(place: &coreir::CorePlace) -> bool {
    match place {
        coreir::CorePlace::Index { .. } => true,
        coreir::CorePlace::RecordField { base, .. } => is_element(base),
        _ => false,
    }
}

/// How many values the expression holds at once.
fn depth(value: &CoreValue) -> usize {
    match value {
        CoreValue::Real { lhs, rhs, .. } => {
            depth(lhs).max(rhs.as_ref().map_or(0, |rhs| 1 + depth(rhs)))
        }
        _ => 1,
    }
}

/// The floating expression that `CDbl` or `CSng` rounds in `value`, and the step that does it.
fn rounded(value: &CoreValue) -> Option<(&CoreValue, RealStep)> {
    let CoreValue::Coerce {
        value,
        to: coreir::CoerceTarget::Numeric(to),
    } = value
    else {
        return None;
    };
    let step = match to {
        NumericCoerceTarget::Double => RealStep::ToDouble,
        NumericCoerceTarget::Single => RealStep::ToSingle,
        _ => return None,
    };
    match value.as_ref() {
        real @ CoreValue::Real { .. } => Some((real, step)),
        inner => rounded(inner).filter(|(_, inner)| *inner == step),
    }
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

impl<'a> Lowerer<'a> {
    // ── The order of a statement's calls ─────────────────────────────────────

    /// Lower one of a statement's own expressions, the calls that run first before the rest.
    pub(super) fn lower_whole_value(&mut self, value: &CoreValue) -> Result<(CalcOperand, CalcTy)> {
        self.run_early_calls(None, value)?;
        self.lower_value(value)
    }

    /// Run the calls that cannot wait for their turn in `value` and in the indexes of `target`,
    /// the place it is assigned to. A floating element's value waits while its indexes are worked
    /// out, so those with a call come first too, the last index before the others; another
    /// element's come after the value. [`Self::lower_value`] then finds the results.
    pub(super) fn run_early_calls(
        &mut self,
        target: Option<&coreir::CorePlace>,
        value: &CoreValue,
    ) -> Result<()> {
        self.ready.clear();
        self.waiting = 0;
        let target = target.filter(|place| is_element(place));
        let mut indices = target.map_or_else(Vec::new, calls_in_place);
        let mut calls = Vec::new();
        self.early_calls(value, false, false, &mut calls);
        for index in &indices {
            self.early_calls(index, false, false, &mut calls);
        }
        for call in calls {
            let CoreValue::Call { callee, args } = call else {
                unreachable!("only calls are collected");
            };
            let result = self.lower_call(callee, args)?;
            self.ready.insert(std::ptr::from_ref(call), result);
        }
        if indices.is_empty() {
            return Ok(());
        }
        let element = target.and_then(|target| self.place_ty(target));
        if element.is_some_and(|ty| is_floating_ty(&ty)) {
            indices.reverse();
        } else if !self.is_variant_variable(value) {
            return Ok(());
        }
        // A Variant variable is read where it is stored, after the indexes.
        self.hold(&indices)
    }

    /// Work out these indexes and objects now, for the places that use them.
    fn hold(&mut self, parts: &[&CoreValue]) -> Result<()> {
        for part in parts {
            if !self.ready.contains_key(&std::ptr::from_ref(*part)) {
                let result = self.lower_value_to(part, NumericCoerceTarget::Long)?;
                self.ready.insert(std::ptr::from_ref(*part), result);
            }
        }
        Ok(())
    }

    /// Run the calls in `place` once, though it is read and then stored: a part of an element is
    /// changed that way, and an argument that is copied back.
    pub(super) fn hold_place(&mut self, place: &coreir::CorePlace) -> Result<()> {
        self.hold(&calls_in_place(place))
    }

    /// Fix where `place` is for a call that gets a copy of it: what the callee does to an index
    /// or object variable must not send the copy back to another place. Answers the parts for
    /// [`Self::store_to_copy`].
    pub(super) fn hold_argument_place(
        &mut self,
        place: &coreir::CorePlace,
    ) -> Result<Vec<(CalcOperand, CalcTy)>> {
        self.hold_place(place)?;
        let mut held = Vec::new();
        for part in changing_in_place(place) {
            let key = std::ptr::from_ref(part);
            let (value, ty) = match self.ready.get(&key) {
                Some(ready) => ready.clone(),
                None => self.lower_value_to(part, NumericCoerceTarget::Long)?,
            };
            // Reading a variable gives the variable.
            let value = match value {
                CalcOperand::Use(CalcPlace::Local(_) | CalcPlace::Global(_)) => {
                    let copy = CalcPlace::Temp(self.new_temp(ty.clone()));
                    self.emit(CalcInst::Assign { dst: copy, value });
                    CalcOperand::Use(copy)
                }
                other => other,
            };
            self.ready.insert(key, (value.clone(), ty.clone()));
            held.push((value, ty));
        }
        Ok(held)
    }

    /// Store in `place`, a copy of the one whose parts [`Self::hold_argument_place`] answered.
    pub(super) fn store_to_copy(
        &mut self,
        place: &coreir::CorePlace,
        held: Vec<(CalcOperand, CalcTy)>,
        value: CalcOperand,
    ) -> Result<()> {
        let parts: Vec<_> = changing_in_place(place)
            .into_iter()
            .map(std::ptr::from_ref)
            .collect();
        self.ready.extend(parts.iter().copied().zip(held));
        self.store_to_place(place, value)?;
        for part in parts {
            self.ready.remove(&part);
        }
        Ok(())
    }

    /// Whether `value` just reads a Variant variable.
    fn is_variant_variable(&self, value: &CoreValue) -> bool {
        match value {
            CoreValue::LetValue(inner) => self.is_variant_variable(inner),
            CoreValue::Load(
                place @ (coreir::CorePlace::Local(_) | coreir::CorePlace::Global(_)),
            ) => self.place_ty(place).is_some_and(|ty| ty.is_variant()),
            _ => false,
        }
    }

    /// Add to `calls` those in `value` that run early, in their order. `waiting`: a floating
    /// value waits for this one; `operand`: this one is part of a floating operation.
    fn early_calls<'v>(
        &self,
        value: &'v CoreValue,
        waiting: bool,
        operand: bool,
        calls: &mut Vec<&'v CoreValue>,
    ) {
        match value {
            CoreValue::Real { lhs, rhs, .. } => {
                self.early_calls(lhs, waiting, operand || rhs.is_some(), calls);
                if let Some(rhs) = rhs {
                    self.early_calls(rhs, true, true, calls);
                }
            }
            CoreValue::Binary { op, lhs, rhs, .. }
                if *op == CoreBinOp::Pow || bin_cmp(*op).is_some() =>
            {
                self.early_calls(lhs, waiting, false, calls);
                let holds = self.is_floating_value(lhs) && !self.is_variant_value(rhs);
                self.early_calls(rhs, waiting || holds, false, calls);
            }
            CoreValue::Call { callee, args } if self.order(callee, args) != CallOrder::InPlace => {
                // Procedure arguments are worked out from the last to the first, and the
                // object of a method after them. An expression for a ByRef parameter is put
                // in its variable before anything waits.
                let order = self.order(callee, args);
                let method = self.is_project_method(callee, args);
                let (object, given) = args.split_at(usize::from(method));
                let backwards = method || matches!(callee, coreir::CoreCallee::VbaProc { .. });
                let last = given.len().saturating_sub(1);
                // In an operation the object of a method, if it is a call, comes after the whole
                // of the arguments (Last.receiver.sum).
                let before_object = operand
                    && object.iter().any(|arg| {
                        let mut found = false;
                        each_part_of_arg(arg, &mut |part| found = found || has_call(part));
                        found
                    });
                if order == CallOrder::Early {
                    for (i, arg) in given.iter().enumerate() {
                        let waiting = waiting
                            || before_object
                            || (backwards && i < last)
                            || (matches!(arg, CoreArg::ByVal(_))
                                && self.is_by_ref(callee, args, i));
                        each_part_of_arg(arg, &mut |part| {
                            self.early_calls(part, waiting, false, calls)
                        });
                    }
                    for arg in object {
                        each_part_of_arg(arg, &mut |part| {
                            self.early_calls(part, waiting, false, calls)
                        });
                    }
                }
                if waiting {
                    calls.push(value);
                }
            }
            other => each_part(other, &mut |part| {
                self.early_calls(part, waiting, operand, calls)
            }),
        }
    }

    fn order(&self, callee: &coreir::CoreCallee, args: &[CoreArg]) -> CallOrder {
        match callee {
            coreir::CoreCallee::Native(id) => native_order(*id),
            coreir::CoreCallee::ExternProc { import } => self
                .resolver
                .import_orders
                .get(*import)
                .copied()
                .unwrap_or(CallOrder::Early),
            // A member of a library's class, such as Collection.
            coreir::CoreCallee::LateDispatch { .. }
                if matches!(args, [CoreArg::ByVal(CoreValue::Load(object)), ..]
                    if self.is_class_typed_object_variable(object))
                    && !self.is_project_method(callee, args) =>
            {
                CallOrder::Written
            }
            _ => CallOrder::Early,
        }
    }

    /// The parameters of the project's procedure or class member, without the member's object.
    pub(super) fn callee_params(
        &self,
        callee: &coreir::CoreCallee,
        args: &[CoreArg],
    ) -> Option<&'a [ProcParam]> {
        match (callee, args) {
            (coreir::CoreCallee::VbaProc { proc }, _) => {
                self.proc_params.get(proc.0).map(Vec::as_slice)
            }
            (coreir::CoreCallee::LateDispatch { name, kind, .. }, [CoreArg::ByVal(object), ..]) => {
                let Some(CalcTy::Object(ObjClass::Class(class))) = self.static_type(object) else {
                    return None;
                };
                (self.resolver.class_methods.iter())
                    .find(|method| {
                        method.class == class
                            && kind.is_none_or(|kind| kind == method.kind)
                            && method.name.eq_ignore_ascii_case(name)
                    })
                    // The first parameter of a class member's procedure is the object.
                    .and_then(|method| self.proc_params.get(method.proc)?.get(1..))
            }
            _ => None,
        }
    }

    /// Whether the project's procedure or class member takes its argument `index` ByRef; the
    /// object of a member is not counted.
    fn is_by_ref(&self, callee: &coreir::CoreCallee, args: &[CoreArg], index: usize) -> bool {
        self.callee_params(callee, args)
            .and_then(|params| params.get(index))
            .is_some_and(|param| param.by_ref)
    }

    /// Whether this calls a member of a class of the project through a variable or result
    /// declared as that class. Such a call takes its arguments as a procedure does.
    pub(super) fn is_project_method(&self, callee: &coreir::CoreCallee, args: &[CoreArg]) -> bool {
        let (coreir::CoreCallee::LateDispatch { .. }, [CoreArg::ByVal(object), given @ ..]) =
            (callee, args)
        else {
            return false;
        };
        matches!(
            self.static_type(object),
            Some(CalcTy::Object(ObjClass::Class(_)))
        ) && !given.iter().any(|arg| matches!(arg, CoreArg::Named { .. }))
    }

    pub(super) fn place_ty(&self, place: &coreir::CorePlace) -> Option<CalcTy> {
        Some(match self.place_shape(place, true)? {
            PlaceShape::Ty(ty) => ty,
            PlaceShape::Field(element) => self.ox_ty_for_array_element(&element),
        })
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
            CoreValue::Load(place) => self.place_ty(place),
            CoreValue::WithTemp(id) => match self.with_receivers.get(id)? {
                WithReceiver::Temp(t) => self.temps.get(t.0).cloned(),
                WithReceiver::Record(place) => self.place_ty(place),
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

    /// The left side of an operation that keeps no floating value waiting is read before a call
    /// on the right side can change it, and a Variant one after it.
    pub(super) fn lower_operand_pair(
        &mut self,
        lhs: &CoreValue,
        rhs: &CoreValue,
    ) -> Result<[(CalcOperand, CalcTy); 2]> {
        if let CoreValue::LetValue(inner) = lhs
            && matches!(inner.as_ref(), CoreValue::Load(place) if !place_has_call(place))
            && has_call(rhs)
        {
            let r = self.lower_value(rhs)?;
            return Ok([self.lower_value(lhs)?, r]);
        }
        let l = self.lower_value(lhs)?;
        let l = self.read_before(lhs, l, std::slice::from_ref(rhs));
        Ok([l, self.lower_value(rhs)?])
    }

    /// `operand`, which is `value`, as it is before a call in `later` can change it. Only a
    /// variable declared as a number is copied.
    pub(super) fn read_before(
        &mut self,
        value: &CoreValue,
        (operand, ty): (CalcOperand, CalcTy),
        later: &[CoreValue],
    ) -> (CalcOperand, CalcTy) {
        let CoreValue::Load(place) = value else {
            return (operand, ty);
        };
        let global = matches!(operand, CalcOperand::Use(CalcPlace::Global(_)));
        if !is_number_ty(&ty)
            || !later
                .iter()
                .any(|later| has_call(later) && (global || passes_by_ref(later, place)))
        {
            return (operand, ty);
        }
        let held = CalcPlace::Temp(self.new_temp(ty.clone()));
        self.emit(CalcInst::Assign {
            dst: held,
            value: operand,
        });
        (CalcOperand::Use(held), ty)
    }

    /// The operands of a power or a comparison, whose left side waits if it is floating. The
    /// two sides are read before either is worked out, so that an error in reading the right
    /// one is raised before a division by zero on the left. `None` if they nest too deep.
    pub(super) fn lower_waiting_pair(
        &mut self,
        op: CoreBinOp,
        lhs: &CoreValue,
        rhs: &CoreValue,
    ) -> Result<Option<[(CalcOperand, CalcTy); 2]>> {
        let waiting = self.waiting;
        let power = op == CoreBinOp::Pow;
        if power && waiting + depth(lhs) > REAL_DEPTH {
            return Ok(None);
        }
        let quiet = [self.is_number_value(rhs), self.is_number_value(lhs)];
        let pair = if let CoreValue::Real { ty: l_ty, .. } = lhs
            && self.is_floating_value(lhs)
            && !self.is_variant_value(rhs)
        {
            let l = self.read_real(lhs)?;
            self.waiting = waiting + 1;
            if let CoreValue::Real { ty: r_ty, .. } = rhs {
                let r = self.read_real(rhs)?;
                [
                    self.emit_side(l, *l_ty, power, quiet[0]),
                    self.emit_side(r, *r_ty, power, quiet[1]),
                ]
            } else {
                let r = self.lower_value(rhs)?;
                [self.emit_side(l, *l_ty, power, quiet[0]), r]
            }
        } else {
            let l = self.lower_side(lhs, power, quiet[0])?;
            let l = self.read_before(lhs, l, std::slice::from_ref(rhs));
            self.waiting = waiting + usize::from(is_floating_ty(&l.1));
            [l, self.lower_side(rhs, power, quiet[1])?]
        };
        self.waiting = waiting;
        Ok(Some(pair))
    }

    fn lower_side(
        &mut self,
        value: &CoreValue,
        power: bool,
        quiet: bool,
    ) -> Result<(CalcOperand, CalcTy)> {
        let CoreValue::Real { ty, .. } = value else {
            return self.lower_value(value);
        };
        let read = self.read_real(value)?;
        Ok(self.emit_side(read, *ty, power, quiet))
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
        let read = self.read_real(value)?;
        Ok(self.emit_real(read, dst, to, quiet))
    }

    /// The steps of a [`CoreValue::Real`] and its operands, which are read here.
    fn read_real(&mut self, value: &CoreValue) -> Result<(Vec<RealStep>, Vec<CalcOperand>)> {
        let waiting = self.waiting;
        let (mut steps, mut operands) = (Vec::new(), Vec::new());
        self.real_steps(value, waiting, &mut steps, &mut operands)?;
        self.waiting = waiting;
        Ok((steps, operands))
    }

    /// Lower the floating expression `value` for an element or field, where it is stored before
    /// its error is raised.
    pub(super) fn lower_real_for_store(
        &mut self,
        value: &CoreValue,
        to: NumericCoerceTarget,
    ) -> Result<(CalcOperand, CalcTy)> {
        let read = self.read_real(value)?;
        Ok(self.emit_real_late(read, to, false))
    }

    /// Raise the errors of the statement that waited for its store. Nothing else runs before
    /// them: this comes before each call and at the end of the block.
    pub(super) fn raise_late(&mut self) {
        for number in std::mem::take(&mut self.late_errors) {
            self.emit(CalcInst::RaiseNumber { number });
        }
    }

    /// [`Self::emit_real`] into a new temp, the error left for [`Self::raise_late`].
    fn emit_real_late(
        &mut self,
        read: (Vec<RealStep>, Vec<CalcOperand>),
        to: NumericCoerceTarget,
        quiet: bool,
    ) -> (CalcOperand, CalcTy) {
        let result = self.emit_real(read, None, to, quiet);
        let number = CalcPlace::Temp(self.new_temp(CalcTy::Long));
        if let Some(CalcInst::Real { failed, .. }) = self.instrs.last_mut() {
            *failed = Some(number);
            self.late_errors.push(CalcOperand::Use(number));
        }
        result
    }

    /// An operand of a power, or of a comparison. A power takes an infinity as it is and refuses
    /// an infinite result; the operand's own error comes last (`(1 / 0) ^ -1` is 0, and
    /// raises 11 once that is stored).
    fn emit_side(
        &mut self,
        read: (Vec<RealStep>, Vec<CalcOperand>),
        to: NumericCoerceTarget,
        power: bool,
        quiet: bool,
    ) -> (CalcOperand, CalcTy) {
        if power && read.0.contains(&RealStep::Div) {
            self.emit_real_late(read, to, quiet)
        } else {
            self.emit_real(read, None, to, quiet)
        }
    }

    fn emit_real(
        &mut self,
        (mut steps, mut operands): (Vec<RealStep>, Vec<CalcOperand>),
        dst: Option<CalcPlace>,
        to: NumericCoerceTarget,
        quiet: bool,
    ) -> (CalcOperand, CalcTy) {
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
                failed: None,
            },
        });
        (CalcOperand::Use(dst), ty)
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
        if let Some((real, step)) = rounded(value) {
            self.real_steps(real, waiting, steps, operands)?;
            steps.push(step);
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
            CoreValue::Real { .. } if !self.ready.contains_key(&std::ptr::from_ref(value)) => {
                self.lower_real(value, None, to, false)
            }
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
            failed: None,
        });
    }

    /// A power needs a place for its base and one for its exponent, and a comparison of two
    /// floating values one for each. Without the second the expression is too complex; a power
    /// without `room` for its base raises Overflow in Excel.
    pub(super) fn too_deep(&mut self, room: bool) -> (CalcOperand, CalcTy) {
        let (steps, operands) = if room {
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
            failed: None,
        });
        (CalcOperand::Use(dst), CalcTy::Double)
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
            failed: None,
        });
        Some(CalcOperand::Use(beyond))
    }
}
