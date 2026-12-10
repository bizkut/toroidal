//! Vaisala RS41: bits to frames, frames to a [`Report`].
//!
//! On the air: 4800 bit/s GFSK, a frame a second (newer sondes send 320 bits of 1010 before it, older ones none),
//! each byte lowest bit first. A frame is 320 bytes (518 for an "extended" frame with instrument data):
//!
//! | Bytes | |
//! | --- | --- |
//! | 0x000 | header, 8 bytes ([`HEADER`]) |
//! | 0x008 | Reed-Solomon check bytes, 24 for each of the two interleaved words ([`crate::rs`]) |
//! | 0x038 | frame type: `0x0F` standard, `0xF0` extended |
//! | 0x039 | blocks: ID, length, data, CRC-16 of the data (low byte first) |
//!
//! The whole frame, header too, is XORed with a 64-byte mask ([`MASK`]).
//!
//! The receiver looks for the header's last 48 bits (four wrong at most), in either polarity: a sonde without the
//! preamble starts its header straight after the gap, while the slicer still settles. Random bits pass for those
//! 48 about once in 40 hours, and then Reed-Solomon and the CRCs stop them. The frame type says how many bytes to
//! take; if it is too damaged to say, 518 are taken and both lengths tried. Reed-Solomon corrects both words in
//! place; a frame beyond repair is still read, block by block, where the CRCs pass.
//!
//! From the blocks: the status block's serial, frame number and a 16-byte piece of the calibration table (into
//! [`Rs41Cal`]); the position (the old GPS blocks, or on newer sondes the multi-GNSS ones); the raw sensor
//! counts, which with the table give temperature, humidity and (RS41-SGP) pressure ([`crate::ptu`]).

use crate::geo::Geodetic;
use crate::ptu::{Meas, Rs41Cal};
use crate::{rs, time, Gps, Pos, Report, Sonde};
use core::num::NonZeroU8;

/// Bits a second.
pub const BAUD: u32 = 4800;
/// Frame lengths, bytes.
pub const STD_LEN: usize = 320;
pub const EXT_LEN: usize = 518;
/// The header, after the mask is taken off.
pub const HEADER: [u8; 8] = [0x86, 0x35, 0xF4, 0x40, 0x93, 0xDF, 0x1A, 0x60];
/// Frame types (byte 0x38).
pub const STANDARD: u8 = 0x0F;
pub const EXTENDED: u8 = 0xF0;

/// The whitening mask: frame byte i is XORed with `MASK[i % 64]`. Read a byte at a time while a frame comes in.
pub use crate::tables::per_byte::MASK;

/// Block IDs.
pub mod id {
    /// Frame number, serial, battery, flags, crypto mode, a part of the calibration table.
    pub const STATUS: u8 = 0x79;
    /// Raw temperature, humidity and pressure counts.
    pub const MEAS: u8 = 0x7A;
    /// ECEF position (int32 cm) and velocity (int16 cm/s), satellites used.
    pub const GPSPOS: u8 = 0x7B;
    /// GPS week, time of week (ms), 12 satellites' numbers and signal quality.
    pub const GPSINFO: u8 = 0x7C;
    /// Pseudoranges and Doppler.
    pub const GPSRAW: u8 = 0x7D;
    /// Instrument data (ozone and others): extended frames.
    pub const XDATA: u8 = 0x7E;
    /// MEAS without pressure (RS41-SGM).
    pub const MEASSHORT: u8 = 0x7F;
    /// Encrypted measurements and position (RS41-SGM).
    pub const ENCRYPTED: u8 = 0x80;
    /// The newer position, velocity and UTC time (multi-GNSS mainboard; 38 bytes). Not checked against a real
    /// frame.
    pub const GNSSPOS: u8 = 0x82;
    /// The newer satellite block (41 bytes): the satellites' count.
    pub const GNSSSATS: u8 = 0x83;
    /// Zeros to fill the frame.
    pub const EMPTY: u8 = 0x76;
}

/// The header's 64 bits as sent (each byte lowest bit first), the first sent highest.
pub const HEADER_BITS: u64 = {
    let (mut v, mut i) = (0u64, 0);
    while i < 64 {
        v = v << 1 | ((HEADER[i / 8] ^ MASK[i / 8]) >> (i % 8) & 1) as u64;
        i += 1;
    }
    v
};
/// The header bits looked for, and how many may be wrong.
const SYNC_MASK: u64 = (1 << 48) - 1;
const SYNC_WRONG: u32 = 4;

/// CRC-16 of a block's data: polynomial 0x1021, initial value 0xFFFF, not reflected, no final XOR.
pub fn crc16(data: &[u8]) -> u16 {
    let mut c = 0xFFFFu16;
    for &b in data {
        c = c << 4 ^ CRC_NIBBLE[((c >> 12) as u8 ^ b >> 4) as usize];
        c = c << 4 ^ CRC_NIBBLE[((c >> 12) as u8 ^ b & 0xF) as usize];
    }
    c
}

use crate::tables::per_frame::CRC_NIBBLE;

/// A block of a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Block<'a> {
    pub id: u8,
    pub data: &'a [u8],
    /// Its CRC passed.
    pub ok: bool,
}

/// A frame's blocks in order (see [`blocks`]).
pub struct Blocks<'a> {
    frame: &'a [u8],
    at: usize,
}

/// The blocks of a frame (mask off, corrected), from byte 0x39 to the last that fits.
pub fn blocks(frame: &[u8]) -> Blocks<'_> {
    Blocks { frame, at: 0x39 }
}

impl<'a> Iterator for Blocks<'a> {
    type Item = Block<'a>;

    fn next(&mut self) -> Option<Block<'a>> {
        let f = self.frame;
        let p = self.at;
        if p + 2 > f.len() {
            return None;
        }
        let (id, len) = (f[p], f[p + 1] as usize);
        if p + 4 + len > f.len() {
            return None; // (and again: a block that does not fit stops the walk where it is)
        }
        self.at = p + 4 + len;
        let data = &f[p + 2..p + 2 + len];
        let crc = u16::from_le_bytes([f[p + 2 + len], f[p + 3 + len]]);
        Some(Block { id, data, ok: crc16(data) == crc })
    }
}

fn le16(d: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([d[at], d[at + 1]])
}

fn le32(d: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([d[at], d[at + 1], d[at + 2], d[at + 3]])
}

/// A GPS position block's fields: the old block's ([`id::GPSPOS`]), or the newer one's ([`id::GNSSPOS`]: the same
/// first 18 bytes, no satellite count).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpsPos {
    /// ECEF x, y, z, cm.
    pub ecef: [i32; 3],
    /// ECEF velocity, cm/s.
    pub vel: [i16; 3],
    /// Satellites used (old block; the newer one's come from [`id::GNSSSATS`]).
    pub sats: u8,
}

impl GpsPos {
    /// From a position block's data (21 bytes; 38 for the newer one).
    pub fn parse(d: &[u8]) -> Option<Self> {
        if d.len() < 19 {
            return None;
        }
        let ecef = [le32(d, 0) as i32, le32(d, 4) as i32, le32(d, 8) as i32];
        let vel = [le16(d, 12) as i16, le16(d, 14) as i16, le16(d, 16) as i16];
        Some(GpsPos { ecef, vel, sats: d[18] })
    }

    /// As a position: None for no fix (zeros, or no satellites).
    pub fn pos(&self) -> Option<Pos> {
        self.place(Some(NonZeroU8::new(self.sats)?)).0
    }

    /// The position with `sats`, and the height (m) whatever the satellites (None for zeros).
    fn place(&self, sats: Option<NonZeroU8>) -> (Option<Pos>, Option<f32>) {
        let [x, y, z] = self.ecef;
        let Some(g) = Geodetic::from_ecef(x, y, z) else { return (None, None) };
        let height = Some(g.alt as f32 / 100.0);
        if g.lat == 0 && g.lon == 0 {
            return (None, height);
        }
        let [vx, vy, vz] = self.vel;
        let (speed, course, climb) = g.velocity(vx, vy, vz);
        (Some(Pos { lat: g.lat, lon: g.lon, alt: g.alt, speed, course, climb, sats }), height)
    }
}

/// The newer position block's UTC date and time (data bytes 0x12 to 0x19).
pub fn gnss_time(d: &[u8]) -> Option<time::Time> {
    let unix = time::unix(le16(d, 0x12), d[0x14], d[0x15], d[0x16], d[0x17], d[0x18])?;
    Some(time::Time { unix, ms: if d[0x19] < 100 { d[0x19] as u16 * 10 } else { 0 } })
}

/// The newer satellite block's count: its non-zero status nibbles (data bytes 0x19 to 0x28).
pub fn gnss_sats(d: &[u8]) -> u8 {
    d[0x19..0x29].iter().map(|&b| (b & 0xF != 0) as u8 + (b >> 4 != 0) as u8).sum()
}

/// A frame (mask off, corrected as far as it could be) as a report: None without a good status block.
/// `corrected`: bytes Reed-Solomon repaired, or None for a frame beyond repair (its blocks then read where their
/// CRCs pass; a position block not found in it counts as failed, not absent). `cal` takes the status block's
/// piece of the calibration table and gives the readings.
///
/// Position comes from the old block (with the time from [`id::GPSINFO`]) or, when there is none, the newer one
/// ([`id::GNSSPOS`], its own UTC time; satellites from [`id::GNSSSATS`]). Blocks are told apart by ID and length.
pub fn report(frame: &[u8], corrected: Option<u8>, cal: &mut Rs41Cal) -> Option<Report> {
    let mut status = None;
    let mut time = None;
    let (mut old, mut new, mut sats) = (None, None, None);
    let mut meas = None;
    let mut encrypted = false;
    for b in blocks(frame) {
        match (b.id, b.data.len()) {
            (id::STATUS, 0x28) if b.ok => {
                encrypted |= b.data[0x0F] >= 3;
                if status.is_none() {
                    cal.status(b.data);
                    status = Some((le16(b.data, 0), b.data[2..10].try_into().unwrap()));
                }
            }
            (id::GPSINFO, 0x1E) if b.ok => time = time::from_gps(le16(b.data, 0), le32(b.data, 2)),
            (id::GPSPOS, 0x15) => old = old.or(Some(GpsPos::parse(b.data).filter(|_| b.ok))),
            (id::GNSSPOS, 0x26) => new = new.or(Some(b.ok.then_some(b.data))),
            (id::GNSSSATS, 0x29) if b.ok => sats = Some(gnss_sats(b.data)),
            (id::MEAS | id::MEASSHORT, _) if b.ok => meas = meas.or(Meas::parse(b.id, b.data)),
            (id::ENCRYPTED, _) => encrypted = true,
            _ => {}
        }
    }
    let (frame, serial) = status?;
    // the old block when there is one (with or without the newer one), else the newer one
    let found = match (old, new) {
        (Some(Some(p)), _) => Some((p.place(NonZeroU8::new(p.sats)), p.sats != 0)),
        (Some(None), _) | (None, Some(None)) => None,
        (None, Some(Some(d))) => {
            time = time.or(gnss_time(d));
            GpsPos::parse(d).map(|p| (p.place(sats.and_then(NonZeroU8::new)), true))
        }
        (None, None) => {
            let gps = if encrypted {
                Gps::Encrypted
            } else if corrected.is_none() {
                Gps::Failed
            } else {
                Gps::Absent
            };
            let weather = meas.map_or_else(Default::default, |m| cal.weather(&m, None));
            return Some(Report { sonde: Sonde::Rs41 { serial }, frame, time, gps, pos: None, weather, corrected: corrected.unwrap_or(0) });
        }
    };
    let ((pos, height), used) = found.unwrap_or(((None, None), false));
    let pos = pos.filter(|_| used);
    let gps = match (found, pos) {
        (None, _) => Gps::Failed,
        (Some(_), None) => Gps::NoFix,
        (Some(_), Some(_)) => Gps::Fix,
    };
    let weather = meas.map_or_else(Default::default, |m| cal.weather(&m, height));
    Some(Report { sonde: Sonde::Rs41 { serial }, frame, time, gps, pos, weather, corrected: corrected.unwrap_or(0) })
}

/// Bits to frames.
#[derive(Clone)]
pub struct Rx {
    /// The last 64 bits, the newest lowest.
    sr: u64,
    invert: bool,
    collecting: bool,
    /// Both lengths to be tried (the frame type was unreadable).
    both: bool,
    /// Bits of the frame so far (from its start: the header's 64 first), or of the last frame.
    at: u16,
    /// The frame's length: 518 until the type byte says.
    len: u16,
    /// Frames reported, bytes corrected in them.
    frames: u32,
    corrected: u32,
    frame: [u8; EXT_LEN],
    cal: Rs41Cal,
}

impl Rx {
    pub const fn new() -> Self {
        Rx { sr: 0, invert: false, collecting: false, both: false, at: 0, len: EXT_LEN as u16, frames: 0, corrected: 0, frame: [0; EXT_LEN], cal: Rs41Cal::new() }
    }

    /// A frame is coming in (its header was seen; true until its last byte, 0.45 s on for a standard frame).
    pub fn busy(&self) -> bool {
        self.collecting
    }

    /// Frames reported, and the bytes Reed-Solomon corrected in them.
    pub fn counts(&self) -> (u32, u32) {
        (self.frames, self.corrected)
    }

    /// The sonde's calibration table so far (which readings are ready; its type, frequency, timers).
    pub fn calibration(&self) -> &Rs41Cal {
        &self.cal
    }

    /// The last frame, mask off and corrected, after [`bit`](Self::bit) gave its report.
    pub fn frame(&self) -> &[u8] {
        &self.frame[..self.len as usize]
    }

    /// One bit (true: the higher level); a report when a frame ends with a good status block.
    pub fn bit(&mut self, bit: bool) -> Option<Report> {
        self.sr = self.sr << 1 | bit as u64;
        // the header, while hunting or once well into a frame (a frame cut off, and the next one)
        if !self.collecting || self.at >= 128 {
            let off = ((self.sr ^ HEADER_BITS) & SYNC_MASK).count_ones();
            if off <= SYNC_WRONG || 48 - off <= SYNC_WRONG {
                self.invert = off > SYNC_WRONG;
                (self.collecting, self.both, self.at, self.len) = (true, false, 64, EXT_LEN as u16);
                return None;
            }
        }
        if !self.collecting {
            return None;
        }
        let (byte, k) = (self.at as usize / 8, self.at % 8);
        if k == 0 {
            self.frame[byte] = 0;
        }
        self.frame[byte] |= ((bit ^ self.invert) as u8) << k;
        self.at += 1;
        if k < 7 {
            return None;
        }
        self.frame[byte] ^= MASK[byte % 64];
        if byte == 0x38 {
            let t = self.frame[byte];
            if (t ^ STANDARD).count_ones() <= 2 {
                self.len = STD_LEN as u16;
            } else if (t ^ EXTENDED).count_ones() > 2 {
                self.both = true;
            }
        }
        if byte + 1 < self.len as usize {
            return None;
        }
        self.collecting = false;
        self.done()
    }

    /// Once a frame, its last byte in: the only way from the per-bit path into the frame's work (Reed-Solomon,
    /// blocks, calibration, position, readings).
    #[inline(never)]
    fn done(&mut self) -> Option<Report> {
        self.frame[..8].copy_from_slice(&HEADER); // (the header's bytes are known; not stored while it came)
        let mut corrected = None;
        if self.both {
            // a damaged type byte: the length Reed-Solomon accepts
            for len in [STD_LEN, EXT_LEN] {
                if let Ok(n) = rs::correct(&mut self.frame[..len]) {
                    (self.len, corrected) = (len as u16, Some(n));
                    break;
                }
            }
            if corrected.is_none() {
                self.len = if self.frame[0x38] == EXTENDED { EXT_LEN } else { STD_LEN } as u16;
            }
        } else {
            corrected = rs::correct(&mut self.frame[..self.len as usize]).ok();
        }
        let r = report(&self.frame[..self.len as usize], corrected.map(|n| n as u8), &mut self.cal)?;
        self.frames = self.frames.wrapping_add(1);
        self.corrected = self.corrected.wrapping_add(r.corrected as u32);
        Some(r)
    }
}

impl Default for Rx {
    fn default() -> Self {
        Rx::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_as_sent() {
        // formats.md: on the air 10 B6 CA 11 22 96 12 F8, as bits in air order 0000100001101101...
        let air: [u8; 8] = core::array::from_fn(|i| HEADER[i] ^ MASK[i]);
        assert_eq!(air, [0x10, 0xB6, 0xCA, 0x11, 0x22, 0x96, 0x12, 0xF8]);
        assert_eq!(HEADER_BITS, 0b0000100001101101010100111000100001000100011010010100100000011111);
    }

    #[test]
    fn crc_check_value() {
        assert_eq!(crc16(b"123456789"), 0x29B1); // CRC-16/CCITT-FALSE
    }
}
