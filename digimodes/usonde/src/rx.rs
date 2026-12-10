//! Audio to reports: both sonde types at once.
//!
//! One receiver listens for RS41 and DFM together, so a band scan learns which sonde is on a channel without
//! being told: two slicers on the same audio (4800 symbols/s for RS41, 2500 half-symbols/s for DFM; one ring of
//! samples serves both), each feeding its type's framing. The cost is the second slicer, about 30 operations a
//! sample; a report says which type it is from.

use crate::demod::{Ring, Slicer};
use crate::{dfm, rs41, Kind, Report};

/// Frames counted since the receiver was made.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// RS41 frames reported, and the bytes Reed-Solomon corrected in them.
    pub rs41: u32,
    pub rs41_corrected: u32,
    /// DFM frames received, and those with every codeword good.
    pub dfm: u32,
    pub dfm_clean: u32,
}

/// Audio in, reports out.
#[derive(Clone)]
pub struct Receiver {
    ring: Ring,
    rs41_slicer: Slicer,
    dfm_slicer: Slicer,
    rs41: rs41::Rx,
    dfm: dfm::Rx,
}

impl Receiver {
    /// `rate_hz`: 19200 to 48000 samples/s of discriminator audio.
    pub const fn new(rate_hz: u32) -> Self {
        assert!(rate_hz >= 19200 && rate_hz <= 48000, "rate must be 19200 to 48000 samples/s");
        Receiver {
            ring: Ring::new(),
            rs41_slicer: Slicer::new(rate_hz, rs41::BAUD),
            dfm_slicer: Slicer::new(rate_hz, dfm::BAUD),
            rs41: rs41::Rx::new(),
            dfm: dfm::Rx::new(),
        }
    }

    /// One sample of discriminator audio.
    #[inline]
    pub fn push(&mut self, x: i16, mut found: impl FnMut(Report)) {
        let a = self.ring.ago(self.rs41_slicer.window() - 1);
        let b = self.ring.ago(self.dfm_slicer.window() - 1);
        self.ring.push(x);
        if let Some(v) = self.rs41_slicer.push(x, a) {
            if let Some(r) = self.rs41.bit(v > 0) {
                found(r);
            }
            self.rs41_slicer.hold(self.rs41.busy());
        }
        if let Some(v) = self.dfm_slicer.push(x, b) {
            if let Some(r) = self.dfm.half(v) {
                found(r);
            }
            self.dfm_slicer.hold(self.dfm.busy());
        }
    }

    /// A sonde's frames are coming in, for a scanner: RS41 from the end of a frame's header (80 ms after its burst
    /// starts with the preamble, 13 ms without; measured in `tests/codec.rs`) to the end of the frame (0.52 s
    /// later; 0.85 s for an extended frame), so it is false for about half of each second and a scanner should
    /// hold it for a second. DFM from its first frame's header on, while its frames follow each other (to 0.47 s
    /// after the last).
    pub fn sync(&self) -> Option<Kind> {
        if self.rs41.busy() {
            Some(Kind::Rs41)
        } else if self.dfm.busy() {
            Some(Kind::Dfm)
        } else {
            None
        }
    }

    /// The RS41 calibration table gathered so far: which readings are ready, and the sonde's type, transmit
    /// frequency, firmware and timers. It starts again when another RS41's serial number comes.
    pub fn rs41_calibration(&self) -> &crate::ptu::Rs41Cal {
        self.rs41.calibration()
    }

    pub fn counts(&self) -> Counts {
        let (rs41, rs41_corrected) = self.rs41.counts();
        let (dfm, dfm_clean) = self.dfm.counts();
        Counts { rs41, rs41_corrected, dfm, dfm_clean }
    }
}

// The decoder slot's bound, on every target.
const _: () = assert!(core::mem::size_of::<Receiver>() <= 2400);
