//! What is known about a procedure's temporaries before it runs.
//!
//! The IR gives the intermediate results of an expression the type Variant, even where every
//! operand is a declared number: `width * width` on two Doubles, or the result of `Sqr`. This
//! pass runs the procedure on types instead of values. It finds the temporaries that can only
//! hold a Double, the tests that have one possible answer (`IsObject` of a number) and the
//! blocks that control then never reaches. Compiled code treats such a temporary as a declared
//! Double; the helpers still see its Variant slot.

use super::*;
use crate::plan::Lane;
use calcvba_ir::analysis::{escape_facts, written_places};
use std::collections::HashSet;

#[derive(Default)]
pub(crate) struct Refined {
    /// Temporaries that only ever hold one type of number, or a known False.
    temps: HashMap<usize, Known>,
    /// Blocks no path reaches.
    dead: HashSet<BlockId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Known {
    /// A value of this type, never Null or Empty.
    Number(Lane),
    /// A String, never Null. Its slot stays a Variant's.
    Text,
    False,
}

const DOUBLE: State = State::Known(Known::Number(Lane::Double));

/// What a temporary may hold, as far as the reached instructions say.
#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Unwritten,
    Known(Known),
    Anything,
}

/// An operand's part in arithmetic.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Operand {
    Double,
    /// Integer or Long: every Double can hold one, and the pair's result is a Double when the
    /// other operand is one.
    Whole(Lane),
    /// Another declared number.
    Number(Lane),
    Text,
    False,
    /// A temporary nothing reached has written yet.
    Unwritten,
    Anything,
}

impl Refined {
    /// `undefined` names the temporaries some path reads after a statement boundary cleared
    /// them; those can be Empty.
    pub(crate) fn new(
        program: &CalcProgram,
        func: &CalcFunc,
        runtime_targets: &[BlockId],
        undefined: &HashSet<usize>,
    ) -> Self {
        let escaped = escape_facts(func).temps;
        let mut states: Vec<State> = func
            .temps
            .iter()
            .enumerate()
            .map(|(index, ty)| {
                let follows = match ty {
                    CalcTy::Variant | CalcTy::Double => true,
                    // Only to follow a known test into the branch on it.
                    CalcTy::Bool => true,
                    _ => false,
                };
                if follows && !escaped[index] && !undefined.contains(&index) {
                    State::Unwritten
                } else {
                    State::Anything
                }
            })
            .collect();
        if !states.contains(&State::Unwritten) {
            return Self::default();
        }
        let position: HashMap<BlockId, usize> = func
            .blocks
            .iter()
            .enumerate()
            .map(|(index, block)| (block.id, index))
            .collect();
        let mut reached = vec![false; func.blocks.len()];
        let reach = |reached: &mut Vec<bool>, id: BlockId| {
            position
                .get(&id)
                .is_some_and(|index| !std::mem::replace(&mut reached[*index], true))
        };
        reach(&mut reached, func.entry);
        for id in runtime_targets {
            reach(&mut reached, *id);
        }
        // States only rise and blocks are only added, so this ends.
        loop {
            let mut changed = false;
            for (index, block) in func.blocks.iter().enumerate() {
                if !reached[index] {
                    continue;
                }
                for inst in &block.instrs {
                    let written = written_places(inst);
                    for place in &written {
                        let CalcPlace::Temp(temp) = place else {
                            continue;
                        };
                        let old = states[temp.0];
                        let given = match written.len() {
                            1 => result(program, func, &states, inst),
                            _ => State::Anything,
                        };
                        // The IR may declare a type of its own for the result.
                        let given = match (given, &func.temps[temp.0]) {
                            (State::Known(Known::Number(lane)), ty)
                                if *ty != CalcTy::Variant && ty != lane.ty() =>
                            {
                                State::Anything
                            }
                            _ => given,
                        };
                        let new = match (old, given) {
                            (State::Anything, _) | (_, State::Unwritten) => old,
                            (State::Unwritten, given) => given,
                            (old, given) if old == given => old,
                            _ => State::Anything,
                        };
                        if new != old {
                            states[temp.0] = new;
                            changed = true;
                        }
                    }
                }
                let mut next = Vec::new();
                match &block.terminator {
                    CalcTerminator::Jump(to) => next.push(*to),
                    CalcTerminator::Branch {
                        cond,
                        then_blk,
                        else_blk,
                    } => match operand(program, func, &states, cond) {
                        Operand::Unwritten => {}
                        Operand::False => next.push(*else_blk),
                        _ => next.extend([*then_blk, *else_blk]),
                    },
                    CalcTerminator::GoSub { target, ret } => next.extend([*target, *ret]),
                    CalcTerminator::FaultDispatch {
                        resume,
                        resume_next,
                    } => next.extend([*resume, *resume_next]),
                    CalcTerminator::ResumeLabel(label) => next.push(*label),
                    CalcTerminator::Resume
                    | CalcTerminator::ResumeNext
                    | CalcTerminator::GoSubReturn
                    | CalcTerminator::Return
                    | CalcTerminator::Halt
                    | CalcTerminator::Raise { .. }
                    | CalcTerminator::Unreachable => {}
                }
                next.extend(block.fault_target);
                for id in next {
                    changed |= reach(&mut reached, id);
                }
            }
            if !changed {
                break;
            }
        }
        Self {
            temps: states
                .iter()
                .enumerate()
                .filter_map(|(index, state)| match state {
                    State::Known(known) => Some((index, *known)),
                    _ => None,
                })
                .collect(),
            dead: func
                .blocks
                .iter()
                .zip(&reached)
                .filter(|(_, reached)| !**reached)
                .map(|(block, _)| block.id)
                .collect(),
        }
    }

    /// The type compiled code gives a temporary, when it is narrower than the declared one.
    pub(crate) fn ty(&self, temp: usize) -> Option<&'static CalcTy> {
        self.temps.get(&temp).and_then(|known| match known {
            Known::Number(lane) => Some(lane.ty()),
            Known::False => Some(&CalcTy::Bool),
            Known::Text => None,
        })
    }

    /// The temporaries that are False wherever they are read.
    pub(crate) fn known_false(&self) -> impl Iterator<Item = usize> + '_ {
        self.temps
            .iter()
            .filter(|(_, known)| **known == Known::False)
            .map(|(temp, _)| *temp)
    }

    pub(crate) fn is_dead(&self, block: BlockId) -> bool {
        self.dead.contains(&block)
    }
}

/// The declaration of a field a class member reads or writes on its own object. Any other
/// variable may hold an object of a class that implements its declared one.
pub(crate) fn own_field<'a>(
    program: &'a CalcProgram,
    func: &CalcFunc,
    object: &CalcOperand,
    token: i32,
) -> Option<&'a calcvba_ir::CalcClassField> {
    let CalcOperand::Use(CalcPlace::Local(calcvba_ir::LocalId(0))) = object else {
        return None;
    };
    let CalcTy::Object(ObjClass::Class(class)) = func.locals[0].ty else {
        return None;
    };
    if hidden_me_receiver_param_count(func) != 1 {
        return None;
    }
    let class = program.classes.get(class.0)?;
    class.fields.iter().find(|field| field.token == token)
}

/// The type `CInt`, `CLng` and `CDbl` give.
pub(crate) fn conversion(function: NativeImplId) -> Option<Lane> {
    match function {
        NativeImplId::CInt => Some(Lane::Integer),
        NativeImplId::CLng => Some(Lane::Long),
        NativeImplId::CDbl => Some(Lane::Double),
        _ => None,
    }
}

/// Whether every value of a whole number's type is one of `lane` too.
pub(crate) fn holds_exactly(lane: Lane, given: Option<Lane>) -> bool {
    matches!(
        (lane, given),
        (
            Lane::Double | Lane::Long,
            Some(Lane::Byte | Lane::Integer | Lane::Long)
        ) | (Lane::Integer, Some(Lane::Byte | Lane::Integer))
    )
}

fn operand(
    program: &CalcProgram,
    func: &CalcFunc,
    states: &[State],
    operand: &CalcOperand,
) -> Operand {
    let of_type = |ty: &CalcTy| match (Lane::of(ty), ty) {
        (Some(Lane::Double), _) => Operand::Double,
        (Some(lane @ (Lane::Integer | Lane::Long)), _) => Operand::Whole(lane),
        (Some(lane), _) => Operand::Number(lane),
        (None, CalcTy::Str) => Operand::Text,
        _ => Operand::Anything,
    };
    match operand {
        CalcOperand::Const(CalcConst::F64(_)) => Operand::Double,
        CalcOperand::Const(CalcConst::I16(_)) => Operand::Whole(Lane::Integer),
        CalcOperand::Const(CalcConst::I32(_)) => Operand::Whole(Lane::Long),
        CalcOperand::Const(CalcConst::Bool(false)) => Operand::False,
        CalcOperand::Const(CalcConst::Str(_)) => Operand::Text,
        CalcOperand::Const(_) => Operand::Anything,
        CalcOperand::Use(CalcPlace::Local(id)) => of_type(&func.locals[id.0].ty),
        CalcOperand::Use(CalcPlace::Global(id)) => of_type(&program.globals[id.0].ty),
        CalcOperand::Use(CalcPlace::Temp(temp)) => match states[temp.0] {
            State::Unwritten => Operand::Unwritten,
            State::Known(Known::Number(lane)) => of_type(lane.ty()),
            State::Known(Known::False) => Operand::False,
            State::Known(Known::Text) => Operand::Text,
            // `/` leaves Null in a Double temporary when an operand is Null; the other
            // operators of this pass only look at temporaries it follows itself.
            State::Anything => match &func.temps[temp.0] {
                ty @ (CalcTy::Integer | CalcTy::Long) => of_type(ty),
                _ => Operand::Anything,
            },
        },
    }
}

/// Whether arithmetic on two operands gives a Double or fails. Two whole numbers do so for `/`
/// and where the IR asks for a Double (`whole_pair`).
fn gives_double(lhs: Operand, rhs: Operand, whole_pair: bool) -> bool {
    match (lhs, rhs) {
        (Operand::Double, Operand::Double | Operand::Whole(_))
        | (Operand::Whole(_), Operand::Double) => true,
        (Operand::Whole(_), Operand::Whole(_)) => whole_pair,
        _ => false,
    }
}

/// The type of `\`, `Mod` and the logical operators on two numbers of these types, or their
/// error.
fn wider(lhs: Lane, rhs: Lane) -> Lane {
    if lhs == Lane::Integer && rhs == Lane::Integer {
        Lane::Integer
    } else {
        Lane::Long
    }
}

/// What an instruction leaves in the temporary it writes.
fn result(program: &CalcProgram, func: &CalcFunc, states: &[State], inst: &CalcInst) -> State {
    let of = |value: &CalcOperand| operand(program, func, states, value);
    let number = |lane: Lane| State::Known(Known::Number(lane));
    let copied = |value: &CalcOperand| match of(value) {
        Operand::Unwritten => State::Unwritten,
        Operand::Double => DOUBLE,
        Operand::Whole(lane) | Operand::Number(lane) => number(lane),
        Operand::False => State::Known(Known::False),
        Operand::Text => State::Known(Known::Text),
        Operand::Anything => State::Anything,
    };
    let double_pair =
        |lhs: &CalcOperand, rhs: &CalcOperand, whole_pair: bool| match (of(lhs), of(rhs)) {
            (Operand::Unwritten, _) | (_, Operand::Unwritten) => State::Unwritten,
            (lhs, rhs) if gives_double(lhs, rhs, whole_pair) => DOUBLE,
            _ => State::Anything,
        };
    let element = |array: &CalcTy| match array {
        CalcTy::Array(element, _) => {
            Lane::of(element).map_or(State::Anything, |lane| State::Known(Known::Number(lane)))
        }
        _ => State::Anything,
    };
    match inst {
        CalcInst::Assign { value, .. } => copied(value),
        // Refuses Null, so it leaves a number.
        CalcInst::Coerce {
            target: CalcCoerceTarget::Numeric(NumericCoerceTarget::Double),
            ..
        } => DOUBLE,
        CalcInst::ArrayGet {
            array: CalcOperand::Use(array),
            ..
        } => match place_ty(program, func, *array) {
            Ok(ty) => element(ty),
            Err(_) => State::Anything,
        },
        CalcInst::FieldArrayGet { object, field, .. } => {
            own_field(program, func, object, *field).map_or(State::Anything, |own| element(&own.ty))
        }
        CalcInst::FieldGet { object, field, .. } => {
            match own_field(program, func, object, *field).and_then(|field| Lane::of(&field.ty)) {
                Some(lane) => State::Known(Known::Number(lane)),
                None => State::Anything,
            }
        }
        CalcInst::CallProc { proc, .. } => {
            let callee = &program.funcs[proc.0];
            let returned = callee.return_local.map(|id| &callee.locals[id.0].ty);
            returned.and_then(Lane::of).map_or(State::Anything, number)
        }
        CalcInst::Neg { src, .. } => match of(src) {
            Operand::Unwritten => State::Unwritten,
            Operand::Double => DOUBLE,
            _ => State::Anything,
        },
        CalcInst::Box { src, .. } => copied(src),
        CalcInst::Truthy { src, .. } => match of(src) {
            Operand::Unwritten => State::Unwritten,
            Operand::False => State::Known(Known::False),
            _ => State::Anything,
        },
        CalcInst::Arith {
            op: ArithOp::Add | ArithOp::Sub | ArithOp::Mul,
            lhs,
            rhs,
            mode: NumericMode::Widening,
            ..
        } => double_pair(lhs, rhs, false),
        CalcInst::Arith {
            op: ArithOp::Add | ArithOp::Sub | ArithOp::Mul,
            lhs,
            rhs,
            mode: NumericMode::Checked(NumericCoerceTarget::Double),
            ..
        } => double_pair(lhs, rhs, true),
        CalcInst::Div { lhs, rhs, .. } => double_pair(lhs, rhs, true),
        CalcInst::Arith {
            op: op @ (ArithOp::IntDiv | ArithOp::Mod),
            lhs,
            rhs,
            mode: NumericMode::Widening,
            ..
        } => match (of(lhs), of(rhs)) {
            (Operand::Unwritten, _) | (_, Operand::Unwritten) => State::Unwritten,
            // -32768 \ -1 is the Long 32768.
            (Operand::Whole(Lane::Integer), Operand::Whole(Lane::Integer))
                if *op == ArithOp::IntDiv
                    && !matches!(rhs, CalcOperand::Const(CalcConst::I16(value)) if *value != -1) =>
            {
                State::Anything
            }
            (Operand::Whole(lhs), Operand::Whole(rhs)) => number(wider(lhs, rhs)),
            _ => State::Anything,
        },
        CalcInst::Logical { lhs, rhs, .. } => match (of(lhs), of(rhs)) {
            (Operand::Unwritten, _) | (_, Operand::Unwritten) => State::Unwritten,
            (Operand::Whole(lhs), Operand::Whole(rhs)) => number(wider(lhs, rhs)),
            (
                Operand::Number(Lane::Bool) | Operand::False,
                Operand::Number(Lane::Bool) | Operand::False,
            ) => number(Lane::Bool),
            _ => State::Anything,
        },
        CalcInst::Not { src, .. } => match of(src) {
            Operand::Unwritten => State::Unwritten,
            Operand::Whole(lane) => number(lane),
            Operand::Number(Lane::Bool) | Operand::False => number(Lane::Bool),
            _ => State::Anything,
        },
        // Of two values that are not Null and that no object can stand for, the answer is a
        // Boolean.
        CalcInst::Compare { lhs, rhs, .. } => match (of(lhs), of(rhs)) {
            (Operand::Anything, _) | (_, Operand::Anything) => State::Anything,
            (Operand::Unwritten, _) | (_, Operand::Unwritten) => State::Unwritten,
            _ => State::Known(Known::Number(Lane::Bool)),
        },
        CalcInst::CallExtern { import, args, .. } if args.len() == 3 => {
            let function = resolve_vba_library_import(program, *import).map(|(_, id, _)| id);
            match (function, &args[0]) {
                (Ok(NativeImplId::Mid), CalcArg::ByVal(text)) => match of(text) {
                    Operand::Unwritten => State::Unwritten,
                    Operand::Text => State::Known(Known::Text),
                    _ => State::Anything,
                },
                _ => State::Anything,
            }
        }
        CalcInst::CallExtern { import, args, .. } => {
            let [CalcArg::ByVal(arg)] = &args[..] else {
                return State::Anything;
            };
            let function = resolve_vba_library_import(program, *import).map(|(_, id, _)| id);
            // These refuse Null, so they leave a number.
            if let Some(lane) = function.as_ref().ok().and_then(|id| conversion(*id)) {
                return State::Known(Known::Number(lane));
            }
            match function {
                Ok(NativeImplId::Asc | NativeImplId::AscW) => return number(Lane::Integer),
                Ok(NativeImplId::VarType) => return number(Lane::Long),
                Ok(
                    NativeImplId::IsEmpty
                    | NativeImplId::IsNull
                    | NativeImplId::IsNumeric
                    | NativeImplId::IsArray
                    | NativeImplId::IsError,
                ) => return number(Lane::Bool),
                Ok(NativeImplId::Len) => {
                    return match of(arg) {
                        Operand::Unwritten => State::Unwritten,
                        Operand::Text => State::Known(Known::Number(Lane::Long)),
                        _ => State::Anything,
                    };
                }
                _ => {}
            }
            let double = function.is_ok_and(|id| id == NativeImplId::Sqr);
            match of(arg) {
                _ if !double => State::Anything,
                Operand::Unwritten => State::Unwritten,
                Operand::Double | Operand::Whole(_) => DOUBLE,
                _ => State::Anything,
            }
        }
        CalcInst::CallNative {
            callee: CalcNativeCallee::Builtin(NativeImplId::IsObject),
            args,
            ..
        } => {
            let [CalcCallArg::Operand(arg)] = &args[..] else {
                return State::Anything;
            };
            match of(arg) {
                Operand::Unwritten => State::Unwritten,
                Operand::Anything => State::Anything,
                _ => State::Known(Known::False),
            }
        }
        _ => State::Anything,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use calcvba_eval::arith;

    /// The shared evaluator decides on the type of a result. It agrees with every rule here.
    #[test]
    fn arithmetic_gives_the_type_the_rules_say() {
        let double = NumericMode::Checked(NumericCoerceTarget::Double);
        let widening = NumericMode::Widening;
        let numbers = [0.0, 1.0, -3.0, 0.1, 32767.0, 1e308, -1e308, 5e-324];
        let mut values: Vec<(Operand, Variant)> = Vec::new();
        for number in numbers {
            values.push((Operand::Double, Variant::from_f64(number)));
            if number.abs() < 40000.0 {
                values.push((Operand::Whole(Lane::Long), Variant::from_i32(number as i32)));
                values.push((
                    Operand::Whole(Lane::Integer),
                    Variant::from_i16(number as i16),
                ));
            }
        }
        for (left, l) in &values {
            for (right, r) in &values {
                let mut results = vec![(true, arith::div(l, r))];
                for (mode, whole_pair) in [(widening, false), (double, true)] {
                    results.push((whole_pair, arith::add(l, r, mode)));
                    results.push((whole_pair, arith::sub(l, r, mode)));
                    results.push((whole_pair, arith::mul(l, r, mode)));
                }
                if let (Operand::Whole(left), Operand::Whole(right)) = (left, right) {
                    for result in [
                        arith::int_div(l, r, widening),
                        arith::modulo(l, r, widening),
                    ] {
                        let lane = wider(*left, *right).vartype();
                        assert!(result.is_err() || result.is_ok_and(|it| it.raw_vt() == lane));
                    }
                }
                for (whole_pair, result) in results {
                    if gives_double(*left, *right, whole_pair)
                        && let Ok(value) = result
                    {
                        assert_eq!(value.vtype(), VarType::Double, "{l:?} and {r:?}");
                    }
                }
            }
            if *left == Operand::Double {
                let negated = arith::neg(l, widening).expect("a Double has a negative");
                assert_eq!(negated.vtype(), VarType::Double);
            }
        }
    }
}
