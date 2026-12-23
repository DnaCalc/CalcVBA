//! The value of a typed floating expression between its operations: 64 significant bits.
//!
//! Office VBA keeps this precision, that of the x87 80-bit format, inside an expression and rounds
//! to 53 bits where a value is stored (conformance/excel-measurements/extended-precision). The
//! arithmetic here is plain integer code, so every target gives the same bits; on x86-64 the tests
//! compare it with the processor's x87 instructions.

use core::ops::{Add, Div, Mul, Neg, Sub};

/// An x87 80-bit value: sign and 15-bit exponent, and a significand with its leading bit explicit.
///
/// Each operation rounds its exact result once, to nearest with ties to even. Results past the
/// exponent range are infinite and those below it lose bits gradually, as on the processor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct Extended {
    mant: u64,
    sign_exp: u16,
}

const BIAS: i32 = 16383;
const EXP_SPECIAL: u16 = 0x7FFF;
const LEAD: u64 = 1 << 63;
/// Exponent of the last bit of the smallest values.
const LAST_BIT: i32 = 1 - BIAS - 63;

/// A finite non-zero value `mant * 2^exp`, bit 63 of `mant` set.
#[derive(Clone, Copy)]
struct Parts {
    neg: bool,
    mant: u64,
    exp: i32,
}

/// `value >> shift` with the bits shifted out folded into the last bit.
#[inline]
fn shift_sticky(value: u128, shift: u32) -> u128 {
    if shift == 0 {
        value
    } else if shift >= 128 {
        u128::from(value != 0)
    } else {
        (value >> shift) | u128::from(value & ((1u128 << shift) - 1) != 0)
    }
}

/// `value / 2^shift` to nearest, ties to even; `shift` may exceed the width of `value`.
#[inline]
fn shift_round(value: u128, shift: u32) -> u128 {
    if shift == 0 {
        return value;
    }
    if shift > 128 {
        return 0;
    }
    let half = 1u128 << (shift - 1);
    let whole = if shift == 128 { 0 } else { value >> shift };
    let rest = value & ((half - 1) | half);
    whole + u128::from(rest > half || (rest == half && whole & 1 == 1))
}

impl Extended {
    pub const ZERO: Self = Self {
        mant: 0,
        sign_exp: 0,
    };
    const NAN: Self = Self {
        mant: 0xC000_0000_0000_0000,
        sign_exp: 0xFFFF,
    };

    /// The value with these x87 memory fields.
    #[inline]
    pub const fn from_fields(mant: u64, sign_exp: u16) -> Self {
        Self { mant, sign_exp }
    }

    /// The significand, and the sign with the biased exponent.
    #[inline]
    pub const fn fields(self) -> (u64, u16) {
        (self.mant, self.sign_exp)
    }

    #[inline]
    const fn signed(neg: bool, magnitude: Self) -> Self {
        Self {
            mant: magnitude.mant,
            sign_exp: magnitude.sign_exp | ((neg as u16) << 15),
        }
    }

    const fn infinity(neg: bool) -> Self {
        Self {
            mant: LEAD,
            sign_exp: EXP_SPECIAL | ((neg as u16) << 15),
        }
    }

    #[inline]
    pub const fn is_negative(self) -> bool {
        self.sign_exp >> 15 != 0
    }

    #[inline]
    const fn is_special(self) -> bool {
        self.sign_exp & EXP_SPECIAL == EXP_SPECIAL
    }

    #[inline]
    pub const fn is_nan(self) -> bool {
        self.is_special() && self.mant != LEAD
    }

    #[inline]
    pub const fn is_finite(self) -> bool {
        !self.is_special()
    }

    #[inline]
    pub const fn is_zero(self) -> bool {
        self.mant == 0
    }

    /// A finite non-zero value's parts.
    #[inline]
    fn parts(self) -> Parts {
        let biased = i32::from(self.sign_exp & EXP_SPECIAL);
        let shift = self.mant.leading_zeros();
        Parts {
            neg: self.is_negative(),
            mant: self.mant << shift,
            exp: biased.max(1) - BIAS - 63 - shift as i32,
        }
    }

    /// `mant * 2^exp`, rounded; `mant` is not zero.
    #[inline]
    fn rounded(neg: bool, mant: u128, exp: i32) -> Self {
        // The leading bit goes to bit 127, so the significand is the high half.
        let shift = mant.leading_zeros();
        let mant = mant << shift;
        let exp = exp - shift as i32;
        let biased = exp + 127 + BIAS;
        if biased >= 1 {
            let (high, low) = ((mant >> 64) as u64, mant as u64);
            let up = low > LEAD || (low == LEAD && high & 1 == 1);
            let (kept, carry) = high.overflowing_add(u64::from(up));
            let biased = biased + i32::from(carry);
            if biased >= i32::from(EXP_SPECIAL) {
                return Self::infinity(neg);
            }
            return Self::signed(
                neg,
                Self {
                    mant: if carry { LEAD } else { kept },
                    sign_exp: biased as u16,
                },
            );
        }
        // Below the normal range the last bit stays where it is.
        let kept = shift_round(mant, (LAST_BIT - exp) as u32) as u64;
        Self::signed(
            neg,
            Self {
                mant: kept,
                sign_exp: u16::from(kept & LEAD != 0),
            },
        )
    }

    #[inline]
    pub fn from_f64(value: f64) -> Self {
        let bits = value.to_bits();
        let sign = ((bits >> 48) & 0x8000) as u16;
        let biased = ((bits >> 52) & 0x7FF) as u16;
        let fraction = (bits << 11) & !LEAD;
        if biased.wrapping_sub(1) < 0x7FE {
            return Self {
                mant: LEAD | fraction,
                sign_exp: sign | (biased + (BIAS as u16 - 1023)),
            };
        }
        if biased != 0 {
            // A NaN becomes quiet, as every operation makes it.
            let quiet = if fraction == 0 { 0 } else { 1 << 62 };
            return Self {
                mant: LEAD | quiet | fraction,
                sign_exp: sign | EXP_SPECIAL,
            };
        }
        if fraction == 0 {
            return Self {
                mant: 0,
                sign_exp: sign,
            };
        }
        Self::rounded(sign != 0, u128::from(fraction >> 11), -1074)
    }

    #[inline]
    pub fn from_f32(value: f32) -> Self {
        Self::from_f64(f64::from(value))
    }

    #[inline]
    pub fn from_i64(value: i64) -> Self {
        if value == 0 {
            return Self::ZERO;
        }
        let shift = value.unsigned_abs().leading_zeros();
        Self::signed(
            value < 0,
            Self {
                mant: value.unsigned_abs() << shift,
                sign_exp: (BIAS + 63 - shift as i32) as u16,
            },
        )
    }

    /// A Currency's value: its scaled integer over 10,000.
    pub fn from_currency(scaled: i64) -> Self {
        Self::from_i64(scaled) / Self::from_i64(10_000)
    }

    #[inline]
    #[must_use]
    pub const fn abs(self) -> Self {
        Self {
            mant: self.mant,
            sign_exp: self.sign_exp & EXP_SPECIAL,
        }
    }

    /// The NaN of an operation with a NaN operand: that operand, and of two the one with the
    /// larger significand, a positive one first. `None` when neither is a NaN.
    #[cold]
    fn nan_of(self, other: Self) -> Option<Self> {
        match (self.is_nan(), other.is_nan()) {
            (false, false) => None,
            (true, false) => Some(self),
            (false, true) => Some(other),
            (true, true) => {
                let rank = |value: Self| (value.mant, !value.is_negative());
                Some(if rank(self) >= rank(other) {
                    self
                } else {
                    other
                })
            }
        }
    }

    #[cold]
    fn add_special(self, other: Self) -> Self {
        if let Some(nan) = self.nan_of(other) {
            return nan;
        }
        match (self.is_special(), other.is_special()) {
            (true, true) if self.is_negative() != other.is_negative() => Self::NAN,
            (true, _) => self,
            (_, true) => other,
            _ if self.is_zero() && other.is_zero() => {
                Self::signed(self.is_negative() && other.is_negative(), Self::ZERO)
            }
            _ if other.is_zero() => self,
            _ => other,
        }
    }

    /// The nearest Double; past the Double range an infinity.
    #[inline]
    pub fn to_f64(self) -> f64 {
        let sign = u64::from(self.sign_exp >> 15) << 63;
        let biased = i32::from(self.sign_exp & EXP_SPECIAL) - (BIAS - 1023);
        if (1..0x7FF).contains(&biased) && self.mant & LEAD != 0 {
            // The leading bit adds one to the exponent field, and a carry out of the fraction
            // one more, up to infinity.
            let kept = self.mant >> 11;
            let rest = self.mant & 0x7FF;
            let up = u64::from(rest > 0x400 || (rest == 0x400 && kept & 1 == 1));
            return f64::from_bits(sign | (((biased as u64 - 1) << 52) + kept + up));
        }
        self.to_f64_cold(sign)
    }

    #[cold]
    fn to_f64_cold(self, sign: u64) -> f64 {
        const INFINITY: u64 = 0x7FF0_0000_0000_0000;
        if self.is_nan() {
            return f64::from_bits(sign | INFINITY | (1 << 51) | ((self.mant << 1) >> 12));
        }
        if self.is_zero() {
            return f64::from_bits(sign);
        }
        if self.is_special() {
            return f64::from_bits(sign | INFINITY);
        }
        let Parts { mant, exp, .. } = self.parts();
        if exp + 63 > 1023 {
            return f64::from_bits(sign | INFINITY);
        }
        // Below the normal range: a multiple of 2^-1074.
        let kept = shift_round(u128::from(mant), (-1074 - exp) as u32);
        f64::from_bits(sign | kept as u64)
    }

    /// The nearest Single; past the Single range an infinity.
    pub fn to_f32(self) -> f32 {
        const INFINITY: u32 = 0x7F80_0000;
        let sign = u32::from(self.sign_exp >> 15) << 31;
        if self.is_nan() {
            return f32::from_bits(sign | INFINITY | (1 << 22) | ((self.mant << 1) >> 41) as u32);
        }
        if self.is_special() {
            return f32::from_bits(sign | INFINITY);
        }
        if self.is_zero() {
            return f32::from_bits(sign);
        }
        let Parts { mant, exp, .. } = self.parts();
        let top = exp + 63;
        if top > 127 {
            return f32::from_bits(sign | INFINITY);
        }
        let last = (top - 23).max(-149);
        let kept = shift_round(u128::from(mant), (last - exp) as u32) as u32;
        let below = if top >= -126 { (top + 126) as u32 } else { 0 };
        f32::from_bits(sign | ((below << 23) + kept))
    }

    /// `self * scale` as an integer, to nearest with ties to even; `None` when it does not fit.
    pub fn to_scaled_i64(self, scale: u32) -> Option<i64> {
        if self.is_special() {
            return None;
        }
        if self.is_zero() {
            return Some(0);
        }
        let Parts { neg, mant, exp } = self.parts();
        if exp > 0 {
            return None;
        }
        let whole = shift_round(u128::from(mant) * u128::from(scale), exp.unsigned_abs());
        let value = i128::try_from(whole).ok()?;
        i64::try_from(if neg { -value } else { value }).ok()
    }

    /// The nearest integer, ties to even; `None` outside the LongLong range.
    #[inline]
    pub fn to_i64(self) -> Option<i64> {
        self.to_scaled_i64(1)
    }

    /// `Fix`: the integer part.
    #[must_use]
    pub fn trunc(self) -> Self {
        let whole_bits = i32::from(self.sign_exp & EXP_SPECIAL) - BIAS + 1;
        if whole_bits >= 64 {
            return self;
        }
        if whole_bits <= 0 {
            return Self::signed(self.is_negative(), Self::ZERO);
        }
        Self {
            mant: self.mant & (u64::MAX << (64 - whole_bits)),
            sign_exp: self.sign_exp,
        }
    }

    /// `Int`: the integer at or below.
    #[must_use]
    pub fn floor(self) -> Self {
        let whole = self.trunc();
        if self.is_negative() && whole != self {
            whole - Self::from_i64(1)
        } else {
            whole
        }
    }

    /// `None` when either value is a NaN.
    pub fn compare(self, other: Self) -> Option<core::cmp::Ordering> {
        if self.is_nan() || other.is_nan() {
            return None;
        }
        let key = |value: Self| {
            let magnitude =
                (i128::from(value.sign_exp & EXP_SPECIAL) << 64) | i128::from(value.mant);
            if value.is_negative() {
                -magnitude
            } else {
                magnitude
            }
        };
        Some(key(self).cmp(&key(other)))
    }
}

impl Add for Extended {
    type Output = Self;

    #[inline]
    fn add(self, other: Self) -> Self {
        if self.is_special() || other.is_special() || self.is_zero() || other.is_zero() {
            return self.add_special(other);
        }
        let (a, b) = (self.parts(), other.parts());
        let (big, small) = if (a.exp, a.mant) >= (b.exp, b.mant) {
            (a, b)
        } else {
            (b, a)
        };
        let distance = (big.exp - small.exp) as u32;
        // 63 guard bits; a shift past them only leaves a trace in the last one.
        let left = u128::from(big.mant) << 63;
        let right = shift_sticky(u128::from(small.mant) << 63, distance);
        let sum = if big.neg == small.neg {
            left + right
        } else {
            left - right
        };
        if sum == 0 {
            return Self::ZERO;
        }
        Self::rounded(big.neg, sum, big.exp - 63)
    }
}

impl Sub for Extended {
    type Output = Self;

    #[inline]
    fn sub(self, other: Self) -> Self {
        // A NaN keeps its sign.
        self + if other.is_nan() { other } else { -other }
    }
}

impl Mul for Extended {
    type Output = Self;

    #[inline]
    fn mul(self, other: Self) -> Self {
        let neg = self.is_negative() != other.is_negative();
        if self.is_special() || other.is_special() {
            return if let Some(nan) = self.nan_of(other) {
                nan
            } else if self.is_zero() || other.is_zero() {
                Self::NAN
            } else {
                Self::infinity(neg)
            };
        }
        if self.is_zero() || other.is_zero() {
            return Self::signed(neg, Self::ZERO);
        }
        let (a, b) = (self.parts(), other.parts());
        Self::rounded(neg, u128::from(a.mant) * u128::from(b.mant), a.exp + b.exp)
    }
}

/// The quotient. A zero divisor gives an infinity or a NaN; VBA raises 11 or 6 first.
impl Div for Extended {
    type Output = Self;

    #[inline]
    fn div(self, other: Self) -> Self {
        let neg = self.is_negative() != other.is_negative();
        if self.is_special() || other.is_special() || self.is_zero() || other.is_zero() {
            return if let Some(nan) = self.nan_of(other) {
                nan
            } else if (self.is_special() && other.is_special())
                || (self.is_zero() && other.is_zero())
            {
                Self::NAN
            } else if self.is_special() || other.is_zero() {
                Self::infinity(neg)
            } else {
                Self::signed(neg, Self::ZERO)
            };
        }
        let (a, b) = (self.parts(), other.parts());
        // Half of `a` keeps the first quotient within 64 bits. The two steps give 126 bits at
        // least, and the last remainder marks the last of them.
        let (high, rest) = divide(u128::from(a.mant) << 63, b.mant);
        let (low, rest) = divide(u128::from(rest) << 64, b.mant);
        let quotient = (u128::from(high) << 64) | u128::from(low) | u128::from(rest != 0);
        Self::rounded(neg, quotient, a.exp - b.exp - 127)
    }
}

impl Neg for Extended {
    type Output = Self;

    #[inline]
    fn neg(self) -> Self {
        Self {
            mant: self.mant,
            sign_exp: self.sign_exp ^ 0x8000,
        }
    }
}

/// `dividend / divisor` with its remainder; the quotient fits 64 bits.
#[inline]
fn divide(dividend: u128, divisor: u64) -> (u64, u64) {
    debug_assert!(((dividend >> 64) as u64) < divisor);
    #[cfg(all(target_arch = "x86_64", not(miri)))]
    {
        let (quotient, rest): (u64, u64);
        // SAFETY: the dividend's high half is below the divisor, so `div` does not fault; the
        // instruction touches the named registers only.
        unsafe {
            core::arch::asm!(
                "div {divisor}",
                divisor = in(reg) divisor,
                inout("rax") dividend as u64 => quotient,
                inout("rdx") (dividend >> 64) as u64 => rest,
                options(pure, nomem, nostack)
            );
        }
        (quotient, rest)
    }
    #[cfg(not(all(target_arch = "x86_64", not(miri))))]
    {
        let divisor = u128::from(divisor);
        ((dividend / divisor) as u64, (dividend % divisor) as u64)
    }
}

/// Whether a Double result with this error (the exact result less the rounded one) could differ
/// from the one VBA stores, which rounds to 64 bits first. That needs an exact result within
/// 2^-12 of a last place from the middle between two Doubles, and so an error whose fraction
/// starts with ten ones. A subnormal error has no leading bit to count them from.
#[inline]
fn beside_a_tie(error: f64) -> bool {
    (error.to_bits() >> 42) & 0x3FF == 0x3FF || error.is_subnormal()
}

/// `a + b` stored in a Double: rounded to 64 bits and then to 53. Not finite past the range.
#[inline]
pub fn add_stored(a: f64, b: f64) -> f64 {
    let sum = a + b;
    let other = sum - a;
    let error = (a - (sum - other)) + (b - other);
    if beside_a_tie(error) || !sum.is_finite() {
        return add_stored_slow(a, b);
    }
    sum
}

#[cold]
#[inline(never)]
fn add_stored_slow(a: f64, b: f64) -> f64 {
    (Extended::from_f64(a) + Extended::from_f64(b)).to_f64()
}

/// `a * b` stored in a Double.
#[inline]
pub fn mul_stored(a: f64, b: f64) -> f64 {
    (Extended::from_f64(a) * Extended::from_f64(b)).to_f64()
}

/// `a / b` stored in a Double; `b` is not zero.
#[inline]
pub fn div_stored(a: f64, b: f64) -> f64 {
    (Extended::from_f64(a) / Extended::from_f64(b)).to_f64()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small generator, so a failure repeats.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        /// Significands with runs of ones and zeros, where rounding goes wrong.
        fn mant(&mut self) -> u64 {
            let (a, b) = (self.next(), self.next());
            let place = (b >> 8) & 63;
            match b & 7 {
                0 => a,
                1 => a & a.rotate_left(1) & a.rotate_left(2),
                2 => a | a.rotate_left(1) | a.rotate_left(2),
                3 => u64::MAX << place,
                4 => (u64::MAX << place) ^ ((b >> 16) & 1),
                5 => (1 << place) | ((b >> 16) & 1),
                6 => a & 0xFFFF_FFFF_FFFF_F800,
                _ => a | 0x3FF,
            }
        }

        fn extended(&mut self) -> Extended {
            let pick = self.next();
            let more = (pick >> 8) as u16;
            let exp = match pick & 15 {
                0 => 0,
                1 => more & 3,
                2 => 0x7FFE,
                3 => 0x7FFF,
                4 | 5 => more & 0x7FFF,
                6 | 7 => 16383 - 1080 + more % 70,
                8 => 16383 - 155 + more % 40,
                _ => 16383 - 70 + more % 140,
            };
            let mant = self.mant();
            let mant = match exp {
                0 => mant & !LEAD,
                0x7FFF if (pick >> 40) & 1 == 0 => LEAD,
                0x7FFF => mant | (3 << 62),
                _ => mant | LEAD,
            };
            Extended::from_fields(mant, exp | ((pick >> 32) as u16 & 0x8000))
        }

        fn double(&mut self) -> f64 {
            let pick = self.next();
            let exp = match pick & 7 {
                0 => (pick >> 8) & 0x7FF,
                1 => (pick >> 8) & 3,
                _ => 1023 - 30 + (pick >> 8) % 60,
            };
            f64::from_bits(((pick >> 63) << 63) | (exp << 52) | (self.mant() & ((1 << 52) - 1)))
        }
    }

    /// The processor's own answer, with 64-bit precision set for the operation.
    #[cfg(all(target_arch = "x86_64", not(miri)))]
    mod x87 {
        use super::Extended;
        use core::arch::asm;

        macro_rules! run {
            ($op:literal, $a:expr, $b:expr, $load:literal, $store:literal, $out:expr) => {{
                let (a, b, control) = ($a, $b, 0x037Fu16);
                let mut out = $out;
                let mut old = 0u16;
                // SAFETY: the operands are live locals, every x87 register is declared
                // clobbered, and the stack and the control word are left as they were.
                unsafe {
                    asm!(
                        "fnstcw word ptr [{old}]",
                        "fldcw word ptr [{control}]",
                        concat!("fld ", $load, " ptr [{a}]"),
                        concat!("fld ", $load, " ptr [{b}]"),
                        $op,
                        concat!("fstp ", $store, " ptr [{out}]"),
                        "fnclex",
                        "fldcw word ptr [{old}]",
                        old = in(reg) &raw mut old,
                        control = in(reg) &raw const control,
                        a = in(reg) &raw const a,
                        b = in(reg) &raw const b,
                        out = in(reg) &raw mut out,
                        out("st(0)") _, out("st(1)") _, out("st(2)") _, out("st(3)") _,
                        out("st(4)") _, out("st(5)") _, out("st(6)") _, out("st(7)") _,
                        options(nostack)
                    );
                }
                out
            }};
        }

        pub fn add(a: Extended, b: Extended) -> Extended {
            run!("faddp st(1), st", a, b, "tbyte", "tbyte", Extended::ZERO)
        }
        pub fn sub(a: Extended, b: Extended) -> Extended {
            run!("fsubp st(1), st", a, b, "tbyte", "tbyte", Extended::ZERO)
        }
        pub fn mul(a: Extended, b: Extended) -> Extended {
            run!("fmulp st(1), st", a, b, "tbyte", "tbyte", Extended::ZERO)
        }
        pub fn div(a: Extended, b: Extended) -> Extended {
            run!("fdivp st(1), st", a, b, "tbyte", "tbyte", Extended::ZERO)
        }
        pub fn to_f64(a: Extended) -> f64 {
            run!("fstp st(0)", a, Extended::ZERO, "tbyte", "qword", 0f64)
        }
        pub fn to_f32(a: Extended) -> f32 {
            run!("fstp st(0)", a, Extended::ZERO, "tbyte", "dword", 0f32)
        }
        pub fn from_f64(a: f64) -> Extended {
            run!("fstp st(0)", a, 0f64, "qword", "tbyte", Extended::ZERO)
        }
        pub fn rint(a: Extended) -> Extended {
            run!(
                "fstp st(0)\nfrndint",
                a,
                Extended::ZERO,
                "tbyte",
                "tbyte",
                Extended::ZERO
            )
        }
        pub fn add_f64(a: f64, b: f64) -> f64 {
            run!("faddp st(1), st", a, b, "qword", "qword", 0f64)
        }
    }

    #[cfg(all(target_arch = "x86_64", not(miri)))]
    #[test]
    fn every_operation_matches_the_x87() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        for _ in 0..400_000 {
            let (a, b) = (rng.extended(), rng.extended());
            assert!(a + b == x87::add(a, b), "{a:x?} + {b:x?}");
            assert!(a - b == x87::sub(a, b), "{a:x?} - {b:x?}");
            assert!(a * b == x87::mul(a, b), "{a:x?} * {b:x?}");
            assert!(a / b == x87::div(a, b), "{a:x?} / {b:x?}");
            let (ours, theirs) = (a.to_f64(), x87::to_f64(a));
            assert!(
                ours.to_bits() == theirs.to_bits() || (ours.is_nan() && theirs.is_nan()),
                "{a:x?} as a Double: {ours:e}, not {theirs:e}"
            );
            let (ours, theirs) = (a.to_f32(), x87::to_f32(a));
            assert!(
                ours.to_bits() == theirs.to_bits() || (ours.is_nan() && theirs.is_nan()),
                "{a:x?} as a Single: {ours:e}, not {theirs:e}"
            );
            if let Some(whole) = a.to_i64() {
                assert_eq!(
                    x87::rint(a).compare(Extended::from_i64(whole)),
                    Some(core::cmp::Ordering::Equal),
                    "{a:x?} as an integer"
                );
            }
            let x = rng.double();
            assert!(Extended::from_f64(x) == x87::from_f64(x), "{x:e}");
        }
    }

    #[cfg(all(target_arch = "x86_64", not(miri)))]
    #[test]
    fn a_stored_sum_is_the_x87s() {
        let mut rng = Rng(0x2545_F491_4F6C_DD1D);
        let mut twice = 0;
        for _ in 0..2_000_000 {
            let (a, b) = (rng.double(), rng.double());
            let (ours, theirs) = (add_stored(a, b), x87::add_f64(a, b));
            assert!(
                ours.to_bits() == theirs.to_bits() || (ours.is_nan() && theirs.is_nan()),
                "{a:e} + {b:e}: {ours:e}, not {theirs:e}"
            );
            twice += u32::from(ours.is_finite() && ours.to_bits() != (a + b).to_bits());
        }
        assert!(twice > 20, "only {twice} sums rounded twice");
    }

    #[test]
    fn excels_bits() {
        // extended-precision dr.add and base.mul.
        let d = f64::from_bits;
        let (x, y) = (d(0x3FF1_1F45_050E_3ADB), d(0x3E6F_818F_8300_090F));
        assert_ne!(add_stored(x, y).to_bits(), (x + y).to_bits());
        let (a, b) = (d(0x3FFD_2231_571A_0B95), d(0x3FF9_B05B_FD7C_52AB));
        let product = Extended::from_f64(a) * Extended::from_f64(b);
        let rest = product - Extended::from_f64(d(0x4007_6346_5B6F_3DD9));
        assert_eq!(rest.to_f64().to_bits(), 0x3CA4_4000_0000_0000);
    }

    #[test]
    fn whole_numbers_and_currency() {
        let x = Extended::from_f64;
        let bit = x(f64::from_bits(0x3C30_0000_0000_0000));
        assert_eq!(x(0.5).to_i64(), Some(0));
        assert_eq!((x(0.5) + bit).to_i64(), Some(1));
        assert_eq!(x(-2.5).to_i64(), Some(-2));
        assert_eq!(x(0.03125).to_scaled_i64(10_000), Some(312));
        assert_eq!((x(0.03125) + bit).to_scaled_i64(10_000), Some(313));
        assert_eq!(x(9.3e18).to_i64(), None);
        assert_eq!(Extended::from_i64(i64::MIN).to_i64(), Some(i64::MIN));
        assert_eq!(x(-1.5).floor(), x(-2.0));
        assert_eq!(x(-1.5).trunc(), x(-1.0));
        assert_eq!(x(-0.5).floor(), x(-1.0));
        assert_eq!(x(7.0).floor(), x(7.0));
        let currency = Extended::from_currency(-12_345).to_f64();
        assert_eq!(currency.to_bits(), (-1.2345f64).to_bits());
    }
}
