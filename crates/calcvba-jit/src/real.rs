//! Inline code for typed floating expressions ([`CalcInst::Real`]).
//!
//! Excel VBA rounds each operation to 64 significant bits and the result once more on the store
//! (`calcvba_eval::real`). The processor's ordinary arithmetic has 53. So the code here computes
//! each value as a Double and a second one that holds what the first left out, with a bound on how
//! far the 64-bit value can be from their sum. If the whole range within the bound rounds to one
//! Double, that is the result, whatever the bits in between. If not, about once in a thousand
//! times, the helper runs the steps in 64 bits.
//!
//! What the bound counts, for each operation, is one rounding to 64 bits (at most 2^-64 of the
//! value). [`ROUNDING`] is twice that, and the other half is far more than the roundings made
//! here on the way: they are 2^-53 of parts that are themselves below 2^-50 of a value.
//! [`TINY`] covers what is lost below the smallest Double. An infinity or NaN anywhere makes the
//! last comparison false, and so do a division by zero and an overflow, whose errors the general
//! helper raises.

use super::*;
use crate::inline::call_address;
use calcvba_bundle::RealStep;
use cranelift_codegen::ir::condcodes::FloatCC;

const ROUNDING: f64 = 1.0 / (1u64 << 63) as f64;
/// 2^-1000.
const TINY: f64 = f64::from_bits((1023 - 1000) << 52);

/// Whether the processor has the fused multiply-add that gives a product's exact error.
pub(crate) fn can_check() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        std::is_x86_feature_detected!("fma") && std::is_x86_feature_detected!("avx")
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        cfg!(target_arch = "aarch64")
    }
}

/// Double arithmetic: emitted as code, or done at once in the tests.
trait Machine {
    type N: Copy;
    type Truth: Copy;
    fn constant(&mut self, value: f64) -> Self::N;
    fn add(&mut self, a: Self::N, b: Self::N) -> Self::N;
    fn sub(&mut self, a: Self::N, b: Self::N) -> Self::N;
    fn mul(&mut self, a: Self::N, b: Self::N) -> Self::N;
    fn div(&mut self, a: Self::N, b: Self::N) -> Self::N;
    /// `a * b + c`, rounded once.
    fn fused(&mut self, a: Self::N, b: Self::N, c: Self::N) -> Self::N;
    fn neg(&mut self, a: Self::N) -> Self::N;
    fn abs(&mut self, a: Self::N) -> Self::N;
    fn floor(&mut self, a: Self::N) -> Self::N;
    fn trunc(&mut self, a: Self::N) -> Self::N;
    /// `a <= b`, false for a NaN.
    fn at_most(&mut self, a: Self::N, b: Self::N) -> Self::Truth;
    fn both(&mut self, a: Self::Truth, b: Self::Truth) -> Self::Truth;
}

/// A value of the expression: `high + low`, give or take `bound`. A Double itself has no `rest`.
#[derive(Clone, Copy)]
struct Term<N> {
    high: N,
    rest: Option<Rest<N>>,
}

#[derive(Clone, Copy)]
struct Rest<N> {
    low: N,
    bound: N,
    /// `low` is at most 2^-50 of `high`.
    small: bool,
    /// Both operands were Doubles, so `high` is the nearest Double.
    nearest: bool,
}

/// A result, right if `holds`.
struct Answer<N, Truth> {
    value: N,
    holds: Truth,
}

struct Checked<'m, M: Machine> {
    machine: &'m mut M,
    /// What the bounds rest on.
    holds: Option<M::Truth>,
}

impl<M: Machine> Checked<'_, M> {
    fn require(&mut self, truth: M::Truth) {
        self.holds = Some(match self.holds {
            Some(before) => self.machine.both(before, truth),
            None => truth,
        });
    }

    fn add_all(&mut self, first: M::N, others: impl IntoIterator<Item = Option<M::N>>) -> M::N {
        others
            .into_iter()
            .flatten()
            .fold(first, |sum, other| self.machine.add(sum, other))
    }

    /// The same value with a `low` below half a unit of `high`.
    fn small(&mut self, term: Term<M::N>) -> Term<M::N> {
        let Some(rest) = term.rest.filter(|rest| !rest.small) else {
            return term;
        };
        let (high, low) = self.exact_sum(term.high, rest.low);
        let rest = Rest {
            low,
            small: true,
            nearest: false,
            ..rest
        };
        Term {
            high,
            rest: Some(rest),
        }
    }

    /// The nearest Double to a sum, and what it leaves out.
    fn exact_sum(&mut self, a: M::N, b: M::N) -> (M::N, M::N) {
        let m = &mut *self.machine;
        let sum = m.add(a, b);
        let of_b = m.sub(sum, a);
        let of_a = m.sub(sum, of_b);
        let (left_a, left_b) = (m.sub(a, of_a), m.sub(b, of_b));
        (sum, m.add(left_a, left_b))
    }

    fn sum(&mut self, a: Term<M::N>, b: Term<M::N>, minus: bool) -> Term<M::N> {
        let m = &mut *self.machine;
        let high = if minus {
            m.sub(a.high, b.high)
        } else {
            m.add(a.high, b.high)
        };
        // As `exact_sum`, for `a - b` too.
        let of_b = m.sub(high, a.high);
        let of_a = m.sub(high, of_b);
        let left_a = m.sub(a.high, of_a);
        let mut low = if minus {
            let left_b = m.add(b.high, of_b);
            m.sub(left_a, left_b)
        } else {
            let left_b = m.sub(b.high, of_b);
            m.add(left_a, left_b)
        };
        if let Some(rest) = a.rest {
            low = m.add(low, rest.low);
        }
        if let Some(rest) = b.rest {
            low = if minus {
                m.sub(low, rest.low)
            } else {
                m.add(low, rest.low)
            };
        }
        let size = m.abs(high);
        let rounding = m.constant(ROUNDING);
        let bound = m.mul(size, rounding);
        let bound = self.add_all(bound, [a.rest.map(|r| r.bound), b.rest.map(|r| r.bound)]);
        let exact = a.rest.is_none() && b.rest.is_none();
        Term {
            high,
            rest: Some(Rest {
                low,
                bound,
                small: exact,
                nearest: exact,
            }),
        }
    }

    fn product(&mut self, a: Term<M::N>, b: Term<M::N>) -> Term<M::N> {
        // The product of two small `low`s is nothing beside the bound.
        let (a, b) = (self.small(a), self.small(b));
        let m = &mut *self.machine;
        let high = m.mul(a.high, b.high);
        let minus = m.neg(high);
        let mut low = m.fused(a.high, b.high, minus);
        let size = m.abs(high);
        let (rounding, tiny) = (m.constant(ROUNDING), m.constant(TINY));
        let mut bound = m.fused(size, rounding, tiny);
        if let Some(rest) = a.rest {
            low = m.fused(rest.low, b.high, low);
            let mut times = m.abs(b.high);
            if let Some(other) = b.rest {
                times = m.add(times, other.bound);
            }
            bound = m.fused(rest.bound, times, bound);
        }
        if let Some(rest) = b.rest {
            low = m.fused(rest.low, a.high, low);
            let times = m.abs(a.high);
            bound = m.fused(rest.bound, times, bound);
        }
        let exact = a.rest.is_none() && b.rest.is_none();
        Term {
            high,
            rest: Some(Rest {
                low,
                bound,
                small: true,
                nearest: exact,
            }),
        }
    }

    fn quotient(&mut self, a: Term<M::N>, b: Term<M::N>) -> Term<M::N> {
        let b = self.small(b);
        let m = &mut *self.machine;
        let high = m.div(a.high, b.high);
        let one = m.constant(1.0);
        let inverse = m.div(one, b.high);
        let minus = m.neg(high);
        let size = m.abs(high);
        let (rounding, tiny) = (m.constant(ROUNDING), m.constant(TINY));
        let mut left = m.fused(minus, b.high, a.high);
        let mut bound = tiny;
        if let Some(rest) = a.rest {
            left = m.add(left, rest.low);
            bound = m.add(bound, rest.bound);
        }
        let mut divisor = None;
        if let Some(rest) = b.rest {
            left = m.fused(minus, rest.low, left);
            bound = m.fused(size, rest.bound, bound);
            // The divisor is known to a quarter, so twice the bound below covers it.
            let four = m.constant(4.0);
            let (known, whole) = (m.mul(rest.bound, four), m.abs(b.high));
            divisor = Some(m.at_most(known, whole));
        }
        let low = m.mul(left, inverse);
        let inverse = m.abs(inverse);
        let two = m.constant(2.0);
        let twice = m.mul(inverse, two);
        let own = m.fused(size, rounding, tiny);
        let bound = m.fused(bound, twice, own);
        if let Some(divisor) = divisor {
            self.require(divisor);
        }
        Term {
            high,
            rest: Some(Rest {
                low,
                bound,
                small: a.rest.is_none_or(|rest| rest.small),
                nearest: a.rest.is_none() && b.rest.is_none(),
            }),
        }
    }

    /// The value of the whole expression.
    fn run(&mut self, steps: &[RealStep], operands: &[M::N]) -> Option<Term<M::N>> {
        let mut operands = operands.iter();
        let mut held: Vec<Term<M::N>> = Vec::new();
        for step in steps {
            if step.is_load() {
                held.push(Term {
                    high: *operands.next()?,
                    rest: None,
                });
                continue;
            }
            let last = held.pop()?;
            let value = match step {
                RealStep::Add | RealStep::Sub => {
                    let first = held.pop()?;
                    self.sum(first, last, *step == RealStep::Sub)
                }
                RealStep::Mul => {
                    let first = held.pop()?;
                    self.product(first, last)
                }
                RealStep::Div => {
                    let first = held.pop()?;
                    self.quotient(first, last)
                }
                RealStep::Neg => Term {
                    high: self.machine.neg(last.high),
                    rest: last.rest.map(|rest| Rest {
                        low: self.machine.neg(rest.low),
                        ..rest
                    }),
                },
                // Of a Double these are exact. Of anything else the helper gives them.
                RealStep::Abs | RealStep::Int | RealStep::Fix if last.rest.is_none() => Term {
                    high: match step {
                        RealStep::Abs => self.machine.abs(last.high),
                        RealStep::Int => self.machine.floor(last.high),
                        _ => self.machine.trunc(last.high),
                    },
                    rest: None,
                },
                _ => return None,
            };
            held.push(value);
        }
        held.pop().filter(|_| held.is_empty())
    }

    /// The Double nearest to `term`. `guess`: its `high`, which the rest seldom changes when it is
    /// added to a running total; a loop then does not wait for the check.
    fn stored(&mut self, term: Term<M::N>, guess: bool) -> Answer<M::N, M::Truth> {
        let Some(rest) = term.rest else {
            let size = self.machine.abs(term.high);
            let largest = self.machine.constant(f64::MAX);
            let finite = self.machine.at_most(size, largest);
            self.require(finite);
            return self.answer(term.high);
        };
        let m = &mut *self.machine;
        let (value, off, bound) = if guess || rest.nearest {
            (term.high, rest.low, rest.bound)
        } else {
            let value = m.add(term.high, rest.low);
            let off = m.sub(term.high, value);
            // A zero has its sign from the helper: the sum above may have lost it.
            let tiny = m.constant(TINY);
            (value, m.add(off, rest.low), m.add(rest.bound, tiny))
        };
        let (above, below) = (m.add(off, bound), m.sub(off, bound));
        let (above, below) = (m.add(value, above), m.add(value, below));
        // `below <= above` always, so this is equality of all three.
        let holds = if guess && !rest.nearest {
            let (above, below) = (m.at_most(above, value), m.at_most(value, below));
            m.both(above, below)
        } else {
            m.at_most(above, below)
        };
        self.require(holds);
        self.answer(value)
    }

    /// The Double nearest to the sum of two Doubles where that lies in the middle between two:
    /// it then has 54 bits, so rounding it to 64 changed nothing.
    fn middle(&mut self, sum: Term<M::N>) -> Option<Answer<M::N, M::Truth>> {
        let rest = sum.rest.filter(|rest| rest.nearest)?;
        let m = &mut *self.machine;
        // A whole unit away is a Double again.
        let unit = m.add(rest.low, rest.low);
        let other = m.add(sum.high, unit);
        let back = m.sub(other, sum.high);
        let (above, below) = (m.at_most(back, unit), m.at_most(unit, back));
        let holds = m.both(above, below);
        Some(Answer {
            value: sum.high,
            holds,
        })
    }

    fn answer(&self, value: M::N) -> Answer<M::N, M::Truth> {
        Answer {
            value,
            holds: self.holds.expect("a result is checked"),
        }
    }
}

struct Emitter<'e, 'f> {
    builder: &'e mut FunctionBuilder<'f>,
}

impl Machine for Emitter<'_, '_> {
    type N = Value;
    type Truth = Value;
    fn constant(&mut self, value: f64) -> Value {
        self.builder.ins().f64const(value)
    }
    fn add(&mut self, a: Value, b: Value) -> Value {
        self.builder.ins().fadd(a, b)
    }
    fn sub(&mut self, a: Value, b: Value) -> Value {
        self.builder.ins().fsub(a, b)
    }
    fn mul(&mut self, a: Value, b: Value) -> Value {
        self.builder.ins().fmul(a, b)
    }
    fn div(&mut self, a: Value, b: Value) -> Value {
        self.builder.ins().fdiv(a, b)
    }
    fn fused(&mut self, a: Value, b: Value, c: Value) -> Value {
        self.builder.ins().fma(a, b, c)
    }
    fn neg(&mut self, a: Value) -> Value {
        self.builder.ins().fneg(a)
    }
    fn abs(&mut self, a: Value) -> Value {
        self.builder.ins().fabs(a)
    }
    fn floor(&mut self, a: Value) -> Value {
        self.builder.ins().floor(a)
    }
    fn trunc(&mut self, a: Value) -> Value {
        self.builder.ins().trunc(a)
    }
    fn at_most(&mut self, a: Value, b: Value) -> Value {
        self.builder.ins().fcmp(FloatCC::LessThanOrEqual, a, b)
    }
    fn both(&mut self, a: Value, b: Value) -> Value {
        self.builder.ins().band(a, b)
    }
}

/// Whether the inline code can do these steps.
fn covers(steps: &[RealStep]) -> bool {
    let mut exact = Vec::new();
    steps.iter().all(|step| match step {
        _ if step.is_load() => {
            exact.push(true);
            true
        }
        RealStep::Add | RealStep::Sub | RealStep::Mul | RealStep::Div => {
            exact.pop();
            exact.pop();
            exact.push(false);
            true
        }
        RealStep::Neg => true,
        RealStep::Abs | RealStep::Int | RealStep::Fix => exact.last() == Some(&true),
        _ => false,
    })
}

/// Whether the expression adds to the variable it is stored in.
fn is_running_total(dst: CalcPlace, steps: &[RealStep], operands: &[CalcOperand]) -> bool {
    let is_dst = |operand: Option<&CalcOperand>| matches!(operand, Some(CalcOperand::Use(place)) if *place == dst);
    let load = |step: Option<&RealStep>| step.is_some_and(|step| step.is_load());
    let [.., before, RealStep::Add | RealStep::Sub] = steps else {
        return false;
    };
    // The first operand waits through the rest, or the last one comes just before the sum.
    let mut waiting = 0usize;
    let first_waits = load(steps.first())
        && steps[1..steps.len() - 1].iter().all(|step| {
            waiting = (waiting + usize::from(step.is_load())).saturating_sub(step.arity() / 2);
            waiting > 0
        });
    (first_waits && is_dst(operands.first())) || (before.is_load() && is_dst(operands.last()))
}

impl LowerFunc<'_> {
    /// Emit a floating expression on Doubles, stored in the Double `dst`. `helper` calls the one
    /// that has 64 bits; it answers with an infinity or NaN where the general helper is needed.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn emit_checked_real<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        dst: CalcPlace,
        steps: &[RealStep],
        operands: &[CalcOperand],
        values: &[Value],
        helper: impl FnOnce(&mut FunctionBuilder<'_>, &mut M) -> Value,
    ) -> Result<(), JitError> {
        if !can_check() || !covers(steps) {
            let result = helper(builder, module);
            return self.emit_finite_or_general(builder, module, dst, result);
        }
        let mut machine = Emitter { builder };
        let mut checked = Checked {
            machine: &mut machine,
            holds: None,
        };
        let term = checked
            .run(steps, values)
            .ok_or_else(|| JitError::unsupported("malformed floating expression"))?;
        let guess = is_running_total(dst, steps, operands);
        let bounds_hold = checked.holds;
        let answer = checked.stored(term, guess);
        let is_sum = matches!(steps.last(), Some(RealStep::Add | RealStep::Sub));
        let [good, rare] = self.branches(builder);
        let result = builder.append_block_param(good, types::F64);
        builder
            .ins()
            .brif(answer.holds, good, &[answer.value.into()], rare, &[]);
        self.enter_cold(builder, rare);
        let mut machine = Emitter { builder };
        let mut checked = Checked {
            machine: &mut machine,
            holds: bounds_hold,
        };
        let second = if term.rest.is_some_and(|rest| rest.nearest) {
            is_sum.then(|| checked.middle(term)).flatten()
        } else {
            guess.then(|| checked.stored(term, false))
        };
        if let Some(answer) = second {
            let [rarer] = self.branches(builder);
            builder
                .ins()
                .brif(answer.holds, good, &[answer.value.into()], rarer, &[]);
            self.enter_cold(builder, rarer);
        }
        let exact = helper(builder, module);
        self.emit_known_or_general(builder, module, dst, exact, good, result)
    }
}

/// Call a helper that only computes with what it is given.
pub(crate) fn call_plain(
    lower: &LowerFunc<'_>,
    builder: &mut FunctionBuilder<'_>,
    module: &impl Module,
    address: *const u8,
    args: &[Value],
) -> Value {
    let result =
        call_address(builder, module, address, args, Some(types::F64)).expect("a floating result");
    lower.allow_call(builder, result);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use RealStep::*;

    struct Now;

    impl Machine for Now {
        type N = f64;
        type Truth = bool;
        fn constant(&mut self, value: f64) -> f64 {
            value
        }
        fn add(&mut self, a: f64, b: f64) -> f64 {
            a + b
        }
        fn sub(&mut self, a: f64, b: f64) -> f64 {
            a - b
        }
        fn mul(&mut self, a: f64, b: f64) -> f64 {
            a * b
        }
        fn div(&mut self, a: f64, b: f64) -> f64 {
            a / b
        }
        fn fused(&mut self, a: f64, b: f64, c: f64) -> f64 {
            a.mul_add(b, c)
        }
        fn neg(&mut self, a: f64) -> f64 {
            -a
        }
        fn abs(&mut self, a: f64) -> f64 {
            a.abs()
        }
        fn floor(&mut self, a: f64) -> f64 {
            a.floor()
        }
        fn trunc(&mut self, a: f64) -> f64 {
            a.trunc()
        }
        fn at_most(&mut self, a: f64, b: f64) -> bool {
            a <= b
        }
        fn both(&mut self, a: bool, b: bool) -> bool {
            a && b
        }
    }

    fn inline(steps: &[RealStep], operands: &[f64], guess: bool) -> Option<f64> {
        let mut machine = Now;
        let mut checked = Checked {
            machine: &mut machine,
            holds: None,
        };
        let term = checked.run(steps, operands).expect("covered steps");
        let answer = checked.stored(term, guess);
        if answer.holds {
            return Some(answer.value);
        }
        let is_sum = matches!(steps.last(), Some(Add | Sub));
        let second = is_sum.then(|| checked.middle(term)).flatten()?;
        second.holds.then_some(second.value)
    }

    /// A small generator, so a failure repeats.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: u64) -> u64 {
            (self.next() >> 20) % n
        }
        /// `rough`: with values at the ends of the range, runs of ones and zeros, and few bits.
        fn operand(&mut self, rough: bool) -> f64 {
            let pick = self.next();
            let near = |bits: u64, exp: u64| f64::from_bits((bits & !(0x7FF << 52)) | (exp << 52));
            let exp = 1015 + self.below(20);
            if !rough {
                return near(pick, exp);
            }
            let place = self.below(52);
            match self.below(16) {
                0 => f64::from_bits(pick),
                1 => [0.0, -0.0, f64::INFINITY, f64::MIN_POSITIVE][(pick & 3) as usize],
                2 => f64::from_bits(pick & !(0x7FF << 52)),
                3 => near(pick, self.below(120)),
                4 => near(pick, 1900 + self.below(147)),
                5 | 6 => (self.below(200) as f64 - 100.0) / 4.0,
                7 | 8 => self.below(1000) as f64 / 100.0,
                9 => near(u64::MAX << place, exp),
                10 => near(1 << place, exp),
                11 => near((1 << place) | 1, exp),
                12 => near((u64::MAX << place) ^ 1, exp),
                _ => near(pick, exp),
            }
        }
        /// A well formed list of covered steps with its operands.
        fn expression(&mut self, rough: bool) -> (Vec<RealStep>, Vec<f64>) {
            let (mut steps, mut operands) = (Vec::new(), Vec::<f64>::new());
            let mut held = Vec::new();
            let wanted = 2 + self.below(5) as usize;
            while operands.len() < wanted || held.len() > 1 {
                let load = operands.len() < wanted;
                if load && (held.len() < 2 || self.below(2) == 0) {
                    // An operand met before makes the parts cancel.
                    let again = self.below(4) == 0 && !operands.is_empty();
                    let value = if again {
                        operands[self.below(operands.len() as u64) as usize]
                    } else {
                        self.operand(rough)
                    };
                    operands.push(value);
                    steps.push(LoadDouble);
                    held.push(true);
                } else {
                    steps.push([Add, Sub, Mul, Div][self.below(4) as usize]);
                    held.pop();
                    *held.last_mut().unwrap() = false;
                }
                if self.below(6) == 0 {
                    let exact = *held.last().unwrap();
                    steps.push(if exact {
                        [Neg, Abs, Int, Fix][self.below(4) as usize]
                    } else {
                        Neg
                    });
                }
            }
            (steps, operands)
        }
    }

    /// Compare with the 64-bit evaluation; the part of the expressions left to the helper.
    fn compare(seed: u64, count: usize, rough: bool) -> f64 {
        let mut rng = Rng(seed);
        let mut left = 0;
        for _ in 0..count {
            let (steps, operands) = rng.expression(rough);
            assert!(covers(&steps));
            let raw: Vec<u64> = operands.iter().map(|x| x.to_bits()).collect();
            let to = NumericCoerceTarget::Double;
            let stored = calcvba_eval::real::evaluate(&steps, &raw, to, false);
            for guess in [false, true] {
                match inline(&steps, &operands, guess) {
                    None => left += usize::from(!guess),
                    Some(value) => {
                        let expected = stored.as_ref().map(|s| (s.raw, s.overflow)).ok();
                        assert_eq!(
                            Some((value.to_bits(), false)),
                            expected,
                            "{steps:?} {operands:?} guess {guess}"
                        );
                    }
                }
            }
        }
        left as f64 / count as f64
    }

    #[test]
    fn what_the_check_lets_through_is_the_64_bit_result() {
        if !can_check() {
            return;
        }
        // CALCVBA_REAL_CASES asks for more of them.
        let count = std::env::var("CALCVBA_REAL_CASES")
            .ok()
            .and_then(|count| count.parse().ok())
            .unwrap_or(100_000);
        let seed = 0x9E37_79B9_7F4A_7C15 ^ (count as u64) << 20;
        let left = compare(seed, count, false);
        let rough = compare(seed ^ 0xABCD, count, true);
        println!("left to the helper: {left:.4}, of rough operands {rough:.4}");
        assert!(left < 0.08, "{left}");
    }

    #[test]
    fn single_operations() {
        if !can_check() {
            return;
        }
        let mut rng = Rng(77);
        for op in [Add, Sub, Mul, Div] {
            let steps = [LoadDouble, LoadDouble, op];
            let mut left = 0;
            for i in 0..100_000 {
                let operands = [rng.operand(i % 2 == 0), rng.operand(i % 2 == 0)];
                let raw = operands.map(f64::to_bits);
                let to = NumericCoerceTarget::Double;
                match inline(&steps, &operands, false) {
                    Some(value) => {
                        let stored = calcvba_eval::real::evaluate(&steps, &raw, to, false);
                        let stored = stored.expect("a value").raw;
                        assert_eq!(value.to_bits(), stored, "{op:?} {operands:?}");
                    }
                    None => left += i % 2,
                }
            }
            assert!(left < 500, "{op:?}: {left} of 50000 left to the helper");
        }
    }

    #[test]
    fn a_running_total_is_known() {
        let total = CalcPlace::Local(calcvba_ir::LocalId(0));
        let of = |i| CalcOperand::Use(CalcPlace::Local(calcvba_ir::LocalId(i)));
        let l = LoadDouble;
        for (steps, operands, expected) in [
            (vec![l, l, Add], vec![0, 1], true),
            (vec![l, l, Add], vec![1, 0], true),
            (vec![l, l, Add], vec![1, 2], false),
            (vec![l, l, l, Mul, Add], vec![0, 1, 2], true),
            (vec![l, l, Mul, l, Add], vec![1, 2, 0], true),
            (vec![l, l, Mul, l, Add], vec![0, 1, 2], false),
            (vec![l, l, l, l, Add, Div, Add], vec![0, 1, 2, 3], true),
            (vec![l, l, l, Mul, Mul], vec![0, 1, 2], false),
        ] {
            let operands: Vec<_> = operands.into_iter().map(of).collect();
            assert_eq!(
                is_running_total(total, &steps, &operands),
                expected,
                "{steps:?}"
            );
        }
    }
}
