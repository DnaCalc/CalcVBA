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
use crate::inline::currency::{EXACT, scaled_as_double};
use crate::inline::{self, call_address};
use crate::plan::Lane;
use calcvba_bundle::RealStep;
use cranelift_codegen::ir::condcodes::FloatCC;

const ROUNDING: f64 = 1.0 / (1u64 << 63) as f64;
/// What a Currency is a whole number of parts of.
const SCALE: f64 = 10_000.0;
/// 2^-1000.
const TINY: f64 = f64::from_bits((1023 - 1000) << 52);

/// Whether the processor has the fused multiply-add that gives a product's exact error.
fn has_fma() -> bool {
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
    fn has_fma(&self) -> bool;
    /// Corrections and bounds can afford a rounding of the product too.
    fn mul_add(&mut self, a: Self::N, b: Self::N, c: Self::N) -> Self::N {
        if self.has_fma() {
            self.fused(a, b, c)
        } else {
            let product = self.mul(a, b);
            self.add(product, c)
        }
    }
    /// `a * b + c`, rounded once.
    fn fused(&mut self, a: Self::N, b: Self::N, c: Self::N) -> Self::N;
    fn neg(&mut self, a: Self::N) -> Self::N;
    fn abs(&mut self, a: Self::N) -> Self::N;
    fn floor(&mut self, a: Self::N) -> Self::N;
    fn trunc(&mut self, a: Self::N) -> Self::N;
    /// The nearest whole number, halves to the even one.
    fn nearest(&mut self, a: Self::N) -> Self::N;
    /// 1, or -1 for a negative number.
    fn sign(&mut self, a: Self::N) -> Self::N;
    /// The nearest Single.
    fn single(&mut self, a: Self::N) -> Self::N;
    /// `a <= b`, false for a NaN.
    fn at_most(&mut self, a: Self::N, b: Self::N) -> Self::Truth;
    fn both(&mut self, a: Self::Truth, b: Self::Truth) -> Self::Truth;
    fn either(&mut self, a: Self::Truth, b: Self::Truth) -> Self::Truth;
    fn differ(&mut self, a: Self::Truth, b: Self::Truth) -> Self::Truth;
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

    /// The same value with a `low` that is small beside `high`.
    fn small(&mut self, term: Term<M::N>) -> Term<M::N> {
        if term.rest.is_some_and(|rest| rest.small) {
            return term;
        }
        self.split(term)
    }

    /// The same value with a `low` of at most half a unit of `high`.
    fn split(&mut self, term: Term<M::N>) -> Term<M::N> {
        let Some(rest) = term.rest.filter(|rest| !rest.nearest) else {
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

    /// Veltkamp's split of a Double into 26 leading bits and the rest.
    fn split_factor(&mut self, x: M::N) -> (M::N, M::N) {
        let m = &mut *self.machine;
        let splitter = m.constant(((1 << 27) + 1) as f64);
        let shifted = m.mul(splitter, x);
        let large = m.sub(shifted, x);
        let high = m.sub(shifted, large);
        (high, m.sub(x, high))
    }

    /// The exact difference between a product and its rounded value.
    fn product_error(&mut self, a: M::N, b: M::N, product: M::N) -> M::N {
        let m = &mut *self.machine;
        if m.has_fma() {
            let minus = m.neg(product);
            return m.fused(a, b, minus);
        }
        // Leave room for the splitter and for the product of the leading parts.
        // A product has at most 106 bits. At 2^-969 even its last bit fits (2^-1074).
        let most = m.constant(f64::from_bits((1023 + 996) << 52));
        let least = m.constant(f64::from_bits((1023 - 969) << 52));
        let (a_size, b_size, size) = (m.abs(a), m.abs(b), m.abs(product));
        let (a_fits, b_fits) = (m.at_most(a_size, most), m.at_most(b_size, most));
        // A zero factor makes the product exactly zero. Testing the product itself
        // for zero would also admit underflow.
        let zero = m.constant(0.0);
        let (a_zero, b_zero) = (m.at_most(a_size, zero), m.at_most(b_size, zero));
        let exact_zero = m.either(a_zero, b_zero);
        let (large, small) = (m.at_most(least, size), m.at_most(size, most));
        let factors = m.both(a_fits, b_fits);
        let range = m.both(large, small);
        let safe = m.either(range, exact_zero);
        self.require(factors);
        self.require(safe);

        // Dekker's product. Subtract the rounded product before adding the cross terms.
        let (ah, al) = self.split_factor(a);
        let (bh, bl) = self.split_factor(b);
        let m = &mut *self.machine;
        let leading = m.mul(ah, bh);
        let error = m.sub(leading, product);
        let (cross_a, cross_b) = (m.mul(al, bh), m.mul(ah, bl));
        let error = m.add(error, cross_a);
        let error = m.add(error, cross_b);
        let tail = m.mul(al, bl);
        m.add(error, tail)
    }

    /// What remains of `a` after dividing it by `b` and rounding to `q`.
    fn remainder(&mut self, a: M::N, b: M::N, q: M::N) -> M::N {
        let m = &mut *self.machine;
        if m.has_fma() {
            let minus = m.neg(q);
            return m.fused(minus, b, a);
        }
        let product = m.mul(q, b);
        let left = m.sub(a, product);
        let error = self.product_error(q, b, product);
        self.machine.sub(left, error)
    }

    fn product(&mut self, a: Term<M::N>, b: Term<M::N>) -> Term<M::N> {
        // The product of two small `low`s is nothing beside the bound.
        let (a, b) = (self.small(a), self.small(b));
        let high = self.machine.mul(a.high, b.high);
        let mut low = self.product_error(a.high, b.high, high);
        let m = &mut *self.machine;
        let size = m.abs(high);
        let (rounding, tiny) = (m.constant(ROUNDING), m.constant(TINY));
        let mut bound = m.mul_add(size, rounding, tiny);
        if let Some(rest) = a.rest {
            low = m.mul_add(rest.low, b.high, low);
            let mut times = m.abs(b.high);
            if let Some(other) = b.rest {
                times = m.add(times, other.bound);
            }
            bound = m.mul_add(rest.bound, times, bound);
        }
        if let Some(rest) = b.rest {
            low = m.mul_add(rest.low, a.high, low);
            let times = m.abs(a.high);
            bound = m.mul_add(rest.bound, times, bound);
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
        let high = self.machine.div(a.high, b.high);
        let mut left = self.remainder(a.high, b.high, high);
        let m = &mut *self.machine;
        let one = m.constant(1.0);
        let inverse = m.div(one, b.high);
        let size = m.abs(high);
        let (rounding, tiny) = (m.constant(ROUNDING), m.constant(TINY));
        let mut bound = tiny;
        if let Some(rest) = a.rest {
            left = m.add(left, rest.low);
            bound = m.add(bound, rest.bound);
        }
        let mut divisor = None;
        if let Some(rest) = b.rest {
            let minus = m.neg(high);
            left = m.mul_add(minus, rest.low, left);
            bound = m.mul_add(size, rest.bound, bound);
            // The divisor is known to a quarter, so twice the bound below covers it.
            let four = m.constant(4.0);
            let (known, whole) = (m.mul(rest.bound, four), m.abs(b.high));
            divisor = Some(m.at_most(known, whole));
        }
        let low = m.mul(left, inverse);
        let inverse = m.abs(inverse);
        let two = m.constant(2.0);
        let twice = m.mul(inverse, two);
        let own = m.mul_add(size, rounding, tiny);
        let bound = m.mul_add(bound, twice, own);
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

    /// A Currency from its scaled value, which is a whole number that a Double holds exactly.
    fn currency(&mut self, scaled: M::N) -> Term<M::N> {
        let m = &mut *self.machine;
        let (scale, inverse) = (m.constant(SCALE), m.constant(1.0 / SCALE));
        let high = m.div(scaled, scale);
        let left = self.remainder(scaled, scale, high);
        let m = &mut *self.machine;
        let low = m.mul(left, inverse);
        // Nothing here is near the smallest Double, and 0 is exact.
        let (size, rounding) = (m.abs(high), m.constant(ROUNDING));
        let bound = m.mul(size, rounding);
        Term {
            high,
            rest: Some(Rest {
                low,
                bound,
                small: true,
                nearest: true,
            }),
        }
    }

    fn absolute(&mut self, term: Term<M::N>) -> Term<M::N> {
        let term = self.small(term);
        let m = &mut *self.machine;
        Term {
            high: m.abs(term.high),
            rest: term.rest.map(|rest| {
                let sign = m.sign(term.high);
                Rest {
                    low: m.mul(rest.low, sign),
                    ..rest
                }
            }),
        }
    }

    /// The whole number at or below `term`, or for Fix the one towards zero.
    fn whole(&mut self, term: Term<M::N>, down: bool) -> Term<M::N> {
        let term = self.small(term);
        let m = &mut *self.machine;
        let high = if down {
            m.floor(term.high)
        } else {
            m.trunc(term.high)
        };
        if let Some(rest) = term.rest {
            // How far the value is above that number, and how far below the next.
            let (mut part, mut low) = (m.sub(term.high, high), rest.low);
            if !down {
                let sign = m.sign(term.high);
                (part, low) = (m.mul(part, sign), m.mul(low, sign));
            }
            let one = m.constant(1.0);
            let (above, below) = (m.add(part, low), m.sub(one, part));
            let below = m.sub(below, low);
            // `split` may have lost the sign of a zero: that is left to the helper too.
            let tiny = m.constant(TINY);
            let bound = m.add(rest.bound, tiny);
            let (above, below) = (m.at_most(bound, above), m.at_most(bound, below));
            let mut known = m.both(above, below);
            if let Some(exact) = self.exact(term) {
                known = self.machine.either(known, exact);
            }
            self.require(known);
        }
        Term { high, rest: None }
    }

    /// Whether an operation on two Doubles gave a Double, so that no rounding changed it.
    fn exact(&mut self, term: Term<M::N>) -> Option<M::Truth> {
        let rest = term.rest.filter(|rest| rest.nearest)?;
        let m = &mut *self.machine;
        let (size, zero) = (m.abs(rest.low), m.constant(0.0));
        let nothing = m.at_most(size, zero);
        // Below this the rest of a product may be too small to see.
        let (size, least) = (m.abs(term.high), m.constant(1e-200));
        let normal = m.at_most(least, size);
        Some(m.both(nothing, normal))
    }

    /// The whole number nearest to `term`, halves to the even one, as a store in a Long gives.
    fn stored_whole(&mut self, term: Term<M::N>) -> Answer<M::N, M::Truth> {
        let term = self.split(term);
        let m = &mut *self.machine;
        let value = m.nearest(term.high);
        let Some(rest) = term.rest else {
            // An infinity or NaN is out of every range.
            let holds = m.at_most(value, value);
            self.require(holds);
            return self.answer(value);
        };
        // How far the value is from the middles above and below that number.
        let part = m.sub(term.high, value);
        let half = m.constant(0.5);
        let (above, below) = (m.sub(half, part), m.add(half, part));
        let (above, below) = (m.sub(above, rest.low), m.add(below, rest.low));
        let (above, below) = (m.at_most(rest.bound, above), m.at_most(rest.bound, below));
        let mut known = m.both(above, below);
        if let Some(exact) = self.exact(term) {
            known = self.machine.either(known, exact);
        }
        self.require(known);
        self.answer(value)
    }

    /// The scaled value of the Currency nearest to `term`, halves to the even one.
    fn stored_currency(&mut self, term: Term<M::N>) -> Answer<M::N, M::Truth> {
        let term = self.small(term);
        let m = &mut *self.machine;
        let scale = m.constant(SCALE);
        let high = m.mul(term.high, scale);
        // Scaling is exact: the bound only grows with the value, and a little for what is
        // rounded here.
        let mut low = self.product_error(term.high, scale, high);
        let m = &mut *self.machine;
        let (size, rounding, tiny) = (m.abs(high), m.constant(ROUNDING), m.constant(TINY));
        let mut bound = m.mul_add(size, rounding, tiny);
        if let Some(rest) = term.rest {
            low = m.mul_add(rest.low, scale, low);
            bound = m.mul_add(rest.bound, scale, bound);
        }
        let answer = self.stored_whole(Term {
            high,
            rest: Some(Rest {
                low,
                bound,
                small: true,
                nearest: false,
            }),
        });
        let m = &mut *self.machine;
        let (size, most) = (m.abs(answer.value), m.constant(EXACT));
        let fits = m.at_most(size, most);
        self.require(fits);
        self.answer(answer.value)
    }

    /// The Single nearest to `term`.
    fn stored_single(&mut self, term: Term<M::N>) -> Answer<M::N, M::Truth> {
        let term = self.split(term);
        let m = &mut *self.machine;
        let value = m.single(term.high);
        let (size, largest) = (m.abs(value), m.constant(f32::MAX.into()));
        let finite = m.at_most(size, largest);
        if let Some(rest) = term.rest {
            // A unit of the Double more covers the rounding to a Double on the way.
            let (size, unit) = (m.abs(term.high), m.constant(f64::EPSILON));
            let bound = m.mul_add(size, unit, rest.bound);
            let (above, below) = (m.add(rest.low, bound), m.sub(rest.low, bound));
            let (above, below) = (m.add(term.high, above), m.add(term.high, below));
            let (above, below) = (m.single(above), m.single(below));
            let mut known = m.at_most(above, below);
            if let Some(exact) = self.exact(term) {
                known = self.machine.either(known, exact);
            }
            self.require(known);
            // `split` may have lost the sign of a zero, and so may a Single too small to hold it.
            let (size, least) = (self.machine.abs(value), self.machine.constant(1e-30));
            let normal = self.machine.at_most(least, size);
            self.require(normal);
        }
        self.require(finite);
        self.answer(value)
    }

    /// How `counter + step` compares with `limit` before it is rounded: whether it is at most
    /// the limit, whether at least, and whether both are known.
    fn beyond(&mut self, [counter, step, limit]: [M::N; 3]) -> [M::Truth; 3] {
        let (sum, low) = self.exact_sum(counter, step);
        let m = &mut *self.machine;
        let (size, largest) = (m.abs(sum), m.constant(f64::MAX));
        let finite = m.at_most(size, largest);
        let (under, over) = (m.at_most(sum, limit), m.at_most(limit, sum));
        // Where the rounded sum is the limit, what was rounded off decides.
        let (size, zero) = (m.abs(low), m.constant(0.0));
        let exact = m.at_most(size, zero);
        let differ = m.differ(under, over);
        let equal = m.both(under, exact);
        let known = m.either(differ, equal);
        [under, over, m.both(known, finite)]
    }

    /// The value of the whole expression.
    fn run(&mut self, steps: &[RealStep], operands: &[M::N]) -> Option<Term<M::N>> {
        let mut operands = operands.iter();
        let mut held: Vec<Term<M::N>> = Vec::new();
        for step in steps {
            if step.is_load() {
                let high = *operands.next()?;
                held.push(match step {
                    RealStep::LoadCurrency => self.currency(high),
                    _ => Term { high, rest: None },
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
                RealStep::Abs => self.absolute(last),
                RealStep::Int | RealStep::Fix => self.whole(last, *step == RealStep::Int),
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
        self.require(holds);
        Some(self.answer(sum.high))
    }

    /// What to try when [`Self::stored`] did not know.
    fn second(
        &mut self,
        term: Term<M::N>,
        steps: &[RealStep],
        guess: bool,
    ) -> Option<Answer<M::N, M::Truth>> {
        if term.rest?.nearest {
            let sum = matches!(steps.last(), Some(RealStep::Add | RealStep::Sub));
            return sum.then(|| self.middle(term)).flatten();
        }
        guess.then(|| self.stored(term, false))
    }

    fn answer(&self, value: M::N) -> Answer<M::N, M::Truth> {
        Answer {
            value,
            holds: self.holds.expect("a result is checked"),
        }
    }
}

struct Emitter<'e, 'f> {
    fma: bool,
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
    fn has_fma(&self) -> bool {
        self.fma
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
    fn nearest(&mut self, a: Value) -> Value {
        self.builder.ins().nearest(a)
    }
    fn sign(&mut self, a: Value) -> Value {
        let one = self.builder.ins().f64const(1.0);
        self.builder.ins().fcopysign(one, a)
    }
    fn single(&mut self, a: Value) -> Value {
        let single = self.builder.ins().fdemote(types::F32, a);
        self.builder.ins().fpromote(types::F64, single)
    }
    fn both(&mut self, a: Value, b: Value) -> Value {
        self.builder.ins().band(a, b)
    }
    fn either(&mut self, a: Value, b: Value) -> Value {
        self.builder.ins().bor(a, b)
    }
    fn differ(&mut self, a: Value, b: Value) -> Value {
        self.builder.ins().bxor(a, b)
    }
}

/// Whether the inline code can do these steps: those [`Checked::run`] knows. The helper does the
/// others.
fn covers(steps: &[RealStep]) -> bool {
    steps.iter().all(|step| match step {
        RealStep::Add | RealStep::Sub | RealStep::Mul | RealStep::Div => true,
        RealStep::Neg | RealStep::Abs | RealStep::Int | RealStep::Fix => true,
        step => step.is_load(),
    })
}

/// `Next` with a floating counter: the sign of `counter + step - limit`.
fn is_next(steps: &[RealStep]) -> bool {
    matches!(steps, [a, b, RealStep::Add, c, RealStep::Sub, RealStep::Sgn]
        if a.is_load() && b.is_load() && c.is_load())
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

/// An operand as a Double.
#[derive(Clone, Copy)]
struct Loaded {
    /// Of a Currency, the scaled value.
    value: Value,
    /// Of a Currency, the scaled value as it is, and whether the Double is exactly that.
    scaled: Option<(Value, Value)>,
}

impl LowerFunc<'_> {
    // Export may target a smaller feature set than the machine running the writer.
    fn use_fma(&self, module: &impl Module) -> bool {
        has_fma()
            && (!self.literals.export
                || !cfg!(target_arch = "x86_64")
                || module
                    .isa()
                    .isa_flags()
                    .iter()
                    .any(|v| v.name == "has_fma" && v.as_bool() == Some(true)))
    }

    /// The operand a step loads, as a Double, if it is a number in a register or in a slot that
    /// can hold nothing else.
    fn real_operand(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        step: RealStep,
        operand: &CalcOperand,
    ) -> Result<Option<Loaded>, JitError> {
        let Some(lane) = self.operand_lane(operand)? else {
            return Ok(None);
        };
        if let CalcOperand::Use(place @ CalcPlace::Temp(_)) = operand
            && !lane.is_settled()
            && !self.in_register(*place)
        {
            return Ok(None);
        }
        if step == RealStep::LoadCurrency {
            if lane != Lane::Currency {
                return Ok(None);
            }
            let raw = self.lower_operand_currency_i64(builder, module, operand)?;
            let [value, exact] = scaled_as_double(builder, raw);
            let scaled = Some((raw, exact));
            return Ok(Some(Loaded { value, scaled }));
        }
        let value = match (step, lane) {
            (_, Lane::Byte | Lane::Integer | Lane::Long) | (RealStep::LoadDouble, Lane::Double) => {
                Some(self.lower_operand_f64(builder, module, operand)?)
            }
            (RealStep::LoadDouble, Lane::Date) => {
                Some(self.lower_operand_date_f64(builder, module, operand)?)
            }
            (RealStep::LoadSingle, Lane::Single) => {
                let value = self.lower_operand_f32(builder, module, operand)?;
                Some(builder.ins().fpromote(types::F64, value))
            }
            (RealStep::LoadLongLong, Lane::LongLong) => match operand {
                CalcOperand::Use(place) => self
                    .load_scalar(builder, module, *place)?
                    .map(|(value, _)| builder.ins().fcvt_from_sint(types::F64, value)),
                CalcOperand::Const(_) => None,
            },
            _ => None,
        };
        Ok(value.map(|value| Loaded {
            value,
            scaled: None,
        }))
    }

    /// A typed floating expression.
    pub(crate) fn emit_real(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut impl Module,
        inst: &CalcInst,
    ) -> Result<(), JitError> {
        let CalcInst::Real {
            dst,
            to,
            steps,
            operands,
            failed,
            ..
        } = inst
        else {
            unreachable!("emit_real is given a Real");
        };
        if let Some(failed) = failed {
            // No error so far; the general helper leaves one here.
            let none = builder.ins().iconst(types::I32, 0);
            self.store_scalar(builder, module, *failed, Lane::Long, none)?;
        }
        let lane = match to {
            NumericCoerceTarget::Double => Lane::Double,
            NumericCoerceTarget::Date => Lane::Date,
            NumericCoerceTarget::Single => Lane::Single,
            NumericCoerceTarget::Integer => Lane::Integer,
            NumericCoerceTarget::Long => Lane::Long,
            NumericCoerceTarget::Currency => Lane::Currency,
            _ => return self.emit_general(builder, module, plain::OPERATE),
        };
        let inline = covers(steps) || (is_next(steps) && lane == Lane::Integer);
        if self.is_reference(*dst)
            || self.place_lane(*dst)? != Some(lane)
            || !(inline || lane == Lane::Double)
            || operands.is_empty()
        {
            return self.emit_general(builder, module, plain::OPERATE);
        }
        let mut loaded = Vec::with_capacity(operands.len());
        for (step, operand) in calcvba_eval::real::loads(steps).zip(operands) {
            let Some(operand) = self.real_operand(builder, module, step, operand)? else {
                return self.emit_general(builder, module, plain::OPERATE);
            };
            loaded.push(operand);
        }
        let values: Vec<_> = loaded.iter().map(|operand| operand.value).collect();
        if !inline {
            let exact = self.call_real_helper(builder, module, inst, &loaded);
            return self.emit_finite_or_general(builder, module, *dst, exact);
        }
        let mut machine = Emitter {
            builder,
            fma: self.use_fma(module),
        };
        let mut checked = Checked {
            machine: &mut machine,
            holds: None,
        };
        for (_, exact) in loaded.iter().filter_map(|operand| operand.scaled) {
            checked.require(exact);
        }
        if is_next(steps) {
            let [under, over, known] = checked.beyond([values[0], values[1], values[2]]);
            let sign = builder.ins().isub(over, under);
            let sign = builder.ins().sextend(types::I32, sign);
            return self.emit_checked_or_general(builder, module, *dst, lane, sign, known);
        }
        let term = checked
            .run(steps, &values)
            .ok_or_else(|| JitError::unsupported("malformed floating expression"))?;
        match lane {
            Lane::Integer | Lane::Long => {
                let answer = checked.stored_whole(term);
                let (whole, fits) = inline::variants::round_to_whole(builder, answer.value, lane);
                let holds = builder.ins().band(answer.holds, fits);
                self.emit_checked_or_general(builder, module, *dst, lane, whole, holds)
            }
            Lane::Currency => {
                let answer = checked.stored_currency(term);
                let value = builder.ins().fcvt_to_sint_sat(types::I64, answer.value);
                self.emit_checked_or_general(builder, module, *dst, lane, value, answer.holds)
            }
            Lane::Single => {
                let answer = checked.stored_single(term);
                let value = builder.ins().fdemote(types::F32, answer.value);
                self.emit_checked_or_general(builder, module, *dst, lane, value, answer.holds)
            }
            Lane::Date => {
                let answer = checked.stored(term, false);
                // A date beyond these raises an error; those near them are left to the helper.
                let size = builder.ins().fabs(answer.value);
                let last = builder.ins().f64const(657_000.0);
                let fits = builder.ins().fcmp(FloatCC::LessThanOrEqual, size, last);
                let holds = builder.ins().band(answer.holds, fits);
                self.emit_checked_or_general(builder, module, *dst, lane, answer.value, holds)
            }
            _ => {
                let guess = is_running_total(*dst, steps, operands);
                let bounds_hold = checked.holds;
                let answer = checked.stored(term, guess);
                let [good, rare] = self.branches(builder);
                let result = builder.append_block_param(good, types::F64);
                builder
                    .ins()
                    .brif(answer.holds, good, &[answer.value.into()], rare, &[]);
                self.enter_cold(builder, rare);
                let mut machine = Emitter {
                    builder,
                    fma: self.use_fma(module),
                };
                let mut checked = Checked {
                    machine: &mut machine,
                    holds: bounds_hold,
                };
                if let Some(answer) = checked.second(term, steps, guess) {
                    let [rarer] = self.branches(builder);
                    builder
                        .ins()
                        .brif(answer.holds, good, &[answer.value.into()], rarer, &[]);
                    self.enter_cold(builder, rarer);
                }
                let exact = self.call_real_helper(builder, module, inst, &loaded);
                self.emit_known_or_general(builder, module, *dst, exact, good, result)
            }
        }
    }

    /// The conversion of a Double or Single to a Currency. False for other operands.
    pub(crate) fn emit_to_currency<M: Module>(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &mut M,
        dst: CalcPlace,
        src: &CalcOperand,
        general: impl FnOnce(&mut FunctionBuilder<'_>, &mut M) -> Result<(), JitError>,
    ) -> Result<bool, JitError> {
        let step = match self.operand_lane(src)? {
            Some(Lane::Double) => RealStep::LoadDouble,
            Some(Lane::Single) => RealStep::LoadSingle,
            _ => return Ok(false),
        };
        if self.is_reference(dst) || self.place_lane(dst)? != Some(Lane::Currency) {
            return Ok(false);
        }
        let Some(operand) = self.real_operand(builder, module, step, src)? else {
            return Ok(false);
        };
        let mut machine = Emitter {
            builder,
            fma: self.use_fma(module),
        };
        let answer = Checked {
            machine: &mut machine,
            holds: None,
        }
        .stored_currency(Term {
            high: operand.value,
            rest: None,
        });
        let value = builder.ins().fcvt_to_sint_sat(types::I64, answer.value);
        let lane = Lane::Currency;
        self.emit_checked_or(builder, module, dst, lane, value, answer.holds, general)?;
        Ok(true)
    }

    /// Call the helper that evaluates a [`CalcInst::Real`] for a Double in 64 bits. It answers
    /// with an infinity or NaN where the general helper is needed.
    fn call_real_helper(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &impl Module,
        inst: &CalcInst,
        operands: &[Loaded],
    ) -> Value {
        let CalcInst::Real { steps, quiet, .. } = inst else {
            unreachable!("the helper is given a Real");
        };
        let doubles = operands.iter().all(|operand| operand.scaled.is_none());
        let (address, args) = if let ([_, _, op], [a, b], false, true) =
            (&steps[..], operands, *quiet, doubles)
        {
            let op = builder.ins().iconst(types::I32, i64::from(*op as u8));
            let address = helper!(plain::rt_jit_real_pair);
            (address, vec![op, a.value, b.value])
        } else {
            let pointer = module.target_config().pointer_type();
            let cells = builder.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                (operands.len() * 8) as u32,
                3,
            ));
            let loads = calcvba_eval::real::loads(steps);
            for (i, (Loaded { value, scaled }, step)) in operands.iter().zip(loads).enumerate() {
                let value = match (step, scaled) {
                    (_, Some((scaled, _))) => *scaled,
                    (RealStep::LoadDouble, _) => *value,
                    (RealStep::LoadSingle, _) => {
                        let single = builder.ins().fdemote(types::F32, *value);
                        let bits = ir::MemFlagsData::new();
                        let bits = builder.ins().bitcast(types::I32, bits, single);
                        builder.ins().uextend(types::I64, bits)
                    }
                    _ => builder.ins().fcvt_to_sint_sat(types::I64, *value),
                };
                builder.ins().stack_store(value, cells, (i * 8) as i32);
            }
            let cells = builder.ins().stack_addr(pointer, cells, 0);
            let inst = self.instruction_address(builder, inst);
            (helper!(plain::rt_jit_real), vec![inst, cells])
        };
        let result = call_address(
            self.symbols,
            builder,
            module,
            address,
            &args,
            Some(types::F64),
        )
        .expect("a floating result");
        self.allow_call(builder, result);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use RealStep::*;

    struct Now {
        fma: bool,
    }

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
        fn has_fma(&self) -> bool {
            self.fma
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
        fn nearest(&mut self, a: f64) -> f64 {
            a.round_ties_even()
        }
        fn sign(&mut self, a: f64) -> f64 {
            1f64.copysign(a)
        }
        fn single(&mut self, a: f64) -> f64 {
            f64::from(a as f32)
        }
        fn both(&mut self, a: bool, b: bool) -> bool {
            a && b
        }
        fn either(&mut self, a: bool, b: bool) -> bool {
            a || b
        }
        fn differ(&mut self, a: bool, b: bool) -> bool {
            a != b
        }
    }

    fn checked<T>(fma: bool, work: impl FnOnce(&mut Checked<'_, Now>) -> T) -> T {
        work(&mut Checked {
            machine: &mut Now { fma },
            holds: None,
        })
    }

    fn inline(steps: &[RealStep], operands: &[f64], guess: bool, fma: bool) -> Option<f64> {
        checked(fma, |checked| {
            let term = checked.run(steps, operands).expect("covered steps");
            let bounds_hold = checked.holds;
            let answer = checked.stored(term, guess);
            if answer.holds {
                return Some(answer.value);
            }
            checked.holds = bounds_hold;
            let second = checked.second(term, steps, guess)?;
            second.holds.then_some(second.value)
        })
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
            let mut held = 0;
            let wanted = 2 + self.below(5) as usize;
            while operands.len() < wanted || held > 1 {
                let load = operands.len() < wanted;
                if load && (held < 2 || self.below(2) == 0) {
                    // An operand met before makes the parts cancel.
                    let again = self.below(4) == 0 && !operands.is_empty();
                    let value = if again {
                        operands[self.below(operands.len() as u64) as usize]
                    } else {
                        self.operand(rough)
                    };
                    // Some of the whole numbers that a Double holds are Currencies.
                    let whole = value.trunc() == value && value.abs() < EXACT;
                    let currency = self.below(8) == 0;
                    let value = match currency && !whole {
                        true => (self.next() >> (11 + self.below(50))) as f64,
                        false => value + 0.0,
                    };
                    operands.push(value);
                    steps.push(if currency { LoadCurrency } else { LoadDouble });
                    held += 1;
                } else {
                    steps.push([Add, Sub, Mul, Div][self.below(4) as usize]);
                    held -= 1;
                }
                if self.below(6) == 0 {
                    steps.push([Neg, Abs, Int, Fix][self.below(4) as usize]);
                }
            }
            (steps, operands)
        }
    }

    /// Compare with the 64-bit evaluation; the part of the expressions left to the helper.
    fn compare(seed: u64, count: usize, rough: bool, fma: bool) -> f64 {
        let mut rng = Rng(seed);
        let mut left = 0;
        for _ in 0..count {
            let (steps, operands) = rng.expression(rough);
            assert!(covers(&steps));
            let raw: Vec<u64> = calcvba_eval::real::loads(&steps)
                .zip(&operands)
                .map(|(step, x)| match step {
                    LoadCurrency => *x as i64 as u64,
                    _ => x.to_bits(),
                })
                .collect();
            let to = NumericCoerceTarget::Double;
            let stored = calcvba_eval::real::evaluate(&steps, &raw, to, false);
            let of = |work: fn(&mut Checked<'_, Now>, Term<f64>) -> Answer<f64, bool>| {
                let answer = checked(fma, |checked| {
                    let term = checked.run(&steps, &operands).expect("covered steps");
                    work(checked, term)
                });
                answer.holds.then_some(answer.value)
            };
            if let Some(value) = of(|checked, term| checked.stored_single(term)) {
                let to = NumericCoerceTarget::Single;
                let stored = calcvba_eval::real::evaluate(&steps, &raw, to, false);
                let stored = stored.map(|s| s.raw).ok();
                let value = u64::from((value as f32).to_bits());
                assert_eq!(Some(value), stored, "Single {steps:?} {operands:?}");
            }
            if let Some(value) = of(|checked, term| checked.stored_whole(term))
                && value.abs() < 9e15
            {
                let to = NumericCoerceTarget::LongLong;
                let stored = calcvba_eval::real::evaluate(&steps, &raw, to, false);
                let stored = stored.map(|s| s.raw as i64).ok();
                assert_eq!(Some(value as i64), stored, "whole {steps:?} {operands:?}");
            }
            if let Some(value) = of(|checked, term| checked.stored_currency(term)) {
                let to = NumericCoerceTarget::Currency;
                let stored = calcvba_eval::real::evaluate(&steps, &raw, to, false);
                let stored = stored.map(|s| s.raw as i64).ok();
                assert_eq!(
                    Some(value as i64),
                    stored,
                    "Currency {steps:?} {operands:?}"
                );
            }
            for guess in [false, true] {
                match inline(&steps, &operands, guess, fma) {
                    None => left += usize::from(!guess),
                    Some(value) => {
                        let expected = stored.as_ref().map(|s| (s.raw, s.error.is_some())).ok();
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
        // CALCVBA_REAL_CASES asks for more of them.
        let count = std::env::var("CALCVBA_REAL_CASES")
            .ok()
            .and_then(|count| count.parse().ok())
            .unwrap_or(100_000);
        let seed = 0x9E37_79B9_7F4A_7C15 ^ (count as u64) << 20;
        for fma in [false, true] {
            let left = compare(seed, count, false, fma);
            let rough = compare(seed ^ 0xABCD, count, true, fma);
            println!("FMA {fma}, left to the helper: {left:.4}, of rough operands {rough:.4}");
            assert!(left < 0.08, "{left}");
        }
    }

    #[test]
    fn split_products_and_division_remainders_keep_the_low_bits() {
        let small = 1.5f64.next_up() * 2f64.powi(-485);
        for (a, b) in [(small, small), (1.1, 1.3), (1.1e299, 1.3e-299)] {
            let product = a * b;
            checked(false, |checked| {
                let error = checked.product_error(a, b, product);
                assert_eq!(checked.holds, Some(true));
                assert_eq!(error, a.mul_add(b, -product));
            });
        }
        for b in [3.0, 49.0] {
            let q = 1.0 / b;
            checked(false, |checked| {
                let left = checked.remainder(1.0, b, q);
                assert_eq!(checked.holds, Some(true));
                assert_eq!(left, (-q).mul_add(b, 1.0));
            });
        }
    }

    #[test]
    fn unsafe_splits_leave_the_whole_expression_to_the_helper() {
        for (op, a, b) in [
            (Mul, 1e300, 1e-300),
            (Mul, 1e-150, 1e-150),
            (Mul, 1e-200, 1e-200),
            (Div, 1.0, 1e300),
            (Div, 1.0, 1e-300),
            (Div, 1e-300, 1e-300),
        ] {
            let steps = [LoadDouble, LoadDouble, op, LoadDouble, Add];
            for guess in [false, true] {
                assert_eq!(inline(&steps, &[a, b, 1.0], guess, false), None);
            }
        }
    }

    #[test]
    fn single_operations() {
        for fma in [false, true] {
            let mut rng = Rng(77);
            for op in [Add, Sub, Mul, Div] {
                let steps = [LoadDouble, LoadDouble, op];
                let mut left = 0;
                for i in 0..100_000 {
                    let operands = [rng.operand(i % 2 == 0), rng.operand(i % 2 == 0)];
                    let raw = operands.map(f64::to_bits);
                    let to = NumericCoerceTarget::Double;
                    match inline(&steps, &operands, false, fma) {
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
    }

    #[test]
    fn a_double_becomes_the_nearest_currency() {
        for fma in [false, true] {
            let mut rng = Rng(9);
            let mut left = 0;
            for i in 0..200_000 {
                let value = match i % 4 {
                    // Halves of a ten-thousandth, and their neighbours.
                    0 => (rng.below(1 << 40) as f64 + 0.5) / SCALE,
                    1 => rng.below(1 << 30) as f64 / 32.0,
                    _ => rng.operand(i % 4 == 2),
                };
                let answer = checked(fma, |checked| {
                    checked.stored_currency(Term {
                        high: value,
                        rest: None,
                    })
                });
                if answer.holds {
                    let stored = calcvba_eval::typed::currency_from_f64(value);
                    assert_eq!(stored.ok(), Some(answer.value as i64), "{value:e}");
                } else {
                    left += usize::from(i % 4 == 3);
                }
            }
            assert!(left < 500, "{left} of 50000 left to the helper");
        }
    }

    #[test]
    fn next_compares_before_it_rounds() {
        let mut rng = Rng(5);
        let steps = [LoadDouble, LoadDouble, Add, LoadDouble, Sub, Sgn];
        let to = NumericCoerceTarget::Integer;
        let mut known = 0;
        for i in 0..100_000 {
            let [counter, step] = [rng.operand(i % 2 == 0), rng.operand(i % 2 == 0)];
            let limit = match i % 3 {
                0 => rng.operand(true),
                1 => counter + step,
                _ => (counter + step).next_up(),
            };
            let operands = [counter, step, limit];
            let [under, over, holds] = checked(has_fma(), |checked| checked.beyond(operands));
            if holds {
                known += 1;
                let raw = operands.map(f64::to_bits);
                let stored = calcvba_eval::real::evaluate(&steps, &raw, to, true);
                let sign = i64::from(over) - i64::from(under);
                assert_eq!(stored.expect("a sign").raw as i64, sign, "{operands:?}");
            }
        }
        assert!(known > 50_000);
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
