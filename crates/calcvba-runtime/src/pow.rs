// The kernels and tables are adapted from Arm Optimized Routines, commit
// a90ee072f3c40d073bd6e6969771db165be01272 (math/scalar/ha/pow.c, pow_log_data.c and
// exp_data.c, in their 256-entry, wide-polynomial configuration without fused multiply-add).
// https://github.com/ARM-software/optimized-routines
//
// MIT License
//
// Copyright (c) 2018-2026, Arm Limited.
//
//

//! `^` of two Doubles.

const ONE: u64 = 1.0_f64.to_bits();
const SIGN: u64 = 1 << 63;
const EXPONENT_FIELD: u64 = 0x7ff;

/// `base ^ exponent` as Excel VBA computes it, the same on every host: all 4,173 of the runtime
/// atlas's `^` answers (pow-shape, pow-tie-shape and the rest). The C library's `pow` is an ulp
/// from Excel on some of them on Linux and, with MinGW, on Windows.
pub fn pow(base: f64, exponent: f64) -> f64 {
    let (x, y) = (base, exponent);
    let mut ix = x.to_bits();
    let iy = y.to_bits();
    let mut negative = false;
    let exponent_of = |bits: u64| bits >> 52 & EXPONENT_FIELD;
    // |y| is from 2^-65 up to 2^63.
    let ordinary_y = (0x3be..0x43e).contains(&exponent_of(iy));
    if !(1..EXPONENT_FIELD).contains(&(ix >> 52)) || !ordinary_y {
        if is_zero_inf_nan(iy) {
            return pow_of_special_exponent(x, y);
        }
        if is_zero_inf_nan(ix) {
            let mut square = x * x;
            if x.is_sign_negative() && integer_kind(iy) == IntegerKind::Odd {
                square = -square;
            }
            return if y < 0.0 { 1.0 / square } else { square };
        }
        if x < 0.0 {
            match integer_kind(iy) {
                IntegerKind::No => return f64::NAN,
                IntegerKind::Odd => negative = true,
                IntegerKind::Even => {}
            }
            ix &= !SIGN;
        }
        if !ordinary_y {
            return if ix == ONE {
                1.0
            } else if exponent_of(iy) < 0x3be {
                // y * log(x) is tiny.
                if ix > ONE { 1.0 + y } else { 1.0 - y }
            } else if (ix > ONE) == (y > 0.0) {
                f64::INFINITY
            } else {
                0.0
            };
        }
        if ix >> 52 == 0 {
            // A subnormal x: normalize it, so its exponent becomes negative.
            let scaled = (x * f64::from_bits(0x4330_0000_0000_0000)).to_bits() & !SIGN;
            ix = scaled.wrapping_sub(52 << 52);
        }
    }

    let (hi, lo) = log(ix);
    let y_hi = f64::from_bits(iy & u64::MAX << 27);
    let y_lo = y - y_hi;
    let log_hi = f64::from_bits(hi.to_bits() & u64::MAX << 27);
    let log_lo = hi - log_hi + lo;
    exp(y_hi * log_hi, y_lo * log_hi + y * log_lo, negative)
}

/// `x ^ y` where `y` is zero, an infinity or a NaN.
fn pow_of_special_exponent(x: f64, y: f64) -> f64 {
    let is_signalling = |v: f64| v.is_nan() && v.to_bits() & 1 << 51 == 0;
    if y == 0.0 {
        return if is_signalling(x) { x + y } else { 1.0 };
    }
    if x == 1.0 {
        return if is_signalling(y) { x + y } else { 1.0 };
    }
    if x.is_nan() || y.is_nan() {
        return x + y;
    }
    if x == -1.0 {
        return 1.0;
    }
    if (x.abs() < 1.0) == (y > 0.0) {
        0.0
    } else {
        f64::INFINITY
    }
}

fn is_zero_inf_nan(bits: u64) -> bool {
    let magnitude = bits & !SIGN;
    magnitude == 0 || magnitude >= f64::INFINITY.to_bits()
}

#[derive(PartialEq, Eq)]
enum IntegerKind {
    No,
    Odd,
    Even,
}

/// What integer the bits of a nonzero finite Double are.
fn integer_kind(bits: u64) -> IntegerKind {
    let exponent = bits >> 52 & EXPONENT_FIELD;
    if exponent < 0x3ff {
        return IntegerKind::No;
    }
    if exponent > 0x3ff + 52 {
        return IntegerKind::Even;
    }
    let unit = 1 << (0x3ff + 52 - exponent);
    if bits & (unit - 1) != 0 {
        IntegerKind::No
    } else if bits & unit != 0 {
        IntegerKind::Odd
    } else {
        IntegerKind::Even
    }
}

/// `log(x)` as a rounded result and about 15 more bits, `ix` being the bits of a positive x
/// (a subnormal one's exponent carried into the sign bit).
fn log(ix: u64) -> (f64, f64) {
    const OFFSET: u64 = 0x3fe6_9555_0000_0000;
    const LN2_HI: f64 = f64::from_bits(0x3fe6_2e42_fefa_3800);
    const LN2_LO: f64 = f64::from_bits(0x3d2e_f357_93c7_6730);
    const A: [f64; 7] = [
        f64::from_bits(0xbfe0_0000_0000_0000),
        f64::from_bits(0xbfe5_5555_5555_5560),
        f64::from_bits(0x3fe0_0000_0000_0006),
        f64::from_bits(0x3fe9_9999_9959_554e),
        f64::from_bits(0xbfe5_5555_5529_a47a),
        f64::from_bits(0xbff2_495b_9b48_45e9),
        f64::from_bits(0x3ff0_002b_8b26_3fc3),
    ];

    // x = 2^k z, with z in [OFFSET, 2 * OFFSET), and c near the middle of z's 1/128th.
    let tmp = ix.wrapping_sub(OFFSET);
    let i = (tmp >> 45) as usize % LOG_TABLE.len();
    let k = (tmp as i64 >> 52) as f64;
    let iz = ix.wrapping_sub(tmp & 0xfff << 52);
    let z = f64::from_bits(iz);
    let (inv_c, log_c, log_c_tail) = LOG_TABLE[i];
    let [inv_c, log_c, log_c_tail] = [inv_c, log_c, log_c_tail].map(f64::from_bits);

    // log(x) = k ln2 + log(c) + log1p(z/c - 1); r = z/c - 1 is exact, as are r_hi and r_lo.
    let z_hi = f64::from_bits(iz.wrapping_add(1 << 31) & u64::MAX << 32);
    let z_lo = z - z_hi;
    let r_hi = z_hi * inv_c - 1.0;
    let r_lo = z_lo * inv_c;
    let r = r_hi + r_lo;
    let t1 = k * LN2_HI + log_c;
    let t2 = t1 + r;
    let lo1 = k * LN2_LO + log_c_tail;
    let lo2 = t1 - t2 + r;

    let ar = A[0] * r;
    let ar2 = r * ar;
    let ar3 = r * ar2;
    // k ln2 + log(c) + r + A[0] r^2
    let ar_hi = A[0] * r_hi;
    let ar_hi2 = r_hi * ar_hi;
    let hi = t2 + ar_hi2;
    let lo3 = r_lo * (ar + ar_hi);
    let lo4 = t2 - hi + ar_hi2;
    let p = ar3 * (A[1] + r * A[2] + ar2 * (A[3] + r * A[4] + ar2 * (A[5] + r * A[6])));
    let lo = lo1 + lo2 + lo3 + lo4 + p;
    let rounded = hi + lo;
    (rounded, hi - rounded + lo)
}

/// `exp(x + x_tail)`, negated if `negative`.
fn exp(x: f64, x_tail: f64, negative: bool) -> f64 {
    const TABLE_BITS: u32 = 8;
    const SIGN_BIAS: u64 = 0x800 << TABLE_BITS;
    const SHIFT: f64 = 6_755_399_441_055_744.0;
    const INV_LN2_N: f64 = f64::from_bits(0x4077_1547_652b_82fe);
    const NEG_LN2_HI_N: f64 = f64::from_bits(0xbf66_2e42_fefc_0000);
    const NEG_LN2_LO_N: f64 = f64::from_bits(0x3d2c_610c_a86c_3899);
    const C2: f64 = f64::from_bits(0x3fdf_ffff_ffff_fdbd);
    const C3: f64 = f64::from_bits(0x3fc5_5555_5555_543c);
    const C4: f64 = f64::from_bits(0x3fa5_5555_cf16_e1ed);
    const C5: f64 = f64::from_bits(0x3f81_1111_67a4_b553);

    let signed = |value: f64| if negative { -value } else { value };
    let magnitude = x.abs();
    if magnitude < f64::from_bits(0x3c90_0000_0000_0000) {
        return signed(1.0 + x);
    }
    if magnitude >= 1024.0 {
        return signed(if x < 0.0 { 0.0 } else { f64::INFINITY });
    }

    // exp(x) = 2^(k/256) exp(r), with 2^(k/256) about scale * (1 + tail).
    let shifted = INV_LN2_N * x + SHIFT;
    let ki = shifted.to_bits();
    let k = shifted - SHIFT;
    let r = x + k * NEG_LN2_HI_N + k * NEG_LN2_LO_N + x_tail;
    let (tail, scale) = EXP_TABLE[ki as usize % EXP_TABLE.len()];
    let biased = ki.wrapping_add(if negative { SIGN_BIAS } else { 0 });
    let scale = scale.wrapping_add(biased << (52 - TABLE_BITS));
    let r2 = r * r;
    let tmp = f64::from_bits(tail) + r + r2 * (C2 + r * C3) + r2 * r2 * (C4 + r * C5);
    if magnitude >= 512.0 {
        return scale_by_parts(tmp, scale, ki);
    }
    let scale = f64::from_bits(scale);
    scale + scale * tmp
}

/// `scale + scale * tmp` where the exponent in the bits of `scale` may have overflowed into
/// its sign, `ki` being the k of the argument reduction.
fn scale_by_parts(tmp: f64, scale: u64, ki: u64) -> f64 {
    if ki & 0x8000_0000 == 0 {
        // k > 0: the exponent may be up to 460 too large.
        let scale = f64::from_bits(scale.wrapping_sub(1009 << 52));
        return (scale + scale * tmp) * f64::from_bits((0x3ff + 1009) << 52);
    }
    // k < 0: take care in the subnormal range.
    let bits = scale.wrapping_add(1022 << 52);
    let scale = f64::from_bits(bits);
    let mut y = scale + scale * tmp;
    if y.abs() < 1.0 {
        // Round once, at the precision of the subnormal result.
        let one = 1.0_f64.copysign(y);
        let lo = scale - y + scale * tmp;
        let hi = one + y;
        let lo = one - hi + y + lo;
        y = (hi + lo) - one;
        if y == 0.0 {
            y = f64::from_bits(bits & SIGN);
        }
    }
    f64::MIN_POSITIVE * y
}

/// `1/c`, and `log(c)` in two parts.
const LOG_TABLE: [(u64, u64, u64); 128] = [
    (
        0x3ff6_a000_0000_0000,
        0xbfd6_2c82_f2b9_c800,
        0x3cfa_b424_2837_5680,
    ),
    (
        0x3ff6_8000_0000_0000,
        0xbfd5_d1bd_bf58_0800,
        0xbd1c_a508_d8e0_f720,
    ),
    (
        0x3ff6_6000_0000_0000,
        0xbfd5_7677_1745_5800,
        0xbd23_62a4_d5b6_506d,
    ),
    (
        0x3ff6_4000_0000_0000,
        0xbfd5_1aad_872d_f800,
        0xbce6_84e4_9eb0_67d5,
    ),
    (
        0x3ff6_2000_0000_0000,
        0xbfd4_be5f_9577_7800,
        0xbd04_1b69_9329_3ee0,
    ),
    (
        0x3ff6_0000_0000_0000,
        0xbfd4_618b_c21c_6000,
        0x3d13_d82f_484c_84cc,
    ),
    (
        0x3ff5_e000_0000_0000,
        0xbfd4_0430_8686_a800,
        0x3cdc_42f3_ed82_0b3a,
    ),
    (
        0x3ff5_c000_0000_0000,
        0xbfd3_a64c_5569_4800,
        0x3d20_b1c6_8651_9460,
    ),
    (
        0x3ff5_a000_0000_0000,
        0xbfd3_47dd_9a98_8000,
        0x3d25_594d_d4c5_8092,
    ),
    (
        0x3ff5_8000_0000_0000,
        0xbfd2_e8e2_bae1_2000,
        0x3d26_7b1e_99b7_2bd8,
    ),
    (
        0x3ff5_6000_0000_0000,
        0xbfd2_895a_13de_8800,
        0x3d15_ca14_b6cf_b03f,
    ),
    (
        0x3ff5_6000_0000_0000,
        0xbfd2_895a_13de_8800,
        0x3d15_ca14_b6cf_b03f,
    ),
    (
        0x3ff5_4000_0000_0000,
        0xbfd2_2941_fbcf_7800,
        0xbd16_5a24_2853_da76,
    ),
    (
        0x3ff5_2000_0000_0000,
        0xbfd1_c898_c169_9800,
        0xbd1f_afbc_68e7_5404,
    ),
    (
        0x3ff5_0000_0000_0000,
        0xbfd1_675c_abab_a800,
        0x3d1f_1fc6_3382_a8f0,
    ),
    (
        0x3ff4_e000_0000_0000,
        0xbfd1_058b_f9ae_4800,
        0xbd26_a8c4_fd05_5a66,
    ),
    (
        0x3ff4_c000_0000_0000,
        0xbfd0_a324_e273_9000,
        0xbd0c_6bee_7ef4_030e,
    ),
    (
        0x3ff4_a000_0000_0000,
        0xbfd0_4025_94b4_d000,
        0xbcf0_36b8_9ef4_2d7f,
    ),
    (
        0x3ff4_a000_0000_0000,
        0xbfd0_4025_94b4_d000,
        0xbcf0_36b8_9ef4_2d7f,
    ),
    (
        0x3ff4_8000_0000_0000,
        0xbfcf_b918_6d5e_4000,
        0x3d0d_572a_ab99_3c87,
    ),
    (
        0x3ff4_6000_0000_0000,
        0xbfce_f0ad_cbdc_6000,
        0x3d2b_26b7_9c86_af24,
    ),
    (
        0x3ff4_4000_0000_0000,
        0xbfce_2707_6e2a_f000,
        0xbd17_2f4f_543f_ff10,
    ),
    (
        0x3ff4_2000_0000_0000,
        0xbfcd_5c21_6b4f_c000,
        0x3d21_ba91_bbca_681b,
    ),
    (
        0x3ff4_0000_0000_0000,
        0xbfcc_8ff7_c79a_a000,
        0x3d27_794f_689f_8434,
    ),
    (
        0x3ff4_0000_0000_0000,
        0xbfcc_8ff7_c79a_a000,
        0x3d27_794f_689f_8434,
    ),
    (
        0x3ff3_e000_0000_0000,
        0xbfcb_c286_742d_9000,
        0x3d19_4eb0_318b_b78f,
    ),
    (
        0x3ff3_c000_0000_0000,
        0xbfca_f3c9_4e80_c000,
        0x3cba_4e63_3fcd_9066,
    ),
    (
        0x3ff3_a000_0000_0000,
        0xbfca_23bc_1fe2_b000,
        0xbd25_8c64_dc46_c1ea,
    ),
    (
        0x3ff3_a000_0000_0000,
        0xbfca_23bc_1fe2_b000,
        0xbd25_8c64_dc46_c1ea,
    ),
    (
        0x3ff3_8000_0000_0000,
        0xbfc9_525a_9cf4_5000,
        0xbd2a_d1d9_04c1_d4e3,
    ),
    (
        0x3ff3_6000_0000_0000,
        0xbfc8_7fa0_6520_d000,
        0x3d2b_bdbf_7fdb_fa09,
    ),
    (
        0x3ff3_4000_0000_0000,
        0xbfc7_ab89_0210_e000,
        0x3d2b_db90_7253_4a58,
    ),
    (
        0x3ff3_4000_0000_0000,
        0xbfc7_ab89_0210_e000,
        0x3d2b_db90_7253_4a58,
    ),
    (
        0x3ff3_2000_0000_0000,
        0xbfc6_d60f_e719_d000,
        0xbd10_e46a_a3b2_e266,
    ),
    (
        0x3ff3_0000_0000_0000,
        0xbfc5_ff30_70a7_9000,
        0xbd1e_9e43_9f10_5039,
    ),
    (
        0x3ff3_0000_0000_0000,
        0xbfc5_ff30_70a7_9000,
        0xbd1e_9e43_9f10_5039,
    ),
    (
        0x3ff2_e000_0000_0000,
        0xbfc5_26e5_e3a1_b000,
        0xbd20_de8b_9007_5b8f,
    ),
    (
        0x3ff2_c000_0000_0000,
        0xbfc4_4d2b_6ccb_8000,
        0x3d17_0cc1_6135_783c,
    ),
    (
        0x3ff2_c000_0000_0000,
        0xbfc4_4d2b_6ccb_8000,
        0x3d17_0cc1_6135_783c,
    ),
    (
        0x3ff2_a000_0000_0000,
        0xbfc3_71fc_201e_9000,
        0x3cf1_7886_4d27_543a,
    ),
    (
        0x3ff2_8000_0000_0000,
        0xbfc2_9552_f81f_f000,
        0xbd24_8d30_1771_c408,
    ),
    (
        0x3ff2_6000_0000_0000,
        0xbfc1_b72a_d52f_6000,
        0xbd2e_80a4_1811_a396,
    ),
    (
        0x3ff2_6000_0000_0000,
        0xbfc1_b72a_d52f_6000,
        0xbd2e_80a4_1811_a396,
    ),
    (
        0x3ff2_4000_0000_0000,
        0xbfc0_d77e_7cd0_9000,
        0x3d0a_6996_88e8_5bf4,
    ),
    (
        0x3ff2_4000_0000_0000,
        0xbfc0_d77e_7cd0_9000,
        0x3d0a_6996_88e8_5bf4,
    ),
    (
        0x3ff2_2000_0000_0000,
        0xbfbf_ec91_31db_e000,
        0xbd25_7554_5ca3_33f2,
    ),
    (
        0x3ff2_0000_0000_0000,
        0xbfbe_2707_6e2b_0000,
        0x3d2a_342c_2af0_003c,
    ),
    (
        0x3ff2_0000_0000_0000,
        0xbfbe_2707_6e2b_0000,
        0x3d2a_342c_2af0_003c,
    ),
    (
        0x3ff1_e000_0000_0000,
        0xbfbc_5e54_8f5b_c000,
        0xbd1d_0c57_585f_be06,
    ),
    (
        0x3ff1_c000_0000_0000,
        0xbfba_926d_3a4a_e000,
        0x3d25_3935_e85b_aac8,
    ),
    (
        0x3ff1_c000_0000_0000,
        0xbfba_926d_3a4a_e000,
        0x3d25_3935_e85b_aac8,
    ),
    (
        0x3ff1_a000_0000_0000,
        0xbfb8_c345_d631_a000,
        0x3d13_7c29_4d2f_5668,
    ),
    (
        0x3ff1_a000_0000_0000,
        0xbfb8_c345_d631_a000,
        0x3d13_7c29_4d2f_5668,
    ),
    (
        0x3ff1_8000_0000_0000,
        0xbfb6_f0d2_8ae5_6000,
        0xbd26_9737_c933_73da,
    ),
    (
        0x3ff1_6000_0000_0000,
        0xbfb5_1b07_3f06_2000,
        0x3d1f_025b_61c6_5e57,
    ),
    (
        0x3ff1_6000_0000_0000,
        0xbfb5_1b07_3f06_2000,
        0x3d1f_025b_61c6_5e57,
    ),
    (
        0x3ff1_4000_0000_0000,
        0xbfb3_41d7_961b_e000,
        0x3d2c_5eda_ccf9_13df,
    ),
    (
        0x3ff1_4000_0000_0000,
        0xbfb3_41d7_961b_e000,
        0x3d2c_5eda_ccf9_13df,
    ),
    (
        0x3ff1_2000_0000_0000,
        0xbfb1_6536_eea3_8000,
        0x3d14_7c5e_768f_a309,
    ),
    (
        0x3ff1_0000_0000_0000,
        0xbfaf_0a30_c011_8000,
        0x3d2d_599e_8336_8e91,
    ),
    (
        0x3ff1_0000_0000_0000,
        0xbfaf_0a30_c011_8000,
        0x3d2d_599e_8336_8e91,
    ),
    (
        0x3ff0_e000_0000_0000,
        0xbfab_42dd_7119_8000,
        0x3d1c_827a_e5d6_704c,
    ),
    (
        0x3ff0_e000_0000_0000,
        0xbfab_42dd_7119_8000,
        0x3d1c_827a_e5d6_704c,
    ),
    (
        0x3ff0_c000_0000_0000,
        0xbfa7_7458_f632_c000,
        0xbd2c_fc46_34f2_a1ee,
    ),
    (
        0x3ff0_c000_0000_0000,
        0xbfa7_7458_f632_c000,
        0xbd2c_fc46_34f2_a1ee,
    ),
    (
        0x3ff0_a000_0000_0000,
        0xbfa3_9e87_b9fe_c000,
        0x3cf5_02b7_f526_feaa,
    ),
    (
        0x3ff0_a000_0000_0000,
        0xbfa3_9e87_b9fe_c000,
        0x3cf5_02b7_f526_feaa,
    ),
    (
        0x3ff0_8000_0000_0000,
        0xbf9f_829b_0e78_0000,
        0xbd29_8026_7c7e_09e4,
    ),
    (
        0x3ff0_8000_0000_0000,
        0xbf9f_829b_0e78_0000,
        0xbd29_8026_7c7e_09e4,
    ),
    (
        0x3ff0_6000_0000_0000,
        0xbf97_b91b_07d5_8000,
        0xbd28_8d54_93fa_a639,
    ),
    (
        0x3ff0_4000_0000_0000,
        0xbf8f_c0a8_b0fc_0000,
        0xbcdf_1e7c_f6d3_a69c,
    ),
    (
        0x3ff0_4000_0000_0000,
        0xbf8f_c0a8_b0fc_0000,
        0xbcdf_1e7c_f6d3_a69c,
    ),
    (
        0x3ff0_2000_0000_0000,
        0xbf7f_e02a_6b10_0000,
        0xbd19_e23f_0dda_40e4,
    ),
    (
        0x3ff0_2000_0000_0000,
        0xbf7f_e02a_6b10_0000,
        0xbd19_e23f_0dda_40e4,
    ),
    (
        0x3ff0_0000_0000_0000,
        0x0000_0000_0000_0000,
        0x0000_0000_0000_0000,
    ),
    (
        0x3ff0_0000_0000_0000,
        0x0000_0000_0000_0000,
        0x0000_0000_0000_0000,
    ),
    (
        0x3fef_c000_0000_0000,
        0x3f80_1015_7589_0000,
        0xbd10_c76b_999d_2be8,
    ),
    (
        0x3fef_8000_0000_0000,
        0x3f90_2056_5893_8000,
        0xbd23_dc5b_06e2_f7d2,
    ),
    (
        0x3fef_4000_0000_0000,
        0x3f98_4925_28c9_0000,
        0xbd2a_a0ba_325a_0c34,
    ),
    (
        0x3fef_0000_0000_0000,
        0x3fa0_415d_89e7_4000,
        0x3d01_11c0_5cf1_d753,
    ),
    (
        0x3fee_c000_0000_0000,
        0x3fa4_66ae_d42e_0000,
        0xbd2c_1673_75bd_fd28,
    ),
    (
        0x3fee_8000_0000_0000,
        0x3fa8_94aa_149f_c000,
        0xbd19_7995_d05a_267d,
    ),
    (
        0x3fee_4000_0000_0000,
        0x3fac_cb73_cddd_c000,
        0xbd1a_68f2_47d8_2807,
    ),
    (
        0x3fee_2000_0000_0000,
        0x3fae_ea31_c006_c000,
        0xbd0e_113e_4fc9_3b7b,
    ),
    (
        0x3fed_e000_0000_0000,
        0x3fb1_973b_d146_6000,
        0xbd25_325d_560d_9e9b,
    ),
    (
        0x3fed_a000_0000_0000,
        0x3fb3_bdf5_a7d1_e000,
        0x3d2c_c85e_a5db_4ed7,
    ),
    (
        0x3fed_6000_0000_0000,
        0x3fb5_e95a_4d97_a000,
        0xbd2c_6906_3c5d_1d1e,
    ),
    (
        0x3fed_4000_0000_0000,
        0x3fb7_00d3_0aea_c000,
        0x3cec_1e8d_a99d_ed32,
    ),
    (
        0x3fed_0000_0000_0000,
        0x3fb9_335e_5d59_4000,
        0x3d23_115c_3abd_47da,
    ),
    (
        0x3fec_c000_0000_0000,
        0x3fbb_6ac8_8dad_6000,
        0xbd13_9080_2bf7_68e5,
    ),
    (
        0x3fec_a000_0000_0000,
        0x3fbc_8858_01bc_4000,
        0x3d26_46d1_c65a_acd3,
    ),
    (
        0x3fec_6000_0000_0000,
        0x3fbe_c739_830a_2000,
        0xbd2d_c068_afe6_45e0,
    ),
    (
        0x3fec_4000_0000_0000,
        0x3fbf_e891_39db_e000,
        0xbd25_34d6_4fa1_0afd,
    ),
    (
        0x3fec_0000_0000_0000,
        0x3fc1_178e_8227_e000,
        0x3d21_ef78_ce2d_07f2,
    ),
    (
        0x3feb_e000_0000_0000,
        0x3fc1_aa2b_7e23_f000,
        0x3d2c_a78e_4438_9934,
    ),
    (
        0x3feb_a000_0000_0000,
        0x3fc2_d161_0c86_8000,
        0x3d03_9d6c_cb81_b4a1,
    ),
    (
        0x3feb_8000_0000_0000,
        0x3fc3_65fc_b015_9000,
        0x3cc6_2fa8_234b_7289,
    ),
    (
        0x3feb_4000_0000_0000,
        0x3fc4_913d_8333_b000,
        0x3d25_8379_54fd_b678,
    ),
    (
        0x3feb_2000_0000_0000,
        0x3fc5_27e5_e4a1_b000,
        0x3d26_33e8_e569_7dc7,
    ),
    (
        0x3fea_e000_0000_0000,
        0x3fc6_574e_be8c_1000,
        0x3d19_cf8b_2c3c_2e78,
    ),
    (
        0x3fea_c000_0000_0000,
        0x3fc6_f012_8b75_7000,
        0xbd25_118d_e59c_21e1,
    ),
    (
        0x3fea_a000_0000_0000,
        0x3fc7_898d_8544_5000,
        0xbd1c_6610_7091_4305,
    ),
    (
        0x3fea_6000_0000_0000,
        0x3fc8_beaf_eb39_0000,
        0xbd07_3d54_aae9_2cd1,
    ),
    (
        0x3fea_4000_0000_0000,
        0x3fc9_5a5a_dcf7_0000,
        0x3d07_f228_58a0_ff6f,
    ),
    (
        0x3fea_0000_0000_0000,
        0x3fca_93ed_3c8a_e000,
        0xbd28_7243_5056_2169,
    ),
    (
        0x3fe9_e000_0000_0000,
        0x3fcb_31d8_575b_d000,
        0xbd0c_358d_4eac_e1aa,
    ),
    (
        0x3fe9_c000_0000_0000,
        0x3fcb_d087_383b_e000,
        0xbd2d_4bc4_5954_12b6,
    ),
    (
        0x3fe9_a000_0000_0000,
        0x3fcc_6ffb_c6f0_1000,
        0xbcf1_ec72_c596_2bd2,
    ),
    (
        0x3fe9_6000_0000_0000,
        0x3fcd_b13d_b0d4_9000,
        0xbd2a_ff2a_f715_b035,
    ),
    (
        0x3fe9_4000_0000_0000,
        0x3fce_530e_ffe7_1000,
        0x3cc2_1227_6041_f430,
    ),
    (
        0x3fe9_2000_0000_0000,
        0x3fce_f5ad_e4dd_0000,
        0xbcca_2115_65bb_8e11,
    ),
    (
        0x3fe9_0000_0000_0000,
        0x3fcf_991c_6cb3_b000,
        0x3d1b_cbec_ca0c_df30,
    ),
    (
        0x3fe8_c000_0000_0000,
        0x3fd0_7138_604d_5800,
        0x3cf8_9cdb_16ed_4e91,
    ),
    (
        0x3fe8_a000_0000_0000,
        0x3fd0_c42d_6761_6000,
        0x3d27_188b_163c_eae9,
    ),
    (
        0x3fe8_8000_0000_0000,
        0x3fd1_178e_8227_e800,
        0xbd2c_210e_63a5_f01c,
    ),
    (
        0x3fe8_6000_0000_0000,
        0x3fd1_6b5c_cbac_f800,
        0x3d2b_9acd_f7a5_1681,
    ),
    (
        0x3fe8_4000_0000_0000,
        0x3fd1_bf99_635a_6800,
        0x3d2c_a6ed_5147_bdb7,
    ),
    (
        0x3fe8_2000_0000_0000,
        0x3fd2_1445_6d0e_b800,
        0x3d0a_87de_ba46_baea,
    ),
    (
        0x3fe7_e000_0000_0000,
        0x3fd2_bef0_7cdc_9000,
        0x3d2a_9cfa_4a50_04f4,
    ),
    (
        0x3fe7_c000_0000_0000,
        0x3fd3_14f1_e1d3_6000,
        0xbd28_e27a_d321_3cb8,
    ),
    (
        0x3fe7_a000_0000_0000,
        0x3fd3_6b67_76be_1000,
        0x3d11_6ecd_b0f1_77c8,
    ),
    (
        0x3fe7_8000_0000_0000,
        0x3fd3_c252_7733_3000,
        0x3d18_3b54_b606_bd5c,
    ),
    (
        0x3fe7_6000_0000_0000,
        0x3fd4_19b4_23d5_e800,
        0x3d08_e436_ec90_e09d,
    ),
    (
        0x3fe7_4000_0000_0000,
        0x3fd4_718d_c271_c800,
        0xbd2f_27ce_0967_d675,
    ),
    (
        0x3fe7_2000_0000_0000,
        0x3fd4_c9e0_9e17_3000,
        0xbd2e_2089_1b0a_d8a4,
    ),
    (
        0x3fe7_0000_0000_0000,
        0x3fd5_22ae_0738_a000,
        0x3d2e_be70_8164_c759,
    ),
    (
        0x3fe6_e000_0000_0000,
        0x3fd5_7bf7_53c8_d000,
        0x3d1f_aded_ee5d_40ef,
    ),
    (
        0x3fe6_c000_0000_0000,
        0x3fd5_d5bd_df59_6000,
        0xbd0a_0b2a_08a4_65dc,
    ),
];

/// `2^(j/256)`: the part of it below its rounded value, relative to it, and the bits of the
/// rounded value less `j << 44`.
const EXP_TABLE: [(u64, u64); 256] = [
    (0x0000_0000_0000_0000, 0x3ff0_0000_0000_0000),
    (0xbc84_e82f_c618_51ac, 0x3fef_fb1a_fa5a_bcbf),
    (0x3c9b_3b4f_1a88_bf6e, 0x3fef_f63d_a9fb_3335),
    (0xbc82_985d_d852_1d32, 0x3fef_f168_143b_0281),
    (0xbc71_6013_9cd8_dc5d, 0x3fef_ec9a_3e77_8061),
    (0x3c65_1e61_7061_bfbd, 0x3fef_e7d4_2e11_bbcc),
    (0xbc90_5e7a_1087_66d1, 0x3fef_e315_e86e_7f85),
    (0x3c84_5fad_437f_a426, 0x3fef_de5f_72f6_54b1),
    (0x3c8c_d252_3567_f613, 0x3fef_d9b0_d315_8574),
    (0xbc95_4529_642b_232f, 0x3fef_d50a_0e3c_1f89),
    (0xbc8b_ce80_23f9_8efa, 0x3fef_d06b_29dd_f6de),
    (0x3c82_9370_8ef5_c32e, 0x3fef_cbd4_2b72_a836),
    (0x3c60_f74e_61e6_c861, 0x3fef_c745_1875_9bc8),
    (0xbc95_b928_0905_b2a4, 0x3fef_c2bd_f666_07e0),
    (0x3c90_a3e4_5b33_d399, 0x3fef_be3e_cac6_f383),
    (0x3c84_f31f_32c4_b7e7, 0x3fef_b9c7_9b1f_3919),
    (0x3c97_9aa6_5d83_7b6d, 0x3fef_b558_6cf9_890f),
    (0x3c94_07fb_30d0_6420, 0x3fef_b0f1_45e4_6c85),
    (0x3c8e_b51a_92fd_effc, 0x3fef_ac92_2b72_47f7),
    (0xbc9a_5d04_b3b9_911b, 0x3fef_a83b_2339_5dec),
    (0x3c3e_be3d_702f_9cd1, 0x3fef_a3ec_32d3_d1a2),
    (0xbc93_7a01_f073_9546, 0x3fef_9fa5_5fdf_a9c5),
    (0xbc6a_0334_8990_6e0b, 0x3fef_9b66_affe_d31b),
    (0x3c8b_8268_b04e_f0a5, 0x3fef_9730_28d7_233e),
    (0xbc95_5652_2a2f_bd0e, 0x3fef_9301_d012_5b51),
    (0xbc9a_c46e_44a2_ebcc, 0x3fef_8edb_ab5e_2ab6),
    (0xbc50_80ef_8c4e_ea55, 0x3fef_8abd_c06c_31cc),
    (0xbc65_704e_90c9_f860, 0x3fef_86a8_14f2_04ab),
    (0xbc91_c923_b9d5_f416, 0x3fef_829a_aea9_2de0),
    (0xbc89_7cea_57e4_6280, 0x3fef_7e95_934f_312e),
    (0x3c80_d3e3_e95c_55af, 0x3fef_7a98_c8a5_8e51),
    (0x3c56_f014_29e2_b9d2, 0x3fef_76a4_5471_c3c2),
    (0xbc80_1b15_eaa5_9348, 0x3fef_72b8_3c7d_517b),
    (0x3c6e_653b_2459_034b, 0x3fef_6ed4_8695_bbc0),
    (0xbc8f_1ff0_55de_323d, 0x3fef_6af9_388c_8dea),
    (0x3c92_cc7e_a345_b7dc, 0x3fef_6726_5837_5d2f),
    (0x3c8b_898c_3f13_53bf, 0x3fef_635b_eb6f_cb75),
    (0x3c95_7bfb_2876_ea9e, 0x3fef_5f99_f813_8a1c),
    (0xbc96_d99c_7611_eb26, 0x3fef_5be0_8404_5cd4),
    (0x3c8c_dc18_73af_2155, 0x3fef_582f_9528_1c6b),
    (0x3c9a_ecf7_3e3a_2f60, 0x3fef_5487_3168_b9aa),
    (0xbc94_9368_4653_a131, 0x3fef_50e7_5eb4_4027),
    (0xbc8f_e782_cb86_389d, 0x3fef_4d50_22fc_d91d),
    (0xbc98_e289_9077_520a, 0x3fef_49c1_8438_ce4d),
    (0x3c8a_6f41_44a6_c38d, 0x3fef_463b_8862_8cd6),
    (0x3c91_20fc_d4f5_9273, 0x3fef_42be_3578_a819),
    (0x3c80_7a05_b0e4_047d, 0x3fef_3f49_917d_dc96),
    (0x3c89_b788_c188_c9b8, 0x3fef_3bdd_a279_12d1),
    (0x3c96_8efd_e3a8_a894, 0x3fef_387a_6e75_6238),
    (0x3c87_7afb_ca90_ef84, 0x3fef_351f_fb82_140a),
    (0x3c87_5e18_f274_487d, 0x3fef_31ce_4fb2_a63f),
    (0x3c91_512f_0828_76ee, 0x3fef_2e85_711e_ce75),
    (0x3c80_472b_981f_e7f2, 0x3fef_2b45_65e2_7cdd),
    (0x3c9a_02f0_c7d7_5ec6, 0x3fef_280e_341d_df29),
    (0xbc96_b87b_3f71_085e, 0x3fef_24df_e1f5_6381),
    (0xbc80_3297_e782_60bf, 0x3fef_21ba_7591_bb70),
    (0x3c82_f7e1_6d09_ab31, 0x3fef_1e9d_f51f_dee1),
    (0xbc95_b77e_5ccd_9fbf, 0x3fef_1b8a_66d1_0f13),
    (0xbc3d_219b_1a6f_bffa, 0x3fef_187f_d0da_d990),
    (0xbc91_e75c_40b4_251e, 0x3fef_157e_3977_1b2f),
    (0x3c8b_3782_720c_0ab4, 0x3fef_1285_a6e4_030b),
    (0x3c98_a911_f1f7_785a, 0x3fef_0f96_1f64_1589),
    (0x3c6e_1492_89ce_cb8f, 0x3fef_0caf_a93e_2f56),
    (0xbc61_e7c9_98db_7dbb, 0x3fef_09d2_4abd_886b),
    (0x3c83_4d75_4db0_abb6, 0x3fef_06fe_0a31_b715),
    (0x3c85_425c_11fa_adf4, 0x3fef_0432_edee_b2fd),
    (0x3c86_4201_e2ac_744c, 0x3fef_0170_fc4c_d831),
    (0xbc97_9517_a03e_2847, 0x3fee_feb8_3ba8_ea32),
    (0x3c8f_dd39_5dd3_f84a, 0x3fee_fc08_b264_16ff),
    (0xbc80_0e2a_46da_4bee, 0x3fee_f962_66e3_fa2d),
    (0xbc86_a380_3b8e_5b04, 0x3fee_f6c5_5f92_9ff1),
    (0xbc87_4308_0397_2b34, 0x3fee_f431_a2de_883b),
    (0xbc92_4aed_cc4b_5068, 0x3fee_f1a7_373a_a9cb),
    (0xbc95_4de3_0ae0_2d94, 0x3fee_ef26_231e_754a),
    (0xbc99_07f8_1b51_2d8e, 0x3fee_ecae_6d05_d866),
    (0xbc94_f248_7e1c_03ec, 0x3fee_ea40_1b71_40ef),
    (0xbc71_d1e8_3e94_36d2, 0x3fee_e7db_34e5_9ff7),
    (0x3c91_4a54_32fc_b2f4, 0x3fee_e57f_bfec_6cf4),
    (0xbc99_1919_b3ce_1b15, 0x3fee_e32d_c313_a8e5),
    (0x3c79_c3bb_a556_2a2f, 0x3fee_e0e5_44ed_e173),
    (0x3c85_9f48_a72a_4c6d, 0x3fee_dea6_4c12_3422),
    (0xbc85_a716_12e2_1658, 0x3fee_dc70_df1c_5175),
    (0xbc93_1260_7a28_698a, 0x3fee_da45_04ac_801c),
    (0x3c86_421f_6f1d_24d6, 0x3fee_d822_c367_a024),
    (0xbc58_a78f_4817_895b, 0x3fee_d60a_21f7_2e2a),
    (0xbc93_48a6_815f_ce65, 0x3fee_d3fb_2709_468a),
    (0xbc7c_2c9b_6749_9a1b, 0x3fee_d1f5_d950_a897),
    (0x3c83_5c43_984d_9871, 0x3fee_cffa_3f84_b9d4),
    (0x3c43_63ed_60c2_ac11, 0x3fee_ce08_6061_892d),
    (0xbc63_2afc_8d94_73a0, 0x3fee_cc20_42a7_d232),
    (0x3c96_6609_3b06_64ef, 0x3fee_ca41_ed1d_0057),
    (0xbc95_fc5e_44de_020e, 0x3fee_c86d_668b_3237),
    (0x3c6e_cce1_daa1_0379, 0x3fee_c6a2_b5c1_3cd0),
    (0xbc7e_a014_8327_c42f, 0x3fee_c4e1_e192_aed2),
    (0x3c93_ff8e_3f0f_1230, 0x3fee_c32a_f0d7_d3de),
    (0xbc7a_843a_d1a8_8022, 0x3fee_c17d_ea6d_b7d7),
    (0x3c76_90ce_bb7a_afb0, 0x3fee_bfda_d536_2a27),
    (0x3c89_2ca3_bf14_4e63, 0x3fee_be41_b817_c114),
    (0x3c93_1dbd_eb54_e077, 0x3fee_bcb2_99fd_dd0d),
    (0xbc90_2c99_b04a_a8b0, 0x3fee_bb2d_81d8_abff),
    (0xbc8f_9434_0071_a38e, 0x3fee_b9b2_769d_2ca7),
    (0x3c73_e34f_67e6_7118, 0x3fee_b841_7f45_31ee),
    (0xbc87_decc_dc93_a349, 0x3fee_b6da_a2cf_6642),
    (0xbc75_a3b1_197b_a0f0, 0x3fee_b57d_e83f_4eef),
    (0xbc78_dec6_bd0f_385f, 0x3fee_b42b_569d_4f82),
    (0x3c81_bd28_8807_5068, 0x3fee_b2e2_f4f6_ad27),
    (0xbc86_1246_ec7b_5cf6, 0x3fee_b1a4_ca5d_920f),
    (0xbc89_6be8_ae89_ef8f, 0x3fee_b070_dde9_10d2),
    (0x3c93_3505_18fd_d78e, 0x3fee_af47_36b5_27da),
    (0xbc88_e6ac_9034_8602, 0x3fee_ae27_dbe2_c4cf),
    (0x3c7b_98b7_2f8a_9b05, 0x3fee_ad12_d497_c7fd),
    (0xbc91_af7f_1365_c3ac, 0x3fee_ac08_27ff_07cc),
    (0x3c90_63e1_e21c_5409, 0x3fee_ab07_dd48_5429),
    (0xbc94_3a35_40d1_898a, 0x3fee_aa11_fba8_7a03),
    (0x3c34_c785_5019_c6ea, 0x3fee_a926_8a59_46b7),
    (0xbc95_1f58_ddaa_8090, 0x3fee_a845_9099_8b93),
    (0x3c94_32e6_2b64_c035, 0x3fee_a76f_15ad_2148),
    (0xbc82_e164_8e50_a17c, 0x3fee_a6a3_20dc_eb71),
    (0xbc8c_e44a_6199_769f, 0x3fee_a5e1_b976_dc09),
    (0x3c95_f30e_da98_a575, 0x3fee_a52a_e6cd_f6f4),
    (0xbc8c_33c5_3bef_4da8, 0x3fee_a47e_b03a_5585),
    (0x3c91_7ecd_a8a7_2159, 0x3fee_a3dd_1d19_29fd),
    (0xbc84_5378_892b_e9ae, 0x3fee_a346_34cc_c320),
    (0xbc93_45f3_cee1_ae6e, 0x3fee_a2b9_febc_8fb7),
    (0xbc93_cedd_7856_5858, 0x3fee_a238_8255_2225),
    (0xbc85_c33f_df91_0406, 0x3fee_a1c1_c708_33f6),
    (0x3c57_10aa_807e_1964, 0x3fee_a155_d44c_a973),
    (0x3c81_079a_b578_9604, 0x3fee_a0f4_b19e_9538),
    (0xbc93_b3ef_bf5e_2228, 0x3fee_a09e_667f_3bcd),
    (0x3c72_7df1_61cd_7778, 0x3fee_a052_fa75_173e),
    (0xbc6a_12ad_8734_b982, 0x3fee_a012_750b_dabf),
    (0x3c93_f992_4a05_b767, 0x3fee_9fdc_ddd4_7645),
    (0xbc63_67ef_b86d_a9ee, 0x3fee_9fb2_3c65_1a2f),
    (0xbc87_5579_39a8_b5ef, 0x3fee_9f92_9859_3ae5),
    (0xbc80_dc3d_54e0_8851, 0x3fee_9f7d_f951_9484),
    (0x3c51_ed2f_56fa_9d1a, 0x3fee_9f74_66f4_2e87),
    (0xbc78_1f64_7e5a_3ecf, 0x3fee_9f75_e8ec_5f74),
    (0xbc88_e67a_9006_c909, 0x3fee_9f82_86ea_d08a),
    (0xbc86_ee4a_c08b_7db0, 0x3fee_9f9a_48a5_8174),
    (0x3c86_5975_6697_7ac8, 0x3fee_9fbd_35d7_cbfd),
    (0xbc86_1932_1e55_e68a, 0x3fee_9feb_5642_67c9),
    (0x3c92_c0b7_028a_5c3a, 0x3fee_a024_b1ab_6e09),
    (0x3c90_9ccb_5e09_d4d3, 0x3fee_a069_4fde_5d3f),
    (0x3c8a_30fa_f49c_c78c, 0x3fee_a0b9_38ac_1cf6),
    (0xbc7b_32dc_b94d_a51d, 0x3fee_a114_73eb_0187),
    (0xbc92_dad3_519d_7b5b, 0x3fee_a17b_0976_cfdb),
    (0x3c94_ecfd_5467_c06b, 0x3fee_a1ed_0130_c132),
    (0x3c87_d514_10fd_15c2, 0x3fee_a26a_62ff_86f0),
    (0x3c65_ebe1_abd6_6c55, 0x3fee_a2f3_36cf_4e62),
    (0xbc76_0a36_2996_9871, 0x3fee_a387_8491_c491),
    (0xbc88_a1c5_2fb3_cf42, 0x3fee_a427_543e_1a12),
    (0x3c8b_18c6_e3fd_ef5d, 0x3fee_a4d2_add1_06d9),
    (0xbc93_69b6_f13b_3734, 0x3fee_a589_994c_ce13),
    (0x3c90_ec1d_dcb1_390a, 0x3fee_a64c_1eb9_41f7),
    (0xbc80_5e84_3a19_ff1e, 0x3fee_a71a_4623_c7ad),
    (0xbc52_2cea_4f3a_fa1e, 0x3fee_a7f4_179f_5b21),
    (0xbc94_d450_d872_576e, 0x3fee_a8d9_9b44_92ed),
    (0x3c7c_8854_9b95_8471, 0x3fee_a9ca_d931_a436),
    (0x3c90_ad67_5b0e_8a00, 0x3fee_aac7_d98a_6699),
    (0x3c93_1143_962f_7877, 0x3fee_abd0_a478_580f),
    (0x3c8d_b72f_c1f0_eab4, 0x3fee_ace5_422a_a0db),
    (0x3c93_e9e9_6f11_2479, 0x3fee_ae05_bad6_1778),
    (0xbc65_b660_9cc5_e7ff, 0x3fee_af32_16b5_448c),
    (0xbc8d_ac42_a4a3_8df0, 0x3fee_b06a_5e08_66d9),
    (0x3c7b_f683_59f3_5f44, 0x3fee_b1ae_9915_7736),
    (0x3c8b_99dd_98b1_ed84, 0x3fee_b2fe_d028_2c8a),
    (0xbc93_091f_a71e_3d83, 0x3fee_b45b_0b91_ffc6),
    (0xbc78_85ad_50cb_b750, 0x3fee_b5c3_53aa_2fe2),
    (0xbc5d_a9b8_8b6c_1e29, 0x3fee_b737_b0cd_c5e5),
    (0xbc82_d5e8_5f3e_0301, 0x3fee_b8b8_2b5f_98e5),
    (0xbc6c_23f9_7c90_b959, 0x3fee_ba44_cbc8_520f),
    (0xbc51_6694_2899_6971, 0x3fee_bbdd_9a76_70b3),
    (0xbc92_4343_22f4_f9aa, 0x3fee_bd82_9fde_4e50),
    (0x3c71_f2b2_c1c4_c014, 0x3fee_bf33_e47a_22a2),
    (0xbc85_ca6c_d766_8e4b, 0x3fee_c0f1_70ca_07ba),
    (0xbc92_94f3_04f1_66b6, 0x3fee_c2bb_4d53_fe0d),
    (0x3c71_affc_2b91_ce27, 0x3fee_c491_82a3_f090),
    (0xbc8a_1e58_414c_07d3, 0x3fee_c674_194b_b8d5),
    (0x3c6d_d235_e10a_73bb, 0x3fee_c863_19e3_2323),
    (0xbc79_740b_58a2_0091, 0x3fee_ca5e_8d07_f29e),
    (0xbc87_c504_2262_2263, 0x3fee_cc66_7b5d_e565),
    (0x3c91_6583_0a2b_96c2, 0x3fee_ce7a_ed8e_b8bb),
    (0x3c8b_1c86_e3e2_31d5, 0x3fee_d09b_ec4a_2d33),
    (0xbc90_3d5c_be27_874b, 0x3fee_d2c9_8046_0ad8),
    (0xbc91_bbd1_d3bc_bb15, 0x3fee_d503_b23e_255d),
    (0x3c59_8617_8980_fce0, 0x3fee_d74a_8af4_6052),
    (0x3c90_cc31_9cee_31d2, 0x3fee_d99e_1330_b358),
    (0xbc89_4729_75b1_f2a5, 0x3fee_dbfe_53c1_2e59),
    (0x3c84_6984_6e73_5ab3, 0x3fee_de6b_5579_fdbf),
    (0x3c7d_8157_a34b_7e7f, 0x3fee_e0e5_2135_6eba),
    (0xbc82_dfcd_978e_9db4, 0x3fee_e36b_bfd3_f37a),
    (0x3c8c_8a4e_231e_bb7d, 0x3fee_e5ff_3a3c_2774),
    (0x3c8c_1a77_92cb_3387, 0x3fee_e89f_995a_d3ad),
    (0xbc88_8c8d_11a1_42e5, 0x3fee_eb4c_e622_f2ff),
    (0xbc90_7b8f_4ad1_d9fa, 0x3fee_ee07_298d_b666),
    (0x3c88_9c2e_a414_33c7, 0x3fee_f0ce_6c9a_8952),
    (0xbc55_c3d9_56dc_aeba, 0x3fee_f3a2_b84f_15fb),
    (0xbc72_74ae_dac8_ff80, 0x3fee_f684_15b7_49b1),
    (0xbc90_a40e_3da6_f640, 0x3fee_f972_8de5_593a),
    (0x3c85_c620_ce76_df06, 0x3fee_fc6e_29f1_c52a),
    (0xbc68_d6f4_38ad_9334, 0x3fee_ff76_f2fb_5e47),
    (0xbc8f_da52_e1b5_1e41, 0x3fef_028c_f227_49e4),
    (0xbc91_eee2_6b58_8a35, 0x3fef_05b0_30a1_064a),
    (0xbc32_141a_7b3e_2cd8, 0x3fef_08e0_b79a_6f1f),
    (0x3c74_ffd7_0a5f_ddcd, 0x3fef_0c1e_904b_c1d2),
    (0xbc30_2899_5075_54e5, 0x3fef_0f69_c3f3_a207),
    (0xbc91_bdfb_fa92_98ac, 0x3fef_12c2_5bd7_1e09),
    (0xbc80_dda2_d4c0_010c, 0x3fef_1628_6141_b33d),
    (0x3c73_6eae_30af_0cb3, 0x3fef_199b_dd85_529c),
    (0xbc8a_007d_aadf_8d68, 0x3fef_1d1c_d9fa_652c),
    (0x3c8e_e332_5c9f_fd94, 0x3fef_20ab_5fff_d07a),
    (0x3c83_6909_3911_81d3, 0x3fef_2447_78fa_fb22),
    (0x3c84_e08f_d109_59ac, 0x3fef_27f1_2e57_d14b),
    (0xbc81_1cd7_dbdf_9547, 0x3fef_2ba8_8988_c933),
    (0x3c63_cdaf_384e_1a67, 0x3fef_2f6d_9406_e7b5),
    (0xbc7a_c28b_7bef_6621, 0x3fef_3340_5751_c4db),
    (0x3c67_6b2c_6c92_1968, 0x3fef_3720_dcef_9069),
    (0xbc70_3058_7207_b9e1, 0x3fef_3b0f_2e6d_1675),
    (0xbc80_8a18_83cc_b5d2, 0x3fef_3f0b_555d_c3fa),
    (0xbc8c_c734_592a_f7fc, 0x3fef_4315_5b5b_ab74),
    (0xbc8f_ad5d_3fff_fa6f, 0x3fef_472d_4a07_897c),
    (0x3c87_752a_44f5_87e8, 0x3fef_4b53_2b08_c968),
    (0xbc90_0dae_3875_a949, 0x3fef_4f87_080d_89f2),
    (0x3c85_b66f_efee_f52e, 0x3fef_53c8_eaca_a1d6),
    (0x3c74_a385_a63d_07a7, 0x3fef_5818_dcfb_a487),
    (0x3c51_59d9_d908_a96e, 0x3fef_5c76_e862_e6d3),
    (0xbc82_919e_2040_220f, 0x3fef_60e3_16c9_8398),
    (0x3c8c_254d_1611_7a68, 0x3fef_655d_71ff_6075),
    (0x3c8e_5a50_d5c1_92ac, 0x3fef_69e6_03db_3285),
    (0xbc8d_8c32_9fbd_0e03, 0x3fef_6e7c_d63a_8315),
    (0x3c84_3a59_ac01_6b4b, 0x3fef_7321_f301_b460),
    (0xbc8e_a6e6_fbd5_f2a6, 0x3fef_77d5_641c_0658),
    (0xbc82_d521_07b4_3e1f, 0x3fef_7c97_337b_9b5f),
    (0xbc63_e8e3_eab2_cbb4, 0x3fef_8167_6b19_7d17),
    (0xbc89_2ab9_3b47_0dc9, 0x3fef_8646_14f5_a129),
    (0xbc8b_7966_cd0d_2cd9, 0x3fef_8b33_3b16_ee12),
    (0x3c74_b604_603a_88d3, 0x3fef_902e_e78b_3ff6),
    (0xbc77_6caa_4c2f_f1cf, 0x3fef_9539_2467_6d76),
    (0x3c83_c5ec_519d_7271, 0x3fef_9a51_fbc7_4c83),
    (0xbc81_d5fc_525d_9940, 0x3fef_9f79_77cd_b740),
    (0xbc8f_f712_8fd3_91f0, 0x3fef_a4af_a2a4_90da),
    (0x3c85_5cd8_aaea_3d21, 0x3fef_a9f4_867c_ca6e),
    (0xbc8d_ae98_e223_747d, 0x3fef_af48_2d8e_67f1),
    (0x3c82_6994_7c2b_ed4a, 0x3fef_b4aa_a218_8510),
    (0x3c8e_c3bc_41aa_2008, 0x3fef_ba1b_ee61_5a27),
    (0xbc83_b613_7e9a_fe9e, 0x3fef_bf9c_1cb6_412a),
    (0x3c84_2b94_c3a9_eb32, 0x3fef_c52b_376b_ba97),
    (0xbc69_fa74_878b_a7c7, 0x3fef_cac9_48dd_7274),
    (0x3c8a_64a9_31d1_85ee, 0x3fef_d076_5b6e_4540),
    (0x3c90_1f3a_75ee_0efe, 0x3fef_d632_7988_44f8),
    (0xbc8e_37ba_e43b_e3ed, 0x3fef_dbfd_ad9c_be14),
    (0xbc51_6a9c_e6ed_84fa, 0x3fef_e1d8_0224_3c89),
    (0x3c77_893b_4d91_cd9d, 0x3fef_e7c1_819e_90d8),
    (0xbc69_9c7d_b2ef_fc76, 0x3fef_edba_3692_d514),
    (0x3c53_05c1_4160_cc89, 0x3fef_f3c2_2b8f_71f1),
    (0x3c64_b458_677f_9840, 0x3fef_f9d9_6b2a_23d9),
];

#[cfg(test)]
mod tests {
    use super::pow;

    /// Excel VBA: pow-shape.1382 and .1743, pow-tie-shape.42 to .1534, typed-shape.4757 and
    /// maths-edges. Linux's C library misses the first twelve, and MinGW's the next.
    #[test]
    fn pow_answers_as_excel_vba() {
        for (base, exponent, want) in [
            (6.2334000000000005, 3.0, 0x406e_466a_49dd_fa68),
            (-15.91, 7.0, 0xc1ae_c2d5_1bd7_692f),
            (2.31, 4.0, 0x403c_7955_a726_750a),
            (4.25, 13.0, 0x41a1_9814_a3a6_9768),
            (7.67, 3.0, 0x407c_337b_8c32_a8c9),
            (1.0052083333333333, 358.0, 0x4019_b039_c306_fa9f),
            (42.92, 0.3333333333333333, 0x400c_0281_c2c6_2139),
            (3.262222009711687e-72, -0.7, 0x4a52_c785_6d89_7979),
            (3.69460120519928e-44, -0.7, 0x463f_e702_8b8f_6351),
            (1.6451905877536608e-12, 1.1, 0x3d3e_b5b8_6d1e_8136),
            (3.26222200971166e+22, 3.3, 0x4f5b_e1fc_1186_699d),
            (3.4716868189265597e+50, 3.3, 0x6290_7e13_ac5a_15cc),
            (2.5, 2.5, 0x4023_c3a4_edfa_9759),
            (2.2878, 2.0, 0x4014_efa5_4198_7bb6),
            (10.0, 23.0, 0x44b5_2d02_c7e1_4af7),
            (2.0, -1075.0, 0x0000_0000_0000_0000),
            (6.88395206964551e-43, 3.3, 0x230b_ead1_c1a4_75ea),
            (6.65, 4.0, 0x409e_8e84_9d49_5185),
        ] {
            assert_eq!(pow(base, exponent).to_bits(), want, "{base} ^ {exponent}");
        }
    }

    /// The special values of IEEE 754's pow, and the ends of the range.
    #[test]
    fn pow_of_special_values() {
        let (inf, nan) = (f64::INFINITY, f64::NAN);
        for (base, exponent, want) in [
            (0.0, 2.0, 0.0),
            (-0.0, 3.0, -0.0),
            (0.0, -1.0, inf),
            (-0.0, -1.0, -inf),
            (nan, 0.0, 1.0),
            (1.0, nan, 1.0),
            (-1.0, inf, 1.0),
            (0.5, inf, 0.0),
            (0.5, -inf, inf),
            (2.0, inf, inf),
            (-inf, 3.0, -inf),
            (-inf, -3.0, -0.0),
            (inf, 0.5, inf),
            (-2.0, 3.0, -8.0),
            (-2.0, 1e300, inf),
            (-2.0, -1e300, 0.0),
            (2.0, 1e-300, 1.0),
            (2.0, 1024.0, inf),
            (-2.0, 1025.0, -inf),
            (2.0, -1074.0, f64::from_bits(1)),
            (-2.0, -1073.0, f64::from_bits(1 << 63 | 2)),
            (2.0, -1080.0, 0.0),
            (
                f64::from_bits(1),
                0.5,
                f64::from_bits(0x1e60_0000_0000_0000),
            ),
            (f64::from_bits(4), -1.0, inf),
            (f64::MAX, 1.0, f64::MAX),
        ] {
            assert_eq!(
                pow(base, exponent).to_bits(),
                f64::to_bits(want),
                "{base} ^ {exponent}"
            );
        }
        assert!(pow(nan, 2.0).is_nan());
        assert!(pow(2.0, nan).is_nan());
        assert!(pow(-2.0, 0.5).is_nan());
    }
}
