//! # umbe
//!
//! A multi-band excitation (MBE) vocoder's decoder for microcontrollers: D-STAR's voice frames to speech. Part of
//! udigimodes: `no_std`, no allocation, single-precision floats (the radio's FPU has no doubles).
//!
//! [`Decoder`] takes each 72-bit voice frame as it was sent (`udstar::Event::Voice`: bit k is bit k % 8 of byte
//! k / 8) and gives 20 ms of speech, 160 samples at 8000 samples/s, and a [`Report`] of what the frame was.
//!
//! It is a port of mbelib 1.3's AMBE 3600x2400 decoder (`mbe_processAmbe3600x2400Framef`), fed the way DSD's
//! `processDSTAR` feeds it, with mbelib's uvquality 3. Its bit layout and tables are mbelib's reverse-engineered
//! ones: D-STAR's vocoder (DVSI's AMBE) has no public specification. Its sound is mbelib's, known to be well below a
//! DVSI chip's on D-STAR.
//!
//! - [`frame`]: de-interleave (DSD's), the two Golay words, the scrambler: 49 parameter bits and errors corrected.
//! - `params`: those bits to the fundamental and each harmonic's voicing and magnitude, predicted from the last
//!   frame; repeats and mutes.
//! - `synth`: the harmonics to speech.
//!
//! mbelib and DSD are Copyright (C) 2010 mbelib Author and DSD Author, under the ISC licences in
//! `LICENSE-mbelib.txt` and `LICENSE-dsd.txt`.

#![no_std]

mod fmath;
pub mod frame;
mod params;
mod synth;
mod tables;

use core::fmt;

use params::Parms;
use synth::{Phases, Rng};

/// Samples a frame (20 ms at 8000 samples/s).
pub const SAMPLES: usize = synth::N;
/// The output's sample rate.
pub const RATE_HZ: u32 = 8000;

/// What a frame was, as mbelib's error string tells it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Speech, decoded.
    Voice,
    /// More than 3 bits corrected: the last good frame's model again, the nth time in a row (1 to 3). mbelib's `R`.
    Repeat(u8),
    /// A fourth repeat in a row: silence, and the model starts over. mbelib's `RM`.
    Mute,
    /// A tone frame (single tones 5 to 122, 31.25 Hz each; dual tones 128 to 163). mbelib plays silence for it and
    /// starts over. mbelib's `T`.
    Tone { index: u8, volume: u8 },
    /// A tone frame with an index mbelib rejects; mbelib calls it a silence frame. The same `T` and silence.
    Silence { index: u8, volume: u8 },
}

/// One frame's outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Report {
    /// The 49 parameter bits after error correction, mbelib's `ambe_d`: `ambe_d[i]` is bit i. Bit 24 is C1's
    /// overall parity in D-STAR's coding; mbelib does not read it.
    pub bits: u64,
    /// Data bits corrected in the first Golay word (mbelib's `errs`), and in both (`errs2`, 0 to 6).
    pub c0_errors: u8,
    pub errors: u8,
    pub kind: Kind,
}

/// mbelib's error string: one `=` a corrected bit, then `R`, `RM` or `T`.
impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for _ in 0..self.errors {
            f.write_str("=")?;
        }
        f.write_str(match self.kind {
            Kind::Voice => "",
            Kind::Repeat(_) => "R",
            Kind::Mute => "RM",
            Kind::Tone { .. } | Kind::Silence { .. } => "T",
        })
    }
}

/// The model of the frame just decoded: after a tone or mute, mbelib's starting model (30 harmonics, all zero).
pub struct Harmonics<'a> {
    /// The fundamental in radians a sample (2π f / 8000).
    pub w0: f32,
    /// Harmonic 1 up: its magnitude after mbelib's spectral enhancement, and whether it is voiced.
    pub magnitude: &'a [f32],
    pub voiced: &'a [bool],
}

/// D-STAR's voice decoder: one per stream, about 2 KB, all its state.
#[derive(Clone)]
pub struct Decoder {
    /// mbelib's `cur_mp`, `prev_mp` and `prev_mp_enhanced`.
    cur: Parms,
    prev: Parms,
    prev_enh: Parms,
    phases: Phases,
    rng: Rng,
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Decoder {
    pub const fn new() -> Self {
        Decoder { cur: Parms::INIT, prev: Parms::INIT, prev_enh: Parms::INIT, phases: Phases::INIT, rng: Rng(Rng::SEED) }
    }

    /// Back to the starting model (mbelib's `mbe_initMbeParms`), as after a mute. The random sequence goes on.
    pub fn reset(&mut self) {
        // copied from named statics: the firmware keeps unnamed constants in slow flash
        use tables::per_frame::{INIT_PARMS, INIT_PHASES};
        self.cur = INIT_PARMS;
        self.prev = INIT_PARMS;
        self.prev_enh = INIT_PARMS;
        self.phases = INIT_PHASES;
    }

    /// One frame to 160 samples, with mbelib's output gain (×7) and clipping (±32760).
    pub fn decode(&mut self, frame: &[u8; 9], out: &mut [i16; SAMPLES]) -> Report {
        let mut f = [0f32; SAMPLES];
        let r = self.decode_f32(frame, &mut f);
        to_i16(&f, out);
        r
    }

    /// One frame to 160 samples as mbelib computes them, before its output gain (speech peaks near ±4700).
    pub fn decode_f32(&mut self, frame: &[u8; 9], out: &mut [f32; SAMPLES]) -> Report {
        let (bits, c0, all) = frame::decode(frame);
        let kind = match params::decode(bits, &mut self.cur, &mut self.prev) {
            Some(t) => {
                out.fill(0.0);
                self.reset();
                let valid = (5..=122).contains(&t.index) || (128..=163).contains(&t.index);
                if valid { Kind::Tone { index: t.index, volume: t.volume } } else { Kind::Silence { index: t.index, volume: t.volume } }
            }
            None => {
                if all > 3 {
                    self.cur = self.prev;
                    self.cur.repeat += 1;
                } else {
                    self.cur.repeat = 0;
                }
                if self.cur.repeat <= 3 {
                    self.prev = self.cur;
                    params::enhance(&mut self.cur);
                    synth::synthesize(out, &mut self.cur, &mut self.prev_enh, &mut self.phases, &mut self.rng);
                    self.prev_enh = self.cur;
                    if self.cur.repeat == 0 { Kind::Voice } else { Kind::Repeat(self.cur.repeat) }
                } else {
                    out.fill(0.0);
                    self.reset();
                    Kind::Mute
                }
            }
        };
        Report { bits, c0_errors: c0 as u8, errors: all as u8, kind }
    }

    /// The model of the frame just decoded.
    pub fn harmonics(&self) -> Harmonics<'_> {
        let l = self.cur.l;
        Harmonics { w0: self.cur.w0, magnitude: &self.cur.ml[1..=l], voiced: &self.cur.vl[1..=l] }
    }
}

/// mbelib's `mbe_floattoshort`: ×7, clipped to ±32760, the fraction dropped.
pub fn to_i16(x: &[f32; SAMPLES], out: &mut [i16; SAMPLES]) {
    for (o, &v) in out.iter_mut().zip(x) {
        let a = 7.0 * v;
        *o = a.clamp(-32760.0, 32760.0) as i16;
    }
}
