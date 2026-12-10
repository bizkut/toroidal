//! The data frames: 24 bits after each voice frame (STD 7.0, chapter 6), about 950 bit/s beside the voice.
//!
//! Every 21st is the data sync. The 20 between are scrambled ([`SCRAMBLE`]) and joined in pairs into 6-byte blocks;
//! a block's first byte (the mini-header) says what the other five are:
//!
//! | First byte | The rest |
//! | --- | --- |
//! | `0x31`-`0x35` | 1 to 5 bytes of data: a PC's serial data, GPS sentences, D-PRS |
//! | `0x40`-`0x43` | A quarter of the 20-character message: characters 0-4, 5-9, 10-14, 15-19 |
//! | `0x51`-`0x55` | 1 to 5 bytes of the radio header sent again: nine blocks after a sync, uncoded, its CRC with it |
//! | `0x66` | Nothing |
//!
//! Code squelch (`0xC2`) and fast data (`0x8x`, `0x9x`: data in the voice frames' place) are not read. Nothing here
//! is error-corrected: a message is given as received.

use crate::header::{Header, HEADER_BYTES};

/// What every data frame but the sync is scrambled with: the header scrambler's first 24 bits. A `static`: the
/// receiver reads it from the audio interrupt (an unnamed constant would sit in the firmware's slow flash).
pub static SCRAMBLE: [u8; 3] = [0x70, 0x4F, 0x93];
/// A block with nothing in it.
pub const NO_DATA: [u8; 6] = [0x66; 6];
/// The message's length.
pub const MESSAGE: usize = 20;

/// What the data frames said.
#[derive(Debug, PartialEq, Eq)]
pub enum Found<'a> {
    /// The 20-character message, once all four parts are in (again when it changes).
    Message(&'a [u8; MESSAGE]),
    /// The radio header sent again, its CRC good (again when it changes).
    Header(Header),
    /// Data bytes: 1 to 5.
    Data(&'a [u8]),
}

/// Data frames in, what they carry out.
#[derive(Clone)]
pub struct Slow {
    /// A block's first half, waiting for its second.
    half: Option<[u8; 3]>,
    msg: [u8; MESSAGE],
    /// The message's parts received, and whether it was given as it stands.
    parts: u8,
    told: bool,
    head: [u8; HEADER_BYTES],
    head_len: u8,
    /// The CRC of the header last given.
    head_told: Option<[u8; 2]>,
}

impl Slow {
    pub const fn new() -> Self {
        Slow { half: None, msg: [b' '; MESSAGE], parts: 0, told: false, head: [0; HEADER_BYTES], head_len: 0, head_told: None }
    }

    /// The data sync passed: blocks pair up from the next frame, and a header starts over.
    pub fn sync(&mut self) {
        self.half = None;
        self.head_len = 0;
    }

    /// One data frame as received (scrambled), that isn't the sync.
    pub fn frame(&mut self, air: [u8; 3], mut found: impl FnMut(Found)) {
        let d = core::array::from_fn(|i| air[i] ^ SCRAMBLE[i]);
        let Some(first) = self.half.take() else {
            self.half = Some(d);
            return;
        };
        let body = [first[1], first[2], d[0], d[1], d[2]];
        let n = (first[0] & 15) as usize;
        let was = core::mem::take(&mut self.head_len) as usize;
        match first[0] >> 4 {
            3 if (1..=5).contains(&n) => found(Found::Data(&body[..n])),
            4 if n < 4 => {
                let part = &mut self.msg[n * 5..n * 5 + 5];
                if *part != body {
                    part.copy_from_slice(&body);
                    self.told = false;
                }
                self.parts |= 1 << n;
                if self.parts == 15 && !self.told {
                    self.told = true;
                    found(Found::Message(&self.msg));
                }
            }
            5 if (1..=5).contains(&n) && was + n <= HEADER_BYTES => {
                self.head[was..was + n].copy_from_slice(&body[..n]);
                if was + n < HEADER_BYTES {
                    // the next block goes on from here, unless this one was short (the header's last is its 41st byte)
                    self.head_len = if n == 5 { (was + n) as u8 } else { 0 };
                } else if let Some(h) = Header::from_bytes(&self.head) {
                    let crc = [self.head[39], self.head[40]];
                    if self.head_told.replace(crc) != Some(crc) {
                        found(Found::Header(h));
                    }
                }
            }
            _ => {}
        }
    }
}

/// A data frame's three bytes scrambled for sending (or back).
pub fn scramble(d: [u8; 3]) -> [u8; 3] {
    core::array::from_fn(|i| d[i] ^ SCRAMBLE[i])
}

/// A message as its four blocks.
pub fn message_blocks(text: &[u8; MESSAGE]) -> [[u8; 6]; 4] {
    core::array::from_fn(|n| core::array::from_fn(|i| if i == 0 { 0x40 | n as u8 } else { text[n * 5 + i - 1] }))
}

/// A header's 41 bytes as the nine blocks that send it again (the last holds one byte and padding).
pub fn header_blocks(bytes: &[u8; HEADER_BYTES]) -> [[u8; 6]; 9] {
    core::array::from_fn(|n| {
        core::array::from_fn(|i| match (i, n * 5 + i - (i > 0) as usize) {
            (0, at) => 0x50 | (HEADER_BYTES - at).min(5) as u8,
            (_, at) if at < HEADER_BYTES => bytes[at],
            _ => 0x66,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(s: &mut Slow, blocks: &[[u8; 6]], out: &mut std::vec::Vec<std::string::String>) {
        for b in blocks {
            for half in [[b[0], b[1], b[2]], [b[3], b[4], b[5]]] {
                s.frame(scramble(half), |f| out.push(std::format!("{f:?}")));
            }
        }
    }

    extern crate std;

    /// A recording's data frames, descrambled: the header sent again in nine blocks, flag 1 saying "by a repeater".
    #[test]
    fn real_blocks() {
        let frames: [[u8; 3]; 20] = [
            [0x55, 0x40, 0x00], [0x00, 0x57, 0x42], [0x55, 0x37, 0x44], [0x5a, 0x47, 0x20], [0x55, 0x42, 0x57], [0x42, 0x37, 0x44],
            [0x55, 0x5a, 0x47], [0x20, 0x42, 0x43], [0x55, 0x51, 0x43], [0x51, 0x43, 0x51], [0x55, 0x20, 0x20], [0x4b, 0x42, 0x37],
            [0x55, 0x57, 0x55], [0x4b, 0x20, 0x48], [0x55, 0x57, 0x4f], [0x52, 0x43, 0x2f], [0x51, 0x1c, 0x66], [0x66, 0x66, 0x66],
            [0x66, 0x66, 0x66], [0x66, 0x66, 0x66],
        ];
        let mut s = Slow::new();
        let mut got = std::vec::Vec::new();
        for _ in 0..3 {
            s.sync();
            for f in frames {
                s.frame(scramble(f), |f| match f {
                    Found::Header(h) => got.push(h),
                    f => panic!("{f:?}"),
                });
            }
        }
        // three times over, given once
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].flags, &got[0].my, &got[0].suffix, &got[0].ur), ([0x40, 0, 0], b"KB7WUK H", b"WORC", b"CQCQCQ  "));
        // and our blocks for it are the radio's
        let ours = header_blocks(&got[0].to_bytes());
        for (n, b) in ours.iter().enumerate() {
            assert_eq!(b[..3], frames[n * 2], "block {n}");
            assert_eq!(b[3..], frames[n * 2 + 1], "block {n}");
        }
    }

    /// The message in four blocks, in any order, given when whole and again when it changes; data as it comes.
    #[test]
    fn message_and_data() {
        let mut s = Slow::new();
        let mut out = std::vec::Vec::new();
        let m = message_blocks(b"Ferrite on RT-950Pro");
        feed(&mut s, &[m[2], m[3], NO_DATA, m[0]], &mut out);
        assert!(out.is_empty());
        feed(&mut s, &[m[1], m[0], m[1], m[2], m[3]], &mut out);
        assert_eq!(out, [std::format!("{:?}", Found::Message(b"Ferrite on RT-950Pro"))]);
        feed(&mut s, &[message_blocks(b"Ferrite on RT-950 73")[3]], &mut out);
        assert_eq!(out[1], std::format!("{:?}", Found::Message(b"Ferrite on RT-950 73")));
        feed(&mut s, &[[0x35, b'$', b'G', b'P', b'G', b'G'], [0x32, b'A', b',', 0x66, 0x66, 0x66], [0x30, 1, 2, 3, 4, 5], [0x36, 1, 2, 3, 4, 5]], &mut out);
        assert_eq!(out[2..], [std::format!("{:?}", Found::Data(b"$GPGG")), std::format!("{:?}", Found::Data(b"A,"))]);
    }

    /// A header sent again with a byte wrong fails its CRC; one cut off by a sync, or by another block, starts over.
    #[test]
    fn header_again() {
        let h = Header { flags: [0; 3], rpt2: *b"DIRECT  ", rpt1: *b"DIRECT  ", ur: *b"CQCQCQ  ", my: *b"VA7XYZ  ", suffix: *b"    " };
        let blocks = header_blocks(&h.to_bytes());
        let mut out = std::vec::Vec::new();
        let mut s = Slow::new();
        let mut bad = blocks;
        bad[4][2] ^= 1;
        feed(&mut s, &bad, &mut out);
        feed(&mut s, &blocks[..5], &mut out);
        s.sync();
        feed(&mut s, &blocks[5..], &mut out);
        feed(&mut s, &blocks[..3], &mut out);
        feed(&mut s, &[NO_DATA], &mut out);
        feed(&mut s, &blocks[3..], &mut out);
        assert!(out.is_empty(), "{out:?}");
        feed(&mut s, &blocks, &mut out);
        assert_eq!(out, [std::format!("{:?}", Found::Header(h))]);
    }
}
