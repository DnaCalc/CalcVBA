//! What one procedure may keep out of its frame while compiled code runs.
//!
//! The plan is made from the IR before lowering. It names the integer and Boolean variables
//! no alias can reach (kept in registers), the loop temporaries that always hold one constant,
//! and what each statement boundary has to release.

use super::*;
use crate::refine::{Refined, own_field};
use calcvba_ir::analysis::{escape_facts, operands, written_places};
use calcvba_ir::inst::terminator_operands;
use std::collections::HashSet;

/// The scalar types compiled code loads and stores itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lane {
    Bool,
    Byte,
    Integer,
    Long,
    LongLong,
    Single,
    Double,
    Currency,
    Date,
}

/// What an array holds, of the kinds inline code can index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ElementKind {
    Number(Lane),
    Text,
    Variant,
}

impl ElementKind {
    pub(crate) fn of(element: &CalcTy) -> Option<Self> {
        match element {
            CalcTy::Str => Some(Self::Text),
            CalcTy::Variant => Some(Self::Variant),
            _ => Lane::of(element).map(Self::Number),
        }
    }
}

impl Lane {
    pub(crate) fn of(ty: &CalcTy) -> Option<Self> {
        Some(match ty {
            CalcTy::Bool => Self::Bool,
            CalcTy::Byte => Self::Byte,
            CalcTy::Integer => Self::Integer,
            CalcTy::Long => Self::Long,
            CalcTy::LongLong => Self::LongLong,
            CalcTy::Single => Self::Single,
            CalcTy::Double => Self::Double,
            CalcTy::Currency => Self::Currency,
            CalcTy::Date => Self::Date,
            _ => return None,
        })
    }

    /// Lanes whose slots always hold the declared `VARTYPE`. A temporary of another lane can hold
    /// something else (`Null / 2`), so [`Plan::registers`] takes one only when every instruction
    /// that writes it gives that type.
    pub(crate) fn is_settled(self) -> bool {
        matches!(
            self,
            Self::Bool | Self::Byte | Self::Integer | Self::Long | Self::LongLong
        )
    }

    /// The `VARTYPE` a slot of this type holds.
    pub(crate) fn vartype(self) -> u16 {
        let vartype = match self {
            Self::Bool => VarType::Boolean,
            Self::Byte => VarType::Byte,
            Self::Integer => VarType::Integer,
            Self::Long => VarType::Long,
            Self::LongLong => VarType::LongLong,
            Self::Single => VarType::Single,
            Self::Double => VarType::Double,
            Self::Currency => VarType::Currency,
            Self::Date => VarType::Date,
        };
        vartype as u16
    }

    pub(crate) fn ty(self) -> &'static CalcTy {
        match self {
            Self::Bool => &CalcTy::Bool,
            Self::Byte => &CalcTy::Byte,
            Self::Integer => &CalcTy::Integer,
            Self::Long => &CalcTy::Long,
            Self::LongLong => &CalcTy::LongLong,
            Self::Single => &CalcTy::Single,
            Self::Double => &CalcTy::Double,
            Self::Currency => &CalcTy::Currency,
            Self::Date => &CalcTy::Date,
        }
    }

    /// The machine type of a value of this lane: a Boolean is 0 or 1, the narrow integers are
    /// already widened to 32 bits.
    pub(crate) fn register(self) -> ir::Type {
        match self {
            Self::Bool => types::I8,
            Self::Byte | Self::Integer | Self::Long => types::I32,
            Self::LongLong | Self::Currency => types::I64,
            Self::Single => types::F32,
            Self::Double | Self::Date => types::F64,
        }
    }
}

/// The temporaries a statement boundary must release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Release {
    /// None hold anything.
    Nothing,
    /// These may own a value.
    Temps(Vec<usize>),
    /// Run the full helper.
    All,
}

#[derive(Default)]
pub(crate) struct Plan {
    /// Types narrower than the declared ones, and unreachable blocks.
    pub(crate) refined: Refined,
    pub(crate) registers: HashMap<CalcPlace, Lane>,
    /// Double variables in registers whose value may carry a workbook observation, which the
    /// header of a slot holds.
    pub(crate) observed: HashSet<CalcPlace>,
    /// Temporaries that hold one constant wherever they are read; never stored.
    pub(crate) constants: HashMap<usize, CalcConst>,
    /// Register temporaries that some path reads after a boundary cleared them: a boundary
    /// sets them to zero, which is how an Empty slot reads.
    pub(crate) resets: Vec<usize>,
    /// Temporaries that hold a `VT_BYREF` reference (`MakeRef`): only the helpers follow it.
    pub(crate) references: HashSet<usize>,
    /// Temporaries written once and read once, later in the same block: the read may take the
    /// value instead of copying it.
    pub(crate) movable: HashSet<usize>,
    /// The operands, by address, that are the last read of a temporary with several: the
    /// assignment that reads them may take the value too.
    pub(crate) last_reads: HashSet<usize>,
    /// How often each temporary is written and read in the whole procedure.
    pub(crate) uses: Vec<(usize, usize)>,
    /// Temporaries for a UDT array element that compiled code reads or writes in place. Where
    /// it cannot, it releases them itself.
    in_place: HashSet<usize>,
    /// By block position and instruction index.
    pub(crate) boundaries: HashMap<(usize, usize), Release>,
    /// What to release on the way to a block when a fault leads there: the next boundary only
    /// releases what other paths leave. With the first temporary the block doesn't need.
    pub(crate) after_fault: HashMap<BlockId, (usize, Release)>,
    /// The procedure has an `On Error GoTo label` or `Resume Next`, so a fault can stay in it.
    pub(crate) handles_errors: bool,
    /// The numbers in fields of its own object that a class member reads or writes, by token,
    /// and whether it writes them.
    pub(crate) own_fields: std::collections::BTreeMap<i32, (Lane, bool)>,
    /// In a frameless form, the module-level numbers the procedure uses, and whether it writes
    /// them.
    pub(crate) globals: std::collections::BTreeMap<usize, (Lane, bool)>,
    /// The arrays in fields of its own object that a class member uses, by token.
    pub(crate) own_arrays: std::collections::BTreeMap<i32, ElementKind>,
    /// Blocks `Resume`, `Return` and fault dispatch choose at run time.
    pub(crate) runtime_targets: Vec<BlockId>,
    /// The Strings a loop appends to.
    pub(crate) texts: crate::texts::Texts,
}

#[derive(Clone, PartialEq, Eq)]
struct Bits(Vec<u64>);

impl Bits {
    fn new(len: usize, value: bool) -> Self {
        Self(vec![if value { u64::MAX } else { 0 }; len.div_ceil(64)])
    }
    fn get(&self, index: usize) -> bool {
        self.0[index / 64] >> (index % 64) & 1 != 0
    }
    fn set(&mut self, index: usize, value: bool) {
        let bit = 1 << (index % 64);
        if value {
            self.0[index / 64] |= bit;
        } else {
            self.0[index / 64] &= !bit;
        }
    }
    fn clear_from(&mut self, first: usize) {
        let word = first / 64;
        if let Some(value) = self.0.get_mut(word) {
            *value &= (1 << (first % 64)) - 1;
        }
        for value in self.0.iter_mut().skip(word + 1) {
            *value = 0;
        }
    }
    /// Combine with `other` word by word; whether anything changed.
    fn combine(&mut self, other: &Self, word: impl Fn(u64, u64) -> u64) -> bool {
        let mut changed = false;
        for (value, other) in self.0.iter_mut().zip(&other.0) {
            let combined = word(*value, *other);
            changed |= combined != *value;
            *value = combined;
        }
        changed
    }
    fn any_from(&self, first: usize) -> bool {
        self.iter_from(first).next().is_some()
    }
    fn iter_from(&self, first: usize) -> impl Iterator<Item = usize> + '_ {
        (first..self.0.len() * 64).filter(|index| self.get(*index))
    }
}

/// Facts at one program point, one bit for each temporary.
#[derive(Clone, PartialEq, Eq)]
struct Facts {
    /// Written on every path since a boundary last cleared it.
    defined: Bits,
    /// May own a value.
    owning: Bits,
    /// May have run state besides its value: a `For Each` cursor, a `MakeRef` lock, an
    /// `As New` binding or a ParamArray alias. The last bit stands for `StrPtr` strings.
    special: Bits,
}

impl Facts {
    fn unreached(temps: usize) -> Self {
        Self {
            defined: Bits::new(temps + 1, true),
            owning: Bits::new(temps + 1, false),
            special: Bits::new(temps + 1, false),
        }
    }
    fn entry(temps: usize) -> Self {
        Self {
            defined: Bits::new(temps + 1, false),
            ..Self::unreached(temps)
        }
    }
    /// What temporaries from `first` on may own must be released.
    fn release_from(&self, first: usize) -> Release {
        if self.special.any_from(first) {
            return Release::All;
        }
        let owning: Vec<usize> = self.owning.iter_from(first).collect();
        if owning.is_empty() {
            Release::Nothing
        } else {
            Release::Temps(owning)
        }
    }
    /// What holds on this path and on `other`; whether that is less than before.
    fn meet(&mut self, other: &Self) -> bool {
        let defined = self.defined.combine(&other.defined, |a, b| a & b);
        let owning = self.owning.combine(&other.owning, |a, b| a | b);
        let special = self.special.combine(&other.special, |a, b| a | b);
        defined | owning | special
    }
    fn step(&mut self, inst: &CalcInst, func: &CalcFunc, plan: &Plan) {
        let temps = func.temps.len();
        if let CalcInst::StmtBoundary {
            clear_temps_from, ..
        } = inst
        {
            let first = (*clear_temps_from).min(temps);
            self.defined.clear_from(first);
            self.owning.clear_from(first);
            self.special.clear_from(first);
            return;
        }
        let special = matches!(
            inst,
            CalcInst::AsNew { .. }
                | CalcInst::ForEachInit { .. }
                | CalcInst::MakeRef { .. }
                | CalcInst::ArrayLiteral { .. }
        );
        for place in written_places(inst) {
            if let CalcPlace::Temp(temp) = place {
                self.defined.set(temp.0, true);
                if Lane::of(&func.temps[temp.0]).is_none()
                    && plan.refined.ty(temp.0).is_none()
                    && !plan.in_place.contains(&temp.0)
                {
                    self.owning.set(temp.0, true);
                }
                if special {
                    self.special.set(temp.0, true);
                }
            }
        }
        // Only the lock needs the full helper, and the call that needed it has returned.
        if let CalcInst::ReleaseRef {
            src: CalcPlace::Temp(temp),
        } = inst
        {
            self.special.set(temp.0, false);
        }
        if matches!(inst, CalcInst::AddrOf { .. }) {
            self.special.set(temps, true);
        }
    }
}

/// The module-level variables that instructions a path reaches read or write, and whether one
/// writes them.
pub(crate) fn used_globals(
    func: &CalcFunc,
    refined: &Refined,
) -> std::collections::BTreeMap<usize, bool> {
    let mut used = std::collections::BTreeMap::new();
    let mut add = |place: &CalcPlace, writes: bool| {
        if let CalcPlace::Global(id) = place {
            *used.entry(id.0).or_insert(false) |= writes;
        }
    };
    let blocks = func
        .blocks
        .iter()
        .filter(|block| !refined.is_dead(block.id));
    for inst in blocks.flat_map(|block| &block.instrs) {
        for operand in calcvba_ir::analysis::operands(inst) {
            if let CalcOperand::Use(place) = operand {
                add(place, false);
            }
        }
        // A frameless callee only reads its ByRef parameters.
        if let CalcInst::CallProc { dst, args, .. } = inst {
            for arg in args {
                if let CalcArg::ByRef(place) = arg {
                    add(place, false);
                }
            }
            if let Some(place) = dst {
                add(place, true);
            }
            continue;
        }
        for place in written_places(inst) {
            add(&place, true);
        }
    }
    used
}

impl Plan {
    /// `frameless` puts every variable of a number in a register: in that form none is shared.
    pub(crate) fn new(program: &CalcProgram, func: &CalcFunc, frameless: bool) -> Self {
        let mut plan = Self::default();
        let escaped = escape_facts(func);
        for (index, local) in func.locals.iter().enumerate() {
            let by_ref = local.param.as_ref().is_some_and(|info| info.by_ref);
            if let Some(lane) = Lane::of(&local.ty)
                && (frameless || !escaped.locals[index] && !by_ref)
            {
                plan.registers
                    .insert(CalcPlace::Local(calcvba_ir::LocalId(index)), lane);
            }
        }
        plan.handles_errors = func.blocks.iter().flat_map(|b| &b.instrs).any(|inst| {
            matches!(
                inst,
                CalcInst::SetErrorHandler(ErrorHandler::ResumeNext | ErrorHandler::GotoLabel(_))
            )
        });
        plan.runtime_targets = runtime_targets(func, plan.handles_errors);
        let undefined = plan.follow_paths(func);
        plan.refined = Refined::new(program, func, &plan.runtime_targets, &undefined);
        for (index, ty) in func.temps.iter().enumerate() {
            let ty = plan.refined.ty(index).unwrap_or(ty);
            if let Some(lane) = Lane::of(ty)
                && (frameless || !escaped.temps[index])
            {
                plan.registers
                    .insert(CalcPlace::Temp(calcvba_ir::TempId(index)), lane);
            }
        }
        for inst in func.blocks.iter().flat_map(|block| &block.instrs) {
            if let CalcInst::MakeRef {
                dst: CalcPlace::Temp(temp),
                ..
            } = inst
            {
                plan.references.insert(temp.0);
                plan.registers.remove(&CalcPlace::Temp(*temp));
            }
        }
        for inst in func.blocks.iter().flat_map(|block| &block.instrs) {
            if let CalcInst::FieldGet { object, field, .. }
            | CalcInst::FieldSet { object, field, .. } = inst
                && let Some(field) = own_field(program, func, object, *field)
                && let Some(lane) = Lane::of(&field.ty)
            {
                let (_, written) = plan.own_fields.entry(field.token).or_insert((lane, false));
                *written |= matches!(inst, CalcInst::FieldSet { .. });
            }
        }
        for inst in func.blocks.iter().flat_map(|block| &block.instrs) {
            if let CalcInst::FieldArrayGet { object, field, .. }
            | CalcInst::FieldArraySet { object, field, .. } = inst
                && let Some(field) = own_field(program, func, object, *field)
                && let CalcTy::Array(element, _) = &field.ty
                && let Some(kind) = ElementKind::of(element)
            {
                plan.own_arrays.insert(field.token, kind);
            }
        }
        if frameless {
            for (id, written) in used_globals(func, &plan.refined) {
                if let Some(lane) = Lane::of(&program.globals[id].ty) {
                    let place = CalcPlace::Global(calcvba_ir::GlobalId(id));
                    plan.registers.insert(place, lane);
                    plan.globals.insert(id, (lane, written));
                }
            }
        }
        plan.keep_typed_temps(program, func);
        if !frameless {
            plan.find_observed(func);
        }
        plan.count_uses(func);
        for block in &func.blocks {
            for index in 0..block.instrs.len() {
                if let Some(element) =
                    record_element(program, func, &plan.uses, &block.instrs[index..])
                {
                    plan.in_place.extend(element.temps);
                }
            }
        }
        plan.follow_paths(func);
        for temp in plan.refined.known_false() {
            plan.constants.insert(temp, CalcConst::Bool(false));
        }
        plan
    }

    /// Leave in their slots the temporaries an instruction may give another type.
    fn keep_typed_temps(&mut self, program: &CalcProgram, func: &CalcFunc) {
        loop {
            let mut other = Vec::new();
            for inst in func.blocks.iter().flat_map(|block| &block.instrs) {
                for place in written_places(inst) {
                    if let CalcPlace::Temp(temp) = place
                        && self.refined.ty(temp.0).is_none()
                        && let Some(lane) = self.registers.get(&place)
                        && !lane.is_settled()
                        && !self.gives_lane(program, func, inst, *lane)
                    {
                        other.push(place);
                    }
                }
            }
            if other.is_empty() {
                return;
            }
            for place in other {
                self.registers.remove(&place);
            }
        }
    }

    /// Whether an operand is a number of a declared type, never Null, Empty or an object.
    fn is_number(&self, program: &CalcProgram, func: &CalcFunc, operand: &CalcOperand) -> bool {
        match operand {
            CalcOperand::Const(value) => matches!(
                value,
                CalcConst::Bool(_)
                    | CalcConst::I16(_)
                    | CalcConst::I32(_)
                    | CalcConst::I64(_)
                    | CalcConst::F32(_)
                    | CalcConst::F64(_)
                    | CalcConst::Currency(_)
                    | CalcConst::Date(_)
            ),
            CalcOperand::Use(place @ CalcPlace::Temp(_)) => self.registers.contains_key(place),
            CalcOperand::Use(CalcPlace::Local(id)) => Lane::of(&func.locals[id.0].ty).is_some(),
            CalcOperand::Use(CalcPlace::Global(id)) => {
                Lane::of(&program.globals[id.0].ty).is_some()
            }
        }
    }

    /// Whether `inst` leaves a value of `lane` in the temporary of that type it writes.
    fn gives_lane(
        &self,
        program: &CalcProgram,
        func: &CalcFunc,
        inst: &CalcInst,
        lane: Lane,
    ) -> bool {
        match inst {
            // A numeric coercion refuses Null.
            CalcInst::Coerce {
                target: CalcCoerceTarget::Numeric(_),
                ..
            }
            | CalcInst::Real { .. } => true,
            CalcInst::Assign { value, .. } => match value {
                CalcOperand::Use(place) => {
                    self.is_number(program, func, value)
                        && place_ty(program, func, *place).ok().and_then(Lane::of) == Some(lane)
                }
                CalcOperand::Const(_) => self.is_number(program, func, value),
            },
            CalcInst::Arith { lhs, rhs, .. }
            | CalcInst::Div { lhs, rhs, .. }
            | CalcInst::Pow { lhs, rhs, .. } => {
                self.is_number(program, func, lhs) && self.is_number(program, func, rhs)
            }
            CalcInst::Neg { src, .. } => self.is_number(program, func, src),
            CalcInst::ArrayGet {
                array: CalcOperand::Use(array),
                ..
            } => matches!(place_ty(program, func, *array),
                Ok(CalcTy::Array(element, _)) if Lane::of(element) == Some(lane)),
            CalcInst::CallProc { proc, .. } => {
                let callee = &program.funcs[proc.0];
                callee
                    .return_local
                    .is_some_and(|id| Lane::of(&callee.locals[id.0].ty) == Some(lane))
            }
            _ => false,
        }
    }

    /// Find the Doubles in registers that may hold a value read from a workbook: arithmetic,
    /// conversions and stored array elements never carry an observation.
    fn find_observed(&mut self, func: &CalcFunc) {
        for (index, local) in func.locals.iter().enumerate().take(func.param_count) {
            let place = CalcPlace::Local(calcvba_ir::LocalId(index));
            if local.ty == CalcTy::Double && self.registers.contains_key(&place) {
                self.observed.insert(place);
            }
        }
        loop {
            let mut found = false;
            for inst in func.blocks.iter().flat_map(|block| &block.instrs) {
                let plain = match inst {
                    CalcInst::Arith { .. }
                    | CalcInst::Real { .. }
                    | CalcInst::Neg { .. }
                    | CalcInst::Div { .. }
                    | CalcInst::Pow { .. }
                    | CalcInst::ArrayGet { .. }
                    | CalcInst::FieldArrayGet { .. } => true,
                    CalcInst::CallExtern {
                        dst: Some(CalcPlace::Temp(temp)),
                        ..
                    } if self.refined.ty(temp.0).is_some() => true,
                    CalcInst::Assign { value: src, .. }
                    | CalcInst::Box { src, .. }
                    | CalcInst::Coerce { src, .. } => match src {
                        CalcOperand::Const(_) => true,
                        CalcOperand::Use(place) => {
                            self.registers.contains_key(place) && !self.observed.contains(place)
                        }
                    },
                    _ => false,
                };
                if plain {
                    continue;
                }
                for place in written_places(inst) {
                    if self.registers.get(&place) == Some(&Lane::Double) {
                        found |= self.observed.insert(place);
                    }
                }
            }
            if !found {
                return;
            }
        }
    }

    fn count_uses(&mut self, func: &CalcFunc) {
        self.uses = vec![(0, 0); func.temps.len()];
        for block in &func.blocks {
            let reads = block.instrs.iter().flat_map(operands);
            for operand in reads.chain(terminator_operands(&block.terminator)) {
                if let CalcOperand::Use(CalcPlace::Temp(temp)) = operand {
                    self.uses[temp.0].1 += 1;
                }
            }
            for place in block.instrs.iter().flat_map(written_places) {
                if let CalcPlace::Temp(temp) = place {
                    self.uses[temp.0].0 += 1;
                }
            }
        }
    }

    /// Solve [`Facts`] over every path control can take, errors included. Returns the
    /// temporaries some path reads before writing them.
    fn follow_paths(&mut self, func: &CalcFunc) -> HashSet<usize> {
        let temps = func.temps.len();
        let position: HashMap<BlockId, usize> = func
            .blocks
            .iter()
            .enumerate()
            .map(|(index, block)| (block.id, index))
            .collect();
        let mut at_start = vec![Facts::unreached(temps); func.blocks.len()];
        let Some(entry) = position.get(&func.entry) else {
            return HashSet::new();
        };
        at_start[*entry] = Facts::entry(temps);
        let mut returned = Facts::unreached(temps);
        let mut faulted = Facts::unreached(temps);
        // Where a fault leads to the start of a statement, the temporaries it left are released
        // on the way (`after_fault`), so they don't burden the statement's other paths.
        let boundary = |id: &BlockId| match func.blocks[*position.get(id)?].instrs.first() {
            Some(CalcInst::StmtBoundary {
                clear_temps_from, ..
            }) => Some((*clear_temps_from).min(temps)),
            _ => None,
        };
        // The step of a loop has no boundary. It needs what the last statement of the loop's body
        // keeps, and nothing of that statement itself, which may not have come so far.
        let mut kept: HashMap<BlockId, usize> = HashMap::new();
        for block in &func.blocks {
            if let CalcTerminator::FaultDispatch {
                resume,
                resume_next,
            } = &block.terminator
                && let Some(first) = boundary(resume)
            {
                let kept = kept.entry(*resume_next).or_insert(first);
                *kept = first.max(*kept);
            }
        }
        let targets: Vec<(BlockId, Option<usize>)> = self
            .runtime_targets
            .iter()
            .map(|id| (*id, boundary(id).or_else(|| kept.get(id).copied())))
            .collect();
        let mut pending: Vec<usize> = (0..func.blocks.len()).rev().collect();
        let mut queued = vec![true; func.blocks.len()];
        while let Some(index) = pending.pop() {
            queued[index] = false;
            let block = &func.blocks[index];
            let mut facts = at_start[index].clone();
            // An instruction can fail before or after any other of the block.
            let mut faulting = facts.clone();
            for inst in &block.instrs {
                facts.step(inst, func, self);
                faulting.meet(&facts);
            }
            let mut flow = |to: BlockId, facts: &Facts| {
                if let Some(to) = position.get(&to).copied()
                    && at_start[to].meet(facts)
                    && !queued[to]
                {
                    queued[to] = true;
                    pending.push(to);
                }
            };
            match &block.terminator {
                CalcTerminator::Jump(to) => flow(*to, &facts),
                CalcTerminator::Branch {
                    then_blk, else_blk, ..
                } => {
                    flow(*then_blk, &facts);
                    flow(*else_blk, &facts);
                }
                CalcTerminator::GoSub { target, .. } => flow(*target, &facts),
                CalcTerminator::FaultDispatch { .. }
                | CalcTerminator::Resume
                | CalcTerminator::ResumeNext
                | CalcTerminator::ResumeLabel(_) => {
                    // One meeting point for all of them keeps this linear in the statements.
                    if faulted.meet(&facts) {
                        for (to, first) in &targets {
                            match first {
                                Some(first) => {
                                    let mut facts = faulted.clone();
                                    facts.owning.clear_from(*first);
                                    facts.special.clear_from(*first);
                                    flow(*to, &facts);
                                }
                                None => flow(*to, &faulted),
                            }
                        }
                    }
                }
                CalcTerminator::GoSubReturn => {
                    if returned.meet(&facts) {
                        for (to, _) in &targets {
                            flow(*to, &returned);
                        }
                    }
                }
                CalcTerminator::Return
                | CalcTerminator::Halt
                | CalcTerminator::Raise { .. }
                | CalcTerminator::Unreachable => {}
            }
            if self.handles_errors
                && let Some(target) = block.fault_target
            {
                flow(target, &faulting);
            }
        }
        for (id, first) in targets {
            if let Some(first) = first {
                let release = faulted.release_from(first);
                if release != Release::Nothing {
                    self.after_fault.insert(id, (first, release));
                }
            }
        }
        self.read_facts(func, at_start)
    }

    /// Fill `last_reads`. A statement boundary clears the temporaries of the statement before it,
    /// so what another path or a repeated statement writes again counts as not read here.
    fn find_last_reads(&mut self, func: &CalcFunc, escaped: &[bool]) {
        let temps = func.temps.len();
        let taken = |inst| match inst {
            &CalcInst::Assign {
                ref value,
                dst: CalcPlace::Local(_) | CalcPlace::Temp(_) | CalcPlace::Global(_),
            }
            | &CalcInst::Box { src: ref value, .. } => match value {
                CalcOperand::Use(CalcPlace::Temp(temp))
                    if matches!(
                        func.temps[temp.0],
                        CalcTy::Variant | CalcTy::Str | CalcTy::Array(..)
                    ) && !escaped[temp.0]
                        && !self.movable.contains(&temp.0) =>
                {
                    Some((value, temp.0))
                }
                _ => None,
            },
            _ => None,
        };
        if !func
            .blocks
            .iter()
            .flat_map(|block| &block.instrs)
            .any(|inst| taken(inst).is_some())
        {
            return;
        }
        let position: HashMap<BlockId, usize> = func
            .blocks
            .iter()
            .enumerate()
            .map(|(index, block)| (block.id, index))
            .collect();
        let mut at_start = vec![Bits::new(temps, false); func.blocks.len()];
        let join = |live: &mut Bits, at_start: &[Bits], id: &BlockId| {
            if let Some(index) = position.get(id) {
                live.combine(&at_start[*index], |a, b| a | b);
            }
        };
        let after = |index: usize, at_start: &[Bits]| {
            let block = &func.blocks[index];
            let mut live = Bits::new(temps, false);
            for id in calcvba_ir::terminator_successors(&block.terminator) {
                join(&mut live, at_start, &id);
            }
            if matches!(
                block.terminator,
                CalcTerminator::FaultDispatch { .. }
                    | CalcTerminator::Resume
                    | CalcTerminator::ResumeNext
                    | CalcTerminator::ResumeLabel(_)
                    | CalcTerminator::GoSubReturn
            ) {
                for id in &self.runtime_targets {
                    join(&mut live, at_start, id);
                }
            }
            for operand in terminator_operands(&block.terminator) {
                if let CalcOperand::Use(CalcPlace::Temp(temp)) = operand {
                    live.set(temp.0, true);
                }
            }
            live
        };
        // Before `inst`, given what is live after it.
        let step = |live: &mut Bits, inst: &CalcInst| {
            if let CalcInst::StmtBoundary {
                clear_temps_from, ..
            } = inst
            {
                live.clear_from((*clear_temps_from).min(temps));
            }
            for operand in operands(inst) {
                if let CalcOperand::Use(CalcPlace::Temp(temp)) = operand {
                    live.set(temp.0, true);
                }
            }
            for place in written_places(inst) {
                if let CalcPlace::Temp(temp) = place {
                    live.set(temp.0, true);
                }
            }
        };
        let faulting = |index: usize, live: &mut Bits, at_start: &[Bits]| {
            if self.handles_errors
                && let Some(id) = &func.blocks[index].fault_target
            {
                join(live, at_start, id);
            }
        };
        loop {
            let mut changed = false;
            for index in (0..func.blocks.len()).rev() {
                let mut live = after(index, &at_start);
                for inst in func.blocks[index].instrs.iter().rev() {
                    step(&mut live, inst);
                }
                faulting(index, &mut live, &at_start);
                changed |= at_start[index].combine(&live, |a, b| a | b);
            }
            if !changed {
                break;
            }
        }
        let mut found = HashSet::new();
        for index in 0..func.blocks.len() {
            let mut live = after(index, &at_start);
            faulting(index, &mut live, &at_start);
            for inst in func.blocks[index].instrs.iter().rev() {
                if let Some((operand, temp)) = taken(inst)
                    && !live.get(temp)
                {
                    found.insert(std::ptr::from_ref(operand) as usize);
                }
                step(&mut live, inst);
            }
        }
        self.last_reads = found;
    }

    fn read_facts(&mut self, func: &CalcFunc, at_start: Vec<Facts>) -> HashSet<usize> {
        let temps = func.temps.len();
        let mut undefined = HashSet::new();
        let mut writes = vec![0usize; temps];
        let mut write_at = vec![None; temps];
        let mut reads = vec![(0usize, None); temps];
        for (index, (block, mut facts)) in func.blocks.iter().zip(at_start).enumerate() {
            let mut read = |operand: &CalcOperand, facts: &Facts| {
                if let CalcOperand::Use(CalcPlace::Temp(temp)) = operand {
                    reads[temp.0] = (reads[temp.0].0 + 1, Some(index));
                    if !facts.defined.get(temp.0) {
                        undefined.insert(temp.0);
                    }
                }
            };
            for (at, inst) in block.instrs.iter().enumerate() {
                for operand in operands(inst) {
                    read(operand, &facts);
                }
                for place in written_places(inst) {
                    if let CalcPlace::Temp(temp) = place {
                        writes[temp.0] += 1;
                        write_at[temp.0] = Some(index);
                    }
                }
                if let CalcInst::StmtBoundary {
                    clear_temps_from, ..
                } = inst
                {
                    let first = (*clear_temps_from).min(temps);
                    self.boundaries
                        .insert((index, at), facts.release_from(first));
                }
                facts.step(inst, func, self);
            }
            for operand in terminator_operands(&block.terminator) {
                read(operand, &facts);
            }
        }
        let escaped = escape_facts(func).temps;
        self.movable = (0..temps)
            .filter(|temp| {
                writes[*temp] == 1
                    && reads[*temp].0 == 1
                    && reads[*temp].1 == write_at[*temp]
                    && !undefined.contains(temp)
                    && !escaped[*temp]
            })
            .collect();
        self.find_last_reads(func, &escaped);
        self.uses = (0..temps)
            .map(|temp| (writes[temp], reads[temp].0))
            .collect();
        self.resets = undefined
            .iter()
            .copied()
            .filter(|temp| {
                self.registers
                    .contains_key(&CalcPlace::Temp(calcvba_ir::TempId(*temp)))
            })
            .collect();
        self.resets.sort_unstable();
        self.find_constants(func, &writes, &undefined);
        undefined
    }

    /// Follow constants through temporaries written once and never read unwritten: a `For`
    /// loop's step and direction, mostly.
    fn find_constants(&mut self, func: &CalcFunc, writes: &[usize], undefined: &HashSet<usize>) {
        loop {
            let mut found = false;
            for inst in func.blocks.iter().flat_map(|block| &block.instrs) {
                let [CalcPlace::Temp(temp)] = written_places(inst)[..] else {
                    continue;
                };
                if writes[temp.0] != 1
                    || undefined.contains(&temp.0)
                    || self.constants.contains_key(&temp.0)
                {
                    continue;
                }
                let Some(lane) = self.registers.get(&CalcPlace::Temp(temp)).copied() else {
                    continue;
                };
                if let Some(value) = self.constant_result(inst).and_then(|v| lane_const(lane, v)) {
                    self.constants.insert(temp.0, value);
                    found = true;
                }
            }
            if !found {
                return;
            }
        }
    }

    /// The integer an operand is known to be; True is -1.
    pub(crate) fn constant(&self, operand: &CalcOperand) -> Option<i64> {
        match operand {
            CalcOperand::Const(value) => const_integer(value),
            CalcOperand::Use(CalcPlace::Temp(temp)) => {
                self.constants.get(&temp.0).and_then(const_integer)
            }
            CalcOperand::Use(_) => None,
        }
    }

    fn constant_result(&self, inst: &CalcInst) -> Option<i64> {
        match inst {
            CalcInst::Assign { value, .. } => self.constant(value),
            CalcInst::Coerce {
                src,
                target:
                    CalcCoerceTarget::Numeric(
                        NumericCoerceTarget::Integer
                        | NumericCoerceTarget::Long
                        | NumericCoerceTarget::LongLong,
                    ),
                ..
            } => self.constant(src),
            CalcInst::Truthy { src, .. } => self.constant(src).map(|value| -i64::from(value != 0)),
            CalcInst::Neg {
                src,
                mode: NumericMode::Checked(_),
                ..
            } => self.constant(src)?.checked_neg(),
            CalcInst::Compare { op, lhs, rhs, .. } => {
                let (lhs, rhs) = (self.constant(lhs)?, self.constant(rhs)?);
                let holds = match op {
                    CmpOp::Eq => lhs == rhs,
                    CmpOp::Ne => lhs != rhs,
                    CmpOp::Lt => lhs < rhs,
                    CmpOp::Le => lhs <= rhs,
                    CmpOp::Gt => lhs > rhs,
                    CmpOp::Ge => lhs >= rhs,
                };
                Some(-i64::from(holds))
            }
            _ => None,
        }
    }
}

/// One field of an element of a one-dimensional UDT array, read or written through temporary
/// copies of the element.
pub(crate) struct RecordElement<'a> {
    pub(crate) array: CalcPlace,
    pub(crate) index: &'a CalcOperand,
    pub(crate) record: calcvba_ir::RecordLayoutId,
    pub(crate) field: usize,
    pub(crate) access: FieldAccess<'a>,
    /// How many instructions this covers.
    pub(crate) length: usize,
    /// The copies, which nothing else reads.
    pub(crate) temps: Vec<usize>,
}

#[derive(Clone, Copy)]
pub(crate) enum FieldAccess<'a> {
    Read(CalcPlace),
    Write(&'a CalcOperand),
}

/// Recognize the field access `insts` starts with.
pub(crate) fn record_element<'a>(
    program: &CalcProgram,
    func: &CalcFunc,
    uses: &[(usize, usize)],
    insts: &'a [CalcInst],
) -> Option<RecordElement<'a>> {
    let CalcInst::ArrayGet {
        dst: CalcPlace::Temp(element),
        array: CalcOperand::Use(array),
        indices,
    } = insts.first()?
    else {
        return None;
    };
    let CalcTy::Array(ty, _) = place_ty(program, func, *array).ok()? else {
        return None;
    };
    let (CalcTy::Record(record), [index]) = (ty.as_ref(), &indices[..]) else {
        return None;
    };
    let direct_index = match index {
        CalcOperand::Const(CalcConst::I32(_) | CalcConst::I16(_)) => true,
        CalcOperand::Use(place) => matches!(
            place_ty(program, func, *place).ok()?,
            CalcTy::Long | CalcTy::Integer | CalcTy::Byte
        ),
        CalcOperand::Const(_) => false,
    };
    if matches!(array, CalcPlace::Temp(_)) || !direct_index {
        return None;
    }
    let writes_back = |inst: &CalcInst, temp: &calcvba_ir::TempId| {
        matches!(inst, CalcInst::ArraySet { array: to, indices: at, value }
            if to == array && at == indices && *value == CalcOperand::temp(*temp))
    };
    let (field, access, length, copy) = match insts {
        [
            _,
            CalcInst::RecordGet {
                dst,
                record: CalcOperand::Use(CalcPlace::Temp(from)),
                index: field,
            },
            ..,
        ] if from == element && uses[element.0] == (1, 1) => {
            (*field, FieldAccess::Read(*dst), 2, None)
        }
        [
            _,
            CalcInst::RecordSet {
                record: CalcPlace::Temp(into),
                index: field,
                value,
            },
            back,
            ..,
        ] if into == element && uses[element.0] == (2, 1) && writes_back(back, element) => {
            (*field, FieldAccess::Write(value), 3, None)
        }
        [
            _,
            CalcInst::Assign {
                dst: CalcPlace::Temp(copy),
                value: CalcOperand::Use(CalcPlace::Temp(from)),
            },
            CalcInst::RecordSet {
                record: CalcPlace::Temp(into),
                index: field,
                value,
            },
            back,
            ..,
        ] if from == element
            && into == copy
            && uses[element.0] == (1, 1)
            && uses[copy.0] == (2, 1)
            && writes_back(back, copy) =>
        {
            (*field, FieldAccess::Write(value), 4, Some(copy.0))
        }
        _ => return None,
    };
    Some(RecordElement {
        array: *array,
        index,
        record: *record,
        field,
        access,
        length,
        temps: std::iter::once(element.0).chain(copy).collect(),
    })
}

/// One character of a string, taken with `Mid$(text, index, 1)` only to look at it.
pub(crate) struct CharAt<'a> {
    pub(crate) text: CalcPlace,
    pub(crate) index: &'a CalcOperand,
    pub(crate) dst: CalcPlace,
    pub(crate) test: CharTest,
}

#[derive(Clone, Copy)]
pub(crate) enum CharTest {
    /// `AscW`, or `Asc`, which gives the same code for ASCII only.
    Code { ascii_only: bool },
    /// A comparison by code with a literal of one character.
    Equals { unit: u16, negated: bool },
}

/// Recognize the two instructions `insts` starts with.
pub(crate) fn char_at<'a>(
    program: &CalcProgram,
    func: &CalcFunc,
    uses: &[(usize, usize)],
    insts: &'a [CalcInst],
) -> Option<CharAt<'a>> {
    let library = |import: &calcvba_ir::ImportId| {
        resolve_vba_library_import(program, *import)
            .ok()
            .map(|(_, id, _)| id)
    };
    let [
        CalcInst::CallExtern {
            dst: Some(CalcPlace::Temp(taken)),
            import,
            args,
        },
        user,
        ..,
    ] = insts
    else {
        return None;
    };
    let [
        CalcArg::ByVal(CalcOperand::Use(text)),
        CalcArg::ByVal(index),
        CalcArg::ByVal(CalcOperand::Const(length)),
    ] = &args[..]
    else {
        return None;
    };
    if uses[taken.0] != (1, 1)
        || const_integer(length) != Some(1)
        || matches!(length, CalcConst::Bool(_))
        || *place_ty(program, func, *text).ok()? != CalcTy::Str
        || library(import) != Some(NativeImplId::Mid)
    {
        return None;
    }
    let taken = CalcOperand::temp(*taken);
    let (dst, test) = match user {
        CalcInst::CallExtern {
            dst: Some(dst),
            import,
            args,
        } if matches!(&args[..], [CalcArg::ByVal(from)] if *from == taken) => {
            let ascii_only = match library(import)? {
                NativeImplId::AscW => false,
                NativeImplId::Asc => true,
                _ => return None,
            };
            (*dst, CharTest::Code { ascii_only })
        }
        CalcInst::Compare {
            dst,
            op: op @ (CmpOp::Eq | CmpOp::Ne),
            lhs,
            rhs,
            mode: calcvba_bundle::StringCompareMode::Binary,
            ..
        } => {
            let (CalcOperand::Const(CalcConst::Str(literal)), other) = (if *lhs == taken {
                (rhs, lhs)
            } else {
                (lhs, rhs)
            }) else {
                return None;
            };
            let mut units = literal.encode_utf16();
            let (Some(unit), None) = (units.next(), units.next()) else {
                return None;
            };
            if *other != taken {
                return None;
            }
            let negated = *op == CmpOp::Ne;
            (*dst, CharTest::Equals { unit, negated })
        }
        _ => return None,
    };
    Some(CharAt {
        text: *text,
        index,
        dst,
        test,
    })
}

fn const_integer(value: &CalcConst) -> Option<i64> {
    match value {
        CalcConst::Bool(value) => Some(-i64::from(*value)),
        CalcConst::I16(value) => Some(i64::from(*value)),
        CalcConst::I32(value) => Some(i64::from(*value)),
        CalcConst::I64(value) => Some(*value),
        _ => None,
    }
}

/// `value` as a constant of `lane`; `None` where storing it would raise an error.
fn lane_const(lane: Lane, value: i64) -> Option<CalcConst> {
    match lane {
        Lane::Bool => Some(CalcConst::Bool(value != 0)),
        Lane::Integer => i16::try_from(value).ok().map(CalcConst::I16),
        Lane::Long => i32::try_from(value).ok().map(CalcConst::I32),
        Lane::LongLong => Some(CalcConst::I64(value)),
        _ => None,
    }
}

fn runtime_targets(func: &CalcFunc, handles_errors: bool) -> Vec<BlockId> {
    let mut found = Vec::new();
    for block in &func.blocks {
        match &block.terminator {
            CalcTerminator::FaultDispatch {
                resume,
                resume_next,
            } if handles_errors => found.extend([*resume, *resume_next]),
            CalcTerminator::ResumeLabel(label) => found.push(*label),
            CalcTerminator::GoSub { ret, .. } => found.push(*ret),
            _ => {}
        }
        for inst in &block.instrs {
            if let CalcInst::SetErrorHandler(ErrorHandler::GotoLabel(label)) = inst {
                found.push(*label);
            }
        }
    }
    found.sort_unstable_by_key(|block| block.0);
    found.dedup();
    found
}

/// The lane of a number or Boolean constant.
pub(crate) fn const_lane(value: &CalcConst) -> Option<Lane> {
    Some(match value {
        CalcConst::Bool(_) => Lane::Bool,
        CalcConst::I16(_) => Lane::Integer,
        CalcConst::I32(_) => Lane::Long,
        CalcConst::I64(_) => Lane::LongLong,
        CalcConst::F32(_) => Lane::Single,
        CalcConst::F64(_) => Lane::Double,
        CalcConst::Currency(_) => Lane::Currency,
        CalcConst::Date(_) => Lane::Date,
        _ => return None,
    })
}
