//! Frames from fields, for tests and for a bench generator: RS41 frames as bytes (masked, check bytes computed)
//! and bits, DFM frames as half-symbols. The FSK is the caller's.

use crate::rs41::{self, id, EXT_LEN, HEADER, MASK, STD_LEN};
use crate::{dfm, rs};

/// An RS41 frame's fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rs41 {
    pub serial: [u8; 8],
    pub frame: u16,
    /// GPS week and time of week (ms).
    pub week: u16,
    pub tow_ms: u32,
    /// ECEF position (cm) and velocity (cm/s), satellites used.
    pub ecef: [i32; 3],
    pub vel: [i16; 3],
    pub sats: u8,
    /// A 518-byte frame with an instrument block (as an ozone sonde sends).
    pub extended: bool,
    /// As an RS41-SGM in an encrypted mode: status, then the encrypted block, nothing else.
    pub encrypted: bool,
    /// The newer layout (multi-GNSS mainboard): blocks 0x96, 0x82 (position, velocity and this UTC time; the GPS
    /// week and time of week unused) and 0x83 (`sats` satellites), in place of the GPS blocks.
    pub gnss: Option<Utc>,
}

/// A UTC date and time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Utc {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub hundredths: u8,
}

/// Puts blocks one after another.
struct Blocks<'a> {
    f: &'a mut [u8],
    at: usize,
}

impl Blocks<'_> {
    fn block(&mut self, id: u8, len: usize, fill: impl FnOnce(&mut [u8])) {
        let p = self.at;
        self.f[p] = id;
        self.f[p + 1] = len as u8;
        let data = &mut self.f[p + 2..p + 2 + len];
        data.fill(0);
        fill(data);
        let crc = rs41::crc16(data).to_le_bytes();
        self.f[p + 2 + len..p + 4 + len].copy_from_slice(&crc);
        self.at = p + 4 + len;
    }

    /// The rest of the frame as one empty block.
    fn pad(&mut self) {
        let len = self.f.len() - self.at - 4;
        self.block(id::EMPTY, len, |_| {});
    }
}

/// The frame as it goes on the air (masked) into `out`; its length (320 or 518).
pub fn rs41(f: &Rs41, out: &mut [u8; EXT_LEN]) -> usize {
    let len = if f.extended { EXT_LEN } else { STD_LEN };
    let frame = &mut out[..len];
    frame.fill(0);
    frame[..8].copy_from_slice(&HEADER);
    frame[0x38] = if f.extended { rs41::EXTENDED } else { rs41::STANDARD };
    let mut b = Blocks { f: frame, at: 0x39 };
    b.block(id::STATUS, 0x28, |d| {
        d[..2].copy_from_slice(&f.frame.to_le_bytes());
        d[2..10].copy_from_slice(&f.serial);
        d[10] = 27; // battery 2.7 V
        d[0x0F] = if f.encrypted { 3 } else { 0 };
        d[0x16] = 0x32;
    });
    if f.encrypted {
        b.block(id::ENCRYPTED, 167, |d| d.iter_mut().enumerate().for_each(|(i, v)| *v = (i * 37) as u8));
    } else if let Some(t) = f.gnss {
        b.block(id::MEAS, 0x2A, |_| {});
        b.block(0x96, 0x0A, |_| {});
        b.block(id::GNSSPOS, 0x26, |d| {
            ecef(d, f);
            d[0x12..0x14].copy_from_slice(&t.year.to_le_bytes());
            d[0x14..0x1A].copy_from_slice(&[t.month, t.day, t.hour, t.minute, t.second, t.hundredths]);
        });
        // a status nibble for each satellite used
        b.block(id::GNSSSATS, 0x29, |d| (0..f.sats.min(32) as usize).for_each(|k| d[0x19 + k / 2] |= 0x3 << (4 * (k % 2))));
    } else {
        b.block(id::MEAS, 0x2A, |_| {});
        b.block(id::GPSINFO, 0x1E, |d| {
            d[..2].copy_from_slice(&f.week.to_le_bytes());
            d[2..6].copy_from_slice(&f.tow_ms.to_le_bytes());
        });
        b.block(id::GPSRAW, 0x59, |_| {});
        b.block(id::GPSPOS, 0x15, |d| {
            ecef(d, f);
            d[18] = f.sats;
        });
        if f.extended {
            b.block(id::XDATA, 21, |d| d[0] = 0x05);
        }
    }
    b.pad();
    rs::encode(frame);
    for (i, v) in frame.iter_mut().enumerate() {
        *v ^= MASK[i % 64];
    }
    len
}

/// ECEF position and velocity, as both position blocks start.
fn ecef(d: &mut [u8], f: &Rs41) {
    for k in 0..3 {
        d[4 * k..4 * k + 4].copy_from_slice(&f.ecef[k].to_le_bytes());
        d[12 + 2 * k..14 + 2 * k].copy_from_slice(&f.vel[k].to_le_bytes());
    }
}

/// RS41's preamble on newer sondes: 320 bits of 0101 (the first sent 0).
pub fn rs41_preamble(mut put: impl FnMut(bool)) {
    (0..320).for_each(|k| put(k % 2 == 1));
}

/// Bytes as RS41 sends them: each lowest bit first.
pub fn rs41_bits(bytes: &[u8], mut put: impl FnMut(bool)) {
    for &b in bytes {
        (0..8).for_each(|k| put(b >> k & 1 != 0));
    }
}

/// A DFM frame from its fields' nibbles: 560 half-symbols (a 1 as high then low: the convention of
/// [`dfm::HEADER_HALVES`]; the other model family's frames are its complement).
pub fn dfm(conf: &[u8; 7], dat1: &[u8; 13], dat2: &[u8; 13], mut put: impl FnMut(bool)) {
    let mut bit = |b: bool| {
        put(b);
        put(!b);
    };
    (0..16).for_each(|i| bit(dfm::HEADER >> (15 - i) & 1 != 0));
    for nibbles in [&conf[..], &dat1[..], &dat2[..]] {
        for r in 0..8 {
            for &n in nibbles {
                bit(dfm::hamming_encode(n) >> (7 - r) & 1 != 0);
            }
        }
    }
}

/// A DFM data packet: a 48-bit payload and the packet ID.
pub fn dfm_packet(id: u8, payload: u64) -> [u8; 13] {
    let mut p = [0u8; 13];
    for (i, n) in p[..12].iter_mut().enumerate() {
        *n = (payload >> (44 - 4 * i) & 0xF) as u8;
    }
    p[12] = id & 0xF;
    p
}

/// A DFM's GPS data for one second.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DfmGps {
    pub counter: u8,
    pub sat_map: u32,
    /// UTC milliseconds into the minute (seconds x 1000).
    pub ms: u16,
    /// Degrees x 1e7.
    pub lat: i32,
    pub lon: i32,
    /// cm, cm/s, 0.01°, cm/s.
    pub alt: i32,
    pub speed: u16,
    pub course: u16,
    pub climb: i16,
    /// Year, month, day, hour, minute.
    pub date: (u16, u8, u8, u8, u8),
}

impl DfmGps {
    /// Packets 0 to 8, in sending order (5, 6, 7 empty).
    pub fn packets(&self) -> [[u8; 13]; 9] {
        let hl = |hi: u32, lo: u16| (hi as u64) << 16 | lo as u64;
        let (y, mo, d, h, mi) = self.date;
        let date = (y as u32) << 20 | (mo as u32) << 16 | (d as u32) << 11 | (h as u32) << 6 | mi as u32;
        [
            dfm_packet(0, hl(self.counter as u32, 0)),
            dfm_packet(1, hl(self.sat_map, self.ms)),
            dfm_packet(2, hl(self.lat as u32, self.speed)),
            dfm_packet(3, hl(self.lon as u32, self.course)),
            dfm_packet(4, hl(self.alt as u32, self.climb as u16)),
            dfm_packet(5, 0),
            dfm_packet(6, 0),
            dfm_packet(7, 0),
            dfm_packet(8, hl(date, 0)),
        ]
    }
}

/// A DFM configuration field: channel `channel`, 24 bits of value.
pub fn dfm_conf(channel: u8, value: u32) -> [u8; 7] {
    let mut c = [0u8; 7];
    c[0] = channel & 0xF;
    for i in 0..6 {
        c[1 + i] = (value >> (20 - 4 * i) & 0xF) as u8;
    }
    c
}

/// A DFM-09's (or later model's) serial number in its two configuration fields on `channel` (0xA for a DFM-09,
/// 0xB for a DFM-17): the high half, then the low.
pub fn dfm_serial(channel: u8, serial: u32) -> [[u8; 7]; 2] {
    let half = |v: u32, b: u32| dfm_conf(channel, 0xC0_0000 | (v & 0xFFFF) << 4 | b);
    [half(serial >> 16, 0), half(serial, 1)]
}
