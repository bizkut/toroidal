//! Speech from two frames' models: 160 samples at 8000 samples/s, the previous frame's harmonics fading out as this
//! frame's fade in.
//!
//! Ported from mbelib 1.3 (`mbe_synthesizeSpeechf` and `mbe_rand_phase` in `mbelib.c`, the window `Ws` in
//! `mbelib_const.h`), Copyright (C) 2010 mbelib Author, under the ISC licence in `LICENSE-mbelib.txt`, with
//! uvquality 3.
//!
//! mbelib's method, changed in how its cosines are computed:
//! - A voiced harmonic is a cosine at l w0 with its phase carried from frame to frame; a harmonic voiced in both
//!   frames is the previous frame's cosine windowed out plus this frame's windowed in.
//! - An unvoiced harmonic is three cosines a third of a harmonic apart, each at a random phase, plus a random level
//!   added each sample above 2700 Hz.
//! - The window is zero for the first 56 samples of this frame's part and the last 55 of the previous frame's, so
//!   those samples are not computed; the random numbers mbelib draws there are, so the sequence stays mbelib's.
//!
//! mbelib evaluates `cosf(w × n + φ)` per sample, with φ growing by up to some 2800 radians a frame for the whole
//! transmission, so its float sum loses the fraction as φ grows. Here each cosine is an oscillator started at the
//! exact phase of its first sample (a voiced harmonic's φ reduced exactly) and run by a recurrence: [`Plain`], one
//! multiply-subtract a sample, or below 0.3 radians a sample (380 Hz) [`Reinsch`], two operations. Each harmonic's
//! amplitude and gain are folded into its oscillators; each side runs over its own samples, two at a time, the flat
//! part of the window without a multiply. The random levels are drawn first, in mbelib's order, into a buffer for
//! each side.

use core::f32::consts::{FRAC_PI_2, PI};

use crate::fmath::{sin_cos, sin_cos_turns, turns};
use crate::params::Parms;
use crate::tables::per_frame::{QFACTOR, UV_OFFSET, UV_SINE, UV_STEP, UV_THRESHOLD};
use crate::tables::per_sample::{RAMP_DOWN, RAMP_UP};

/// Samples a frame.
pub const N: usize = 160;
/// The window's non-zero part in this frame's half (`Ws[n]`, n from 56, 1 from 105) and the previous frame's
/// (`Ws[n + 160]`, 1 below 56, n below 105).
const CUR_FROM: usize = 56;
const PREV_TO: usize = 105;
const RAMP: usize = PREV_TO - CUR_FROM;
/// Cosines for each unvoiced harmonic (mbelib's uvquality).
const UV_QUALITY: usize = 3;
/// Oscillators below this frequency (radians a sample) use [`Reinsch`]'s form.
const LOW: f32 = 0.3;

/// The decoder's own `rand()`: Marsaglia's xorshift, 31 bits out, like C's `rand()` up to `RAND_MAX` 2³¹ - 1. The
/// oracle that checks this crate builds mbelib with `rand` replaced by the same generator.
#[derive(Clone, Copy)]
pub struct Rng(pub u32);

impl Rng {
    pub const SEED: u32 = 0x2545_f491;

    #[inline(always)]
    pub fn rand(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x >> 1
    }

    /// mbelib's `mbe_rand`: `(float) rand() / (float) RAND_MAX`, and RAND_MAX as a float is 2³¹.
    #[inline]
    pub fn unit(&mut self) -> f32 {
        self.rand() as f32 / 2_147_483_648.0
    }

    /// mbelib's `mbe_rand_phase`: from -π to π.
    pub fn phase(&mut self) -> f32 {
        self.unit() * (PI * 2.0) - PI
    }

    /// Three `rand()`s summed in integers, each halved so the sum fits (as a float it is their half-sum, to 2⁻³⁰).
    #[inline(always)]
    fn three(&mut self) -> f32 {
        ((self.rand() >> 1) + (self.rand() >> 1) + (self.rand() >> 1)) as f32
    }
}

/// The phases mbelib carries from frame to frame (`PSIl` and `PHIl` of the last frame synthesised), from 1.
#[derive(Clone, Copy)]
pub struct Phases {
    pub psi: [f32; 57],
    pub phi: [f32; 57],
}

impl Phases {
    pub const INIT: Phases = Phases { psi: [FRAC_PI_2; 57], phi: [0.0; 57] };
}

/// A sinusoid a cos(θ + w j), j = 0, 1, 2, …: y(j + 1) = 2 cos(w) y(j) - y(j - 1), one multiply-subtract a sample
/// when two samples are taken at a time (the two registers take turns). 2 cos(w) is rounded to a float, which moves
/// the frequency by up to 3 × 10⁻⁸ / sin(w): fine above [`LOW`], too much below it.
#[derive(Clone, Copy)]
struct Plain {
    prev: f32,
    y: f32,
    k: f32,
}

impl Plain {
    /// Amplitude `a`, (sin θ, cos θ) the first sample's phase, `w` radians a sample.
    fn new(a: f32, (s, c): (f32, f32), w: f32) -> Plain {
        let (sw, cw) = sin_cos(w);
        // y(-1) = a cos(θ - w)
        Plain { prev: a * (c * cw + s * sw), y: a * c, k: 2.0 * cw }
    }
}

/// The same sinusoid by Reinsch's form of the recurrence: d ← d - λ y, y ← y + d, with λ = 4 sin²(w/2), which keeps
/// its relative precision as w gets small (where 2 cos(w) does not): two operations a sample.
#[derive(Clone, Copy)]
struct Reinsch {
    y: f32,
    d: f32,
    lambda: f32,
}

impl Reinsch {
    fn new(a: f32, (s, c): (f32, f32), w: f32) -> Reinsch {
        let (sh, ch) = sin_cos(0.5 * w);
        // y(0) - y(-1) = a (cos θ - cos(θ - w)) = -2 a sin(w/2) sin(θ - w/2)
        Reinsch { y: a * c, d: -2.0 * a * sh * (s * ch - c * sh), lambda: 4.0 * sh * sh }
    }
}

/// One oscillator or a harmonic's three: the next sample, or the next two, summed.
trait Bank: Copy {
    fn next(&mut self) -> f32;
    #[inline(always)]
    fn pair(&mut self) -> (f32, f32) {
        (self.next(), self.next())
    }
}

impl Bank for Plain {
    #[inline(always)]
    fn next(&mut self) -> f32 {
        let y = self.y;
        self.y = self.k * y - self.prev;
        self.prev = y;
        y
    }

    #[inline(always)]
    fn pair(&mut self) -> (f32, f32) {
        let y0 = self.y;
        self.prev = self.k * y0 - self.prev;
        let y1 = self.prev;
        self.y = self.k * y1 - y0;
        (y0, y1)
    }
}

impl Bank for Reinsch {
    #[inline(always)]
    fn next(&mut self) -> f32 {
        let y = self.y;
        self.d -= self.lambda * y;
        self.y = y + self.d;
        y
    }
}

impl<T: Bank> Bank for [T; UV_QUALITY] {
    #[inline(always)]
    fn next(&mut self) -> f32 {
        let a = self[0].next();
        let b = self[1].next();
        let c = self[2].next();
        a + b + c
    }

    #[inline(always)]
    fn pair(&mut self) -> (f32, f32) {
        let a = self[0].pair();
        let b = self[1].pair();
        let c = self[2].pair();
        (a.0 + b.0 + c.0, a.1 + b.1 + c.1)
    }
}

/// `out[i] += window[i] × (bank + noise[i])`, two samples at a time; no window where it is 1.
#[inline(always)]
fn span<B: Bank>(out: &mut [f32], window: Option<&[f32; RAMP]>, noise: Option<&[f32]>, bank: &mut B) {
    let mut b = *bank; // a local, so its state stays in registers
    let (op, ot) = out.as_chunks_mut::<2>();
    match (window, noise) {
        (None, None) => {
            for o in op {
                let (v0, v1) = b.pair();
                o[0] += v0;
                o[1] += v1;
            }
            for o in ot {
                *o += b.next();
            }
        }
        (None, Some(z)) => {
            let (zp, zt) = z.as_chunks::<2>();
            for (o, z) in op.iter_mut().zip(zp) {
                let (v0, v1) = b.pair();
                o[0] += v0 + z[0];
                o[1] += v1 + z[1];
            }
            for (o, z) in ot.iter_mut().zip(zt) {
                *o += b.next() + z;
            }
        }
        (Some(w), None) => {
            let (wp, wt) = w.as_chunks::<2>();
            for (o, w) in op.iter_mut().zip(wp) {
                let (v0, v1) = b.pair();
                o[0] += w[0] * v0;
                o[1] += w[1] * v1;
            }
            for (o, w) in ot.iter_mut().zip(wt) {
                *o += w * b.next();
            }
        }
        (Some(w), Some(z)) => {
            let ((wp, wt), (zp, zt)) = (w.as_chunks::<2>(), z.as_chunks::<2>());
            for ((o, w), z) in op.iter_mut().zip(wp).zip(zp) {
                let (v0, v1) = b.pair();
                o[0] += w[0] * (v0 + z[0]);
                o[1] += w[1] * (v1 + z[1]);
            }
            for ((o, w), z) in ot.iter_mut().zip(wt).zip(zt) {
                *o += w * (b.next() + z);
            }
        }
    }
    *bank = b;
}

/// A side's random levels: the previous side's (samples 0 to 104) and this side's (56 to 159).
type Noise<'a> = Option<(&'a [f32; PREV_TO], &'a [f32; N - CUR_FROM])>;

/// The previous frame's side of a harmonic (samples 0 to 104, the bank started at sample 0) or this frame's (56 to
/// 159, the bank started at sample 56).
#[inline(always)]
fn run<B: Bank>(out: &mut [f32; N], mut b: B, previous: bool, noise: Noise) {
    if previous {
        let (one, down) = out[..PREV_TO].split_at_mut(CUR_FROM);
        let z = noise.map(|z| z.0.split_at(CUR_FROM));
        span(one, None, z.map(|z| z.0), &mut b);
        span(down, Some(&RAMP_DOWN), z.map(|z| z.1), &mut b);
    } else {
        let (up, one) = out[CUR_FROM..].split_at_mut(RAMP);
        let z = noise.map(|z| z.1.split_at(RAMP));
        span(up, Some(&RAMP_UP), z.map(|z| z.0), &mut b);
        span(one, None, z.map(|z| z.1), &mut b);
    }
}

/// One side of a voiced harmonic: the previous frame's cosine, ml cos(w n + φ), or this frame's,
/// ml cos(w (n - 160) + φ).
fn voiced(out: &mut [f32; N], ml: f32, w: f32, phi: f32, previous: bool) {
    if ml == 0.0 {
        return; // adds zeros
    }
    // the phase at the side's first sample, exactly: φ, or φ - 104 w at sample 56
    let t = if previous { turns(phi) } else { turns(phi).wrapping_sub(turns(w).wrapping_mul((N - CUR_FROM) as u32)) };
    let sc = sin_cos_turns(t);
    if w < LOW {
        run(out, Reinsch::new(ml, sc, w), previous, None);
    } else {
        run(out, Plain::new(ml, sc, w), previous, None);
    }
}

/// An unvoiced side's gain, mbelib's uvsine × ml × qfactor.
fn uv_gain(ml: f32) -> f32 {
    UV_SINE * ml * QFACTOR
}

/// The scale of an unvoiced side's random levels ([`Rng::three`]) when the harmonic is above 2700 Hz: mbelib's
/// (l w0 - threshold) × 2 / RAND_MAX, times the side's gain.
fn noise_scale(w0: f32, l: usize, ml: f32) -> Option<f32> {
    let w0l = w0 * l as f32;
    (w0l > UV_THRESHOLD).then(|| uv_gain(ml) * ((w0l - UV_THRESHOLD) * 2.0) * (1.0 / 1_073_741_824.0))
}

/// The random levels of a band, in mbelib's order (each sample: the previous side's three, then this side's), into
/// each side's buffer where its window is not zero.
fn draw_noise(state: &mut Rng, p: Option<f32>, c: Option<f32>, np: &mut [f32; PREV_TO], nc: &mut [f32; N - CUR_FROM]) {
    let mut r = *state; // in a register, not stored back every draw
    match (p, c) {
        (Some(sp), Some(sc)) => {
            for z in &mut np[..CUR_FROM] {
                *z = r.three() * sp;
                r.three();
            }
            for (zp, zc) in np[CUR_FROM..].iter_mut().zip(&mut nc[..RAMP]) {
                *zp = r.three() * sp;
                *zc = r.three() * sc;
            }
            for z in &mut nc[RAMP..] {
                r.three();
                *z = r.three() * sc;
            }
        }
        (Some(sp), None) => {
            for z in np.iter_mut() {
                *z = r.three() * sp;
            }
            for _ in PREV_TO..N {
                r.three();
            }
        }
        (None, Some(sc)) => {
            for _ in 0..CUR_FROM {
                r.three();
            }
            for z in nc.iter_mut() {
                *z = r.three() * sc;
            }
        }
        (None, None) => {}
    }
    *state = r;
}

/// One side of an unvoiced harmonic: mbelib's three cosines at w0 (l - ⅓), w0 l and w0 (l + ⅓), each from its
/// random phase at sample 0, and the random levels drawn for it.
fn unvoiced(out: &mut [f32; N], w0: f32, l: usize, ml: f32, rphase: &[f32; UV_QUALITY], previous: bool, noise: Noise) {
    if ml == 0.0 {
        return; // adds zeros: mbelib scales the random levels by ml too
    }
    let g = uv_gain(ml);
    let w: [f32; UV_QUALITY] = core::array::from_fn(|i| w0 * (l as f32 + i as f32 * UV_STEP - UV_OFFSET));
    let at = |i: usize| sin_cos(if previous { rphase[i] } else { rphase[i] + CUR_FROM as f32 * w[i] });
    // all three in one form, by the lowest one's frequency
    if w[0] < LOW {
        run(out, core::array::from_fn(|i| Reinsch::new(g, at(i), w[i])), previous, noise);
    } else {
        run(out, core::array::from_fn(|i| Plain::new(g, at(i), w[i])), previous, noise);
    }
}

fn rphases(rng: &mut Rng) -> [f32; UV_QUALITY] {
    core::array::from_fn(|_| rng.phase())
}

/// mbelib's `mbe_synthesizeSpeechf`: `out` from `cur` and the last frame synthesised, `prev` and `phases` (which
/// become this frame's). Like mbelib it also zeroes the harmonics one frame has and the other doesn't, in both.
pub fn synthesize(out: &mut [f32; N], cur: &mut Parms, prev: &mut Parms, phases: &mut Phases, rng: &mut Rng) {
    let num_uv = cur.vl[1..cur.l + 1].iter().filter(|&&v| !v).count();
    let (cw0, pw0) = (cur.w0, prev.w0);
    out.fill(0.0);
    let maxl = if cur.l > prev.l {
        for l in prev.l + 1..cur.l + 1 {
            prev.ml[l] = 0.0;
            prev.vl[l] = true;
        }
        cur.l
    } else {
        for l in cur.l + 1..prev.l + 1 {
            cur.ml[l] = 0.0;
            cur.vl[l] = true;
        }
        prev.l
    };

    // phases: carried on at the mean frequency, and above the first quarter of the harmonics jittered by the number
    // of unvoiced ones. ψ is only read here, so it moves on in place; the last frame's φ is still wanted below.
    let mut phi = phases.phi;
    for l in 1..57 {
        let psi = phases.psi[l] + (pw0 + cw0) * ((l * N) as f32 / 2.0);
        phases.psi[l] = psi;
        phi[l] = if l <= cur.l / 4 { psi } else { psi + num_uv as f32 * rng.phase() / cur.l as f32 };
    }

    let (mut np, mut nc) = ([0f32; PREV_TO], [0f32; N - CUR_FROM]);
    for l in 1..maxl + 1 {
        let (cv, pv) = (cur.vl[l], prev.vl[l]);
        let (cml, pml) = (cur.ml[l], prev.ml[l]);
        let (cw0l, pw0l) = (cw0 * l as f32, pw0 * l as f32);
        if !cv && pv {
            let r = rphases(rng);
            let c = noise_scale(cw0, l, cml);
            draw_noise(rng, None, c, &mut np, &mut nc);
            voiced(out, pml, pw0l, phases.phi[l], true);
            unvoiced(out, cw0, l, cml, &r, false, c.map(|_| (&np, &nc)));
        } else if cv && !pv {
            let r = rphases(rng);
            let p = noise_scale(pw0, l, pml);
            draw_noise(rng, p, None, &mut np, &mut nc);
            voiced(out, cml, cw0l, phi[l], false);
            unvoiced(out, pw0, l, pml, &r, true, p.map(|_| (&np, &nc)));
        } else if cv || pv {
            voiced(out, pml, pw0l, phases.phi[l], true);
            voiced(out, cml, cw0l, phi[l], false);
        } else {
            let (r, r2) = (rphases(rng), rphases(rng));
            let (p, c) = (noise_scale(pw0, l, pml), noise_scale(cw0, l, cml));
            draw_noise(rng, p, c, &mut np, &mut nc);
            unvoiced(out, pw0, l, pml, &r, true, p.map(|_| (&np, &nc)));
            unvoiced(out, cw0, l, cml, &r2, false, c.map(|_| (&np, &nc)));
        }
    }
    phases.phi = phi;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// mbelib's `Ws`, rebuilt from its rule (0 to 55, k/50 from 55 to 105, 1 to 215, (265 - n)/50 to 265, 0).
    fn ws(n: usize) -> f32 {
        let k = if n < 55 {
            0
        } else if n <= 105 {
            n - 55
        } else if n < 216 {
            50
        } else {
            265usize.saturating_sub(n)
        };
        k as f32 / 50.0
    }

    #[test]
    fn window() {
        for n in 0..N {
            let cur = if n < CUR_FROM { 0.0 } else if n < PREV_TO { RAMP_UP[n - CUR_FROM] } else { 1.0 };
            let prev = if n < CUR_FROM { 1.0 } else if n < PREV_TO { RAMP_DOWN[n - CUR_FROM] } else { 0.0 };
            assert_eq!((cur, prev), (ws(n), ws(n + N)), "n {n}");
        }
    }

    /// Both forms against f64 cosines over a side's 105 samples, across the frequencies synthesis uses: from w0 (1 - ⅓)
    /// at the lowest pitch (0.033) to w0 (L + ⅓) at its highest (3.09), taking samples singly and in pairs. Within
    /// 2 × 10⁻⁵ of the amplitude up to 2.9 radians a sample (3.7 kHz); above it 2 cos(w) nears -2 and the plain
    /// recurrence's error grows as 1 / sin(w), to 6 × 10⁻⁵.
    #[test]
    fn oscillators() {
        let (mut worst, mut worst_top) = (0f64, 0f64);
        for k in 0..400 {
            let w = 0.033 + k as f32 * 0.0077;
            let theta = k as f32 * 0.77 - 3.0;
            let want = |j: usize| (theta as f64 + w as f64 * j as f64).cos();
            let mut e = 0f64;
            if w < LOW {
                let mut o = Reinsch::new(1.0, sin_cos(theta), w);
                (0..PREV_TO).for_each(|j| e = e.max((o.next() as f64 - want(j)).abs()));
            } else {
                let mut o = Plain::new(1.0, sin_cos(theta), w);
                for j in (0..PREV_TO - 1).step_by(2) {
                    let (a, b) = o.pair();
                    e = e.max((a as f64 - want(j)).abs()).max((b as f64 - want(j + 1)).abs());
                }
                e = e.max((o.next() as f64 - want(PREV_TO - 1)).abs());
            }
            if w < 2.9 { worst = worst.max(e) } else { worst_top = worst_top.max(e) }
        }
        assert!(worst < 2e-5 && worst_top < 6e-5, "oscillator off by {worst:e}, above 2.9 by {worst_top:e}");
    }
}
