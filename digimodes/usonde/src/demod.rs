//! Discriminator audio to symbols. Integer only.
//!
//! Both sondes send two-level FSK, so after an FM discriminator a symbol is the audio's level:
//! 1. **Average over one symbol**: a running sum over the last `floor(rate / baud)` samples ([`Ring`] holds them,
//!    shared by both slicers). Never longer than a symbol: on DFM at 9.6 samples a half-symbol, 10 samples lost a
//!    third of a recording's frames where 9 lost almost none.
//! 2. **Threshold** half-way between a peak and a valley tracker. Each follows a new extreme at once and lets go
//!    towards the other, so a frequency offset (DC) does not matter, and the threshold comes down onto a burst
//!    after the noise between bursts. They run at two speeds ([`Slicer::hold`]): looking for a header they let go
//!    in about 8 symbols, because a sonde without a preamble starts its header straight after noise twice its
//!    level and a third of its swing off frequency; holding a frame, in about 64 symbols, which reads long runs
//!    right.
//! 3. **Recover the clock** with a digital PLL pulled part of the way to each crossing of the threshold (a quarter
//!    looking, an eighth holding; the crossing's time interpolated between samples), **at most half a sample per
//!    crossing**: without the cap, one noise
//!    crossing after a long run of equal symbols slipped the clock a symbol and wrecked the rest of a frame. The
//!    symbol is taken half-way between crossings, its value interpolated back to the exact middle.
//!
//! Audio must be flat, from a discriminator: no de-emphasis, no high-pass.

/// Longest average, in samples: 2500 half-symbols/s (DFM) at 48000 samples/s is 19, rounded up to a power of two.
pub const RING: usize = 32;

/// The last [`RING`] samples.
#[derive(Clone)]
pub struct Ring {
    buf: [i16; RING],
    pos: u8,
}

impl Ring {
    pub const fn new() -> Self {
        Ring { buf: [0; RING], pos: 0 }
    }

    /// The sample `n` before the newest (0: the newest), `n` below [`RING`].
    #[inline]
    pub fn ago(&self, n: usize) -> i16 {
        self.buf[(self.pos as usize + RING - n) % RING]
    }

    #[inline]
    pub fn push(&mut self, x: i16) {
        self.pos = (self.pos + 1) % RING as u8;
        self.buf[self.pos as usize] = x;
    }
}

/// Audio in, symbols out, for one symbol rate.
#[derive(Clone)]
pub struct Slicer {
    /// Samples averaged.
    len: u8,
    /// Holding a frame: the trackers let go by 2^-decay of their gap a sample (about 64 symbols); looking, 8 times
    /// faster.
    decay: u8,
    held: bool,
    sum: i32,
    /// Peak and valley of the sum, Q8.
    peak: i32,
    valley: i32,
    /// Where the clock is in the symbol: 0 at a boundary, 2^31 half-way.
    phase: u32,
    step: u32,
    /// Last sample's distance from the threshold, Q8.
    d: i32,
}

impl Slicer {
    /// `rate_hz` samples/s, `baud` symbols/s: 4 to 19 samples a symbol.
    pub const fn new(rate_hz: u32, baud: u32) -> Self {
        let len = rate_hz / baud;
        assert!(len >= 4 && len < RING as u32, "4 to 31 samples a symbol");
        Slicer {
            len: len as u8,
            decay: (rate_hz * 64 / baud).ilog2() as u8,
            held: false,
            sum: 0,
            peak: 0,
            valley: 0,
            phase: ((((baud as u64) << 32) / rate_hz as u64) as u32).wrapping_neg(),
            step: (((baud as u64) << 32) / rate_hz as u64) as u32,
            d: 0,
        }
    }

    /// A frame is being read (true), or a header looked for.
    #[inline]
    pub fn hold(&mut self, held: bool) {
        self.held = held;
    }

    /// Samples averaged: the caller gives [`push`](Self::push) the sample that leaves the average,
    /// `ring.ago(window - 1)` before the new one goes in.
    #[inline]
    pub fn window(&self) -> usize {
        self.len as usize
    }

    /// One sample (`x`) and the one leaving the average (`out`); the symbol, when the clock says one is due: its
    /// distance from the threshold at the symbol's middle (positive: the higher level; Q8 of the sum's units).
    #[inline]
    pub fn push(&mut self, x: i16, out: i16) -> Option<i32> {
        self.sum += x as i32 - out as i32;
        let y = self.sum << 8;
        let gap = self.peak - self.valley;
        let decay = if self.held { self.decay } else { self.decay - 3 };
        if y > self.peak {
            self.peak = y;
        } else {
            self.peak -= gap >> decay;
        }
        if y < self.valley {
            self.valley = y;
        } else {
            self.valley += gap >> decay;
        }
        let d = y - ((self.peak >> 1) + (self.valley >> 1));
        let before = self.phase;
        self.phase = self.phase.wrapping_add(self.step);
        if (d >= 0) != (self.d >= 0) && d != self.d {
            // The crossing was `frac` of a sample ago; the clock should read that much of a step now. Pull it part
            // of the way there, half a sample at most.
            let (a, b) = (d.unsigned_abs(), d.abs_diff(self.d));
            let sh = (32 - b.leading_zeros()).saturating_sub(16);
            let frac = ((a >> sh) << 16) / (b >> sh).max(1); // Q16, 0 to 1
            let ideal = ((frac as u64 * self.step as u64) >> 16) as u32;
            let err = self.phase.wrapping_sub(ideal) as i32 >> if self.held { 3 } else { 2 };
            let cap = (self.step >> 1) as i32;
            self.phase = self.phase.wrapping_sub(err.clamp(-cap, cap) as u32);
        }
        let prev = self.d;
        self.d = d;
        if (before as i32) >= 0 && (self.phase as i32) < 0 {
            // Half-way passed `past` ago (under a sample): the value then, between this sample and the last.
            let past = self.phase.wrapping_sub(1 << 31);
            if past < self.step {
                let f = (past >> 8) / (self.step >> 16).max(1); // Q8
                return Some(d - (((d - prev) as i64 * f as i64) >> 8) as i32);
            }
            return Some(d);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::vec::Vec;

    /// Symbols as a square wave, a few samples' offset, `amp` and `dc`: every symbol back, none twice.
    fn run(rate: u32, baud: u32, amp: i32, dc: i32, symbols: &[bool]) -> Vec<bool> {
        let mut ring = Ring::new();
        let mut s = Slicer::new(rate, baud);
        let mut out = Vec::new();
        let n = symbols.len() as u64 * rate as u64 / baud as u64;
        for i in 0..n {
            let k = (i * baud as u64 / rate as u64) as usize;
            let x = (if symbols[k] { amp } else { -amp } + dc) as i16;
            let gone = ring.ago(s.window() - 1);
            ring.push(x);
            if let Some(v) = s.push(x, gone) {
                out.push(v > 0);
            }
        }
        out
    }

    #[test]
    fn square_wave_every_rate() {
        let mut r = 12345u32;
        let symbols: Vec<bool> = (0..2000)
            .map(|i| {
                r ^= r << 13;
                r ^= r >> 17;
                r ^= r << 5;
                i % 2 == 0 && i < 200 || i >= 200 && r & 1 != 0
            })
            .collect();
        for (rate, baud) in [(19200, 4800), (24000, 4800), (48000, 4800), (24000, 2500), (48000, 2500), (19200, 2500)] {
            for (amp, dc) in [(4000, 0), (-4000, 1500), (300, -200)] {
                let got = run(rate, baud, amp, dc, &symbols);
                let want: Vec<bool> = symbols.iter().map(|&b| b == (amp > 0)).collect();
                // the first symbols go to settling; then each one, in step
                let at = got.len() - 1500;
                let tail = &got[at..];
                let pos = (0..want.len() - tail.len() + 1).find(|&p| want[p..p + tail.len()] == *tail);
                assert!(pos.is_some(), "{rate} Hz, {baud} baud, amp {amp}, dc {dc}");
                assert!(got.len().abs_diff(symbols.len()) <= 2, "{rate} {baud}: {} symbols", got.len());
            }
        }
    }
}
