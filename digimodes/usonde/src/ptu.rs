//! Temperature, humidity and pressure ("PTU"): RS41 from its raw counts and the calibration table it sends a
//! piece a frame, DFM's temperature from its configuration channels. The only floating-point code in the crate
//! (`f32`, with [`crate::fmath`]); it runs once a frame.
//!
//! The formulas, constants and table offsets are those of `ptu.md` (the study's specification: mathematics and
//! layout stated from radiosonde_auto_rx's decoders; no code taken). Each step below names its section there.

// Constants and worked-example values are written with the digits they were published with, more than an f32 holds.
#![allow(clippy::excessive_precision)]

use crate::fmath::{exp, ln, pow};
use crate::{DfmModel, Weather};
use core::num::NonZeroU32;

/// A reading as the report carries it.
pub(crate) fn weather(temp: Option<f32>, humidity: Option<f32>, pressure: Option<f32>) -> Weather {
    Weather {
        temp: temp.filter(|t| t.is_finite()).map(|t| (t * 100.0 + if t < 0.0 { -0.5 } else { 0.5 }).clamp(-32768.0, 32767.0) as i16),
        humidity: humidity.filter(|h| h.is_finite()).map(|h| (h * 100.0 + 0.5) as u16),
        pressure: pressure.filter(|p| p.is_finite() && *p > 0.0).and_then(|p| NonZeroU32::new((p * 100.0 + 0.5).min(4e9) as u32)),
    }
}

// ---------------------------------------------------------------------------------------------------- RS41

/// Sub-frames of the calibration table (16 bytes each, one a frame in STATUS).
pub const PARTS: usize = 51;

use crate::tables::per_frame::KEEP;
const KEPT: usize = 409;
const _: () = {
    let (mut n, mut i) = (0, 0);
    while i < KEEP.len() {
        n += KEEP[i].1 as usize;
        i += 1;
    }
    assert!(n == KEPT);
};

/// Where table byte `o` is kept.
fn slot(o: usize) -> Option<usize> {
    let mut at = 0;
    for &(from, n) in &KEEP {
        let (from, n) = (from as usize, n as usize);
        if (from..from + n).contains(&o) {
            return Some(at + o - from);
        }
        at += n;
    }
    None
}

/// Which readings an RS41's table allows so far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ready {
    pub temperature: bool,
    /// Relative humidity (it needs temperature too).
    pub humidity: bool,
    /// Pressure: only an RS41-SGP has the sensor.
    pub pressure: bool,
    /// Sub-frames received, of 51.
    pub parts: u8,
}

/// An RS41's calibration table as it arrives (the bytes the formulas use), and its details.
#[derive(Clone)]
pub struct Rs41Cal {
    serial: [u8; 8],
    seen: [u8; 7],
    /// The burst or kill countdown (s), from sub-frame 0x32 when it last came.
    countdown: Option<u16>,
    kept: [u8; KEPT],
}

impl Rs41Cal {
    pub const fn new() -> Self {
        Rs41Cal { serial: [0; 8], seen: [0; 7], countdown: None, kept: [0; KEPT] }
    }

    /// A STATUS block's data whose CRC passed: its serial (another sonde: the table starts again) and its piece of
    /// the table (kept the first time it comes).
    pub fn status(&mut self, d: &[u8]) {
        if d.len() < 0x28 {
            return;
        }
        if d[2..10] != self.serial {
            *self = Rs41Cal::new();
            self.serial.copy_from_slice(&d[2..10]);
        }
        let part = d[0x17] as usize;
        if part >= PARTS {
            return;
        }
        if part == 0x32 {
            self.countdown = Some(u16::from_le_bytes([d[0x18], d[0x19]]));
        }
        if self.has(part) {
            return;
        }
        for (i, &b) in d[0x18..0x28].iter().enumerate() {
            if let Some(s) = slot(16 * part + i) {
                self.kept[s] = b;
            }
        }
        self.seen[part / 8] |= 1 << (part % 8);
    }

    fn has(&self, part: usize) -> bool {
        self.seen[part / 8] >> (part % 8) & 1 != 0
    }

    fn all(&self, parts: core::ops::RangeInclusive<usize>) -> bool {
        parts.into_iter().all(|p| self.has(p))
    }

    /// Table byte `o`, once its sub-frame has come (and if it is one of those kept).
    pub fn byte(&self, o: usize) -> Option<u8> {
        self.has(o / 16).then(|| slot(o).map(|s| self.kept[s])).flatten()
    }

    /// The f32 at table offset `o` (its sub-frames checked by the caller).
    fn f(&self, o: usize) -> f32 {
        let at = slot(o).unwrap_or(0);
        f32::from_le_bytes([self.kept[at], self.kept[at + 1], self.kept[at + 2], self.kept[at + 3]])
    }

    fn u16(&self, o: usize) -> Option<u16> {
        Some(u16::from_le_bytes([self.byte(o)?, self.byte(o + 1)?]))
    }

    fn temp_ready(&self) -> bool {
        self.all(3..=6)
    }

    fn sensor_temp_ready(&self) -> bool {
        self.all(3..=4) && self.all(0x12..=0x13)
    }

    fn humidity_ready(&self) -> bool {
        self.temp_ready() && self.sensor_temp_ready() && self.all(7..=0x12) && self.all(0x2A..=0x2E)
    }

    fn pressure_ready(&self) -> bool {
        self.byte(0x21F) == Some(b'P') && self.all(0x25..=0x2A)
    }

    pub fn ready(&self) -> Ready {
        Ready {
            temperature: self.temp_ready(),
            humidity: self.humidity_ready(),
            pressure: self.pressure_ready(),
            parts: self.seen.iter().map(|b| b.count_ones() as u8).sum(),
        }
    }

    /// The sonde type as it names itself (`RS41-SG`, `RS41-SGP`, `RS41-SGM`...): up to 9 ASCII characters.
    pub fn kind(&self) -> Option<([u8; 9], usize)> {
        self.text(0x218, 9)
    }

    /// The mainboard (`RSM412`...): up to 8 ASCII characters.
    pub fn mainboard(&self) -> Option<([u8; 9], usize)> {
        self.text(0x222, 8)
    }

    /// Printable characters from table offset `o` to the first NUL, at most `n`; None until their sub-frame came.
    fn text(&self, o: usize, n: usize) -> Option<([u8; 9], usize)> {
        let mut out = [0u8; 9];
        let mut len = 0;
        for i in 0..n {
            let b = self.byte(o + i)?;
            if b == 0 {
                break;
            }
            if (0x20..=0x7E).contains(&b) {
                out[len] = b;
                len += 1;
            }
        }
        Some((out, len))
    }

    /// Transmit frequency, kHz (10 kHz steps).
    pub fn frequency_khz(&self) -> Option<u32> {
        let (lo, hi) = (self.byte(0x002)?, self.byte(0x003)?);
        Some(400_000 + 40 * hi as u32 + 10 * (lo & 0xC0) as u32 / 64)
    }

    /// Firmware version (e.g. 0x4EF7).
    pub fn firmware(&self) -> Option<u16> {
        self.u16(0x015)
    }

    /// Burst kill enabled, the kill timer (s; None: not set) and the burst timer (s; firmware 0x4EF5 on).
    pub fn timers(&self) -> Option<(bool, Option<u16>, Option<u16>)> {
        let kill = self.u16(0x027).filter(|&t| t != 0xFFFF);
        let burst = self.firmware().filter(|&f| f >= 0x4EF5).and_then(|_| self.u16(0x316));
        Some((self.byte(0x02B)? != 0, kill, burst))
    }

    /// The burst or kill countdown (s) when sub-frame 0x32 last came; None while inactive (0xFFFF).
    pub fn countdown(&self) -> Option<u16> {
        self.countdown.filter(|&c| c != 0xFFFF)
    }

    /// The readings this frame's counts give, as far as the table allows. `height`: this frame's GPS height
    /// above the ellipsoid (m), if its position block passed: humidity's pressure correction uses the standard
    /// atmosphere there when the sonde has no pressure sensor.
    pub fn weather(&self, m: &Meas, height: Option<f32>) -> Weather {
        let r = [self.f(61), self.f(65)];
        let poly = |o: usize| [self.f(o), self.f(o + 4), self.f(o + 8)];
        let t = (self.temp_ready()).then(|| temperature(&m.counts[0..3], r, poly(77), poly(89))).flatten();
        let th = (self.sensor_temp_ready()).then(|| temperature(&m.counts[6..9], r, poly(293), poly(305))).flatten();
        let p = (m.n == 12 && self.pressure_ready()).then(|| pressure(&m.counts[9..12], m.tp, &self.pressure_coefficients())).flatten();
        let rh = match (t, th) {
            (Some(t), Some(th)) if self.humidity_ready() => {
                let p_fix = p.or_else(|| height.map(standard_pressure));
                humidity(&m.counts[3..6], t, th, p_fix, &self.humidity_coefficients())
            }
            _ => None,
        };
        weather(t, rh, p)
    }

    fn humidity_coefficients(&self) -> Humidity {
        let mut h = Humidity { c: [self.f(69), self.f(73)], h: [self.f(117), self.f(121)], m: [[0.0; 6]; 7], a: [0.0; 3], b: [[0.0; 4]; 3] };
        for j in 0..7 {
            for k in 0..6 {
                h.m[j][k] = self.f(125 + 4 * (6 * j + k));
            }
        }
        for j in 0..3 {
            h.a[j] = self.f(678 + 4 * j);
            for k in 0..4 {
                h.b[j][k] = self.f(698 + 4 * (4 * j + k));
            }
        }
        h
    }

    fn pressure_coefficients(&self) -> Pressure {
        let mut c = Pressure { scale: self.f(630), x0: [0.0; 6], x1: [0.0; 4], x2: [0.0; 4], x3: [0.0; 3] };
        (0..6).for_each(|j| c.x0[j] = self.f(606 + 4 * j));
        (0..4).for_each(|j| c.x1[j] = self.f(634 + 4 * j));
        (0..4).for_each(|j| c.x2[j] = self.f(650 + 4 * j));
        (0..3).for_each(|j| c.x3[j] = self.f(666 + 4 * j));
        c
    }
}

impl Default for Rs41Cal {
    fn default() -> Self {
        Rs41Cal::new()
    }
}

/// An RS41's raw counts (MEAS, or MEASSHORT with the first nine).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Meas {
    /// Air temperature, humidity, humidity-sensor temperature and pressure: measurement and two references each.
    pub counts: [u32; 12],
    /// Counts present: 12 (MEAS) or 9 (MEASSHORT: no pressure).
    pub n: u8,
    /// Pressure-sensor temperature, 0.01 °C.
    pub tp: i16,
}

impl Meas {
    /// From a MEAS (0x7A, 42 bytes) or MEASSHORT (0x7F, 27 bytes) block's data.
    pub fn parse(id: u8, d: &[u8]) -> Option<Meas> {
        let n = match id {
            crate::rs41::id::MEAS if d.len() >= 40 => 12,
            crate::rs41::id::MEASSHORT if d.len() >= 27 => 9,
            _ => return None,
        };
        let mut counts = [0u32; 12];
        for (i, c) in counts.iter_mut().enumerate().take(n) {
            *c = u32::from_le_bytes([d[3 * i], d[3 * i + 1], d[3 * i + 2], 0]);
        }
        let tp = if n == 12 { i16::from_le_bytes([d[38], d[39]]) } else { 0 };
        Some(Meas { counts, n: n as u8, tp })
    }
}

/// (f − f1)/(f2 − f1), the differences taken in integers; None when the references are equal.
fn ratio(f: &[u32]) -> Option<f32> {
    let den = f[2] as i32 - f[1] as i32;
    (den != 0).then(|| (f[0] as i32 - f[1] as i32) as f32 / den as f32)
}

/// ptu.md 1.3: a temperature sensor's counts (measurement, reference R1, reference R2), the reference
/// resistors, the polynomial and the individual calibration (scale, offset, gain). °C.
pub fn temperature(f: &[u32], r: [f32; 2], a: [f32; 3], k: [f32; 3]) -> Option<f32> {
    let rho = ratio(f)?;
    let res = k[0] * (r[0] + rho * (r[1] - r[0]));
    Some((a[0] + res * (a[1] + res * a[2]) + k[1]) * (1.0 + k[2]))
}

/// ptu.md 1.6: RS41-SGP pressure coefficients, by power of y (the sensor's temperature), each by power of x.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pressure {
    /// c[6][0]
    pub scale: f32,
    pub x0: [f32; 6],
    pub x1: [f32; 4],
    pub x2: [f32; 4],
    pub x3: [f32; 3],
}

/// Horner: Σ c[j] x^j.
fn horner(c: &[f32], x: f32) -> f32 {
    c.iter().rev().fold(0.0, |acc, &v| acc * x + v)
}

/// ptu.md 1.6: the pressure counts (measurement, two references) and the sensor's temperature (0.01 °C). hPa;
/// None if the counts give none.
pub fn pressure(f: &[u32], tp: i16, c: &Pressure) -> Option<f32> {
    if f[1] == f[2] || f[0] == f[1] {
        return None;
    }
    let x = c.scale / ratio(f)?;
    let y = tp as f32 * 0.01;
    let p = horner(&c.x0, x) + y * (horner(&c.x1, x) + y * (horner(&c.x2, x) + y * horner(&c.x3, x)));
    (p > 0.0).then_some(p)
}

/// ptu.md 1.5: humidity calibration. `c`: reference capacitances C1, C2; `h`: H0, H1; `m`: the fit (row: power of
/// u, column: power of τ); `a`, `b`: the pressure correction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Humidity {
    pub c: [f32; 2],
    pub h: [f32; 2],
    pub m: [[f32; 6]; 7],
    pub a: [f32; 3],
    pub b: [[f32; 4]; 3],
}

/// ptu.md 1.5: relative humidity (%) from the humidity counts, the air temperature `t` and the humidity sensor's
/// `th` (°C), and a pressure (hPa) if there is one.
pub fn humidity(f: &[u32], t: f32, th: f32, p: Option<f32>, c: &Humidity) -> Option<f32> {
    let q = ratio(f)?;
    let cap = c.c[0] + q * (c.c[1] - c.c[0]);
    let u0 = (cap / c.h[0] - 1.0) * c.h[1];
    let tau = (th - 20.0) / 180.0;
    let mut u = u0;
    if let Some(p) = p.filter(|&p| p > 0.0) {
        let beta = p / 1000.0;
        let mut uj = 1.0;
        for j in 0..3 {
            let a = c.a[j];
            let d = a * (beta / (1.0 + a * beta) - uj / (1.0 + a));
            u -= d * horner(&c.b[j], tau);
            uj *= u0;
        }
    }
    let rows: [f32; 7] = core::array::from_fn(|j| horner(&c.m[j], tau));
    let mut w = horner(&rows, u);
    if p.is_none() && t < -40.0 {
        w += (t + 40.0) / 12.0;
    }
    Some((w * saturation_ratio(th, t)).clamp(0.0, 100.0))
}

/// e_s(t1) / e_s(t2), saturation vapour pressure over water (Hyland–Wexler), as the exponential of a difference
/// taken term by term.
pub fn saturation_ratio(t1: f32, t2: f32) -> f32 {
    let (k1, k2) = (t1 + 273.15, t2 + 273.15);
    let dk = t1 - t2;
    let d = -5800.2206 * (1.0 / k1 - 1.0 / k2) + 6.545_967_3 * ln(k1 / k2) - 4.864_023_9e-2 * dk + 4.176_476_8e-5 * dk * (k1 + k2)
        - 1.445_209_3e-8 * dk * (k1 * k1 + k1 * k2 + k2 * k2);
    exp(d)
}

/// ptu.md 1.7: the U.S. standard atmosphere's pressure (hPa) at height `h` (m).
pub fn standard_pressure(h: f32) -> f32 {
    const GAMMA: f32 = 0.034_162_6; // g0·M/R*, K/m
    // base height (m), pressure (hPa), temperature (K), lapse (K/m)
    let (hb, pb, tb, l) = if h > 32000.0 {
        (32000.0, 8.6802, 228.65, 0.0028)
    } else if h > 20000.0 {
        (20000.0, 54.7489, 216.65, 0.001)
    } else if h > 11000.0 {
        (11000.0, 226.321, 216.65, 0.0)
    } else {
        (0.0, 1013.25, 288.15, -0.0065)
    };
    if l == 0.0 {
        pb * exp(-GAMMA * (h - hb) / tb)
    } else {
        pb * pow(1.0 + l * (h - hb) / tb, -GAMMA / l)
    }
}

// ---------------------------------------------------------------------------------------------------- DFM

/// A configuration channel's "float24": 4-bit exponent, 20-bit mantissa, value = mantissa / 2^exponent.
pub fn float24(v: u32) -> f32 {
    (v & 0xF_FFFF) as f32 / (1u32 << (v >> 20 & 0xF)) as f32
}

/// ptu.md 3.2: the channels (thermistor + series resistor, series resistor, reference) and the reference
/// resistor (Ω) a model's temperature uses; None for models without it.
pub fn dfm_sensor(model: DfmModel) -> Option<([usize; 3], f32)> {
    match model {
        DfmModel::Dfm09 => Some(([0, 3, 4], 220e3)),
        DfmModel::Dfm09P => Some(([1, 5, 6], 220e3)),
        DfmModel::Dfm17 => Some(([0, 3, 4], 332e3)),
        DfmModel::Dfm17P => Some(([1, 5, 6], 332e3)),
        _ => None,
    }
}

/// ptu.md 3.2: a DFM's air temperature (°C) from its three channel values (float24) and the reference resistor.
pub fn dfm_temperature(f: f32, fs: f32, fr: f32, rf: f32) -> Option<f32> {
    if f * fs * fr == 0.0 {
        return None;
    }
    let r = rf * (f - fs) / fr;
    if r <= 0.0 {
        return None;
    }
    let l = ln(r);
    let inv = 1.096_984_2e-3 + l * (2.395_646_3e-4 + l * (2.488_214_4e-6 + l * 5.843_549_2e-8));
    Some(1.0 / inv - 273.15).filter(|&t| t > -270.0)
}

// ---------------------------------------------------------------------------------------------------- M10

/// more.md 3.6: an M10's air temperature (°C) from its thermistor's divider range (0, 1, 2; 3 and up: none) and
/// its 16-bit ADC word (12 bits of value above 0xA000).
pub fn m10_temperature(range: u8, word: u16) -> Option<f32> {
    // series and parallel resistors of the three ranges, kΩ (no parallel resistor on the first)
    const SERIES: [f32; 3] = [12.1, 36.5, 475.0];
    const PARALLEL: [f32; 3] = [f32::INFINITY, 330.0, 2000.0];
    let r = range as usize;
    let a = (word as i32 - 0xA000) as f32;
    if r >= 3 || a <= 0.0 {
        return None;
    }
    let x = (4095.0 - a) / a;
    let kohm = SERIES[r] / (x - SERIES[r] / PARALLEL[r]);
    if kohm <= 0.0 || !kohm.is_finite() {
        return None;
    }
    let l = ln(kohm * 1000.0);
    let inv = 1.073_035_2e-3 + l * (2.412_967_3e-4 + l * (2.267_441_5e-6 + l * 6.528_551_8e-8));
    Some(1.0 / inv - 273.15).filter(|&t| t > -270.0)
}

/// more.md 3.6: an M10's relative humidity (%) from its sensor's count and the count of its 55 % reference (24
/// bits each), and the air temperature.
pub fn m10_humidity(n55: u32, nu: u32, t: f32) -> Option<f32> {
    if n55 == 0 {
        return None;
    }
    let mut rh = (nu as f32 / n55 as f32 - 0.8955) / 0.002;
    if t < 0.0 {
        rh -= t / 5.5;
    }
    if t < -30.0 {
        rh *= 1.0 + (-30.0 - t) / 75.0;
    }
    Some(rh.clamp(0.0, 100.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ptu.md 4.1: RS41-SGP R3551568, frame 11594.
    #[test]
    fn rs41_temperature_example() {
        let a = [-243.910797, 0.187654004, 8.19999968e-6];
        let t = temperature(&[153275, 129943, 188569], [750.0, 1100.0], a, [1.23840904, -0.0709275529, 0.00456905691]).unwrap();
        assert!((t - -27.4962).abs() < 2e-4, "{t}");
        let th = temperature(&[148768, 129944, 188568], [750.0, 1100.0], a, [1.30445337, -0.175275683, 0.00460835919]).unwrap();
        assert!((th - -22.7138).abs() < 2e-4, "{th}");
        // 4.4: K1930308, frame 5166
        let t = temperature(&[141317, 130595, 190172], [750.0, 1100.0], a, [1.27877545, -0.240236074, 0.0119036147]).unwrap();
        assert!((t - -40.6759).abs() < 2e-4, "{t}");
    }

    /// ptu.md 4.2: the same frame's pressure.
    #[test]
    fn rs41_pressure_example() {
        let c = Pressure {
            scale: 1.0,
            x0: [-374.091644, -90.5344925, 251.006485, -59.4360466, 8.71366119, -0.502743542],
            x1: [0.050480973, 0.0133688245, -0.0184481796, 0.002136925],
            x2: [0.000390691886, -0.000271471072, 0.0, 0.0],
            x3: [-3.23609993e-6, 1.32929995e-6, 0.0],
        };
        let p = pressure(&[345656, 296401, 426470], 420, &c).unwrap();
        assert!((p - 401.853).abs() < 1e-3, "{p}");
    }

    fn matrix() -> [[f32; 6]; 7] {
        [
            [-0.0025859999, -2.24367189, 9.92294216, -3.61912608, 54.355381, -93.3011703],
            [51.7056198, 38.8708611, 209.437378, -378.437012, 9.17325592, 19.5300655],
            [150.257492, -150.906555, -280.314606, 182.293106, 3247.39429, 4083.6521],
            [-233.568451, 345.374542, 200.216995, -388.245941, -3617.65796, 0.0],
            [225.841125, -233.050598, 0.0, 0.0, 0.0, 0.0],
            [-93.0635452, 0.0, 0.0, 0.0, 0.0, 0.0],
            [0.0; 6],
        ]
    }

    fn correction() -> ([f32; 3], [[f32; 4]; 3]) {
        (
            [0.0804649964, 0.000218999994, 0.000155000002],
            [
                [-0.0224600006, 0.448415995, -0.603900015, 0.427444994],
                [-14.5324001, 53.8334007, -21.3465996, -24.9524002],
                [11.9211397, -51.0215988, 17.4650803, 30.5247707],
            ],
        )
    }

    /// ptu.md 4.3 (pressure from the sensor) and 4.4 (from the standard atmosphere at the GPS height).
    #[test]
    fn rs41_humidity_examples() {
        let (a, b) = correction();
        let c = Humidity { c: [0.0, 47.0], h: [43.405159, 5.1537199], m: matrix(), a, b };
        let rh = humidity(&[558464, 490311, 559518], -27.4962, -22.7138, Some(401.853), &c).unwrap();
        assert!((rh - 49.6275).abs() < 2e-3, "{rh}");
        assert!((saturation_ratio(-22.7138, -27.4962) - 99.1743 / 64.4616).abs() < 1e-5);

        let p = standard_pressure(29346.52);
        assert!((p - 12.9339).abs() < 1e-3, "{p}");
        let c = Humidity { h: [44.3651199, 5.02743006], ..c };
        let rh = humidity(&[529208, 466335, 533192], -40.6759, -35.5589, Some(p), &c).unwrap();
        assert!((rh - 0.376256).abs() < 1e-3, "{rh}");
    }

    #[test]
    fn standard_atmosphere_layers() {
        // sea level, and each layer's base from the one below
        assert!((standard_pressure(0.0) - 1013.25).abs() < 1e-3);
        assert!((standard_pressure(11000.0) - 226.321).abs() < 0.01);
        assert!((standard_pressure(20000.0) - 54.7489).abs() < 0.01);
        assert!((standard_pressure(32000.0) - 8.6802).abs() < 0.01);
    }

    /// ptu.md 4.5: DFM-09 523135 on the ground, and 18046900 at 18.4 km.
    #[test]
    fn dfm_temperature_examples() {
        let (f, fs, fr) = (float24(0xC8_40F3), float24(0xC6_72CF), float24(0x98_CB42));
        assert!((f - 132.059).abs() < 1e-3 && (fs - 103.176).abs() < 1e-3 && (fr - 1125.63).abs() < 1e-2);
        let t = dfm_temperature(f, fs, fr, 220e3).unwrap();
        assert!((t - 21.8499).abs() < 1e-3, "{t}");
        let t = dfm_temperature(float24(0x88_9676), float24(0xC6_6364), float24(0x98_B473), 220e3).unwrap();
        assert!((t - -62.0901).abs() < 1e-3, "{t}");
        assert_eq!(dfm_temperature(0.0, 1.0, 1.0, 220e3), None);
    }

    #[test]
    fn table_slots() {
        assert_eq!(slot(0x002), Some(0));
        assert_eq!(slot(0x03D), Some(9));
        assert_eq!(slot(0x064), Some(48));
        assert_eq!(slot(0x065), None);
        assert_eq!(slot(0x317), Some(KEPT - 1));
        assert_eq!(slot(0x318), None);
    }
}
