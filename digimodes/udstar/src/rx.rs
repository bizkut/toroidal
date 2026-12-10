//! Audio (or bits) to a transmission's parts.
//!
//! A transmission is the bit sync (64 bits of 1010), the frame sync, the radio header (660 bits), then frames of 72
//! voice bits and 24 data bits; the first frame's data and every 21st after it are the data sync, and after the
//! last voice frame comes the end pattern.
//!
//! - **From the start:** the frame sync behind 17 bits of bit sync, with up to two bits wrong, in either polarity
//!   (receivers differ, and the polarity found is kept for the transmission), then the header. A header whose CRC
//!   is good starts the transmission. One that fails does not on its own (random bits pass for a frame sync about
//!   four times an hour): the data sync a frame later has to be there.
//! - **Joined part-way:** a data sync (one bit wrong at most), then a second one 21 frames on. Noise makes a lone
//!   data sync about once a minute, and a pair almost never.
//! - **Kept:** each data sync is looked for where it is due (four bits wrong at most); two missing in a row end the
//!   transmission as lost. One found exactly anywhere else moves the frame boundary there (a bit slipped).
//! - **Ended:** by the end pattern, by the syncs going missing, by [`Receiver::flush`] (the squelch closed), or by
//!   the next transmission's frame sync.
//!
//! Nothing is reported of a transmission before it is sure: its first event is [`Event::Header`] or
//! [`Event::Sync`], its last [`Event::End`].

use crate::demod::Slicer;
use crate::header::{self, Header, CODED_BITS, CODED_BYTES};
use crate::slow::{Found, Slow, MESSAGE};
use crate::{DATA_BITS, DATA_SYNC, END, FRAME_BITS, FRAME_SYNC, SYNC_FRAMES, VOICE_BITS};

/// How a transmission ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// Its end pattern was heard.
    Normal,
    /// It went away: the data syncs stopped, another transmission started over it, or the caller said so
    /// ([`Receiver::flush`]).
    Lost,
}

/// What the receiver heard.
#[derive(Debug, PartialEq, Eq)]
pub enum Event<'a> {
    /// The radio header, its CRC good. With `again` false it is the one a transmission starts with (`wrong`: the
    /// bits corrected, of 660). With `again` true it is a copy from the data frames (sent every 420 ms or so;
    /// given once, and again if it changes). A repeater rewrites the first and passes on the copy, so their flags
    /// can differ.
    Header { header: Header, wrong: u16, again: bool },
    /// A transmission whose header was not received: joined part-way, or the header's CRC failed. Its data syncs
    /// are there.
    Sync,
    /// A voice frame: 72 bits as sent (bit `k` is bit `k % 8` of byte `k / 8`), AMBE with its error correction.
    Voice(&'a [u8; VOICE_BITS / 8]),
    /// The 20-character message.
    Message(&'a [u8; MESSAGE]),
    /// Data bytes from the data frames (1 to 5 at a time): GPS sentences, D-PRS, a PC's serial data.
    Data(&'a [u8]),
    End(End),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Hunt,
    Header,
    Frames,
}

const SUPERFRAME: u16 = (FRAME_BITS * SYNC_FRAMES) as u16;
const DATA_MASK: u32 = (1 << DATA_BITS) - 1;

/// Audio in, events out. 228 bytes.
#[derive(Clone)]
pub struct Receiver {
    slicer: Slicer,
    /// The last 32 bits as sliced, newest lowest.
    sr: u32,
    /// All ones when the audio's higher level is a 0.
    invert: u32,
    state: State,
    /// Bits of the header so far, or the place in the 21 frames (0: the first bit of the frame whose data is the
    /// sync).
    at: u16,
    /// A transmission is there and reported: a good header, or a data sync where one was due.
    sure: bool,
    /// Data syncs missing in a row.
    missed: u8,
    /// The header's bits, or a frame's (9 bytes of voice, 3 of data).
    buf: [u8; CODED_BYTES],
    slow: Slow,
}

impl Receiver {
    /// `rate_hz`: 19200 to 48000 samples/s.
    pub const fn new(rate_hz: u32) -> Self {
        Receiver { slicer: Slicer::new(rate_hz), sr: 0, invert: 0, state: State::Hunt, at: 0, sure: false, missed: 0, buf: [0; CODED_BYTES], slow: Slow::new() }
    }

    /// A transmission is being received (between its first event and its [`Event::End`]).
    pub fn busy(&self) -> bool {
        self.sure
    }

    /// One sample of discriminator audio.
    pub fn push(&mut self, x: i16, found: impl FnMut(Event)) {
        if let Some(bit) = self.slicer.push(x) {
            self.bit(bit, found);
            // the slicer holds on while a header comes in or a transmission is sure, and looks about otherwise
            self.slicer.hold(self.state == State::Header || self.sure);
        }
    }

    /// The transmission in progress, if any, ends now (the squelch closed).
    pub fn flush(&mut self, mut found: impl FnMut(Event)) {
        if self.sure {
            found(Event::End(End::Lost));
        }
        self.hunt();
        self.slicer.hold(false);
    }

    fn hunt(&mut self) {
        (self.state, self.sure) = (State::Hunt, false);
    }

    /// A pattern in the last bits, in the polarity held (`both`: in either, which is then held), with `wrong` bits
    /// off at most.
    fn sees(&mut self, pattern: u32, mask: u32, wrong: u32, both: bool) -> bool {
        let off = ((self.sr ^ self.invert ^ pattern) & mask).count_ones();
        if off <= wrong {
            return true;
        }
        if both && mask.count_ones() - off <= wrong {
            self.invert = !self.invert;
            return true;
        }
        false
    }

    /// One bit from a slicer (true: the higher level), for a source that has bits already.
    pub fn bit(&mut self, bit: bool, mut found: impl FnMut(Event)) {
        self.sr = self.sr << 1 | bit as u32;
        let bit = (bit as u8) ^ (self.invert as u8 & 1);
        match self.state {
            State::Hunt => {
                if self.sees(FRAME_SYNC, !0, 2, true) {
                    self.header_starts(&mut found);
                } else if self.sees(DATA_SYNC, DATA_MASK, 1, true) {
                    // the frame after the sync's starts with the next bit
                    (self.state, self.at, self.missed) = (State::Frames, FRAME_BITS as u16, 0);
                    self.slow = Slow::new();
                }
            }
            State::Header => {
                let at = self.at as usize;
                self.buf[at / 8] |= bit << (at % 8);
                self.at += 1;
                if self.sees(FRAME_SYNC, !0, 1, true) {
                    // The frame sync again: what was taken for a header was not one (a transmission that stopped
                    // short, or noise), and this is. Header bits pass for it once in 100,000 headers.
                    self.header_starts(&mut found);
                } else if at + 1 == CODED_BITS {
                    let (bytes, wrong) = header::decode(&self.buf);
                    let header = Header::from_bytes(&bytes);
                    (self.state, self.at, self.missed, self.sure) = (State::Frames, 0, 0, header.is_some());
                    if let Some(header) = header {
                        found(Event::Header { header, wrong, again: false });
                    }
                }
            }
            State::Frames => self.frames(bit, &mut found),
        }
    }

    fn header_starts(&mut self, found: &mut impl FnMut(Event)) {
        if self.sure {
            found(Event::End(End::Lost)); // the one before it never said it ended
        }
        (self.state, self.at, self.sure) = (State::Header, 0, false);
        self.buf = [0; CODED_BYTES];
        self.slow = Slow::new();
    }

    fn frames(&mut self, bit: u8, found: &mut impl FnMut(Event)) {
        let (frame, at) = (self.at as usize / FRAME_BITS, self.at as usize % FRAME_BITS);
        if at == 0 {
            self.buf[..FRAME_BITS / 8].fill(0);
        }
        self.buf[at / 8] |= bit << (at % 8);
        self.at += 1;
        // Another transmission's start: exactly, while this one is sure of itself (voice bits look like anything).
        if self.sees(FRAME_SYNC, !0, if self.sure { 0 } else { 2 }, !self.sure) {
            return self.header_starts(found);
        }
        if self.sure && self.sees(END, !0, 2, false) {
            found(Event::End(End::Normal));
            return self.hunt();
        }
        if at + 1 == VOICE_BITS {
            if self.sure {
                found(Event::Voice(self.buf[..VOICE_BITS / 8].first_chunk().unwrap()));
            }
        } else if at + 1 == FRAME_BITS {
            self.at %= SUPERFRAME;
            if frame == 0 {
                // the data sync is due
                if self.sees(DATA_SYNC, DATA_MASK, 4, false) {
                    self.missed = 0;
                    self.slow.sync();
                    if !self.sure {
                        self.sure = true;
                        found(Event::Sync);
                    }
                } else if !self.sure {
                    self.hunt();
                } else {
                    self.missed += 1;
                    if self.missed == 2 {
                        found(Event::End(End::Lost));
                        self.hunt();
                    }
                }
            } else if self.sure && (self.sr ^ self.invert ^ 0xAAAAAA) & DATA_MASK != 0 {
                // (not 24 bits of 1010: the end pattern's start, where a data frame would be)
                let data = [self.buf[9], self.buf[10], self.buf[11]];
                self.slow.frame(data, |f| {
                    found(match f {
                        Found::Message(m) => Event::Message(m),
                        Found::Header(header) => Event::Header { header, wrong: 0, again: true },
                        Found::Data(d) => Event::Data(d),
                    })
                });
            }
        } else if self.sees(DATA_SYNC, DATA_MASK, 0, false) {
            // A data sync where none is due: the frames are there, not here.
            (self.at, self.missed) = (FRAME_BITS as u16, 0);
            self.slow.sync();
        }
    }
}
