//! Radiosondes' list (SONDE-4, SONDE-5, on trial: the manual's chapter isn't written; the rules are in
//! [`ferrite_core::sonde`]): the sondes heard since power-on, newest first, four at the most, kept in RAM only
//! ([`SondeLive`], held beside D-STAR's list in the store's `extra`, [`crate::data::Data`]), each with its last
//! believed position and what it measured; and whether a signal is heard that doesn't decode. The sample sondes
//! the simulator gives are here too.
//!
//! SONDE-4's checks are made here, as each report comes: a position is believed only with a fix, off 0, 0, under
//! [`MAX_ALT_M`] and within [`MAX_SPEED_MS`] of the sonde's last believed one (over the time between their GPS
//! times, or between the reports' arrival when either has none). A position refused keeps the old one, but three
//! refused in a row that agree with each other are taken (the old one was the wrong one). With the radio's clock
//! set, a report whose GPS time is more than [`MAX_CLOCK_S`] from it is dropped whole.
//!
//! SONDE-2: while the screen is open the Radio task listens on the screen's frequency
//! ([`crate::screens::activity::Mode::Sonde`]); the DSP task's decoder runs once the radio says it listens there
//! ([`App::sonde_decoding`]), and the UI task hands each report to [`App::sonde_heard`].

use crate::data::Pos as Here;
use crate::screens::lists::{dist_bearing, isqrt};
use crate::App;
use core::cell::RefCell;
use core::num::NonZeroU32;
use ferrite_core::freq::Freq10;
use ferrite_core::msg::{LiveAll, ModeLive};
use ferrite_core::sonde::usonde::{DfmModel, Gps, Kind, Pos, Report, Sonde as Which, Weather};
use ferrite_core::sonde::{Heard, BAND, MAX_ALT_M, MAX_CLOCK_S, MAX_SPEED_MS, MODEL, STEP};

/// SONDE-5: the sondes kept.
pub const KEEP: usize = 4;

/// SONDE-5: a sonde decoded this recently is being received now; a signal heard this recently is one.
pub const NOW_MS: u32 = 3000;

/// SONDE-4: refused positions in a row that agree with each other, taken in place of the old one.
pub const AGREE: u8 = 3;

/// What a sonde's position is (SONDE-4, SONDE-5), from its last report that said anything about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Fix {
    /// Nothing yet (its reports had no position block).
    Waiting,
    /// A believed position, the newest.
    Good,
    /// The sonde has no fix.
    NoFix,
    /// An RS41-SGM: its position is encrypted.
    Encrypted,
    /// The position block was damaged.
    Failed,
    /// SONDE-4: the position was not believed (0, 0, too high or too fast from the last).
    Refused,
}

/// When a position was reported: its GPS time (Unix s, 0 none) and the radio's uptime (s) when it came.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
struct At {
    gps_s: u32,
    up_s: u32,
}

impl At {
    /// Seconds between two, by GPS time when both have one, else by arrival; at least 1.
    fn secs(self, o: At) -> u32 {
        let d = if self.gps_s != 0 && o.gps_s != 0 { self.gps_s.abs_diff(o.gps_s) } else { (self.up_s.wrapping_sub(o.up_s) as i32).unsigned_abs() };
        d.max(1)
    }
}

/// SONDE-4: from `a` (lat, lon, height cm) to `b` no faster than [`MAX_SPEED_MS`] over `secs`; the distance on the
/// ground as the screens measure it, with the height's change.
fn agrees(a: (i32, i32, i32), b: &Pos, secs: u32) -> bool {
    let (ground, _) = dist_bearing(Here { lat: a.0, lon: a.1 }, Here { lat: b.lat, lon: b.lon });
    let up = (a.2.abs_diff(b.alt) / 100) as u64;
    isqrt(ground as u64 * ground as u64 + up * up) <= MAX_SPEED_MS as u64 * secs as u64
}

/// SONDE-4: a position that can be one: off 0, 0, on the globe, under [`MAX_ALT_M`].
fn plausible(p: &Pos) -> bool {
    !(p.lat == 0 && p.lon == 0) && p.lat.unsigned_abs() <= 900_000_000 && p.lon.unsigned_abs() <= 1_800_000_000 && p.alt / 100 <= MAX_ALT_M
}

/// Received text as kept: every byte outside printable ASCII a space.
fn clean<const N: usize>(b: [u8; N]) -> [u8; N] {
    b.map(|c| if (0x20..0x7F).contains(&c) { c } else { b' ' })
}

/// One sonde heard (SONDE-5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Sonde {
    pub kind: Kind,
    /// RS41: its serial number as printed on it (ASCII). DFM: the number, big-endian in the last four bytes; all
    /// zeros while it hasn't come (the one provisional DFM).
    serial: [u8; 8],
    /// Its type as known: "RS41", then "RS41-SGP" from its calibration; "DFM", then "DFM-09" with the serial.
    /// Zeros after the text.
    name: [u8; MODEL],
    /// The last report's frame number (RS41) or GPS packet counter (DFM), and what its error correction repaired
    /// (RS41: bytes; DFM: bits).
    pub frame: u16,
    pub corrected: u8,
    pub fix: Fix,
    /// When the last report came (ms, the App's clock).
    pub heard_ms: u32,
    /// The believed position ([`Sonde::pos`]) and when it was reported.
    pos: Pos,
    has_pos: bool,
    pos_at: At,
    /// What it measured, each value the newest that came.
    pub weather: Weather,
    /// SONDE-4: positions refused in a row, the last of them (lat, lon, height cm) and when.
    refused: u8,
    last_refused: (i32, i32, i32),
    refused_at: At,
}

impl Sonde {
    fn new(kind: Kind, serial: [u8; 8]) -> Sonde {
        let mut name = [0; MODEL];
        name[..4].copy_from_slice(if kind == Kind::Rs41 { b"RS41" } else { b"DFM\0" });
        Sonde {
            kind,
            serial,
            name,
            frame: 0,
            corrected: 0,
            fix: Fix::Waiting,
            heard_ms: 0,
            pos: Pos { lat: 0, lon: 0, alt: 0, speed: 0, course: 0, climb: 0, sats: None },
            has_pos: false,
            pos_at: At::default(),
            weather: Weather::default(),
            refused: 0,
            last_refused: (0, 0, 0),
            refused_at: At::default(),
        }
    }

    /// Its type as known: "RS41-SGP", "DFM-09", "DFM".
    pub fn name(&self) -> &[u8] {
        let n = self.name.iter().position(|&c| c == 0).unwrap_or(MODEL);
        &self.name[..n]
    }

    /// A DFM whose serial number hasn't come yet.
    pub fn provisional(&self) -> bool {
        self.kind == Kind::Dfm && self.serial == [0; 8]
    }

    /// Its serial number as printed on it into `b` ("S3450125"; a DFM-06's in hex); false while a DFM's hasn't come.
    pub fn serial(&self, b: &mut ferrite_ui::text::Buf<12>) -> bool {
        b.clear();
        if self.kind == Kind::Rs41 {
            b.push(&clean(self.serial));
            return true;
        }
        let n = u32::from_be_bytes([self.serial[4], self.serial[5], self.serial[6], self.serial[7]]);
        if n == 0 {
            return false;
        }
        if self.name().starts_with(b"DFM-06") {
            // six hex digits, upper case
            for i in (0..6).rev() {
                b.push(&[b"0123456789ABCDEF"[(n >> (4 * i) & 15) as usize]]);
            }
        } else {
            let _ = ufmt::uwrite!(b, "{}", n);
        }
        true
    }

    /// A key for it, the same while it is kept (0 for none): the screen follows the sonde picked by it.
    pub fn key(&self) -> u32 {
        let k = self.serial.iter().fold(0x811C_9DC5u32, |h, &c| (h ^ c as u32).wrapping_mul(0x0100_0193));
        (k ^ self.kind as u32) | 1
    }

    /// The believed position: latitude, longitude (degrees x 1e7), height above the GPS ellipsoid (cm), speed,
    /// course, climb, satellites.
    pub fn pos(&self) -> Option<Pos> {
        self.has_pos.then_some(self.pos)
    }

    /// How long before its last report the believed position was reported (s): 0 while its position is current.
    pub fn pos_age_s(&self) -> u32 {
        (self.heard_ms / 1000).wrapping_sub(self.pos_at.up_s).min(u32::MAX / 2)
    }

    /// SONDE-4: a reported position, believed or not.
    fn position(&mut self, p: Pos, at: At) {
        if !plausible(&p) {
            (self.fix, self.refused) = (Fix::Refused, 0);
            return;
        }
        let near = !self.has_pos || agrees((self.pos.lat, self.pos.lon, self.pos.alt), &p, self.pos_at.secs(at));
        let mut take = near;
        if !near {
            // refused: one more of a run if it agrees with the last refused, else a run starts
            let run = self.refused > 0 && agrees(self.last_refused, &p, self.refused_at.secs(at));
            self.refused = if run { self.refused + 1 } else { 1 };
            (self.last_refused, self.refused_at) = ((p.lat, p.lon, p.alt), at);
            take = self.refused >= AGREE; // the old one was the wrong one
        }
        if take {
            (self.pos, self.has_pos, self.pos_at, self.fix, self.refused) = (p, true, at, Fix::Good, 0);
        } else {
            self.fix = Fix::Refused;
        }
    }

    fn report(&mut self, r: &Report, now_ms: u32) {
        if let Which::Dfm { model, .. } = r.sonde {
            if let Some(n) = dfm_name(model) {
                self.name = [0; MODEL];
                self.name[..n.len()].copy_from_slice(n);
            }
        }
        (self.frame, self.corrected, self.heard_ms) = (r.frame, r.corrected, now_ms);
        let w = r.weather;
        self.weather.temp = w.temp.or(self.weather.temp);
        self.weather.humidity = w.humidity.or(self.weather.humidity);
        self.weather.pressure = w.pressure.or(self.weather.pressure);
        let at = At { gps_s: r.time.map_or(0, |t| t.unix.get()), up_s: now_ms / 1000 };
        match (r.gps, r.pos) {
            (Gps::Fix, Some(p)) => self.position(p, at),
            (Gps::Fix, None) | (Gps::Failed, _) => self.fix = Fix::Failed,
            (Gps::NoFix, _) => self.fix = Fix::NoFix,
            (Gps::Encrypted, _) => self.fix = Fix::Encrypted,
            (Gps::Absent, _) => {}
        }
    }
}

/// A DFM's type as shown; None while it isn't known.
fn dfm_name(m: DfmModel) -> Option<&'static [u8]> {
    Some(match m {
        DfmModel::Unknown => return None,
        DfmModel::Dfm06 => b"DFM-06",
        DfmModel::Dfm06P => b"DFM-06P",
        DfmModel::Ps15 => b"PS-15",
        DfmModel::Dfm09 => b"DFM-09",
        DfmModel::Dfm09P => b"DFM-09P",
        DfmModel::Dfm17 => b"DFM-17",
        DfmModel::Dfm17P => b"DFM-17P",
    })
}

/// A report's sonde as kept: its kind and serial bytes ([`Sonde`]'s).
fn id(s: &Which) -> (Kind, [u8; 8]) {
    match *s {
        Which::Rs41 { serial } => (Kind::Rs41, serial),
        Which::Dfm { serial, .. } => {
            let n = serial.map_or(0, NonZeroU32::get).to_be_bytes();
            (Kind::Dfm, [0, 0, 0, 0, n[0], n[1], n[2], n[3]])
        }
    }
}

struct Log {
    st: [Sonde; KEEP],
    n: u8,
    /// SONDE-3: when a signal that doesn't decode was last told (ms, the App's clock), if it was.
    signal: Option<u32>,
    version: u32,
}

impl Log {
    const fn new(version: u32) -> Log {
        const E: Sonde = Sonde {
            kind: Kind::Rs41,
            serial: [0; 8],
            name: [0; MODEL],
            frame: 0,
            corrected: 0,
            fix: Fix::Waiting,
            heard_ms: 0,
            pos: Pos { lat: 0, lon: 0, alt: 0, speed: 0, course: 0, climb: 0, sats: None },
            has_pos: false,
            pos_at: At { gps_s: 0, up_s: 0 },
            weather: Weather { temp: None, humidity: None, pressure: None },
            refused: 0,
            last_refused: (0, 0, 0),
            refused_at: At { gps_s: 0, up_s: 0 },
        };
        Log { st: [E; KEEP], n: 0, signal: None, version }
    }

    fn at(&self, kind: Kind, serial: &[u8; 8]) -> Option<usize> {
        self.st[..self.n as usize].iter().position(|s| s.kind == kind && s.serial == *serial)
    }

    fn remove(&mut self, i: usize) {
        let n = self.n as usize;
        self.st.copy_within(i + 1..n, i);
        self.n -= 1;
    }

    /// The sonde at the front of the list: moved there if kept, else new (the oldest dropped when full). A DFM's
    /// serial come: the provisional DFM becomes it, or goes when it is kept already.
    fn front(&mut self, kind: Kind, serial: [u8; 8]) -> &mut Sonde {
        let mut at = self.at(kind, &serial);
        if kind == Kind::Dfm && serial != [0; 8] {
            if let Some(p) = self.at(Kind::Dfm, &[0; 8]) {
                match at {
                    None => {
                        self.st[p].serial = serial;
                        at = Some(p);
                    }
                    Some(_) => {
                        self.remove(p);
                        at = self.at(kind, &serial);
                    }
                }
            }
        }
        match at {
            Some(i) => self.st[..=i].rotate_right(1),
            None => {
                let k = (self.n as usize + 1).min(KEEP);
                self.st[..k].rotate_right(1);
                self.st[0] = Sonde::new(kind, serial);
                self.n = k as u8;
            }
        }
        &mut self.st[0]
    }

    fn heard(&mut self, h: &Heard, now_ms: u32, clock: Option<u32>) {
        match h {
            Heard::Report(r) => {
                // SONDE-4: a time hours from the radio's clock: nothing in it is believed
                if let (Some(c), Some(t)) = (clock, r.time) {
                    if c.abs_diff(t.unix.get()) > MAX_CLOCK_S {
                        return;
                    }
                }
                let (kind, serial) = id(&r.sonde);
                self.front(kind, serial).report(r, now_ms);
                self.version = self.version.wrapping_add(1);
            }
            Heard::Signal(_) => self.signal = Some(now_ms),
            // told again every so often: the same type changes nothing
            Heard::Model { serial, name, len } => {
                let Some(i) = self.at(Kind::Rs41, serial) else { return };
                let mut n = [0; MODEL];
                let len = (*len as usize).min(MODEL);
                n[..len].copy_from_slice(&clean(*name)[..len]);
                if self.st[i].name != n && len > 0 {
                    self.st[i].name = n;
                    self.version = self.version.wrapping_add(1);
                }
            }
        }
    }
}

/// The sondes heard since power-on (SONDE-5) and the signal heard without a decode: 376 bytes of RAM on the PC
/// (`sonde_5_ram`).
pub struct SondeLive {
    log: RefCell<Log>,
}

impl Default for SondeLive {
    fn default() -> Self {
        Self::new()
    }
}

impl SondeLive {
    pub const fn new() -> Self {
        SondeLive { log: RefCell::new(Log::new(0)) }
    }

    /// What the decoder heard at `now_ms` (the App's clock); `clock`: UTC seconds when the radio's clock is set
    /// (SONDE-3, SONDE-4).
    #[inline(never)]
    pub fn heard(&self, h: &Heard, now_ms: u32, clock: Option<u32>) {
        self.log.borrow_mut().heard(h, now_ms, clock);
    }

    pub fn len(&self) -> u16 {
        self.log.borrow().n as u16
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Sonde `i` (0 the newest).
    pub fn get(&self, i: u16) -> Option<Sonde> {
        let l = self.log.borrow();
        l.st[..l.n as usize].get(i as usize).copied()
    }

    /// The sonde with [`Sonde::key`] `key`, if kept: its place.
    pub fn find(&self, key: u32) -> Option<u16> {
        let l = self.log.borrow();
        l.st[..l.n as usize].iter().position(|s| s.key() == key).map(|i| i as u16)
    }

    /// SONDE-3: when a signal that doesn't decode was last told (ms, the App's clock).
    pub fn signal_ms(&self) -> Option<u32> {
        self.log.borrow().signal
    }

    /// Changes whenever a sonde kept does.
    pub fn version(&self) -> u32 {
        self.log.borrow().version
    }

    pub fn clear(&self) {
        let mut l = self.log.borrow_mut();
        let version = l.version.wrapping_add(1);
        *l = Log::new(version);
    }
}

/// What the radio hears there now (SONDE-5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Rx {
    /// Not listening (the screen closed, Low Power Mode, the radio not there yet).
    Off,
    /// Listening, nothing heard.
    Quiet,
    /// A sonde's frames heard, none decoded ([`NOW_MS`]).
    Signal,
    /// A sonde decoded within [`NOW_MS`].
    Receiving,
}

/// SONDE-2: a frequency of the band as the App keeps it, in two bytes: 1 + the steps above the band's foot (0: none).
pub(crate) fn code(f: Freq10) -> u16 {
    match f {
        0 => 0,
        f => ((f.clamp(BAND.0, BAND.1) - BAND.0) / STEP + 1) as u16,
    }
}

/// [`code`]'s frequency.
pub(crate) fn freq(c: u16) -> Freq10 {
    match c {
        0 => 0,
        c => BAND.0 + (c as Freq10 - 1) * STEP,
    }
}

impl App {
    /// SONDE-3: the decoder wanted: the sondes' mode running (its screen open, not in Low Power Mode) and the radio
    /// listening on the frequency it was asked for.
    pub fn sonde_decoding(&self, live: &LiveAll) -> bool {
        let want = self.sonde_freq();
        let on = self.radio.mode == crate::screens::activity::Mode::Sonde;
        want != 0 && on && matches!(live.mode, ModeLive::Sonde { freq, .. } if freq == want)
    }

    /// SONDE-2: the frequency the screen listens on (0 before it was first opened).
    pub fn sonde_freq(&self) -> Freq10 {
        freq(self.radio.sonde_tune)
    }

    /// SONDE-2: the screen's frequency set; while the mode runs the radio retunes (it renews the lease too).
    pub(crate) fn set_sonde_freq(&mut self, f: Freq10) {
        let c = code(f);
        if c != self.radio.sonde_tune && self.radio.mode == crate::screens::activity::Mode::Sonde {
            self.out.push(ferrite_core::msg::RadioCmd::SondeRx(freq(c)));
            self.radio.lease_at = self.now;
        }
        self.radio.sonde_tune = c;
    }

    /// SONDE-3, SONDE-4: one thing the decoder heard, into the list as heard now, checked against the radio's
    /// clock when it is set.
    pub fn sonde_heard(&self, st: &impl crate::chan::ChannelStore, h: &Heard) {
        if !ferrite_core::sonde::BUILT {
            return; // the bench image has no decoder: nothing is heard, and the list's code isn't linked
        }
        if let Some(live) = st.data().sonde() {
            live.heard(h, self.now, self.sat_now());
        }
    }

    /// SONDE-5: what the radio hears now.
    pub fn sonde_rx(&self, live: &LiveAll, l: Option<&SondeLive>) -> Rx {
        if !self.sonde_decoding(live) {
            return Rx::Off;
        }
        let recent = |t: Option<u32>| t.is_some_and(|t| self.now.wrapping_sub(t) < NOW_MS);
        let Some(l) = l else { return Rx::Quiet };
        if recent(l.get(0).map(|s| s.heard_ms)) {
            Rx::Receiving
        } else if recent(l.signal_ms()) {
            Rx::Signal
        } else {
            Rx::Quiet
        }
    }
}

/// The sample sondes the simulators show (SONDE-5): a made-up RS41-SGP at 18 km climbing 5 m/s, 30 km north-east
/// of the sample's own position, its weather measured; and a DFM-09 just launched whose serial hasn't come.
pub mod sample {
    use super::*;
    use ferrite_core::sonde::usonde::Time;
    use core::num::NonZeroU8;

    /// The sample's GPS time of its last frame (the simulator's clock starts there).
    pub const T0: u32 = crate::sat::SIM_T0;

    fn report(sonde: Which, frame: u16, ago_s: u32, lat: i32, lon: i32, alt_m: i32, climb: i16, weather: Weather) -> Report {
        Report {
            sonde,
            frame,
            time: Some(Time { unix: NonZeroU32::new(T0 - ago_s).unwrap(), ms: 0 }),
            gps: Gps::Fix,
            pos: Some(Pos { lat, lon, alt: alt_m * 100, speed: 1_250, course: 6_480, climb, sats: NonZeroU8::new(9) }),
            weather,
            corrected: 0,
        }
    }

    /// The sample sondes, heard as if `now_ms` was just after the last; the sondes kept.
    pub fn feed(live: &SondeLive, now_ms: u32) -> u16 {
        // the DFM-09, 40 s ago: 2.3 km up, its temperature only (it measures no humidity or pressure)
        let dfm = Which::Dfm { model: DfmModel::Unknown, serial: None };
        let w = Weather { temp: Some(-430), humidity: None, pressure: None };
        for k in 0..3u32 {
            let r = report(dfm, 120 + k as u16, 42 - k, 455_102_000, -755_930_000 + k as i32 * 100, 2_290 + k as i32 * 5, 510, w);
            live.heard(&Heard::Report(r), now_ms.wrapping_sub((42 - k) * 1000), None);
        }
        // the RS41-SGP, its last frame 2 s ago: 18 km up, climbing 5.2 m/s, drifting north-east at 45 km/h
        let rs41 = Which::Rs41 { serial: *b"S3450125" };
        let w = Weather { temp: Some(-5_630), humidity: Some(1_240), pressure: NonZeroU32::new(7_240) };
        for k in 0..3u32 {
            let r = report(rs41, 4_519 + k as u16, 4 - k, 456_160_000 + k as i32 * 80, -754_310_000 + k as i32 * 110, 18_002 + k as i32 * 5, 520, w);
            let r = Report { corrected: if k == 2 { 3 } else { 0 }, ..r };
            live.heard(&Heard::Report(r), now_ms.wrapping_sub((4 - k) * 1000), None);
        }
        let mut name = [0; MODEL];
        name[..8].copy_from_slice(b"RS41-SGP");
        live.heard(&Heard::Model { serial: *b"S3450125", name, len: 8 }, now_ms.wrapping_sub(2000), None);
        live.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SONDE-5: the list's RAM, as the doc says (four sondes).
    #[test]
    fn sonde_5_ram() {
        let n = core::mem::size_of::<SondeLive>();
        std::println!("SondeLive: {n} bytes");
        assert!(n <= 400, "{n}");
    }

    /// The samples: the RS41-SGP the newest, its position believed; the DFM provisional.
    #[test]
    fn the_samples() {
        let live = SondeLive::new();
        assert_eq!(sample::feed(&live, 100_000), 2);
        let s = live.get(0).unwrap();
        assert_eq!((s.name(), s.fix, s.frame, s.heard_ms), (&b"RS41-SGP"[..], Fix::Good, 4_521, 98_000));
        assert_eq!(s.pos().unwrap().alt, 1_801_200);
        let d = live.get(1).unwrap();
        assert!(d.provisional() && d.fix == Fix::Good);
    }
}
