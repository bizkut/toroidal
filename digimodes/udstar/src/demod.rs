//! Discriminator audio to bits at 4800 bit/s. Integer only.
//!
//! D-STAR's GMSK is two-level FSK with rounded edges, so after an FM discriminator the bits are the audio's level,
//! as POCSAG's are (upocsag's slicer, at one rate):
//! 1. **Average over one bit** (a running sum over a ring of samples). With the discriminator's noise, which rises
//!    with frequency, a whole bit decoded better than any shorter average (5 samples a bit: 1.1 % errors against
//!    1.8 % for 3 samples, same noise).
//! 2. **Threshold** half-way between a peak and a valley tracker, so a frequency offset (DC) does not matter.
//! 3. **Recover the clock** with a digital PLL pulled part of the way to each crossing (its time interpolated
//!    between samples), sampling half-way between crossings.
//!
//! The trackers and the clock run at two speeds ([`Slicer::hold`]):
//! - **Looking for a transmission:** the trackers let go in about 26 bits and the clock moves a quarter of the way.
//!   A transmission opens after noise several times its own level (an open squelch), and the threshold has the 64
//!   bits of bit sync to come down onto the signal.
//! - **Holding one:** the trackers let go 32 times slower (0.17 s) and the clock moves a sixteenth of the way.
//!   Between runs of equal bits the fast trackers creep towards the signal and take the threshold with them, a
//!   quarter of the eye of alternating bits (GMSK leaves those 0.4 of a run's level): on a recording of a repeater
//!   that was 0.8 % of the bits wrong, against 0.02 % held.
//!
//! Audio must be flat, from a discriminator: no de-emphasis, no high-pass.

use crate::BAUD;

/// Longest bit, in samples: 4800 bit/s at 48000 samples/s, rounded up to a power of two.
const RING: usize = 16;

/// Audio in, bits out.
#[derive(Clone)]
pub struct Slicer {
    ring: [i16; RING],
    pos: u8,
    len: u8,
    decay: u8,
    held: bool,
    sum: i32,
    peak: i32,
    valley: i32,
    pll: i32,
    step: i32,
    /// Last sample's distance from the threshold.
    d: i32,
}

impl Slicer {
    /// `rate_hz`: 19200 to 48000 samples/s (4 to 10 samples a bit).
    pub const fn new(rate_hz: u32) -> Self {
        assert!(rate_hz >= 19200 && rate_hz <= 48000, "rate must be 19200 to 48000 samples/s");
        Slicer {
            ring: [0; RING],
            pos: 0,
            len: ((rate_hz + BAUD / 2) / BAUD) as u8,
            decay: (rate_hz / 150).ilog2() as u8,
            held: false,
            sum: 0,
            peak: 0,
            valley: 0,
            pll: 0,
            step: (((BAUD as u64) << 32).div_ceil(rate_hz as u64)) as u32 as i32,
            d: 0,
        }
    }

    /// A transmission is held (true), or looked for.
    pub fn hold(&mut self, held: bool) {
        self.held = held;
    }

    /// One sample; the bit, when the clock says one is due (true: the higher level).
    pub fn push(&mut self, x: i16) -> Option<bool> {
        let pos = self.pos as usize;
        self.pos = (self.pos + 1) % RING as u8;
        self.sum += x as i32 - self.ring[(pos + RING - self.len as usize) % RING] as i32;
        self.ring[pos] = x;
        let y = self.sum;
        let (decay, pull) = if self.held { (self.decay + 5, 4) } else { (self.decay, 2) };
        if y > self.peak {
            self.peak += (y - self.peak) >> 1;
        } else {
            self.peak -= (self.peak - y) >> decay;
        }
        if y < self.valley {
            self.valley -= (self.valley - y) >> 1;
        } else {
            self.valley += (y - self.valley) >> decay;
        }
        let d = y - ((self.peak >> 1) + (self.valley >> 1));
        let high = d > 0;
        let before = self.pll;
        self.pll = self.pll.wrapping_add(self.step);
        if high != (self.d > 0) {
            // The crossing was a fraction of a sample ago (linear interpolation, Q8); the clock should read that
            // fraction of a step now. Pull it part of the way there.
            let t = (d.unsigned_abs() << 8) / (d - self.d).unsigned_abs().max(1);
            let ideal = (self.step >> 8) * t as i32;
            self.pll = self.pll.wrapping_sub(self.pll.wrapping_sub(ideal) >> pull);
        }
        self.d = d;
        (before >= 0 && self.pll < 0).then_some(high)
    }
}
