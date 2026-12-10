//! Graw DFM (DFM-06, -09, -09P, -17, -17P, PS-15: one framing): half-symbols to frames, frames to a [`Report`].
//!
//! On the air: FSK, Manchester code at 2500 half-symbols a second (1250 bit/s), a continuous carrier, frames of
//! 280 bits (224 ms) back to back with no gap:
//!
//! | Bits | |
//! | --- | --- |
//! | 0 to 15 | header 0x45CF, most significant bit first |
//! | 16 to 71 | configuration: 7 codewords |
//! | 72 to 175 | data 1: 13 codewords |
//! | 176 to 279 | data 2: 13 codewords |
//!
//! A field of L codewords is sent as 8 rows of L bits; codeword j is column j, the first row its most
//! significant bit. Each codeword is an extended Hamming [8,4] code, the data nibble first: one wrong bit is
//! corrected, two are detected. There is no CRC: a field with a codeword beyond repair is not used.
//!
//! **Configuration** (7 nibbles): a channel number, then 24 bits. Channels 0, 1, 2 come in turn with one more each
//! fourth frame (3, 4, ... up to the serial number's channel, then 3 again). The serial channel is the highest
//! above 5 whose second nibble is 0xC, or the one after a "null" channel (above 4, its low 20 bits zero); on it a
//! DFM-09 or later sends `K C a a a a h`: h = 0, the serial's high 16 bits `aaaa`; h = 1, the low 16 (a DFM-06
//! sends six hex digits). The channel names the model (see [`crate::DfmModel`]); channels 0 to 8 carry the
//! temperature sensor's values ([`crate::ptu`]).
//!
//! **Data** (13 nibbles): a 48-bit payload (most significant first), then the packet's ID. A second's GPS data
//! comes in packets 0 to 8, two a frame: 0 counter; 1 satellite map, UTC seconds x 1000; 2 latitude (1e-7°),
//! speed (cm/s); 3 longitude (1e-7°), course (0.01°); 4 height above the ellipsoid (cm), climb (cm/s); 8 date
//! and time to the minute. A report goes out with packet 4, when latitude and longitude came since the last one.
//!
//! The receiver looks for the header's 32 half-symbols (two wrong at most) in either polarity, and keeps the
//! polarity found while frames follow each other: Manchester-coded frames of DFM-09 and DFM-17 are each other's
//! complement, and so is a radio's discriminator one way up or the other. A bit is the first half-symbol less the
//! second (both halves count).

use crate::{ptu, time, DfmModel, Gps, Pos, Report, Sonde};
use core::num::{NonZeroU32, NonZeroU8};

/// Half-symbols a second.
pub const BAUD: u32 = 2500;
/// The header, 16 bits.
pub const HEADER: u16 = 0x45CF;
/// Bits in a frame, and after its header.
pub const FRAME_BITS: usize = 280;
const BODY_BITS: usize = FRAME_BITS - 16;
const BODY_HALVES: u16 = 2 * BODY_BITS as u16;

/// The header as 32 half-symbols (a 1 as high then low), the first highest.
pub const HEADER_HALVES: u32 = {
    let (mut v, mut i) = (0u32, 0);
    while i < 16 {
        let b = (HEADER >> (15 - i) & 1) as u32;
        v = v << 2 | if b == 1 { 0b10 } else { 0b01 };
        i += 1;
    }
    v
};
const SYNC_WRONG: u32 = 2;
/// Wrong half-symbols allowed in a header just where it is due, straight after a frame.
const DUE_WRONG: u32 = 8;

/// Where each field starts after the header, and its codewords.
const CONF: (usize, usize) = (0, 7);
const DAT1: (usize, usize) = (56, 13);
const DAT2: (usize, usize) = (160, 13);

use crate::tables::per_frame::{CHECK, SINGLE};

/// A codeword's nibble, and the bits wrong: 0, 1 (corrected), or 2 (detected; the nibble is not to be trusted).
pub fn hamming(c: u8) -> (u8, u8) {
    let s = CHECK.iter().fold(0u8, |s, &row| s << 1 | ((c & row).count_ones() & 1) as u8);
    if s == 0 {
        return (c >> 4, 0);
    }
    match SINGLE.iter().position(|&x| x == s) {
        Some(k) => ((c ^ 0x80 >> k) >> 4, 1),
        None => (c >> 4, 2),
    }
}

/// A nibble's codeword.
pub fn hamming_encode(d: u8) -> u8 {
    let b = |k: u8| d >> (3 - k) & 1;
    let p = [b(1) ^ b(2) ^ b(3), b(0) ^ b(2) ^ b(3), b(0) ^ b(1) ^ b(3), b(0) ^ b(1) ^ b(2)];
    (d & 0xF) << 4 | p[0] << 3 | p[1] << 2 | p[2] << 1 | p[3]
}

/// A field's nibbles from a frame's bits after the header (bit k: bit 7 - k % 8 of byte k / 8), and the bits
/// corrected; None if a codeword is beyond repair.
pub fn field<const L: usize>(bits: &[u8; BODY_BITS / 8], start: usize) -> Option<([u8; L], u8)> {
    let mut out = [0u8; L];
    let mut fixed = 0;
    for (j, nib) in out.iter_mut().enumerate() {
        let mut c = 0u8;
        for r in 0..8 {
            let k = start + r * L + j;
            c = c << 1 | bits[k / 8] >> (7 - k % 8) & 1;
        }
        let (n, e) = hamming(c);
        if e > 1 {
            return None;
        }
        *nib = n;
        fixed += e;
    }
    Some((out, fixed))
}

const LAT: u8 = 1;
const LON: u8 = 2;
const SATS: u8 = 4;

/// A second's GPS data as it comes in, and the sonde's identity and sensor channels.
#[derive(Clone)]
struct Acc {
    have: u8,
    lat: i32,
    lon: i32,
    speed: u16,
    course: u16,
    /// Satellites in the last map.
    sats: u8,
    counter: u8,
    /// UTC milliseconds into the minute, and that minute (Unix seconds; 0: not known).
    ms: u16,
    minute: u32,
    corrected: u8,
    /// The first byte (channel, n1) of the "null" channel (a channel above 4 with its 20 low bits zero; 0: none
    /// seen), and the highest channel above 5 whose n1 is 0xC (0: none).
    null: u8,
    top_c: u8,
    /// Serial halves (high, low), which have come (bits 0, 1), and the channel they came on.
    half: [u16; 2],
    halves: u8,
    half_ch: u8,
    /// A DFM-06 style serial's last value.
    six: u32,
    serial: Option<NonZeroU32>,
    model: DfmModel,
    /// Channels 0 to 8's last values (24 bits) and which have come since the sonde was identified.
    chan: [u32; 9],
    chan_seen: u16,
}

impl Acc {
    const fn new() -> Self {
        Acc {
            have: 0,
            lat: 0,
            lon: 0,
            speed: 0,
            course: 0,
            sats: 0,
            counter: 0,
            ms: 0,
            minute: 0,
            corrected: 0,
            null: 0,
            top_c: 0,
            half: [0; 2],
            halves: 0,
            half_ch: 0,
            six: 0,
            serial: None,
            model: DfmModel::Unknown,
            chan: [0; 9],
            chan_seen: 0,
        }
    }

    /// A configuration field (more.md 2): channel values kept for temperature; the serial channel found and
    /// its serial assembled. `inverted`: the signal's polarity.
    fn conf(&mut self, c: &[u8; 7], inverted: bool) {
        let ch = c[0];
        let v24 = c[1..].iter().fold(0u32, |v, &n| v << 4 | n as u32);
        if (ch as usize) < self.chan.len() {
            self.chan[ch as usize] = v24;
            self.chan_seen |= 1 << ch;
        }
        if ch > 4 && v24 & 0xF_FFFF == 0 {
            self.null = ch << 4 | c[1];
        }
        if ch > 5 && c[1] == 0xC && ch > self.top_c {
            self.top_c = ch;
        }
        if ch <= 5 || !(ch == self.top_c || self.null != 0 && ch == (self.null >> 4) + 1) {
            return;
        }
        if self.null & 0x58 == 0x58 {
            // DFM-06 style: six hex digits, the same twice in a row
            if v24 != 0 && v24 == self.six {
                self.found(ch, Some(v24), inverted);
            }
            self.six = v24;
        } else if (c[1] == 0xC || c[1] == 0) && c[6] <= 1 {
            if self.half_ch != ch {
                (self.halves, self.half_ch) = (0, ch);
            }
            let h = c[6] as usize;
            self.half[h] = c[2..6].iter().fold(0u16, |v, &n| v << 4 | n as u16);
            self.halves |= 1 << h;
            let serial = (self.halves == 3).then(|| (self.half[0] as u32) << 16 | self.half[1] as u32);
            self.found(ch, serial, inverted);
        }
    }

    /// The serial channel `ch` seen (the model by it, more.md 2.3), with the serial number once it is whole. A
    /// different model or serial number from before is another sonde: its sensor channels start again.
    fn found(&mut self, ch: u8, serial: Option<u32>, inverted: bool) {
        let model = match ch {
            6 => DfmModel::Dfm06,
            7 | 8 if self.null & 0x58 == 0x58 => DfmModel::Dfm06P,
            7 | 8 => DfmModel::Ps15,
            0xA if serial.is_some_and(|s| s >= 23_000_000) && inverted => DfmModel::Dfm17,
            0xA => DfmModel::Dfm09,
            0xB => DfmModel::Dfm17,
            // the sensor decides: channel 6's value (mantissa / 2^exponent) under 220000 is a DFM-09P
            0xC if self.chan_seen & 1 << 6 != 0 => {
                let v = self.chan[6];
                if ((v & 0xF_FFFF) as u64) < 220_000u64 << (v >> 20) {
                    DfmModel::Dfm09P
                } else {
                    DfmModel::Dfm17
                }
            }
            0xD => DfmModel::Dfm17P,
            _ => return,
        };
        let serial = serial.and_then(NonZeroU32::new);
        // (the first identification counts as a change: the sensor channels count from it)
        let other = self.model != model || serial.is_some() && self.serial.is_some() && serial != self.serial;
        if other {
            (self.chan_seen, self.serial) = (0, None);
        }
        self.model = model;
        self.serial = serial.or(self.serial);
    }

    fn packet(&mut self, d: &[u8; 13]) -> Option<Report> {
        let v = d[..12].iter().fold(0u64, |v, &n| v << 4 | n as u64);
        let (hi, lo) = ((v >> 16) as u32, v as u16);
        match d[12] {
            0 => self.counter = hi as u8,
            1 => {
                self.sats = hi.count_ones() as u8;
                self.have |= SATS;
                if lo < self.ms && self.minute != 0 {
                    self.minute += 60; // into the next minute
                }
                self.ms = lo;
            }
            2 => (self.lat, self.speed, self.have) = (hi as i32, lo, self.have | LAT),
            3 => (self.lon, self.course, self.have) = (hi as i32, lo % 36000, self.have | LON),
            4 if self.have & (LAT | LON) == LAT | LON => {
                self.have &= !(LAT | LON);
                return Some(self.report(hi as i32, lo as i16));
            }
            8 => {
                let (y, mo, day, h, mi) = (hi >> 20, hi >> 16 & 0xF, hi >> 11 & 0x1F, hi >> 6 & 0x1F, hi & 0x3F);
                self.minute = time::unix(y as u16, mo as u8, day as u8, h as u8, mi as u8, 0).map_or(0, NonZeroU32::get);
            }
            _ => {}
        }
        None
    }

    fn report(&mut self, alt: i32, climb: i16) -> Report {
        // no fix: a position of zeros, or a satellite map with none
        let known = self.have & SATS != 0;
        let fix = (self.lat != 0 || self.lon != 0) && !(known && self.sats == 0);
        let pos = fix.then(|| Pos {
            lat: self.lat,
            lon: self.lon,
            alt,
            speed: self.speed,
            course: self.course,
            climb,
            sats: NonZeroU8::new(self.sats).filter(|_| known),
        });
        let time = NonZeroU32::new(self.minute)
            .and_then(|m| NonZeroU32::new(m.get() + self.ms as u32 / 1000))
            .map(|unix| time::Time { unix, ms: self.ms % 1000 });
        // temperature: once the model is known and channels 0 to 8 have all come since (ptu.md 3.2)
        let temp = ptu::dfm_sensor(self.model).filter(|_| self.chan_seen & 0x1FF == 0x1FF).and_then(|([f, fs, fr], rf)| {
            let v = |c: usize| ptu::float24(self.chan[c]);
            ptu::dfm_temperature(v(f), v(fs), v(fr), rf)
        });
        let corrected = core::mem::take(&mut self.corrected);
        Report {
            sonde: Sonde::Dfm { model: self.model, serial: self.serial },
            frame: self.counter as u16,
            time,
            gps: if pos.is_some() { Gps::Fix } else { Gps::NoFix },
            pos,
            weather: ptu::weather(temp, None, None),
            corrected,
        }
    }
}

/// Half-symbols to frames.
#[derive(Clone)]
pub struct Rx {
    /// The last 32 half-symbols, the newest lowest.
    sr: u32,
    invert: bool,
    collecting: bool,
    /// Half-symbols of the frame after its header so far.
    at: u16,
    /// The first half of the bit in progress.
    first: i32,
    /// Half-symbols since the last frame ended (to 65535).
    since: u16,
    bits: [u8; BODY_BITS / 8],
    acc: Acc,
    /// No frame for [`FORGET`]: what was gathered goes when the next one comes (in [`Rx::frame`], once a frame).
    stale: bool,
    frames: u32,
    clean: u32,
}

/// Frames are back to back: the next header straight after a frame. Polarity is held until two frames are
/// missed, and after 3 s with none what was gathered (serial halves, model) is forgotten.
const HELD: u16 = 2 * 2 * FRAME_BITS as u16 + 64;
const FORGET: u16 = 3 * BAUD as u16;

impl Rx {
    pub const fn new() -> Self {
        Rx { sr: 0, invert: false, collecting: false, at: 0, first: 0, since: u16::MAX, bits: [0; BODY_BITS / 8], acc: Acc::new(), stale: false, frames: 0, clean: 0 }
    }

    /// Frames are coming (one in the last 0.45 s).
    pub fn busy(&self) -> bool {
        self.collecting || self.since < HELD
    }

    /// Frames received, and those with every codeword good.
    pub fn counts(&self) -> (u32, u32) {
        (self.frames, self.clean)
    }

    /// One half-symbol: its level from the slicer (positive: the higher). A report when a second's position is
    /// complete.
    pub fn half(&mut self, v: i32) -> Option<Report> {
        self.sr = self.sr << 1 | (v > 0) as u32;
        if self.collecting {
            if self.at.is_multiple_of(2) {
                self.first = v;
            } else {
                let k = self.at as usize / 2;
                let bit = (self.first > v) ^ self.invert;
                self.bits[k / 8] = self.bits[k / 8] & !(0x80 >> (k % 8)) | (bit as u8) << (7 - k % 8);
            }
            self.at += 1;
            if self.at < BODY_HALVES {
                return None;
            }
            (self.collecting, self.since) = (false, 0);
            return self.frame();
        }
        self.since = self.since.saturating_add(1);
        if self.since == FORGET {
            self.stale = true;
        }
        let off = (self.sr ^ HEADER_HALVES).count_ones();
        let held = self.since < HELD;
        // straight after a frame, where the next header is due, a damaged one will do
        let wrong = if self.since == 32 { DUE_WRONG } else { SYNC_WRONG };
        let (up, down) = (off <= wrong, 32 - off <= wrong);
        if (up && !(held && self.invert)) || (down && !(held && !self.invert)) {
            (self.invert, self.collecting, self.at) = (down, true, 0);
        }
        None
    }

    /// Once a frame, its codewords in: the only way from the per-bit path into the frame's work.
    #[inline(never)]
    fn frame(&mut self) -> Option<Report> {
        if core::mem::take(&mut self.stale) {
            self.acc = Acc::new();
        }
        self.frames = self.frames.wrapping_add(1);
        let conf = field::<7>(&self.bits, CONF.0);
        let dat = [field::<13>(&self.bits, DAT1.0), field::<13>(&self.bits, DAT2.0)];
        if conf.is_some() && dat.iter().all(Option::is_some) {
            self.clean = self.clean.wrapping_add(1);
        }
        let acc = &mut self.acc;
        if let Some((c, e)) = conf {
            acc.corrected = acc.corrected.saturating_add(e);
            acc.conf(&c, self.invert);
        }
        let mut out = None;
        for (d, e) in dat.into_iter().flatten() {
            acc.corrected = acc.corrected.saturating_add(e);
            out = out.or(acc.packet(&d));
        }
        out
    }
}

impl Default for Rx {
    fn default() -> Self {
        Rx::new()
    }
}

const _: () = assert!(DAT1.1 == DAT2.1 && CONF.1 == 7 && DAT2.0 + 8 * DAT2.1 == BODY_BITS);

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::vec::Vec;

    #[test]
    fn hamming_corrects_one_detects_two() {
        for d in 0..16u8 {
            let c = hamming_encode(d);
            assert_eq!(hamming(c), (d, 0));
            for i in 0..8 {
                assert_eq!(hamming(c ^ 1 << i), (d, 1), "{d} bit {i}");
                for j in 0..i {
                    assert_eq!(hamming(c ^ 1 << i ^ 1 << j).1, 2);
                }
            }
        }
    }

    /// The thesis's worked frame (Frielingsdorf 2021, A.5, as formats.md records its decode): CONF `1CB4ED0`,
    /// DAT1 `1E66DA2B00002`, DAT2 `04834E343C8D3`, built and read back.
    #[test]
    fn fields_round_trip() {
        let hex = |s: &str| -> Vec<u8> { s.bytes().map(|c| (c as char).to_digit(16).unwrap() as u8).collect() };
        let (c, d1, d2) = (hex("1CB4ED0"), hex("1E66DA2B00002"), hex("04834E343C8D3"));
        let mut halves = Vec::new();
        crate::encode::dfm(c[..].try_into().unwrap(), d1[..].try_into().unwrap(), d2[..].try_into().unwrap(), |h| halves.push(h));
        assert_eq!(halves.len(), 2 * FRAME_BITS);
        let mut rx = Rx::new();
        halves.iter().for_each(|&h| assert_eq!(rx.half(if h { 100 } else { -100 }), None));
        assert_eq!(field::<7>(&rx.bits, CONF.0), Some((c[..].try_into().unwrap(), 0)));
        assert_eq!(field::<13>(&rx.bits, DAT1.0), Some((d1[..].try_into().unwrap(), 0)));
        assert_eq!(field::<13>(&rx.bits, DAT2.0), Some((d2[..].try_into().unwrap(), 0)));
        assert_eq!(rx.counts(), (1, 1));
    }
}
