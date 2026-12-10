//! Single-precision logarithm and exponential for [`crate::ptu`]: `core` has neither without `std`, and the
//! radio's FPU does single precision only. Range reduction by powers of two and short series: within a few units
//! in the last place over the arguments the sensor formulas use.

use core::f32::consts::LN_2;

/// ln 2 in two parts: the first has few enough bits that k × it is exact for |k| < 2^12.
const LN2_HI: f32 = 0.693_145_75;
const LN2_LO: f32 = 1.428_606_8e-6;

/// The natural logarithm; NaN for x <= 0 or NaN.
pub fn ln(x: f32) -> f32 {
    if x.is_nan() || x <= 0.0 {
        return f32::NAN;
    }
    if x.is_infinite() {
        return x;
    }
    // x = m · 2^e with m in [√½, √2)
    let mut bits = x.to_bits();
    let mut e = 0i32;
    if bits < 0x0080_0000 {
        // subnormal: scale up first
        bits = (x * 8_388_608.0).to_bits();
        e = -23;
    }
    e += ((bits >> 23) & 0xFF) as i32 - 127;
    let mut m = f32::from_bits(bits & 0x007F_FFFF | 0x3F80_0000); // [1, 2)
    if m > core::f32::consts::SQRT_2 {
        m *= 0.5;
        e += 1;
    }
    // ln m = 2·atanh(s), s = (m − 1)/(m + 1), |s| <= 0.172
    let s = (m - 1.0) / (m + 1.0);
    let s2 = s * s;
    let series = s2 * (1.0 / 3.0 + s2 * (1.0 / 5.0 + s2 * (1.0 / 7.0 + s2 * (1.0 / 9.0))));
    let ln_m = 2.0 * s + 2.0 * s * series;
    e as f32 * LN2_HI + (ln_m + e as f32 * LN2_LO)
}

/// e^x; 0 below -103, infinity above 88.7.
pub fn exp(x: f32) -> f32 {
    if x.is_nan() {
        return x;
    }
    if x > 88.72 {
        return f32::INFINITY;
    }
    if x < -103.0 {
        return 0.0;
    }
    // x = k·ln 2 + r, |r| <= ln 2 / 2
    let k = {
        let t = x * (1.0 / LN_2);
        (if t < 0.0 { t - 0.5 } else { t + 0.5 }) as i32
    };
    let r = (x - k as f32 * LN2_HI) - k as f32 * LN2_LO;
    let p = 1.0 + r * (1.0 + r * (0.5 + r * (1.0 / 6.0 + r * (1.0 / 24.0 + r * (1.0 / 120.0 + r * (1.0 / 720.0 + r * (1.0 / 5040.0)))))));
    // p · 2^k, in two steps so that neither factor leaves the normal range
    let half = k / 2;
    let two = |n: i32| f32::from_bits(((n + 127) as u32) << 23);
    p * two(half) * two(k - half)
}

/// b^p for b > 0.
pub fn pow(b: f32, p: f32) -> f32 {
    exp(p * ln(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Relative error against f64, in f32 units in the last place.
    fn ulps(got: f32, want: f64) -> f64 {
        ((got as f64 - want) / want).abs() / f32::EPSILON as f64
    }

    #[test]
    fn ln_and_exp_against_f64() {
        let mut worst = (0f64, 0f64);
        for i in 1..20000 {
            let x = i as f32 * 0.037 + 1e-3;
            if (x - 1.0).abs() > 0.01 {
                worst.0 = worst.0.max(ulps(ln(x), (x as f64).ln()));
            }
            let y = (i as f32 - 10000.0) * 0.0087;
            worst.1 = worst.1.max(ulps(exp(y), (y as f64).exp()));
        }
        for x in [1e-30f32, 1e-6, 0.5, 2.0, 1e6, 3e38] {
            worst.0 = worst.0.max(ulps(ln(x), (x as f64).ln()));
        }
        assert!(worst.0 < 3.0 && worst.1 < 3.0, "{worst:?}");
        assert!((ln(1.0001) as f64 - (1.0001f32 as f64).ln()).abs() < 1e-11);
        assert_eq!(ln(1.0), 0.0);
        assert!(ln(0.0).is_nan() && ln(-1.0).is_nan());
        assert_eq!((exp(-200.0), exp(100.0)), (0.0, f32::INFINITY));
        assert!((pow(1.0431, -34.1626) as f64 - 1.0431f64.powf(-34.1626)).abs() < 1e-6);
    }
}
