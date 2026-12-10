//! DSTAR-6: a position in the text sent beside the voice. The bytes come a few at a time ([`Lines::feed`]); a line
//! ends at CR or LF and gives a position only when its own check is right, since bytes can be missing:
//!
//! - **D-PRS** (AE5PL's D-PRS specification; JARL D-STAR STD 7.0, 6.7): `$$CRC` and four hex digits, a comma, then
//!   an APRS packet in TNC-2 text (`CALL-I>APIxxx,DSTAR*:!3302.39N/09644.66W>`) and CR. The CRC is CRC-CCITT as
//!   AX.25's (and the radio header's, `udstar::header::crc`) over everything after the comma, the CR included. The
//!   packet is read by `uaprs`, as the APRS lists read theirs.
//! - **GPS** (STD 7.0, 6.8): NMEA sentences as the GPS gave them (`$GPRMC`, `$GPGGA`, any talker), each with its XOR
//!   checksum after `*`; an RMC with status A or a GGA with a fix quality gives its latitude and longitude. The
//!   identification line after them (`MYCALL I,` and the message) is not one of these and gives nothing.
//!
//! Only a line's start holds the position, so only its first [`KEPT`] bytes are kept; both checks run a byte at a time
//! over the whole line. 72 bytes of RAM.

use crate::data::Pos;

/// The bytes of a line kept: a D-PRS line's TNC-2 header and position report (with a timestamp: about 50 after its
/// `$$CRCxxxx,`), an RMC's or GGA's fields up to the position and fix (about 50).
pub const KEPT: usize = 64;
/// A line longer than this is not one of these (the longest is about 110): it gives nothing.
const LINE_MAX: u8 = 128;
/// `$$CRCxxxx,`: the D-PRS packet starts after it.
const DPRS_AT: usize = 10;
/// [`Lines::star`] once the checksum's two digits are read; past it, a line that goes on after its checksum.
const SUM_READ: u8 = 3;
const SUM_BAD: u8 = 4;

/// A position found, and who sent it as its D-PRS packet names them (the callsign before `>` without its `-SSID`,
/// padded with spaces as a header's; all spaces from GPS sentences, which name nobody).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    pub pos: Pos,
    pub call: [u8; 8],
}

/// The line being received.
#[derive(Clone, Copy)]
pub struct Lines {
    buf: [u8; KEPT],
    /// Bytes in the line so far; past [`LINE_MAX`] it is skipped to its end.
    len: u8,
    /// D-PRS: the CRC so far, over the bytes after [`DPRS_AT`].
    crc: u16,
    /// NMEA: the XOR of the bytes between `$` and `*`, and the checksum read after `*`.
    xor: u8,
    sum: u8,
    /// 0 before the `*`, then 1 + the checksum's digits read ([`SUM_READ`]), [`SUM_BAD`] for anything else.
    star: u8,
}

/// One byte into AX.25's CRC (bits lowest first, 0x8408), as `udstar::header::crc` does a byte at a time.
fn crc_step(mut c: u16, b: u8) -> u16 {
    c ^= b as u16;
    for _ in 0..8 {
        c = if c & 1 != 0 { c >> 1 ^ 0x8408 } else { c >> 1 };
    }
    c
}

fn hex(c: u8) -> Option<u8> {
    (c as char).to_digit(16).map(|d| d as u8)
}

impl Default for Lines {
    fn default() -> Self {
        Self::new()
    }
}

impl Lines {
    pub const fn new() -> Self {
        Lines { buf: [0; KEPT], len: 0, crc: 0xFFFF, xor: 0, sum: 0, star: 0 }
    }

    /// Back to a line's start: a transmission starts or ends (its first bytes start a line).
    pub fn reset(&mut self) {
        (self.len, self.crc, self.xor, self.sum, self.star) = (0, 0xFFFF, 0, 0, 0);
    }

    /// One byte; at a line's end the position it gives, if its check is right.
    pub fn feed(&mut self, c: u8) -> Option<Found> {
        if c == b'\r' || c == b'\n' {
            let found = if (1..=LINE_MAX).contains(&self.len) { self.end(c) } else { None };
            self.reset();
            return found;
        }
        if self.len > LINE_MAX {
            return None;
        }
        let i = self.len as usize;
        if let Some(b) = self.buf.get_mut(i) {
            *b = c;
        }
        self.len += 1;
        if i >= DPRS_AT {
            self.crc = crc_step(self.crc, c);
        }
        self.star = match (self.star, c) {
            (0, b'*') => 1,
            (0, _) => {
                if i > 0 {
                    self.xor ^= c;
                }
                0
            }
            (1 | 2, _) => match hex(c) {
                Some(d) => {
                    self.sum = self.sum << 4 | d;
                    self.star + 1
                }
                None => SUM_BAD,
            },
            _ => SUM_BAD,
        };
        None
    }

    /// The line ended with `c`.
    #[inline(never)]
    fn end(&self, c: u8) -> Option<Found> {
        let line = &self.buf[..(self.len as usize).min(KEPT)];
        if let Some(rest) = line.strip_prefix(b"$$CRC") {
            // the CRC covers the CR: a line ended by LF alone is not one
            let want = rest.get(..4)?.iter().try_fold(0u16, |v, &d| Some(v << 4 | hex(d)? as u16))?;
            if c != b'\r' || rest.get(4) != Some(&b',') || !crc_step(self.crc, b'\r') != want {
                return None;
            }
            dprs(&line[DPRS_AT..])
        } else if line.first() == Some(&b'$') && self.star == SUM_READ && self.sum == self.xor {
            Some(Found { pos: nmea(&line[1..])?, call: [b' '; 8] })
        } else {
            None
        }
    }
}

/// A D-PRS packet's TNC-2 text (`CALL-I>APIxxx,DSTAR*:` and the APRS information): its sender and position.
fn dprs(t: &[u8]) -> Option<Found> {
    let gt = t.iter().position(|&c| c == b'>')?;
    let colon = t.iter().position(|&c| c == b':')?;
    let (src, path, info) = (&t[..gt], t.get(gt + 1..colon)?, &t[colon + 1..]);
    let dest = path.split(|&c| c == b',').next()?;
    let dest = dest.split(|&c| c == b'-').next()?;
    let src = src.split(|&c| c == b'-').next()?;
    if src.is_empty() || src.len() > 8 || dest.len() > 6 {
        return None;
    }
    let mut call = [b' '; 8];
    call[..src.len()].copy_from_slice(src);
    match uaprs::parse::parse(dest, info) {
        Ok(uaprs::parse::Packet::Position { pos, .. }) => {
            Some(Found { pos: Pos { lat: pos.lat.saturating_mul(10), lon: pos.lon.saturating_mul(10) }, call })
        }
        _ => None,
    }
}

/// An RMC with status A or a GGA with a fix (after its `$`, fields to the position kept): the position.
fn nmea(t: &[u8]) -> Option<Pos> {
    let addr = t.get(..6)?;
    let field = |k: usize| t.split(|&c| c == b',' || c == b'*').nth(k);
    // a field used must end inside the bytes kept (a longer line's are cut)
    let ended = |k: usize| t.iter().filter(|&&c| c == b',' || c == b'*').count() > k;
    if !addr[..2].iter().all(u8::is_ascii_uppercase) || addr[5] != b',' {
        return None;
    }
    let at = match &addr[2..5] {
        b"RMC" if ended(6) && field(2)? == b"A" => 3,
        b"GGA" if ended(6) && field(6)?.first().is_some_and(|&q| q.is_ascii_digit() && q != b'0') => 2,
        _ => return None,
    };
    let lat = coord(field(at)?, field(at + 1)?, *b"NS", 90)?;
    let lon = coord(field(at + 2)?, field(at + 3)?, *b"EW", 180)?;
    Some(Pos { lat, lon })
}

/// NMEA's `ddmm.mmmm` (`dddmm.mmmm` for a longitude) and its hemisphere: degrees x 1e7, or None if it isn't one.
fn coord(s: &[u8], h: &[u8], hemi: [u8; 2], deg_max: i64) -> Option<i32> {
    let dot = s.iter().position(|&c| c == b'.').unwrap_or(s.len());
    let (int, frac) = (&s[..dot], s.get(dot + 1..).unwrap_or_default());
    if !(3..=5).contains(&int.len()) || frac.len() > 7 || !int.iter().chain(frac).all(u8::is_ascii_digit) {
        return None;
    }
    let num = |d: &[u8]| d.iter().fold(0i64, |v, &c| v * 10 + (c - b'0') as i64);
    let (deg, min) = (num(int) / 100, num(int) % 100);
    // minutes x 1e7, then to degrees x 1e7, rounded
    let min_e7 = min * 10_000_000 + num(frac) * 10i64.pow(7 - frac.len() as u32);
    let e7 = deg * 10_000_000 + (min_e7 + 30) / 60;
    if min >= 60 || e7 > deg_max * 10_000_000 {
        return None;
    }
    match h {
        [x] if *x == hemi[0] => Some(e7 as i32),
        [x] if *x == hemi[1] => Some(-e7 as i32),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The D-PRS specification's example line.
    pub(crate) const DPRS: &[u8] = b"$$CRCCE3E,AE5PL-T>API282,DSTAR*:!3302.39N/09644.66W>/\r";

    fn all(l: &mut Lines, bytes: &[u8]) -> Option<Found> {
        bytes.iter().filter_map(|&b| l.feed(b)).last()
    }

    /// DSTAR-6: the CRC is the radio header's (`udstar::header::crc`): the specification's CE3E with the CR, BDC2
    /// without.
    #[test]
    fn dstar_6_the_crc_is_the_headers() {
        let body = &DPRS[DPRS_AT..];
        assert_eq!(ferrite_core::dstar::udstar::header::crc(body), 0xCE3E);
        assert_eq!(ferrite_core::dstar::udstar::header::crc(&body[..body.len() - 1]), 0xBDC2);
        assert_eq!(!body.iter().fold(0xFFFF, |c, &b| crc_step(c, b)), 0xCE3E);
    }

    /// DSTAR-6: the specification's example: 33°02.39'N 96°44.66'W, from AE5PL.
    #[test]
    fn dstar_6_the_specifications_vector() {
        let f = all(&mut Lines::new(), DPRS).expect("a position");
        assert_eq!(f.call, *b"AE5PL   ");
        assert_eq!(f.pos, Pos { lat: 330_398_330, lon: -967_443_330 });
    }

    /// DSTAR-6: a wrong CRC, a byte missing, the CR missing (LF only, or nothing): nothing.
    #[test]
    fn dstar_6_a_bad_line_gives_nothing() {
        let mut wrong = DPRS.to_vec();
        wrong[5] = b'D';
        assert_eq!(all(&mut Lines::new(), &wrong), None, "wrong CRC");
        for k in 0..DPRS.len() - 1 {
            let mut cut = DPRS.to_vec();
            cut.remove(k);
            assert_eq!(all(&mut Lines::new(), &cut), None, "byte {k} missing");
        }
        let mut lf = DPRS.to_vec();
        *lf.last_mut().unwrap() = b'\n';
        assert_eq!(all(&mut Lines::new(), &lf), None, "LF in the CR's place");
        assert_eq!(all(&mut Lines::new(), &DPRS[..DPRS.len() - 1]), None, "no line end");
    }

    /// DSTAR-6: GPS sentences: RMC with status A and GGA with a fix give the position; status V and quality 0
    /// nothing; a wrong checksum nothing; the identification line nothing.
    #[test]
    fn dstar_6_nmea() {
        fn line(body: &str) -> std::vec::Vec<u8> {
            let x = body.bytes().fold(0u8, |x, b| x ^ b);
            std::format!("${body}*{x:02X}\r\n").into_bytes()
        }
        let want = Pos { lat: 491_179_333, lon: -1_231_798_333 };
        for (body, pos) in [
            ("GPRMC,183205.00,A,4907.0760,N,12310.7900,W,0.02,,101226,,,A", Some(want)),
            ("GNRMC,183205.00,V,4907.0760,N,12310.7900,W,0.02,,101226,,,N", None),
            ("GPGGA,183205.00,4907.0760,N,12310.7900,W,1,08,1.0,12.3,M,-17.0,M,,", Some(want)),
            ("GPGGA,183205.00,4907.0760,N,12310.7900,W,0,00,99.9,,M,,M,,", None),
            ("GPGSA,A,3,04,05,,09,12,,,24,,,,,2.5,1.3,2.1", None),
        ] {
            assert_eq!(all(&mut Lines::new(), &line(body)).map(|f| f.pos), pos, "{body}");
        }
        let mut bad = line("GPRMC,183205.00,A,4907.0760,N,12310.7900,W,0.02,,101226,,,A");
        bad[20] = b'8';
        assert_eq!(all(&mut Lines::new(), &bad), None, "wrong checksum");
        assert_eq!(all(&mut Lines::new(), b"VA7XYZ  ,Ferrite sim test    \r\n"), None);
    }

    /// DSTAR-6: the bytes split at every place give the same: lines one after another, a line cut short before
    /// them spoils only itself.
    #[test]
    fn dstar_6_split_anywhere() {
        let mut stream = b"$$CRC1234,garbage cut sh".to_vec();
        stream.extend_from_slice(b"\r\n");
        stream.extend_from_slice(DPRS);
        let want = all(&mut Lines::new(), DPRS);
        for a in 0..stream.len() {
            for b in a..stream.len() {
                let mut l = Lines::new();
                let got: std::vec::Vec<_> = [&stream[..a], &stream[a..b], &stream[b..]].iter().flat_map(|p| p.iter().filter_map(|&c| l.feed(c)).collect::<std::vec::Vec<_>>()).collect();
                assert_eq!(got, std::vec::Vec::from_iter(want), "split at {a}, {b}");
            }
        }
    }

    /// DSTAR-6: garbage and lines of 300 bytes never panic, and the next good line after them still counts.
    #[test]
    fn dstar_6_garbage_never_panics() {
        let mut x = 0x2545_F491u32;
        let mut l = Lines::new();
        for round in 0..2000 {
            let n = if round % 7 == 0 { 300 } else { (x % 90) as usize };
            for _ in 0..n {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                // mostly the characters these lines are made of
                let c = match x % 16 {
                    0 => b'$',
                    1 => b',',
                    2 => b'*',
                    3 => b'\r',
                    4 => b'\n',
                    5 => b'>',
                    6 => b':',
                    _ => (x >> 8) as u8,
                };
                let _ = l.feed(c);
            }
            let _ = l.feed(b'\n');
        }
        let long = [b'$'; 300];
        assert_eq!(all(&mut l, &long), None);
        assert!(all(&mut l, b"\n").is_none());
        assert!(all(&mut l, DPRS).is_some());
    }
}
