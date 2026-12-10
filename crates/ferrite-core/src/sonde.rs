//! Weather radiosondes, received (the decoder: `usonde`): the decoder slot's state for them, and what crosses from
//! the DSP task to the UI task.
//!
//! The manual has no chapter for it. These are the rules the code follows and the tests name:
//!
//! - **SONDE-1:** MENU 0 4 6 opens the Radiosondes screen (the last of Decoders: Tools is full at nine).
//! - **SONDE-2:** While the screen is open the radio listens for sondes: narrow FM, the receive high-pass and
//!   de-emphasis off, the audio to the decoder whatever the squelch says. It starts on the active slot's frequency
//!   when that is in the sondes' band (400 to 406 MHz), else on 403.00 MHz; the knob and UP/DOWN step it by 10 kHz
//!   inside the band ([`step`]), and the slot is not changed. The speaker stays off unless the monitor is latched.
//!   The other chip sleeps; watch, scans, Battery Save's sleeps and the other decoders wait, as for ACARS. BACK
//!   leaves, and everything resumes. Not in Low Power Mode.
//! - **SONDE-3:** The decoder runs once the radio says it listens there, for Vaisala RS41 and Graw DFM at once.
//!   Each frame gives the sonde's serial number and type, its GPS time and position, how it moves, and what it
//!   measures where its calibration has come (an RS41's takes up to 51 frames); a DFM's serial number takes up to
//!   16 s. A sonde whose frames are heard but not decoded shows as a signal ([`Heard::Signal`]).
//! - **SONDE-4:** A position is believed only if the sonde has a fix, it is not at 0, 0, its height is under 50 km
//!   ([`MAX_ALT_M`]), and it is within 300 m/s ([`MAX_SPEED_MS`]) of that sonde's last one (sondes send nonsense
//!   now and then, and a damaged frame can pass its checks by luck). With the radio's clock set, a report whose
//!   time is more than three hours from it ([`MAX_CLOCK_S`]) is not believed either. An RS41-SGM's position is
//!   encrypted and the screen says so.
//! - **SONDE-5:** The screen shows the frequency and the signal level, whether a sonde is being received now (one
//!   decoded in the last 3 s), or a signal that doesn't decode, or nothing; then the newest sonde (◀▶ show the
//!   others kept): its type and serial number, how long ago it was heard, its fix in words (no fix, encrypted),
//!   its position, the distance and bearing to it from the radio's own position where it has one, its height as
//!   GPS gives it (above the GPS's model of the earth, not sea level), climb, speed and course, what it measures,
//!   and its frame. Four sondes are kept (RAM only), the newest first.

pub use usonde;
use usonde::{Kind, Receiver, Report};

use crate::freq::Freq10;

/// SONDE-2: the band the screen tunes in, 10 Hz units.
pub const BAND: (Freq10, Freq10) = (40_000_000, 40_600_000);
/// SONDE-2: where it listens when the active slot isn't in the band.
pub const START: Freq10 = 40_300_000;
/// SONDE-2: a step of the knob.
pub const STEP: Freq10 = 1_000;

/// SONDE-4: a position higher than this is not believed (m).
pub const MAX_ALT_M: i32 = 50_000;
/// SONDE-4: nor one this fast from the sonde's last (m/s).
pub const MAX_SPEED_MS: u32 = 300;
/// SONDE-4: nor a report whose time is this far from the radio's clock (s).
pub const MAX_CLOCK_S: u32 = 3 * 3600;

/// Whether this image has the sonde receiver ([`crate::EXTRAS`]: all but the bench radio's). The screen says so
/// there.
pub const BUILT: bool = crate::EXTRAS;

/// An RS41's type as its calibration names it: characters at the most.
pub const MODEL: usize = 9;

/// How often a sonde that is heard but not decoded is told ([`Heard::Signal`]), ms.
pub const SIGNAL_MS: u32 = 1500;
/// An RS41's type is told again every this many frames ([`Heard::Model`]).
pub const MODEL_EVERY: u16 = 16;

/// SONDE-2: where the screen listens first: the active slot's frequency in the band, on a step; else [`START`].
pub fn start(slot: Freq10) -> Freq10 {
    if (BAND.0..=BAND.1).contains(&slot) {
        slot / STEP * STEP
    } else {
        START
    }
}

/// SONDE-2: `f` moved `by` steps, kept in the band (it stops at the edges).
pub fn step(f: Freq10, by: i32) -> Freq10 {
    let n = (f.clamp(BAND.0, BAND.1) / STEP) as i64 + by as i64;
    (n.clamp((BAND.0 / STEP) as i64, (BAND.1 / STEP) as i64) as Freq10) * STEP
}

/// What the sonde receiver heard, for the UI task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Heard {
    /// SONDE-3: a frame's report.
    Report(Report),
    /// SONDE-3: a sonde's frames are coming in but none has given a report for [`SIGNAL_MS`].
    Signal(Kind),
    /// SONDE-3: the RS41's type from its calibration (`RS41-SGP`), once it has come: `len` characters of `name`.
    /// Told when it is first known and again every [`MODEL_EVERY`] frames (the UI task's queue is two deep, and
    /// one that was full must not lose the type for good).
    Model { serial: [u8; 8], name: [u8; MODEL], len: u8 },
}

const _: () = assert!(core::mem::size_of::<Heard>() <= 64);

/// The decoder slot's state for sondes.
pub struct Rx {
    rx: Receiver,
    /// Samples since the last thing told.
    quiet: u32,
    /// Samples between two [`Heard::Signal`]s.
    every: u32,
    /// The RS41's type was told (for the calibration now being gathered).
    model: bool,
}

impl Rx {
    /// The receiver's state is made in every build (the slot's size doesn't depend on the build).
    pub const fn new(rate_hz: u32) -> Self {
        Rx { rx: Receiver::new(rate_hz), quiet: 0, every: rate_hz / 1000 * SIGNAL_MS, model: false }
    }

    /// One sample of the discriminator's audio.
    #[inline]
    pub fn push(&mut self, x: i16, mut found: impl FnMut(Heard)) {
        if !BUILT {
            return; // nothing below is linked
        }
        let mut got = None;
        self.rx.push(x, |r| got = Some(r));
        self.quiet = self.quiet.saturating_add(1);
        if let Some(r) = got {
            self.report(r, &mut found);
        } else if self.quiet >= self.every {
            if let Some(k) = self.rx.sync() {
                self.quiet = 0;
                found(Heard::Signal(k));
            }
        }
    }

    /// Once a frame: the report, and the RS41's type when its calibration first has it and now and then after.
    #[inline(never)]
    fn report(&mut self, r: Report, found: &mut impl FnMut(Heard)) {
        self.quiet = 0;
        found(Heard::Report(r));
        let usonde::Sonde::Rs41 { serial } = r.sonde else { return };
        match self.rx.rs41_calibration().kind() {
            None => self.model = false, // another sonde's table has started
            Some((name, n)) if !self.model || r.frame.is_multiple_of(MODEL_EVERY) => {
                self.model = true;
                found(Heard::Model { serial, name, len: n.min(MODEL) as u8 });
            }
            Some(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sonde_2_the_knob_stays_in_the_band() {
        assert_eq!(start(40_256_000), 40_256_000);
        assert_eq!(start(40_256_250), 40_256_000, "onto a step");
        assert_eq!(start(14_552_500), START);
        assert_eq!(start(43_350_000), START);
        assert_eq!(step(START, 1), 40_301_000);
        assert_eq!(step(START, -3), 40_297_000);
        assert_eq!(step(BAND.1, 1), BAND.1);
        assert_eq!(step(BAND.0, -1000), BAND.0);
        assert_eq!(step(BAND.0, 1000), BAND.1);
    }

    /// SONDE-3: through the decoder slot, in the DSP task's blocks: a sonde that appears is told as a signal while
    /// its first frame comes in, then its report; the frame after it is a report alone.
    #[cfg(not(feature = "lean"))]
    #[test]
    fn sonde_3_a_signal_then_its_reports() {
        extern crate std;
        use crate::decoders::{Claim, Decoder, Found, RATE_HZ};
        use std::vec::Vec;
        use usonde::encode;
        let mut f = encode::Rs41 {
            serial: *b"S3450125",
            frame: 1234,
            week: 2400,
            tow_ms: 43_200_000,
            ecef: [384_923_100, 65_432_100, 504_321_000],
            vel: [100, -200, 500],
            sats: 9,
            extended: false,
            encrypted: false,
            gnss: None,
        };
        let mut audio: Vec<i16> = std::vec![0; 2 * RATE_HZ as usize];
        for _ in 0..2 {
            let (mut bytes, mut bits) = ([0; usonde::rs41::EXT_LEN], Vec::new());
            let n = encode::rs41(&f, &mut bytes);
            encode::rs41_preamble(|b| bits.push(b));
            encode::rs41_bits(&bytes[..n], |b| bits.push(b));
            audio.extend(bits.iter().flat_map(|&b| [if b { 3000 } else { -3000 }; 5]));
            audio.extend([0; RATE_HZ as usize * 2 / 5]); // the gap between an RS41's bursts
            f.frame += 1;
        }
        let mut slot = Decoder::Off;
        slot.set(Claim::Sonde, crate::msg::DecoderKind::Off);
        assert_eq!(slot.claim(), Claim::Sonde);
        let mut got = Vec::new();
        for block in audio.chunks(crate::audio::BLOCK_OUT) {
            slot.push(block, |f| match f {
                Found::Sonde(h) => got.push(*h),
                _ => panic!("another decoder's"),
            });
        }
        let frames: Vec<_> = got
            .iter()
            .map(|h| match h {
                Heard::Signal(k) => (*k, 0),
                Heard::Report(r) => {
                    assert_eq!(r.sonde, usonde::Sonde::Rs41 { serial: *b"S3450125" });
                    assert_eq!(r.gps, usonde::Gps::Fix);
                    (r.kind(), r.frame)
                }
                Heard::Model { .. } => panic!("no calibration in one frame"),
            })
            .collect();
        assert_eq!(frames, [(Kind::Rs41, 0), (Kind::Rs41, 1234), (Kind::Rs41, 1235)]);
    }
}
