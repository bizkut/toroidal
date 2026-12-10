//! Meteomodem M10 frames from their bytes: the checksum, and the fields of both GPS variants (0x9F: Trimble
//! receiver; 0xAF: the M10+, GTop receiver). There is no receiver here: an M10 sends about 9615 Manchester
//! half-symbols a second, differentially coded, which neither a 3 kHz audio path nor 24000 samples a second
//! carries. A receiver for a wider path would find the frame after the 32-half-symbol pattern [`SYNC`], take a
//! bit from each pair of half-symbols (the second half decides: 1-0 is 0, 0-1 is 1), make each frame bit 1 when
//! that bit equals the one before (the first compared with 0), and pack the bits into bytes most significant
//! first, then hand the bytes to [`parse`].
//!
//! Facts from `more.md` §3 (stated from radiosonde_auto_rx's M10 decoder; no code taken).

use crate::geo::{atan2, isqrt};
use crate::{ptu, time, Pos, Time, Weather};
use core::num::{NonZeroU32, NonZeroU8};

/// The half-symbols before a frame, the first highest.
pub const SYNC: u32 = 0b1001_1001_1001_1001_0100_1100_1001_1001;
/// Frame types (byte 1).
pub const TRIMBLE: u8 = 0x9F;
pub const GTOP: u8 = 0xAF;
/// GPS signal levels, every 10 s after a normal frame.
pub const LEVELS: u8 = 0x49;

/// The checksum over `bytes` (a 16-bit linear map, a byte at a time).
pub fn checksum(bytes: &[u8]) -> u16 {
    let mut c = 0u16;
    for &v in bytes {
        let mut b = v.rotate_right(1);
        b ^= b >> 2;
        let low = (c & 0x3F) as u8;
        let t = low | ((c ^ c >> 2 ^ c >> 4) as u8 & 1) << 6 | ((c >> 1 ^ c >> 3 ^ c >> 5) as u8 & 1) << 7;
        let mut s = (c >> 7) as u8;
        s ^= s >> 2;
        c = c << 8 | (b ^ t ^ s) as u16;
    }
    c
}

/// A frame's length from its first byte (the length less one): 101 for 0x64, 119 for 0x76.
pub fn len(first: u8) -> usize {
    first as usize + 1
}

/// The frame (from its length byte) passes its checksum: bytes 0 to L − 2 against L − 1, L (big-endian).
pub fn check(frame: &[u8]) -> bool {
    let l = frame.first().map_or(0, |&b| b as usize);
    l >= 2 && frame.len() > l && checksum(&frame[..l - 1]) == u16::from_be_bytes([frame[l - 1], frame[l]])
}

/// A checked frame's fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    /// [`TRIMBLE`] or [`GTOP`].
    pub kind: u8,
    /// The serial number as printed (`704-2-21664`), 11 ASCII characters.
    pub serial: [u8; 11],
    pub time: Option<Time>,
    /// None without a fix (a Trimble frame whose GPS part says none yet, or zeros).
    pub pos: Option<Pos>,
    /// Temperature and humidity (no pressure sensor).
    pub weather: Weather,
    /// Battery, millivolts.
    pub battery: u16,
}

fn be16(d: &[u8], at: usize) -> i16 {
    i16::from_be_bytes([d[at], d[at + 1]])
}

fn be32(d: &[u8], at: usize) -> i32 {
    i32::from_be_bytes([d[at], d[at + 1], d[at + 2], d[at + 3]])
}

fn be24(d: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([0, d[at], d[at + 1], d[at + 2]])
}

fn le24(d: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([d[at], d[at + 1], d[at + 2], 0])
}

/// Speed (cm/s), course (0.01°) from east and north (cm/s).
fn over_ground(east: i32, north: i32) -> (u16, u16) {
    let speed = isqrt(4 * (east as i64 * east as i64 + north as i64 * north as i64) as u64).div_ceil(2); // rounded
    let course = (atan2(east as i64, north as i64) as u32 as u64 * 36000 + (1 << 31)) >> 32;
    (speed.min(u16::MAX as u64) as u16, (course % 36000) as u16)
}

/// The serial number as printed: hex digit of s2's high nibble, s2's low nibble as two decimal digits, "-", s0's
/// low nibble in hex, "-", w ≫ 13, w's low 13 bits as four decimal digits (w = s3 + 256·s4).
fn serial(s: &[u8]) -> [u8; 11] {
    let hex = |n: u8| b"0123456789ABCDEF"[(n & 0xF) as usize];
    let w = s[3] as u16 | (s[4] as u16) << 8;
    let low = w & 0x1FFF;
    let dec = |v: u16, p: u16| b'0' + (v / p % 10) as u8;
    [hex(s[2] >> 4), dec((s[2] & 0xF) as u16, 10), dec((s[2] & 0xF) as u16, 1), b'-', hex(s[0]), b'-', dec(w >> 13, 1), dec(low, 1000), dec(low, 100), dec(low, 10), dec(low, 1)]
}

/// A frame's fields; None if it fails its checksum or is not a GPS frame of either kind.
pub fn parse(f: &[u8]) -> Option<Frame> {
    if !check(f) || f.len() < 101 || f[0] < 0x64 {
        return None;
    }
    let (time, pos) = match f[1] {
        TRIMBLE => trimble(f),
        GTOP => gtop(f),
        _ => return None,
    };
    let t = ptu::m10_temperature(f[0x3E], (f[0x40] as u16) << 8 | f[0x3F] as u16);
    let rh = t.and_then(|t| ptu::m10_humidity(le24(f, 0x32), le24(f, 0x35), t));
    let battery = ((u16::from_le_bytes([f[0x45], f[0x46]]) as u32 * 2709 * 25 + 5115) / 10230) as u16;
    Some(Frame { kind: f[1], serial: serial(&f[0x5D..0x62]), time, pos, weather: ptu::weather(t, rh, None), battery })
}

/// 0x9F: GPS week and time of week, leap seconds, latitude and longitude in 2^-32 turns, height in mm,
/// velocity in 1/200 m/s.
fn trimble(f: &[u8]) -> (Option<Time>, Option<Pos>) {
    let mut week = u16::from_be_bytes([f[0x20], f[0x21]]);
    if week < 1304 {
        week += 1024; // the receiver's week roll-over
    }
    let tow = be32(f, 0x0A) as u32;
    let time = (week <= 4000 && tow < 604_800_000)
        .then(|| {
            let gps = 315_964_800u64 + week as u64 * 604_800 + (tow / 1000) as u64 - f[0x1F] as u64;
            NonZeroU32::new(u32::try_from(gps).ok()?).map(|unix| Time { unix, ms: (tow % 1000) as u16 })
        })
        .flatten();
    let turns = |v: i32| ((v as i64 * 3_600_000_000 + (1 << 31)) >> 32) as i32;
    let (lat, lon) = (turns(be32(f, 0x0E)), turns(be32(f, 0x12)));
    let (east, north, up) = (be16(f, 0x04) as i32 / 2, be16(f, 0x06) as i32 / 2, be16(f, 0x08) / 2);
    let (speed, course) = over_ground(east, north);
    let fix = f[0x02] == 0x20 && (lat != 0 || lon != 0);
    let sats = NonZeroU8::new(f[0x1E]);
    (time, fix.then_some(Pos { lat, lon, alt: be32(f, 0x16) / 10, speed, course, climb: up, sats }))
}

/// 0xAF: latitude and longitude in 1e-6°, height in cm (24 bits), velocity in cm/s, time hhmmss and date
/// ddmmyy as decimal numbers.
fn gtop(f: &[u8]) -> (Option<Time>, Option<Pos>) {
    let (hms, dmy) = (be24(f, 0x15), be24(f, 0x18));
    let unix = time::unix(2000 + (dmy % 100) as u16, (dmy / 100 % 100) as u8, (dmy / 10000) as u8, (hms / 10000) as u8, (hms / 100 % 100) as u8, (hms % 100) as u8);
    let (lat, lon) = (be32(f, 0x04).saturating_mul(10), be32(f, 0x08).saturating_mul(10));
    let alt = ((be24(f, 0x0C) << 8) as i32) >> 8;
    let (east, north) = (be16(f, 0x0F) as i32, be16(f, 0x11) as i32);
    let (speed, course) = over_ground(east, north);
    let pos = (lat != 0 || lon != 0).then_some(Pos { lat, lon, alt, speed, course, climb: be16(f, 0x13), sats: None });
    (unix.map(|unix| Time { unix, ms: 0 }), pos)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// more.md 3.7: the first frame of the Signal Identification Wiki's M10 recording (an M10+).
    const EXAMPLE: &str = "64af0203028256a5009702e11cfb5e09da03f501b800096701b271122528281e232b2f29302f0000fbebdf3f\
                           fb8dfe97be3b359e09346b08ff00112300000216a7d208d2081a03909e090000070012000000000000e50f1a\
                           00350fff0002137480468d6c85";

    fn bytes() -> [u8; 101] {
        let s = EXAMPLE.as_bytes();
        assert_eq!(s.len(), 202);
        core::array::from_fn(|i| u8::from_str_radix(core::str::from_utf8(&s[2 * i..2 * i + 2]).unwrap(), 16).unwrap())
    }

    #[test]
    fn example_frame() {
        let f = bytes();
        assert_eq!(checksum(&f[..0x63]), 0x6C85);
        assert!(check(&f));
        let m = parse(&f).unwrap();
        assert_eq!(m.kind, GTOP);
        assert_eq!(&m.serial, b"704-2-21664");
        let p = m.pos.unwrap();
        assert_eq!((p.lat, p.lon, p.alt), (420_962_930, 98_966_730, 1_899_358));
        assert_eq!((p.climb, p.speed, p.course, p.sats), (440, 2718, 6812, None));
        // 00:24:07 on 11 Dec 2017
        assert_eq!(m.time.unwrap(), Time { unix: time::unix(2017, 12, 11, 0, 24, 7).unwrap(), ms: 0 });
        // −62.785 °C, 1.9002 %, 5.2565 V
        assert!(m.weather.temp.is_some_and(|t| (t + 6278).abs() <= 1), "{:?}", m.weather);
        assert_eq!(m.weather.humidity, Some(190));
        assert_eq!(m.battery, 5256);
        // a damaged byte
        let mut bad = f;
        bad[0x20] ^= 4;
        assert!(!check(&bad) && parse(&bad).is_none());
    }

    #[test]
    fn checksum_is_linear() {
        // the map is linear over GF(2): the checksum of a XOR b is the XOR of theirs
        let a: [u8; 32] = core::array::from_fn(|i| (i * 37 + 5) as u8);
        let b: [u8; 32] = core::array::from_fn(|i| (i * 91 + 13) as u8);
        let x: [u8; 32] = core::array::from_fn(|i| a[i] ^ b[i]);
        assert_eq!(checksum(&x), checksum(&a) ^ checksum(&b));
    }
}
