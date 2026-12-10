//! The 49 parameter bits to the model: the fundamental, the harmonics' voicing and magnitudes.
//!
//! Ported from mbelib 1.3 (`mbe_decodeAmbe2400Parms` in `ambe3600x2400.c`; `mbe_moveMbeParms`,
//! `mbe_useLastMbeParms`, `mbe_initMbeParms` and `mbe_spectralAmpEnhance` in `mbelib.c`), Copyright (C) 2010 mbelib
//! Author, under the ISC licence in `LICENSE-mbelib.txt`.
//!
//! The arithmetic follows mbelib's C operation for operation, in its order, so that results agree to the bit where
//! mbelib computes in `float`. Where it goes through `double` (`M_PI`, `log`, `exp`, `pow`), the value either
//! depends on a small index and comes from a table of what mbelib computes ([`crate::tables`]), or is computed in
//! `f32` here, within a unit or two in the last place.

use crate::fmath::{cos_turns, exp, sqrt, turns};
use crate::tables::per_frame::*;

/// One frame's model, as mbelib's `mbe_parms` (without the phases, which [`crate::synth`] keeps, and the fields
/// mbelib never reads).
#[derive(Clone, Copy)]
pub struct Parms {
    /// The fundamental, radians a sample.
    pub w0: f32,
    /// Harmonics: 9 to 56.
    pub l: usize,
    /// Each harmonic's voicing and magnitude, from 1; 0 is scratch, as in mbelib.
    pub vl: [bool; 57],
    pub ml: [f32; 57],
    /// log2 of each magnitude before the unvoiced scaling. Entry 57 is always 0: mbelib reads one past its 57 when
    /// the previous frame has 56 harmonics, into the always-0 first phase that follows in its struct.
    pub log2ml: [f32; 58],
    /// The gain, for the next frame's prediction.
    pub gamma: f32,
    /// Frames in a row repeated from the last good one.
    pub repeat: u8,
}

impl Parms {
    /// mbelib's starting model (`mbe_initMbeParms`).
    pub const INIT: Parms = Parms { w0: W0_INIT, l: 30, vl: [false; 57], ml: [0.0; 57], log2ml: [0.0; 58], gamma: 0.0, repeat: 0 };
}

/// A tone frame's index and volume (mbelib reads them; it plays silence for every tone frame).
#[derive(Clone, Copy)]
pub struct Tone {
    pub index: u8,
    pub volume: u8,
}

fn bit(d: u64, i: u32) -> usize {
    (d >> i) as usize & 1
}

/// `x + y` and its rounding error (Knuth's two-sum).
fn two_sum(x: f32, y: f32) -> (f32, f32) {
    let s = x + y;
    let v = s - x;
    (s, (x - (s - v)) + (y - v))
}

/// mbelib's `mbe_decodeAmbe2400Parms`: `cur` from the bits, predicted from `prev` (which it also changes, as mbelib
/// does: magnitudes extended to the new number of harmonics, entry 0 set). A tone frame gives its tone and leaves
/// the model for the caller to reset.
pub fn decode(d: u64, cur: &mut Parms, prev: &mut Parms) -> Option<Tone> {
    cur.repeat = prev.repeat;
    let b0 = bit(d, 0) << 6 | bit(d, 1) << 5 | bit(d, 2) << 4 | bit(d, 3) << 3 | bit(d, 4) << 2 | bit(d, 5) << 1 | bit(d, 48);
    if b0 & 0x7e == 0x7e {
        // tone: bits 6 to 8 pick tone bits 7 to 5 from mbelib's tables
        let def = bit(d, 6) << 2 | bit(d, 7) << 1 | bit(d, 8);
        let index = TONE_T7[def] << 7
            | TONE_T6[def] << 6
            | TONE_T5[def] << 5
            | (bit(d, 9) << 4 | bit(d, 42) << 3 | bit(d, 43) << 2 | bit(d, 10) << 1 | bit(d, 11)) as u8;
        let volume = bit(d, 12) << 7 | bit(d, 13) << 6 | bit(d, 14) << 5 | bit(d, 15) << 4 | bit(d, 16) << 3 | bit(d, 44) << 2 | bit(d, 45) << 1 | bit(d, 17);
        // mbelib also sets a silence model for an invalid index; its caller resets the model either way
        return Some(Tone { index, volume: volume as u8 });
    }

    // fundamental, harmonics, voicing
    let f0 = F0[b0];
    cur.w0 = W0[b0];
    let unvc = 0.2046 / sqrt(cur.w0);
    let l_cur = L_TABLE[b0] as usize;
    cur.l = l_cur;
    let vuv = VUV[bit(d, 38) << 3 | bit(d, 39) << 2 | bit(d, 40) << 1 | bit(d, 41)];
    for (l, v) in cur.vl[1..=l_cur].iter_mut().enumerate() {
        // band jl of eight; at most 7 for every b0 (tables test)
        let jl = (((l + 1) * 16) as f32 * f0) as u32;
        *v = vuv >> jl & 1 != 0;
    }

    // gain
    let b2 = bit(d, 6) << 5 | bit(d, 7) << 4 | bit(d, 8) << 3 | bit(d, 9) << 2 | bit(d, 42) << 1 | bit(d, 43);
    cur.gamma = DG[b2] + 0.5 * prev.gamma;

    // PRBA vector (G1 is 0), and its inverse DCT R1 to R8
    let b3 = bit(d, 10) << 8
        | bit(d, 11) << 7
        | bit(d, 12) << 6
        | bit(d, 13) << 5
        | bit(d, 14) << 4
        | bit(d, 15) << 3
        | bit(d, 16) << 2
        | bit(d, 44) << 1
        | bit(d, 45);
    let b4 = bit(d, 17) << 6 | bit(d, 18) << 5 | bit(d, 19) << 4 | bit(d, 20) << 3 | bit(d, 21) << 2 | bit(d, 46) << 1 | bit(d, 47);
    let (p24, p58) = (&PRBA24[b3], &PRBA58[b4]);
    let gm = [0.0, p24[0] as f32 / 16.0, p24[1] as f32 / 16.0, p24[2] as f32 / 16.0, p58[0], p58[1], p58[2], p58[3]];
    let mut ri = [0f32; 8];
    for (i, r) in ri.iter_mut().enumerate() {
        let mut sum = 0f32;
        for (m, &g) in gm.iter().enumerate() {
            let am = if m == 0 { 1.0 } else { 2.0 };
            sum += am * g * COS8[i * 8 + m];
        }
        *r = sum;
    }

    // each block's first two coefficients from R, the rest (3 to 6) from the higher-order tables
    let b5 = bit(d, 22) << 3 | bit(d, 23) << 2 | bit(d, 25) << 1 | bit(d, 26);
    let b6 = bit(d, 27) << 3 | bit(d, 28) << 2 | bit(d, 29) << 1 | bit(d, 30);
    let b7 = bit(d, 31) << 3 | bit(d, 32) << 2 | bit(d, 33) << 1 | bit(d, 34);
    let b8 = bit(d, 35) << 3 | bit(d, 36) << 2 | bit(d, 37) << 1; // its lowest bit unused, as in mbelib
    let hoc = [&HOC[0][b5], &HOC[1][b6], &HOC[2][b7], &HOC[3][b8]];
    let ji = &LMPRBL[l_cur];
    let mut tl = [0f32; 57];
    let mut l = 1;
    for i in 0..4 {
        let j_len = ji[i] as usize;
        let mut cik = [0f32; 7]; // 1 to 6; past 6 they are 0
        cik[1] = 0.5 * (ri[2 * i] + ri[2 * i + 1]);
        cik[2] = RCONST * (ri[2 * i] - ri[2 * i + 1]);
        cik[3..7].copy_from_slice(hoc[i]);
        // inverse DCT of the block; terms past k = 6 add zero, so they are left out
        let kmax = j_len.min(6);
        let at = IDCT_AT[j_len] as usize;
        for j in 0..j_len {
            let mut sum = 0.0 + cik[1]; // as mbelib, from +0 (a -0 coefficient gives +0)
            for k in 2..kmax + 1 {
                sum += 2.0 * cik[k] * IDCT[at + j * (kmax - 1) + k - 2];
            }
            tl[l] = sum;
            l += 1;
        }
    }

    // the prediction from the previous frame's log magnitudes, resampled to this frame's harmonics
    let l_prev = prev.l;
    if l_cur > l_prev {
        for l in l_prev + 1..l_cur + 1 {
            prev.ml[l] = prev.ml[l_prev];
            prev.log2ml[l] = prev.log2ml[l_prev];
        }
    }
    prev.log2ml[0] = prev.log2ml[1];
    prev.ml[0] = prev.ml[1];
    let mut intk = [0u8; 57];
    let mut delta = [0f32; 57];
    let mut sum43 = 0f32;
    let ratio = l_prev as f32 / l_cur as f32;
    for l in 1..l_cur + 1 {
        let flok = ratio * l as f32;
        let k = flok as usize;
        intk[l] = k as u8;
        delta[l] = flok - k as f32;
        sum43 += (1.0 - delta[l]) * prev.log2ml[k] + delta[l] * prev.log2ml[k + 1];
    }
    sum43 *= 0.65 / l_cur as f32;
    let mut sum42 = 0f32;
    for &t in &tl[1..=l_cur] {
        sum42 += t;
    }
    sum42 /= l_cur as f32;
    // mbelib: gamma - 0.5 log2(L) - sum42 in double, then rounded once; here as two-sums, so the same value
    let (hi, lo) = (HALF_LOG2_L[2 * l_cur], HALF_LOG2_L[2 * l_cur + 1]);
    let (t, e1) = two_sum(cur.gamma, -hi);
    let (u, e2) = two_sum(t, -sum42);
    let big_gamma = u + ((e1 + e2) - lo);
    for l in 1..l_cur + 1 {
        let k = intk[l] as usize;
        let c1 = 0.65 * (1.0 - delta[l]) * prev.log2ml[k];
        let c2 = 0.65 * delta[l] * prev.log2ml[k + 1];
        cur.log2ml[l] = tl[l] + c1 + c2 - sum43 + big_gamma;
        let m = exp(0.693 * cur.log2ml[l]);
        cur.ml[l] = if cur.vl[l] { m } else { unvc * m };
    }
    None
}

/// mbelib's `mbe_spectralAmpEnhance`: emphasise the formants, keeping the energy.
pub fn enhance(p: &mut Parms) {
    let l_n = p.l;
    let mut cosl = [0f32; 57];
    let (mut rm0, mut rm1) = (0f32, 0f32);
    for l in 1..l_n + 1 {
        cosl[l] = cos_turns(turns(p.w0 * l as f32));
        let m2 = p.ml[l] * p.ml[l];
        rm0 += m2;
        rm1 += m2 * cosl[l];
    }
    let (r2m0, r2m1) = (rm0 * rm0, rm1 * rm1);
    for l in 1..l_n + 1 {
        if p.ml[l] != 0.0 {
            let a = (r2m0 + r2m1) - 2.0 * rm0 * rm1 * cosl[l];
            let q = K096PI * a / (p.w0 * rm0 * (r2m0 - r2m1));
            // pow(q, 0.25)
            let wl = sqrt(p.ml[l]) * sqrt(sqrt(q));
            if 8 * l <= l_n {
            } else if wl >= 1.2 {
                // mbelib: Wl > 1.2 in double, which for a float is Wl >= 1.2f
                p.ml[l] *= 1.2;
            } else if wl < 0.5 {
                p.ml[l] *= 0.5;
            } else {
                p.ml[l] *= wl;
            }
        }
    }
    let mut sum = 0f32;
    for &m in &p.ml[1..=l_n] {
        let m = m.abs();
        sum += m * m;
    }
    let gamma = if sum == 0.0 { 1.0 } else { sqrt(rm0 / sum) };
    for m in &mut p.ml[1..=l_n] {
        *m *= gamma;
    }
}
