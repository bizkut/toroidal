//! D-STAR's list (DSTAR-4, on trial: the manual's chapter isn't written; the rules are in [`ferrite_core::dstar`]):
//! the stations heard since power-on, newest first, kept in RAM only ([`DstarLive`], held beside ACARS's list in the
//! store's `extra`, [`crate::data::Data`]), and the transmission being received now. The sample traffic the simulator
//! gives is here too.
//!
//! DSTAR-2: while the screen is open the Radio task's D-STAR mode has the active slot's frequency
//! ([`crate::screens::activity::Mode::Dstar`]); the DSP task's decoder runs once the radio says it listens there
//! ([`App::dstar_decoding`]), and the UI task hands each event to [`App::dstar_heard`]. A decoder stopped part-way
//! through a transmission says no `End`: the app ends it itself whenever the decoder isn't wanted
//! ([`App::dstar_idle`]), so a stale "receiving" never shows.

use crate::data::Pos;
use crate::dstar_gps::Lines;
use crate::App;
use core::cell::RefCell;
use ferrite_core::dstar::udstar::Header;
use ferrite_core::dstar::{Heard, MESSAGE};
use ferrite_core::freq::Freq10;
use ferrite_core::msg::{LiveAll, ModeLive};

/// DSTAR-4: the stations kept, newest first (a page of two-line rows).
pub const KEEP: usize = 8;

/// [`Station::wrong`] for a station whose transmissions were all joined part-way: no start header heard.
pub const NO_START: u16 = u16::MAX;

/// One station heard (DSTAR-4): its last header, its last message, when it was last heard and how often. The text
/// is as received with every byte outside printable ASCII a space, so it is safe to draw.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Station {
    /// Who sends (MY) and the four characters after the slash.
    pub my: [u8; 8],
    pub suffix: [u8; 4],
    /// Who it is for (UR), the repeater it enters by (RPT1) and the one it leaves by (RPT2).
    pub ur: [u8; 8],
    pub rpt1: [u8; 8],
    pub rpt2: [u8; 8],
    pub flags: [u8; 3],
    /// The last 20-character message heard from it (`has_msg` false: none yet).
    pub msg: [u8; MESSAGE],
    pub has_msg: bool,
    /// When it was last heard (s, the App's clock).
    pub at_s: u32,
    /// The bits corrected in its last start header, of 660 ([`NO_START`]: none heard).
    pub wrong: u16,
    /// Its transmissions heard.
    pub count: u16,
    /// DSTAR-6: its newest position ([`NO_POS`]: none heard; [`Station::pos`]).
    pos: Pos,
}

/// [`Station::pos`]'s none: off the globe.
const NO_POS: Pos = Pos { lat: i32::MIN, lon: i32::MIN };

impl Station {
    const EMPTY: Station = Station {
        my: [b' '; 8],
        suffix: [b' '; 4],
        ur: [b' '; 8],
        rpt1: [b' '; 8],
        rpt2: [b' '; 8],
        flags: [0; 3],
        msg: [b' '; MESSAGE],
        has_msg: false,
        at_s: 0,
        wrong: NO_START,
        count: 0,
        pos: NO_POS,
    };

    /// DSTAR-6: its newest position, if one was heard.
    pub fn pos(&self) -> Option<Pos> {
        Some(self.pos).filter(|&p| p != NO_POS)
    }

    /// The header's fields, made safe to draw.
    fn set_header(&mut self, h: &Header) {
        self.my = clean(h.my);
        self.suffix = clean(h.suffix);
        self.ur = clean(h.ur);
        self.rpt1 = clean(h.rpt1);
        self.rpt2 = clean(h.rpt2);
        self.flags = h.flags;
    }
}

/// The transmission being received now (DSTAR-4), or the last one's voice playing (DSTAR-5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Rx {
    /// None.
    Idle,
    /// From the newest station on the list.
    Station,
    /// One whose header isn't known yet (heard by its sync alone).
    NoHeader,
    /// DSTAR-5: the last transmission's voice playing, this many frames of 20 ms; nothing is received meanwhile. A
    /// header or sync heard also ends it (its `Played` may have been dropped on the way).
    Playing(u16),
}

/// Received text as kept: every byte outside printable ASCII a space (as ACARS's list draws a message's start).
fn clean<const N: usize>(b: [u8; N]) -> [u8; N] {
    b.map(|c| if (0x20..0x7F).contains(&c) { c } else { b' ' })
}

struct Log {
    st: [Station; KEEP],
    n: u8,
    rx: Rx,
    /// A message heard in a transmission whose header isn't known yet: it goes to the station its header copy
    /// names.
    pending: Option<[u8; MESSAGE]>,
    /// DSTAR-6: the data line being received.
    lines: Lines,
    version: u32,
}

impl Log {
    const fn new(version: u32) -> Log {
        Log { st: [Station::EMPTY; KEEP], n: 0, rx: Rx::Idle, pending: None, lines: Lines::new(), version }
    }

    /// The station `my` at the front of the list: moved there if listed, else new (the oldest dropped when full).
    fn front(&mut self, my: &[u8; 8]) -> &mut Station {
        let n = self.n as usize;
        match self.st[..n].iter().position(|s| s.my == *my) {
            Some(i) => self.st[..=i].rotate_right(1),
            None => {
                let k = (n + 1).min(KEEP);
                self.st[..k].rotate_right(1);
                self.st[0] = Station { my: *my, ..Station::EMPTY };
                self.n = k as u8;
            }
        }
        &mut self.st[0]
    }

    /// DSTAR-6: data bytes beside the voice: a position found goes to the station being received (with no header
    /// yet, to the station a D-PRS line names when it is listed; else nowhere).
    fn data(&mut self, bytes: &[u8]) {
        for &b in bytes {
            let Some(f) = self.lines.feed(b) else { continue };
            let n = self.n as usize;
            let at = match self.rx {
                Rx::Station if n > 0 => Some(0),
                Rx::NoHeader if f.call != [b' '; 8] => self.st[..n].iter().position(|s| s.my == f.call),
                _ => None,
            };
            if let Some(i) = at {
                self.st[i].pos = f.pos.on_globe();
                self.version = self.version.wrapping_add(1);
            }
        }
    }

    fn heard(&mut self, h: &Heard, now_s: u32) {
        if let Heard::Data { n, bytes } = h {
            // most bytes change nothing shown: the version moves only with a position
            return self.data(&bytes[..(*n as usize).min(bytes.len())]);
        }
        self.version = self.version.wrapping_add(1);
        match *h {
            Heard::Header { header, wrong, again } => {
                let my = clean(header.my);
                // the copy of the header of the transmission already known: the same transmission
                if again && self.rx == Rx::Station && self.n > 0 && self.st[0].my == my {
                    self.st[0].at_s = now_s;
                    return;
                }
                // a transmission starting (its header), or one joined part-way (the copy, no header heard)
                let pending = self.pending.take();
                let s = self.front(&my);
                s.set_header(&header);
                s.at_s = now_s;
                s.count = s.count.saturating_add(1);
                if !again {
                    s.wrong = wrong;
                }
                if let Some(m) = pending.filter(|_| again) {
                    (s.msg, s.has_msg) = (m, true);
                }
                self.rx = Rx::Station;
                if !again {
                    self.lines.reset(); // DSTAR-6: the data starts with the transmission
                }
            }
            Heard::Sync => {
                (self.rx, self.pending) = (Rx::NoHeader, None);
                self.lines.reset();
            }
            Heard::Message(m) => match self.rx {
                Rx::Station if self.n > 0 => {
                    let s = &mut self.st[0];
                    (s.msg, s.has_msg, s.at_s) = (clean(m), true, now_s);
                }
                Rx::NoHeader => self.pending = Some(clean(m)),
                _ => {}
            },
            Heard::End(_) => {
                if self.rx == Rx::Station && self.n > 0 {
                    self.st[0].at_s = now_s;
                }
                (self.rx, self.pending) = (Rx::Idle, None);
                self.lines.reset();
            }
            // DSTAR-5: the station played stays as it is in the list
            Heard::Play { frames } => (self.rx, self.pending) = (Rx::Playing(frames), None),
            // DSTAR-5: the voice frames are the tape's (`ferrite_core::dstartape`), not the list's
            Heard::Voice { .. } => {}
            Heard::Data { .. } => {} // above
            Heard::Played => {
                if matches!(self.rx, Rx::Playing(_)) {
                    self.rx = Rx::Idle;
                }
            }
        }
    }
}

/// The stations heard since power-on (DSTAR-4) with their positions (DSTAR-6), the transmission being received and
/// its data line: 720 bytes of RAM on the PC (`dstar_6_ram`).
pub struct DstarLive {
    log: RefCell<Log>,
}

impl Default for DstarLive {
    fn default() -> Self {
        Self::new()
    }
}

impl DstarLive {
    pub const fn new() -> Self {
        DstarLive { log: RefCell::new(Log::new(0)) }
    }

    /// A decoder's event, heard at `now_s` (DSTAR-3, DSTAR-4).
    #[inline(never)]
    pub fn heard(&self, h: &Heard, now_s: u32) {
        self.log.borrow_mut().heard(h, now_s);
    }

    /// The transmission ended without its `End`: the decoder stopped (the screen left, the radio no longer
    /// listening there).
    pub fn lost(&self) {
        let mut l = self.log.borrow_mut();
        if l.rx != Rx::Idle || l.pending.is_some() {
            (l.rx, l.pending) = (Rx::Idle, None);
            l.lines.reset();
            l.version = l.version.wrapping_add(1);
        }
    }

    pub fn len(&self) -> u16 {
        self.log.borrow().n as u16
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Station `i` (0 the newest).
    pub fn get(&self, i: u16) -> Option<Station> {
        let l = self.log.borrow();
        l.st[..l.n as usize].get(i as usize).copied()
    }

    /// The transmission being received.
    pub fn rx(&self) -> Rx {
        self.log.borrow().rx
    }

    /// Changes whenever anything here does.
    pub fn version(&self) -> u32 {
        self.log.borrow().version
    }

    pub fn clear(&self) {
        let mut l = self.log.borrow_mut();
        let version = l.version.wrapping_add(1);
        *l = Log::new(version);
    }
}

impl App {
    /// DSTAR-3: the decoder wanted: the D-STAR mode running (its screen open, not in Low Power Mode) and the radio
    /// listening on the frequency it was asked for.
    pub fn dstar_decoding(&self, live: &LiveAll) -> bool {
        let want = self.radio.dstar_sent;
        let on = self.radio.mode == crate::screens::activity::Mode::Dstar;
        want != 0 && on && matches!(live.mode, ModeLive::Dstar { freq, .. } if freq == want)
    }

    /// DSTAR-2: the frequency the radio is to listen on: the active slot's (a VFO or a channel).
    pub fn dstar_freq(&self) -> Freq10 {
        self.slot(self.active).freq()
    }

    /// DSTAR-3, DSTAR-4: one decoder event, into the list as heard now.
    pub fn dstar_heard(&self, st: &impl crate::chan::ChannelStore, h: &Heard) {
        if let Some(live) = st.data().dstar() {
            live.heard(h, self.now / 1000);
        }
    }

    /// DSTAR-4: no transmission is being received while the decoder isn't wanted (it is dropped without an `End`).
    /// Each turn, after the mode is reconciled.
    pub(crate) fn dstar_idle(&self, live: &LiveAll, st: &impl crate::chan::ChannelStore) {
        if !self.dstar_decoding(live) {
            if let Some(l) = st.data().dstar() {
                l.lost();
            }
        }
    }
}

/// The sample traffic the simulators show (DSTAR-4): made-up stations (no real callsigns), on a made-up repeater.
pub mod sample {
    use super::{DstarLive, Heard};
    use ferrite_core::dstar::udstar::header::{FLAG_BREAK, FLAG_EMERGENCY, FLAG_REPEATER};
    use ferrite_core::dstar::udstar::{End, Header};

    const fn hd(flags: u8, rpt2: &[u8; 8], rpt1: &[u8; 8], ur: &[u8; 8], my: &[u8; 8], suffix: &[u8; 4]) -> Header {
        Header { flags: [flags, 0, 0], rpt2: *rpt2, rpt1: *rpt1, ur: *ur, my: *my, suffix: *suffix }
    }

    /// (seconds before the feed, the header, the bits corrected (None: joined part-way, the header's copy), the
    /// message), oldest first.
    #[allow(clippy::type_complexity)]
    pub static TRAFFIC: [(u32, Header, Option<u16>, Option<&[u8; 20]>); 7] = [
        (3600, hd(FLAG_REPEATER, b"VE7XXR G", b"VE7XXR B", b"CQCQCQ  ", b"VE7QQX  ", b"    "), Some(4), Some(b"Morning net at 0800 ")),
        (1500, hd(0, b"DIRECT  ", b"DIRECT  ", b"CQCQCQ  ", b"VA7ZZY  ", b"ID51"), Some(0), None),
        (900, hd(FLAG_REPEATER, b"VE7XXR G", b"VE7XXR B", b"VE7QQX  ", b"VA7XYZ  ", b"FERR"), Some(2), Some(b"Ferrite sim test    ")),
        (600, hd(FLAG_REPEATER | FLAG_BREAK, b"VE7XXR G", b"VE7XXR B", b"VA7XYZ  ", b"VE7XXQ  ", b"    "), None, Some(b"Mobile on Highway 99")),
        (240, hd(FLAG_REPEATER | FLAG_EMERGENCY, b"VE7XXR G", b"VE7XXR B", b"CQCQCQ  ", b"VA7QZX  ", b"HOME"), Some(11), Some(b"Test only, no help  ")),
        (150, hd(FLAG_REPEATER, b"VE7XXR G", b"VE7XXR B", b"CQCQCQ  ", b"VE7QQX  ", b"    "), Some(1), None),
        (45, hd(FLAG_REPEATER, b"VE7XXR G", b"VE7XXR B", b"VE7XXQ  ", b"VA7XYZ  ", b"FERR"), Some(0), None),
    ];

    /// DSTAR-6: the D-PRS packet one sample station sends beside its voice (a car 8 km from the sample's own
    /// position): its line is made with its CRC as it is fed.
    const DPRS: (&[u8; 8], &[u8]) = (b"VA7QZX  ", b"VA7QZX-7>API705,DSTAR*:!4527.00N/07536.00W>Ferrite sample\r");

    /// The sample traffic, heard as if `now_s` was just after the last; the stations listed.
    pub fn feed(live: &DstarLive, now_s: u32) -> u16 {
        for &(ago, header, wrong, msg) in &TRAFFIC {
            let at = now_s.wrapping_sub(ago);
            match wrong {
                Some(wrong) => live.heard(&Heard::Header { header, wrong, again: false }, at),
                None => live.heard(&Heard::Sync, at),
            }
            if let Some(m) = msg {
                live.heard(&Heard::Message(*m), at);
            }
            if header.my == *DPRS.0 {
                let mut line = [0u8; 80];
                let crc = ferrite_core::dstar::udstar::header::crc(DPRS.1);
                let mut n = 0;
                for &b in b"$$CRC".iter().chain(&hex4(crc)).chain(b",").chain(DPRS.1) {
                    (line[n], n) = (b, n + 1);
                }
                for chunk in line[..n].chunks(ferrite_core::dstar::DATA) {
                    let mut bytes = [0u8; ferrite_core::dstar::DATA];
                    bytes[..chunk.len()].copy_from_slice(chunk);
                    live.heard(&Heard::Data { n: chunk.len() as u8, bytes }, at);
                }
            }
            if wrong.is_none() {
                live.heard(&Heard::Header { header, wrong: 0, again: true }, at);
            }
            live.heard(&Heard::End(End::Normal), at);
        }
        live.len()
    }

    /// Four upper-case hex digits.
    fn hex4(v: u16) -> [u8; 4] {
        core::array::from_fn(|i| b"0123456789ABCDEF"[(v >> (12 - 4 * i) & 15) as usize])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrite_core::dstar::udstar::End;

    fn hd(my: &[u8; 8]) -> Header {
        Header { flags: [0; 3], rpt2: *b"DIRECT  ", rpt1: *b"DIRECT  ", ur: *b"CQCQCQ  ", my: *my, suffix: *b"    " }
    }

    /// DSTAR-4: at most eight kept, newest first; one heard again moves to the front and counts again.
    #[test]
    fn eight_kept_newest_first() {
        let live = DstarLive::new();
        for k in 0..10u8 {
            let my = [b'V', b'A', b'7', b'A' + k, b' ', b' ', b' ', b' '];
            live.heard(&Heard::Header { header: hd(&my), wrong: k as u16, again: false }, k as u32);
            live.heard(&Heard::End(End::Normal), k as u32);
        }
        assert_eq!(live.len(), KEEP as u16);
        assert_eq!(&live.get(0).unwrap().my[..4], b"VA7J");
        assert_eq!(&live.get(7).unwrap().my[..4], b"VA7C", "the two oldest dropped");
        live.heard(&Heard::Header { header: hd(b"VA7E    "), wrong: 3, again: false }, 20);
        let s = live.get(0).unwrap();
        assert_eq!((&s.my[..4], s.count, s.wrong, s.at_s), (&b"VA7E"[..], 2, 3, 20));
        assert_eq!(live.len(), KEEP as u16);
    }

    /// DSTAR-4: control characters in what was heard are spaces as kept.
    #[test]
    fn received_text_is_made_safe() {
        let live = DstarLive::new();
        let mut h = hd(b"VA7\x00\x1b\x7f\xff ");
        h.suffix = *b"\n\tAB";
        live.heard(&Heard::Header { header: h, wrong: 0, again: false }, 1);
        let mut m = *b"hi there\x07           ";
        m[19] = 0x9b;
        live.heard(&Heard::Message(m), 1);
        let s = live.get(0).unwrap();
        assert_eq!((&s.my, &s.suffix, &s.msg), (b"VA7     ", b"  AB", b"hi there            "));
    }

    /// The sample traffic: five stations, the newest VA7XYZ (heard twice), one joined part-way.
    #[test]
    fn the_samples() {
        let live = DstarLive::new();
        assert_eq!(sample::feed(&live, 10_000), 5);
        let s = live.get(0).unwrap();
        assert_eq!((&s.my, s.count, s.has_msg, s.at_s), (b"VA7XYZ  ", 2, true, 10_000 - 45));
        let joined = (0..5).map(|i| live.get(i).unwrap()).find(|s| &s.my == b"VE7XXQ  ").unwrap();
        assert_eq!((joined.wrong, joined.has_msg), (NO_START, true));
        assert_eq!(live.rx(), Rx::Idle);
    }
}
