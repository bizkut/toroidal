//! Single-precision maths for the decoder: `core` has no `sqrt`, `exp` or `cos` without `std`, and the radio's FPU
//! does single precision only. A phase that may have grown to millions of radians becomes a phase in turns (a `u32`,
//! 2³² to the turn) by an exact reduction; small angles are reduced by π/2 in three parts. Cosines and sines are
//! Cephes' minimax polynomials on at most an eighth of a turn.

use core::f32::consts::{FRAC_2_PI, TAU};

use crate::tables::per_frame::INV_TAU;

/// The square root, correctly rounded: the FPU's `vsqrt` on the radio, the same result in integers elsewhere.
/// Negative numbers give NaN, as `vsqrt` does.
#[inline]
pub fn sqrt(x: f32) -> f32 {
    #[cfg(all(target_arch = "arm", target_feature = "vfp2sp"))]
    {
        let r: f32;
        // SAFETY: vsqrt.f32 reads one single-precision register and writes another; nothing else.
        unsafe { core::arch::asm!("vsqrt.f32 {r}, {x}", r = out(sreg) r, x = in(sreg) x, options(pure, nomem, nostack)) };
        r
    }
    #[cfg(not(all(target_arch = "arm", target_feature = "vfp2sp")))]
    {
        soft_sqrt(x)
    }
}

/// IEEE square root without an FPU instruction: the integer square root of the significand, rounded to nearest.
#[cfg_attr(all(target_arch = "arm", target_feature = "vfp2sp"), allow(dead_code))]
fn soft_sqrt(x: f32) -> f32 {
    if x.is_nan() || x < 0.0 {
        return f32::NAN;
    }
    if x == 0.0 || x == f32::INFINITY {
        return x;
    }
    let b = x.to_bits();
    // x = m × 2^e
    let (mut m, mut e) = if b >> 23 == 0 { (b as u64, -149) } else { ((b & 0x7f_ffff | 0x80_0000) as u64, (b >> 23) as i32 - 150) };
    if e & 1 != 0 {
        m <<= 1;
        e -= 1;
    }
    // 47 or 48 bits, so the root has 24
    let mut sh = 48 - (64 - m.leading_zeros() as i32);
    sh -= sh & 1;
    m <<= sh;
    e -= sh;
    let mut r = 0u64;
    let mut rest = m;
    let mut bit = 1u64 << 46;
    while bit > rest {
        bit >>= 2;
    }
    while bit != 0 {
        if rest >= r + bit {
            rest -= r + bit;
            r = (r >> 1) + bit;
        } else {
            r >>= 1;
        }
        bit >>= 2;
    }
    // (r + ½)² = r² + r + ¼: round up when the remainder passes r (never a tie)
    if rest > r {
        r += 1;
    }
    r as f32 * f32::from_bits(((e / 2 + 127) as u32) << 23)
}

/// eˣ, within about one unit in the last place (Cephes' `expf`: reduce by ln 2 in two parts, then a polynomial).
pub fn exp(x: f32) -> f32 {
    if x.is_nan() {
        return x;
    }
    if x > 88.722_84 {
        return f32::INFINITY;
    }
    if x < -103.972_08 {
        return 0.0;
    }
    let k = x * core::f32::consts::LOG2_E;
    let k = (if k < 0.0 { k - 0.5 } else { k + 0.5 }) as i32;
    let kf = k as f32;
    let r = (x - kf * 0.693_359_4) - kf * -2.121_944_4e-4;
    let z = r * r;
    let p = (((((1.987_569_1e-4 * r + 1.398_199_9e-3) * r + 8.333_452e-3) * r + 4.166_579_6e-2) * r + 1.666_666_5e-1) * r
        + 0.5)
        * z
        + r
        + 1.0;
    // 2^k in two steps: k reaches -150 (a subnormal result) and 128 (p below one)
    let h = k / 2;
    p * f32::from_bits(((h + 127) as u32) << 23) * f32::from_bits(((k - h + 127) as u32) << 23)
}

/// An angle in radians as a phase in turns, 2³² to the turn, rounded to nearest. Exact reduction (Payne and Hanek):
/// the significand times the 64 bits of 1/2π that land between 2⁰ and 2⁻³² of a turn for this exponent, so a phase
/// of 10⁹ radians loses nothing. Infinity and NaN give 0.
pub fn turns(x: f32) -> u32 {
    let b = x.to_bits();
    let exp = (b >> 23) & 0xff;
    if exp == 0xff {
        return 0;
    }
    // |x| = m × 2^e
    let (m, e) = if exp == 0 { (b & 0x7f_ffff, -149) } else { (b & 0x7f_ffff | 0x80_0000, exp as i32 - 150) };
    // want m × 2^(e+32) / 2π mod 2³²: W = ⌊2^(e+64) / 2π⌋ mod 2⁶⁴, then (m × W) >> 32
    let p = e + 64;
    if p <= 0 {
        return 0; // |x| < 2⁻⁴⁰: under half a unit
    }
    let sh = (192 - p) as u32; // 24 ..= 191
    let words = [INV_TAU[2], INV_TAU[1], INV_TAU[0]]; // least significant first
    let (wi, bi) = ((sh / 64) as usize, sh % 64);
    let lo = words[wi] >> bi;
    let hi = if bi == 0 || wi == 2 { 0 } else { words[wi + 1] << (64 - bi) };
    let w = lo | hi;
    let t = ((m as u128 * w as u128 + (1 << 31)) >> 32) as u32;
    if b >> 31 != 0 { t.wrapping_neg() } else { t }
}

/// Sine and cosine of x within an eighth of a turn (|x| ≤ π/4).
const fn poly(x: f32) -> (f32, f32) {
    let z = x * x;
    let s = x + x * z * (-1.666_665_5e-1 + z * (8.332_161e-3 + z * -1.951_529_6e-4));
    let c = 1.0 - 0.5 * z + z * z * (4.166_664_6e-2 + z * (-1.388_731_6e-3 + z * 2.443_315_7e-5));
    (s, c)
}

/// The quarter turn `q` (0 to 3) plus an angle whose sine and cosine are `s` and `c`.
const fn quadrant(q: u32, (s, c): (f32, f32)) -> (f32, f32) {
    match q & 3 {
        0 => (s, c),
        1 => (c, -s),
        2 => (-s, -c),
        _ => (-c, s),
    }
}

/// Sine and cosine of a phase in turns, within about one unit in the last place.
pub const fn sin_cos_turns(t: u32) -> (f32, f32) {
    let q = t.wrapping_add(1 << 29) >> 30;
    let r = t.wrapping_sub(q << 30) as i32; // within an eighth of a turn
    quadrant(q, poly(r as f32 * (TAU / 4_294_967_296.0)))
}

/// The cosine of a phase in turns (what the spectral enhancement uses).
pub const fn cos_turns(t: u32) -> f32 {
    sin_cos_turns(t).1
}

/// Sine and cosine of x radians, |x| below about 50,000: the nearest quarter turn, π/2 in three parts (the first two
/// with few enough bits that k × part is exact), then the polynomials.
pub fn sin_cos(x: f32) -> (f32, f32) {
    const P1: f32 = 1.570_312_5;
    const P2: f32 = 4.837_513e-4;
    const P3: f32 = 7.549_79e-8;
    let k = x * FRAC_2_PI;
    let k = (if k < 0.0 { k - 0.5 } else { k + 0.5 }) as i32;
    let kf = k as f32;
    quadrant(k as u32, poly(((x - kf * P1) - kf * P2) - kf * P3))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqrt_is_correctly_rounded() {
        let mut x = 1.0e-44f32;
        while x < 3.0e38 {
            for y in [x, f32::from_bits(x.to_bits() + 1), f32::from_bits(x.to_bits() + 12345)] {
                let want = (y as f64).sqrt() as f32;
                assert_eq!(soft_sqrt(y).to_bits(), want.to_bits(), "sqrt {y:e}");
            }
            x *= 1.37;
        }
        for i in 0..100_000u32 {
            let y = f32::from_bits(0x3f80_0000 + i * 83);
            assert_eq!(soft_sqrt(y), (y as f64).sqrt() as f32, "sqrt {y:e}");
        }
        assert!(soft_sqrt(-1.0).is_nan());
        assert_eq!(soft_sqrt(0.0), 0.0);
        assert_eq!(soft_sqrt(f32::INFINITY), f32::INFINITY);
    }

    #[test]
    fn exp_within_two_ulp() {
        let mut worst = 0i64;
        let mut x = -103.0f32;
        while x < 88.7 {
            let want = (x as f64).exp() as f32;
            let d = (exp(x).to_bits() as i64 - want.to_bits() as i64).abs();
            worst = worst.max(if want.is_normal() { d } else { 0 });
            x += 0.00731;
        }
        assert!(worst <= 2, "exp off by {worst} ulp");
        assert_eq!(exp(100.0), f32::INFINITY);
        assert_eq!(exp(-200.0), 0.0);
    }

    #[test]
    fn turns_reduce_exactly() {
        let unit = 4_294_967_296.0;
        let off = |got: u32, want: f64| {
            let d = (got as f64 - want * unit).abs();
            d.min(unit - d)
        };
        // small angles: f64 alone is exact enough, and checks the constant's leading bits
        let mut worst = 0f64;
        let mut x = 1.0e-9f32;
        while x < 64.0 {
            for y in [x, -x] {
                worst = worst.max(off(turns(y), (y as f64 / core::f64::consts::TAU).rem_euclid(1.0)));
            }
            x *= 1.0093;
        }
        // rounding (½) plus the 64-bit window's truncation (under 2²⁴ × 2⁻³² of a unit)
        assert!(worst <= 0.504, "small: off by {worst} units");
        // any angle: 1/2π in 24-bit pieces, so each product is exact in f64, then the fractions summed
        let pieces: [f64; 8] = core::array::from_fn(|k| {
            let bit = 192 - 24 * (k + 1);
            let chunk = (INV_TAU[2 - bit / 64] >> (bit % 64)) | if bit % 64 > 40 { INV_TAU[1 - bit / 64] << (64 - bit % 64) } else { 0 };
            (chunk & 0xff_ffff) as f64 * 2f64.powi(-24 * (k as i32 + 1))
        });
        let mut worst = 0f64;
        let mut x = 1.0e-9f32;
        while x < 3.0e38 {
            for y in [x, -x, f32::from_bits(x.to_bits() + 7)] {
                let want = pieces.iter().map(|&c| (y as f64 * c).rem_euclid(1.0)).sum::<f64>().rem_euclid(1.0);
                worst = worst.max(off(turns(y), want));
            }
            x *= 1.093;
        }
        assert!(worst <= 0.504, "large: off by {worst} units");
        assert_eq!(turns(f32::NAN), 0);
        assert_eq!(turns(0.0), 0);
        // f32's π is 8.74 × 10⁻⁸ above π: 59.7 units past half a turn
        assert_eq!(turns(core::f32::consts::PI), (1 << 31) + 60);
    }

    #[test]
    fn sines_and_cosines() {
        let (mut worst_turns, mut worst_rad) = (0f64, 0f64);
        for i in 0..200_000u32 {
            let t = i.wrapping_mul(2_654_435_761);
            let a = t as f64 / 4_294_967_296.0 * core::f64::consts::TAU;
            let (s, c) = sin_cos_turns(t);
            worst_turns = worst_turns.max((s as f64 - a.sin()).abs()).max((c as f64 - a.cos()).abs());
            let x = (i as f32 - 100_000.0) * 0.0047;
            let (s, c) = sin_cos(x);
            let x = x as f64;
            worst_rad = worst_rad.max((s as f64 - x.sin()).abs()).max((c as f64 - x.cos()).abs());
        }
        assert!(worst_turns < 1.2e-7, "turns {worst_turns:e}");
        assert!(worst_rad < 1.5e-7, "radians {worst_rad:e}");
    }
}
