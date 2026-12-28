//! Typed floating expressions on the processor's own 64-bit registers.
//!
//! The x87 stack holds as many values as an expression may keep waiting, so the steps run on it
//! directly, several times faster than `Extended` computes them. A step list this does not take
//! (`Sgn`, one that is not well formed) is left to [`super::value`], and so is one that raises
//! the processor's flag for a division by zero, an overflow or an operation without a result.

use calcvba_bundle::RealStep;
use calcvba_runtime::extended::Extended;
use core::arch::asm;

/// What the instructions below read and write; the offsets are theirs.
#[repr(C)]
struct Words {
    /// 0: the thread's control word, and 2: ours (64 bits, to nearest, no exceptions).
    old: u16,
    ours: u16,
    /// 4 and 6: ours, rounding down and towards zero.
    down: u16,
    towards_zero: u16,
    /// 8: a Currency's scale.
    scale: i32,
    /// 16: a value rounded to a Double.
    double: f64,
    /// 24: the result, as a Double or with its 64 bits.
    result: [u64; 2],
}

/// The result as a Double, unless [`super::value`] has to give it. It is infinite or NaN where an
/// operand is.
pub(super) fn double(steps: &[RealStep], operands: &[u64]) -> Option<f64> {
    run::<false>(steps, operands).map(|[bits, _]| f64::from_bits(bits))
}

/// The result with its 64 bits, unless [`super::value`] has to give it.
pub(super) fn wide(steps: &[RealStep], operands: &[u64]) -> Option<Extended> {
    run::<true>(steps, operands).map(|[mant, rest]| Extended::from_fields(mant, rest as u16))
}

/// Whether the x87 registers keep 64 bits. Windows on an ARM processor runs a program for Intel with 53 of them, and
/// [`super::value`] then answers everything. Only Windows is asked.
#[cfg(windows)]
fn keeps_64_bits() -> bool {
    use std::sync::LazyLock;
    // 1 + 2^-60 needs 61 bits, and is 1 in 53. Converted back, the difference is 2^-60 or 0.
    static KEEPS: LazyLock<bool> = LazyLock::new(|| {
        let steps = [
            RealStep::LoadDouble,
            RealStep::LoadDouble,
            RealStep::Add,
            RealStep::LoadDouble,
            RealStep::Sub,
        ];
        let small = f64::from_bits(0x3C30_0000_0000_0000);
        let operands = [1.0, small, 1.0].map(f64::to_bits);
        on_the_processor::<false>(&steps, &operands) == Some([small.to_bits(), 0])
    });
    *KEEPS
}

fn run<const WIDE: bool>(steps: &[RealStep], operands: &[u64]) -> Option<[u64; 2]> {
    #[cfg(windows)]
    if !keeps_64_bits() {
        return None;
    }
    on_the_processor::<WIDE>(steps, operands)
}

fn on_the_processor<const WIDE: bool>(steps: &[RealStep], operands: &[u64]) -> Option<[u64; 2]> {
    let mut words = Words {
        old: 0,
        ours: 0x037F,
        down: 0x077F,
        towards_zero: 0x0F7F,
        scale: 10_000,
        double: 0.0,
        result: [0; 2],
    };
    let (steps, operands) = (steps.as_ptr_range(), operands.as_ptr_range());
    let mut left: u32;
    // SAFETY: a step is one byte, read below `end`, and an operand is read below `last`. `held`
    // counts the values on the x87 stack: it never passes 8, no step takes more than there are,
    // and the stack is empty again at the end, where the thread's control word is put back. A
    // thread that lets exceptions through gets none of the flags set here.
    unsafe {
        asm!(
            "fnstcw word ptr [{w}]",
            "cmp word ptr [{w}], 0x037F",
            "je 2f",
            "fldcw word ptr [{w} + 2]",
            // The next step.
            "2:",
            "cmp {at}, {end}",
            "je 80f",
            "movzx eax, byte ptr [{at}]",
            "inc {at}",
            "cmp eax, 4",
            "ja 30f",
            // Loads.
            "cmp {operand}, {last}",
            "jae 90f",
            "cmp {held:e}, 8",
            "jae 90f",
            "inc {held:e}",
            "add {operand}, 8",
            "cmp eax, 1",
            "jb 20f",
            "je 21f",
            "fild qword ptr [{operand} - 8]",
            "cmp eax, 3",
            "jb 2b",
            "je 23f",
            "fidiv dword ptr [{w} + 8]",
            "jmp 2b",
            "20:",
            "fld qword ptr [{operand} - 8]",
            "jmp 2b",
            "21:",
            "fld dword ptr [{operand} - 8]",
            "jmp 2b",
            "23:",
            "fstp qword ptr [{w} + 16]",
            "fld qword ptr [{w} + 16]",
            "jmp 2b",
            "30:",
            "cmp eax, 8",
            "ja 50f",
            // Two operands.
            "cmp {held:e}, 2",
            "jb 90f",
            "dec {held:e}",
            "cmp eax, 6",
            "jb 45f",
            "je 46f",
            "cmp eax, 7",
            "je 47f",
            "fdivp st(1), st",
            "jmp 2b",
            "45:",
            "faddp st(1), st",
            "jmp 2b",
            "46:",
            "fsubp st(1), st",
            "jmp 2b",
            "47:",
            "fmulp st(1), st",
            "jmp 2b",
            // One operand.
            "50:",
            "test {held:e}, {held:e}",
            "je 90f",
            "cmp eax, 10",
            "jb 59f",
            "je 60f",
            "cmp eax, 12",
            "jb 61f",
            "ja 63f",
            "fldcw word ptr [{w} + 6]",
            "jmp 62f",
            "59:",
            "fchs",
            "jmp 2b",
            "60:",
            "fabs",
            "jmp 2b",
            "61:",
            "fldcw word ptr [{w} + 4]",
            "62:",
            "frndint",
            "fldcw word ptr [{w} + 2]",
            "jmp 2b",
            "63:",
            "cmp eax, 15",
            "jb 90f",
            "je 23b",
            "fstp dword ptr [{w} + 16]",
            "fld dword ptr [{w} + 16]",
            "jmp 2b",
            // The result. `held` is 0 after it.
            "80:",
            "cmp {held:e}, 1",
            "jne 90f",
            "dec {held:e}",
            "test {wide:e}, {wide:e}",
            "jne 81f",
            "fstp qword ptr [{w} + 24]",
            "jmp 82f",
            "81:",
            "fstp tbyte ptr [{w} + 24]",
            // A flag left by other code of this thread costs one evaluation in software.
            "82:",
            "fnstsw ax",
            "test al, 0x0D",
            "je 95f",
            // Not here: `held` is not 0 after this.
            "90:",
            "fninit",
            "mov {held:e}, 1",
            "95:",
            "cmp word ptr [{w}], 0x037F",
            "je 97f",
            "fnclex",
            "fldcw word ptr [{w}]",
            "97:",
            w = in(reg) &raw mut words,
            at = inout(reg) steps.start => _,
            end = in(reg) steps.end,
            operand = inout(reg) operands.start => _,
            last = in(reg) operands.end,
            held = inout(reg) 0u32 => left,
            wide = in(reg) u32::from(WIDE),
            out("eax") _,
            out("st(0)") _, out("st(1)") _, out("st(2)") _, out("st(3)") _,
            out("st(4)") _, out("st(5)") _, out("st(6)") _, out("st(7)") _,
            options(nostack)
        );
    }
    (left == 0).then_some(words.result)
}

#[cfg(test)]
mod tests {
    use super::super::value;
    use super::*;
    use RealStep::*;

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
        /// Raw bits for `step`: often short, near a tie, zero, or at the ends of the range.
        fn operand(&mut self, step: RealStep) -> u64 {
            let pick = self.next();
            match step {
                LoadDouble => match self.below(12) {
                    0 => pick,
                    1 => (pick >> 63) << 63,
                    2 => f64::INFINITY.to_bits(),
                    3 => pick & !(0x7FF << 52),
                    4 | 5 => ((self.below(200) as f64 - 100.0) / 4.0).to_bits(),
                    _ => (pick & !(0x7FF << 52)) | ((1000 + self.below(50)) << 52),
                },
                LoadSingle => match self.below(8) {
                    0 => pick & 0xFFFF_FFFF,
                    _ => ((pick as i32) as f32 / 1000.0).to_bits().into(),
                },
                LoadLong => i64::from(pick as i32 >> self.below(32)) as u64,
                _ => (pick as i64 >> self.below(64)) as u64,
            }
        }
        /// A well formed list of steps with its operands.
        fn expression(&mut self) -> (Vec<RealStep>, Vec<u64>) {
            let (mut steps, mut operands, mut held) = (Vec::new(), Vec::new(), 0);
            let wanted = 1 + self.below(16) as usize;
            while operands.len() < wanted || held > 1 {
                let load = operands.len() < wanted && held < 8;
                if load && (held < 2 || self.below(2) == 0) {
                    let step = RealStep::ALL[self.below(5) as usize];
                    operands.push(self.operand(step));
                    steps.push(step);
                    held += 1;
                } else {
                    steps.push([Add, Sub, Mul, Div][self.below(4) as usize]);
                    held -= 1;
                }
                if self.below(5) == 0 {
                    steps.push([Neg, Abs, Int, Fix, ToDouble, ToSingle][self.below(6) as usize]);
                }
            }
            (steps, operands)
        }
    }

    fn control() -> u16 {
        let mut word = 0u16;
        // SAFETY: stores the control word in a live local.
        unsafe { asm!("fnstcw word ptr [{}]", in(reg) &raw mut word, options(nostack)) };
        word
    }

    fn set_control(word: u16) {
        // SAFETY: sets the control word of this test's thread; no flag is pending.
        unsafe { asm!("fnclex", "fldcw word ptr [{}]", in(reg) &raw const word, options(nostack)) };
    }

    fn compare(seed: u64, count: usize) {
        let mut rng = Rng(seed);
        let mut given = 0;
        for _ in 0..count {
            let (steps, operands) = rng.expression();
            let expected = value(&steps, &operands);
            let (double, wide) = (double(&steps, &operands), wide(&steps, &operands));
            let (expected, raised) = expected.map_err(|e| e.code).expect("not too complex");
            let quiet = raised == super::super::Raised::default();
            assert_eq!(wide.is_some(), quiet, "{steps:?} {operands:x?} {raised:?}");
            let past = expected.is_finite() && !expected.to_f64().is_finite();
            assert_eq!(double.is_some(), quiet && !past, "{steps:?} {operands:x?}");
            let (Some(double), Some(wide)) = (double, wide) else {
                continue;
            };
            given += 1;
            if expected.is_nan() {
                assert!(double.is_nan() && wide.is_nan(), "{steps:?} {operands:x?}");
            } else {
                assert_eq!(wide, expected, "{steps:?} {operands:x?}");
                let expected = expected.to_f64();
                assert_eq!(double.to_bits(), expected.to_bits(), "{steps:?}");
            }
        }
        assert!(given > count / 2);
    }

    #[test]
    fn the_registers_give_what_extended_gives() {
        compare(0x9E37_79B9_7F4A_7C15, 300_000);
    }

    #[test]
    fn the_control_word_of_the_thread_is_kept() {
        let before = control();
        // Windows starts a thread with 53 bits; some hosts let exceptions through.
        for word in [0x027F, 0x0272, 0x0F7F] {
            set_control(word);
            compare(u64::from(word), 20_000);
            assert_eq!(double(&[LoadDouble, Sgn], &[0]), None);
            let after = control();
            // A flag still pending would raise here on a thread that lets it through.
            // SAFETY: loads and drops a constant.
            unsafe { asm!("fldz", "fstp st(0)", "fwait", options(nostack)) };
            set_control(before);
            assert_eq!(after, word);
        }
    }

    #[test]
    fn a_list_that_is_not_well_formed_is_refused() {
        let one = 1f64.to_bits();
        let load = LoadDouble;
        for (steps, operands) in [
            (vec![], 0),
            (vec![load], 0),
            (vec![load, load], 2),
            (vec![load, Add], 1),
            (vec![Neg], 0),
            (vec![load, TooComplex], 1),
            (vec![load, load, load, Mul], 2),
            (vec![load; 9], 9),
        ] {
            assert_eq!(double(&steps, &vec![one; operands]), None, "{steps:?}");
        }
        assert_eq!(double(&[load, load, Add], &[one; 2]), Some(2.0));
    }
}
