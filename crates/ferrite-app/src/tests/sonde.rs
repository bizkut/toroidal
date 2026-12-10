//! Radiosondes (SONDE-1 to SONDE-5, on trial): the screen's radio mode and its tuning, SONDE-4's checks on what is
//! believed, the sondes kept, and the page over the sample sondes and made-up reports.

use super::*;
use crate::sample::Sample;
use crate::screens::nav::Dest;
use crate::screens::sonde::Sonde as Screen1;
use crate::sonde::{Fix, Rx, SondeLive, AGREE, KEEP};
use core::num::{NonZeroU32, NonZeroU8};
use ferrite_core::msg::{ModeLive, RadioCmd};
use ferrite_core::sonde::usonde::{DfmModel, Gps, Kind, Pos, Report, Sonde, Time, Weather};
use ferrite_core::sonde::{Heard, BAND, MAX_ALT_M, MAX_CLOCK_S, MODEL, START, STEP};
use std::string::String;

/// 145.670 MHz (outside the sondes' band) and 402.560 MHz (inside), 10 Hz units.
const F1: u32 = 14_567_000;
const F2: u32 = 40_256_000;

/// A GPS time (Unix s) for the made-up reports.
const T: u32 = 1_790_000_000;
/// A place for them: 45° N, 75° W; one metre north is about 90 of its units.
const LAT: i32 = 450_000_000;
const LON: i32 = -750_000_000;
const M: i32 = 90;

/// An app on the sample records, slot A on its VFO at `f`.
struct A {
    app: App,
    s: Sample,
    t: u32,
    live: LiveAll,
}

impl A {
    fn new(f: u32) -> Self {
        let mut app = App::new(crate::tests::set(), crate::tests::alert());
        app.set.backlight = 0;
        app.slots[0].vfo = f;
        while app.pop_cmd().is_some() {}
        let mut a = A { app, s: Sample::new(), t: 1000, live: LiveAll::default() };
        a.wait(100);
        a
    }

    fn tap(&mut self, k: Key) {
        self.app.key_down(k, self.t, &self.s);
        self.t += 100;
        self.app.tick(self.t, &self.live, &self.s);
        self.app.key_up(k, self.t, &self.s);
        self.t += 50;
        self.app.tick(self.t, &self.live, &self.s);
    }

    fn knob(&mut self, d: i8) {
        self.app.knob(d, self.t, &self.s);
        self.t += 50;
        self.app.tick(self.t, &self.live, &self.s);
    }

    fn wait(&mut self, ms: u32) {
        let end = self.t + ms;
        while self.t < end {
            self.t += 100;
            self.app.tick(self.t, &self.live, &self.s);
        }
    }

    fn screen(&self) -> Screen1 {
        match self.app.screen() {
            Screen::Sonde(d) => d,
            s => panic!("not on Radiosondes: {s:?}"),
        }
    }

    fn render(&mut self) -> FrameBuffer {
        let mut fb = FrameBuffer::new();
        let dev = Device { battery_pct: 80, ..Default::default() };
        self.app.render(&mut fb, &self.live, &dev, &self.s);
        fb
    }

    fn cmds(&mut self) -> Vec<RadioCmd> {
        let mut v = Vec::new();
        while let Some(c) = self.app.pop_cmd() {
            v.push(c);
        }
        v
    }

    /// The top band's state line.
    fn state(&self) -> String {
        let mut b = ferrite_ui::text::Buf::<32>::new();
        crate::screens::sonde::state_text(&self.app, &self.live, Some(&self.s.sonde), &mut b);
        String::from_utf8_lossy(b.as_bytes()).into_owned()
    }

    fn hints(&self) -> Vec<&'static str> {
        self.app.screen().hints(&self.app).as_slice().iter().map(|h| h.1).collect()
    }

    fn heard(&mut self, h: Heard) {
        self.app.sonde_heard(&self.s, &h);
    }

    /// The screen open and the radio listening where it asked.
    fn listening(&mut self) {
        self.app.open(Dest::Sonde);
        self.wait(100);
        self.live.mode = ModeLive::Sonde { freq: self.app.sonde_freq(), rssi: -98, open: false };
        self.wait(100);
        assert!(self.app.sonde_decoding(&self.live));
    }

    /// The frequencies sent to the Radio task since last asked.
    fn sent(&mut self) -> Vec<u32> {
        self.cmds().into_iter().filter_map(|c| if let RadioCmd::SondeRx(f) = c { Some(f) } else { None }).collect()
    }
}

/// An RS41's report at GPS time `t`, with a fix at (lat, lon) and `alt_m` metres up.
fn rs41(serial: &[u8; 8], t: u32, lat: i32, lon: i32, alt_m: i32) -> Report {
    Report {
        sonde: Sonde::Rs41 { serial: *serial },
        frame: (t % 60_000) as u16,
        time: Some(Time { unix: NonZeroU32::new(t).unwrap(), ms: 0 }),
        gps: Gps::Fix,
        pos: Some(Pos { lat, lon, alt: alt_m * 100, speed: 1_250, course: 4_500, climb: 520, sats: NonZeroU8::new(9) }),
        weather: Weather::default(),
        corrected: 0,
    }
}

/// A DFM-09's report (`serial` None: not come yet).
fn dfm(serial: Option<u32>, t: u32, lat: i32) -> Report {
    let model = if serial.is_some() { DfmModel::Dfm09 } else { DfmModel::Unknown };
    Report { sonde: Sonde::Dfm { model, serial: serial.and_then(NonZeroU32::new) }, ..rs41(b"--------", t, lat, LON, 1_000) }
}

/// One report heard into a list at `t` s of the App's clock (its GPS time `t` too), no clock set.
fn feed(l: &SondeLive, r: Report) {
    let t = r.time.map_or(0, |t| t.unix.get() - T);
    l.heard(&Heard::Report(r), t * 1000, None);
}

fn pos(l: &SondeLive) -> (i32, i32) {
    let p = l.get(0).unwrap().pos().unwrap();
    (p.lat, p.alt / 100)
}

/// SONDE-1: MENU 0 4 6 opens the screen on the newest sonde, "Radiosonde" in the status bar; the item is the sixth
/// of MENU 0 4's (Tools is full at nine, MENU-3; UI rule 2: the CW keyer came after it, CW-1); BACK leaves.
#[test]
fn sonde_1_the_menu_path_opens_the_screen() {
    let mut a = A::new(F1);
    assert_eq!(crate::screens::nav::menu0(&[4, 6]), Some(Dest::Sonde));
    let g = crate::screens::groups::GROUP_ITEMS[3];
    assert_eq!(g[5].name(), "Radiosondes", "the Decoders group's sixth");
    for k in [Key::Menu, Key::Digit(0), Key::Digit(4), Key::Digit(6)] {
        a.tap(k);
    }
    assert_eq!(a.screen().pick, 0, "the newest shown");
    let mut b = ferrite_ui::text::Buf::<10>::new();
    a.app.screen().title(&a.app, &mut b);
    assert_eq!(b.as_bytes(), b"Sondes");
    a.render();
    assert_eq!(a.hints(), ["Tune", "Sonde", "Back"], "two sample sondes: ◀▶ picks");
    a.tap(Key::Exit);
    assert!(!matches!(a.app.screen(), Screen::Sonde(_)));
}

/// SONDE-2, SONDE-3: the active slot outside the band: the screen listens on 403.00 MHz; the decoder isn't wanted
/// until the radio says it listens there (the state says what the radio does, or that it can't listen there); the
/// knob and ▲▼ step it by 10 kHz and the radio retunes, the slot untouched; BACK sends SondeRx(0).
#[test]
fn sonde_2_listens_on_the_screens_frequency() {
    let mut a = A::new(F1);
    a.app.open(Dest::Sonde);
    a.wait(200);
    assert_eq!(a.sent(), [START]);
    assert!(!a.app.sonde_decoding(&a.live), "not before the radio listens");
    assert_eq!(a.state(), "Not listening");
    a.live.mode = ModeLive::Sonde { freq: 0, rssi: -127, open: false };
    a.wait(100);
    assert_eq!(a.state(), "Can't listen here");
    a.live.mode = ModeLive::Sonde { freq: START, rssi: -98, open: false };
    a.wait(100);
    assert!(a.app.sonde_decoding(&a.live));
    assert_eq!(a.state(), "Listening");
    a.knob(1);
    assert_eq!(a.sent(), [START + STEP], "the knob");
    assert!(!a.app.sonde_decoding(&a.live), "the radio still on the old frequency");
    a.tap(Key::Down);
    a.tap(Key::Down);
    assert_eq!(a.sent(), [START, START - STEP], "▼ twice");
    a.tap(Key::Up);
    assert_eq!(a.sent(), [START]);
    assert_eq!((a.app.slots[0].vfo, a.app.slots[0].vfo_mode), (F1, true), "the slot untouched");
    a.tap(Key::Exit);
    assert_eq!(a.sent(), [0], "BACK stops it");
    assert!(!a.app.sonde_decoding(&a.live), "the screen left: no decoder");
}

/// SONDE-2: the active slot in the band: the screen starts there (on a 10 kHz step); opened again it starts there
/// again, not where the knob left it (the frequency is the screen's, never saved).
#[test]
fn sonde_2_starts_on_the_active_slot_in_the_band() {
    let mut a = A::new(F2 + 250);
    a.app.open(Dest::Sonde);
    a.wait(100);
    assert_eq!(a.sent(), [F2]);
    a.knob(3);
    assert_eq!(a.sent(), [F2 + 3 * STEP]);
    a.tap(Key::Exit);
    a.app.open(Dest::Sonde);
    a.wait(100);
    assert_eq!(a.sent(), [0, F2]);
}

/// SONDE-2: the knob stops at the band's edges (400 and 406 MHz): nothing more is sent there.
#[test]
fn sonde_2_the_knob_stops_at_the_band_edges() {
    for (edge, d) in [(BAND.1, 1i8), (BAND.0, -1)] {
        let mut a = A::new(edge);
        a.app.open(Dest::Sonde);
        a.wait(100);
        assert_eq!(a.sent(), [edge]);
        a.knob(d);
        a.knob(d * 5);
        a.tap(if d > 0 { Key::Up } else { Key::Down });
        assert!(a.sent().is_empty(), "held at {edge}");
        assert_eq!(a.app.sonde_freq(), edge);
        a.knob(-d);
        assert_eq!(a.sent(), [(edge as i32 - d as i32 * STEP as i32) as u32], "and back in");
    }
}

/// SONDE-2: not in Low Power Mode. Entering it with the screen open stops the radio's sonde mode; the screen opened
/// in it sends nothing and says why; leaving it starts the mode again, on the screen's frequency.
#[test]
fn sonde_2_not_in_low_power_mode() {
    let mut a = A::new(F1);
    a.listening();
    a.knob(2);
    a.cmds();
    a.app.set_lpm_mode(1);
    a.wait(100);
    assert!(a.app.low_power());
    assert_eq!(a.sent(), [0], "stopped on entering");
    assert!(!a.app.sonde_decoding(&a.live));
    assert_eq!(a.state(), "Off in Low Power Mode");
    a.app.open(Dest::Sonde);
    a.wait(300);
    assert!(matches!(a.app.screen(), Screen::Sonde(_)), "the screen still opens");
    assert!(a.sent().is_empty(), "nothing sent in Low Power Mode");
    a.app.set_lpm_mode(0);
    a.wait(100);
    assert_eq!(a.sent(), [START], "out of it: listening again (opened afresh: from the start)");
}

/// SONDE-2, MODE-2: another exclusive mode opened over the screen (the band scope) stops the sondes' first; BACK to
/// the screen starts them again where the knob left them.
#[test]
fn sonde_2_another_mode_takes_over() {
    let mut a = A::new(F1);
    a.listening();
    a.knob(4);
    a.cmds();
    a.app.open(Dest::BandScope);
    a.wait(100);
    let c = a.cmds();
    let stop = c.iter().position(|c| *c == RadioCmd::SondeRx(0)).expect("the sondes stop");
    let sweep = c.iter().position(|c| matches!(c, RadioCmd::Sweep { on: true, .. })).expect("the scope starts");
    assert!(stop < sweep, "stopped before the scope starts: {c:?}");
    assert!(!a.app.sonde_decoding(&a.live));
    a.tap(Key::Exit);
    assert!(matches!(a.app.screen(), Screen::Sonde(_)));
    assert_eq!(a.sent(), [START + 4 * STEP], "back where it was");
}

/// SONDE-3, SONDE-5: what the radio hears: a sonde decoded is "receiving" for 3 s; a signal that doesn't decode
/// says so for 3 s; then "listening" again.
#[test]
fn sonde_3_receiving_and_the_signal_lapse() {
    let mut a = A::new(F1);
    a.s.sonde.clear();
    a.listening();
    assert_eq!(a.state(), "Listening");
    a.heard(Heard::Signal(Kind::Rs41));
    assert_eq!(a.app.sonde_rx(&a.live, Some(&a.s.sonde)), Rx::Signal);
    assert_eq!(a.state(), "Signal, not decoded");
    a.wait(2_900);
    assert_eq!(a.state(), "Signal, not decoded");
    a.wait(200);
    assert_eq!(a.state(), "Listening", "lapsed after 3 s");
    a.app.sat_clock(None, false, None);
    a.heard(Heard::Report(rs41(b"S1111111", T, LAT, LON, 5_000)));
    assert_eq!(a.state(), "Receiving a sonde");
    a.heard(Heard::Signal(Kind::Rs41));
    assert_eq!(a.state(), "Receiving a sonde", "a decode outranks the signal");
    a.wait(3_100);
    assert_eq!(a.state(), "Listening");
    assert_eq!(a.s.sonde.len(), 1, "kept");
}

/// SONDE-4: a position more than 300 m/s from the sonde's last is refused and the last kept (its state says so);
/// one near the last again is taken. 250 m in a second is believed.
#[test]
fn sonde_4_a_jump_is_refused() {
    let l = SondeLive::new();
    feed(&l, rs41(b"S1111111", T, LAT, LON, 5_000));
    feed(&l, rs41(b"S1111111", T + 1, LAT + 250 * M, LON, 5_005));
    assert_eq!((pos(&l), l.get(0).unwrap().fix), ((LAT + 250 * M, 5_005), Fix::Good), "250 m/s believed");
    feed(&l, rs41(b"S1111111", T + 2, LAT + 650 * M, LON, 5_010));
    let s = l.get(0).unwrap();
    assert_eq!((pos(&l), s.fix), ((LAT + 250 * M, 5_005), Fix::Refused), "400 m in a second: the last kept");
    assert_eq!(s.pos_age_s(), 1, "the position kept is a second old");
    feed(&l, rs41(b"S1111111", T + 3, LAT + 260 * M, LON, 5_015));
    assert_eq!((pos(&l), l.get(0).unwrap().fix), ((LAT + 260 * M, 5_015), Fix::Good));
    // the height counts too: 400 m up in a second
    feed(&l, rs41(b"S1111111", T + 4, LAT + 260 * M, LON, 5_415));
    assert_eq!(l.get(0).unwrap().fix, Fix::Refused);
}

/// SONDE-4: three refused in a row that agree with each other are taken (the old position was the wrong one); a
/// refused one that doesn't agree with the one before starts the count again.
#[test]
fn sonde_4_three_in_a_row_are_taken() {
    let l = SondeLive::new();
    feed(&l, rs41(b"S2222222", T, LAT, LON, 8_000));
    for k in 1..AGREE as u32 {
        feed(&l, rs41(b"S2222222", T + k, LAT + 5_000 * M + k as i32 * 10 * M, LON, 8_000));
        assert_eq!((pos(&l), l.get(0).unwrap().fix), ((LAT, 8_000), Fix::Refused), "{k} refused: the old kept");
    }
    feed(&l, rs41(b"S2222222", T + 3, LAT + 5_030 * M, LON, 8_000));
    assert_eq!((pos(&l), l.get(0).unwrap().fix), ((LAT + 5_030 * M, 8_000), Fix::Good), "the third taken");
    // refused ones that don't agree: the count starts again
    let l = SondeLive::new();
    feed(&l, rs41(b"S2222222", T, LAT, LON, 8_000));
    feed(&l, rs41(b"S2222222", T + 1, LAT + 5_000 * M, LON, 8_000));
    feed(&l, rs41(b"S2222222", T + 2, LAT - 5_000 * M, LON, 8_000)); // 10 km from the one before
    feed(&l, rs41(b"S2222222", T + 3, LAT - 5_010 * M, LON, 8_000));
    assert_eq!((pos(&l), l.get(0).unwrap().fix), ((LAT, 8_000), Fix::Refused), "two in a row only");
    feed(&l, rs41(b"S2222222", T + 4, LAT - 5_020 * M, LON, 8_000));
    assert_eq!(pos(&l), (LAT - 5_020 * M, 8_000), "three");
}

/// SONDE-4: a position at 0, 0 or above 50 km is not believed, not even as a first one; 50 km is.
#[test]
fn sonde_4_zero_zero_and_too_high() {
    let l = SondeLive::new();
    feed(&l, rs41(b"S3333333", T, 0, 0, 1_000));
    let s = l.get(0).unwrap();
    assert_eq!((s.pos(), s.fix), (None, Fix::Refused), "0, 0");
    feed(&l, rs41(b"S3333333", T + 1, LAT, LON, MAX_ALT_M + 1));
    assert_eq!((l.get(0).unwrap().pos(), l.get(0).unwrap().fix), (None, Fix::Refused), "above 50 km");
    feed(&l, rs41(b"S3333333", T + 2, LAT, LON, MAX_ALT_M));
    assert_eq!((pos(&l), l.get(0).unwrap().fix), ((LAT, MAX_ALT_M), Fix::Good));
    assert_eq!(l.len(), 1, "one sonde all along");
}

/// SONDE-4: with the radio's clock set, a report more than three hours from it is dropped whole (the sonde not even
/// listed); three hours is believed; without a clock nothing is dropped for its time.
#[test]
fn sonde_4_a_report_far_from_the_clock_is_dropped() {
    let mut a = A::new(F1);
    a.s.sonde.clear();
    a.listening();
    a.app.sat_clock(Some(T), true, None);
    a.heard(Heard::Report(rs41(b"S4444444", T + MAX_CLOCK_S + 2, LAT, LON, 3_000)));
    a.heard(Heard::Report(rs41(b"S4444445", T - MAX_CLOCK_S - 2, LAT, LON, 3_000)));
    assert_eq!(a.s.sonde.len(), 0, "dropped whole");
    a.heard(Heard::Report(rs41(b"S4444444", T + MAX_CLOCK_S, LAT, LON, 3_000)));
    assert_eq!(a.s.sonde.len(), 1, "three hours: believed");
    a.app.sat_clock(None, false, None);
    a.heard(Heard::Report(rs41(b"S4444446", T + 10 * MAX_CLOCK_S, LAT, LON, 3_000)));
    assert_eq!(a.s.sonde.len(), 2, "no clock: kept");
}

/// SONDE-4: reports without a GPS time are measured by when they came: a jump between two a second apart is still
/// refused.
#[test]
fn sonde_4_without_gps_time_by_arrival() {
    let l = SondeLive::new();
    let no_time = |t: u32, lat: i32| Report { time: None, ..rs41(b"S5555555", t, lat, LON, 2_000) };
    l.heard(&Heard::Report(no_time(T, LAT)), 10_000, None);
    l.heard(&Heard::Report(no_time(T, LAT + 400 * M)), 11_000, None);
    assert_eq!((pos(&l), l.get(0).unwrap().fix), ((LAT, 2_000), Fix::Refused));
    l.heard(&Heard::Report(no_time(T, LAT + 400 * M)), 13_000, None);
    assert_eq!(pos(&l), (LAT + 400 * M, 2_000), "400 m in 3 s");
}

/// SONDE-4: a DFM whose serial hasn't come is one provisional entry, which becomes the real one when the serial
/// comes (its position and frames kept); when the real one is kept already, the provisional one goes.
#[test]
fn sonde_4_the_provisional_dfm_becomes_the_real_one() {
    let l = SondeLive::new();
    feed(&l, dfm(None, T, LAT));
    feed(&l, dfm(None, T + 1, LAT + 10 * M));
    let s = l.get(0).unwrap();
    let mut b = ferrite_ui::text::Buf::<12>::new();
    assert!(s.provisional() && !s.serial(&mut b) && s.name() == b"DFM");
    assert_eq!(l.len(), 1, "one provisional entry");
    feed(&l, dfm(Some(1_234_567), T + 2, LAT + 20 * M));
    let s = l.get(0).unwrap();
    assert!(!s.provisional() && s.serial(&mut b));
    assert_eq!((b.as_bytes(), s.name(), l.len(), pos(&l).0), (&b"1234567"[..], &b"DFM-09"[..], 1, LAT + 20 * M));
    // heard again from the start (its serial not come again), then the serial: one entry
    feed(&l, rs41(b"S6666666", T + 3, LAT, LON, 100));
    feed(&l, dfm(None, T + 4, LAT + 30 * M));
    assert_eq!(l.len(), 3);
    feed(&l, dfm(Some(1_234_567), T + 5, LAT + 40 * M));
    assert_eq!(l.len(), 2, "the provisional one went");
    assert!(!l.get(0).unwrap().provisional() && l.get(1).unwrap().kind == Kind::Rs41);
    // a DFM-06's serial is printed in hex
    let six = Report { sonde: Sonde::Dfm { model: DfmModel::Dfm06, serial: NonZeroU32::new(0x0A_1B2C) }, ..dfm(None, T + 6, LAT) };
    feed(&l, six);
    l.get(0).unwrap().serial(&mut b);
    assert_eq!(b.as_bytes(), b"0A1B2C");
}

/// SONDE-5: four sondes kept, newest first; a fifth drops the oldest; one heard again moves to the front.
#[test]
fn sonde_5_four_kept_newest_first() {
    let l = SondeLive::new();
    for k in 0..6u8 {
        feed(&l, rs41(&[b'S', b'0', b'0', b'0', b'0', b'0', b'0', b'0' + k], T + k as u32, LAT, LON, 1_000));
    }
    assert_eq!(l.len(), KEEP as u16);
    let serial = |i: u16| {
        let mut b = ferrite_ui::text::Buf::<12>::new();
        l.get(i).unwrap().serial(&mut b);
        String::from_utf8_lossy(b.as_bytes()).into_owned()
    };
    assert_eq!((serial(0), serial(3)), ("S0000005".into(), "S0000002".into()), "the two oldest dropped");
    feed(&l, rs41(b"S0000003", T + 10, LAT, LON, 1_000));
    assert_eq!((serial(0), serial(1), serial(2), serial(3)), ("S0000003".into(), "S0000005".into(), "S0000004".into(), "S0000002".into()));
}

/// SONDE-3, SONDE-5: an RS41's type comes from its calibration and is told again now and then: the same again
/// changes nothing (no redraw); control characters in it are spaces.
#[test]
fn sonde_5_the_type_told_again_changes_nothing() {
    let l = SondeLive::new();
    feed(&l, rs41(b"S7777777", T, LAT, LON, 1_000));
    assert_eq!(l.get(0).unwrap().name(), b"RS41");
    let mut name = [0; MODEL];
    name[..8].copy_from_slice(b"RS41-SGP");
    let m = Heard::Model { serial: *b"S7777777", name, len: 8 };
    l.heard(&m, 2_000, None);
    let v = l.version();
    assert_eq!(l.get(0).unwrap().name(), b"RS41-SGP");
    l.heard(&m, 3_000, None);
    assert_eq!(l.version(), v, "the same type again: no change");
    l.heard(&Heard::Model { serial: *b"S0000000", name, len: 8 }, 3_000, None);
    assert_eq!(l.version(), v, "a sonde not kept: nothing");
    name[4] = 0x07;
    l.heard(&Heard::Model { serial: *b"S7777777", name, len: 8 }, 4_000, None);
    assert_eq!(l.get(0).unwrap().name(), b"RS41 SGP");
}

/// SONDE-4, SONDE-5: "no fix" and "encrypted" in words; a position kept from before says how old it is.
#[test]
fn sonde_5_no_fix_and_encrypted_in_words() {
    let mut a = A::new(F1);
    a.s.sonde.clear();
    a.listening();
    let enc = Report { gps: Gps::Encrypted, pos: None, time: None, ..rs41(b"S8888888", T, LAT, LON, 0) };
    a.heard(Heard::Report(enc));
    let row = |a: &A, k: usize| {
        let mut v = ferrite_ui::text::Buf::<64>::new();
        let s = a.s.sonde.get(0).unwrap();
        crate::screens::sonde::row_value(&a.app, &s, None, k, &mut v).map(|_| String::from_utf8_lossy(v.as_bytes()).into_owned())
    };
    assert_eq!(a.s.sonde.get(0).unwrap().fix, Fix::Encrypted);
    assert_eq!(row(&a, 0).unwrap(), "Position encrypted");
    assert_eq!((row(&a, 1), row(&a, 2), row(&a, 3)), (None, None, None), "no age, distance or height without a position");
    a.render();
    a.app.sat_clock(None, false, None);
    a.heard(Heard::Report(rs41(b"S9999999", T, LAT, LON, 1_000)));
    a.wait(5_000);
    a.heard(Heard::Report(Report { gps: Gps::NoFix, pos: None, ..rs41(b"S9999999", T + 5, LAT, LON, 0) }));
    assert_eq!(a.s.sonde.get(0).unwrap().fix, Fix::NoFix);
    assert_eq!(row(&a, 1).unwrap(), "5 s ago", "the position kept, and how old");
    assert!(row(&a, 0).unwrap().contains('\u{b0}'), "the position kept: its coordinates");
    assert!(row(&a, 3).unwrap().starts_with("1000 m"), "the height kept");
    let fb = a.render();
    assert!(fb.writes[62 * 240..300 * 240].iter().any(|&w| w > 0), "the page drawn");
}

/// SONDE-5: the sample RS41-SGP's page: every row in words, in metric and imperial units.
#[test]
fn sonde_5_the_rows() {
    let mut a = A::new(F1);
    a.listening();
    let s = a.s.sonde.get(0).unwrap();
    let here = Some(crate::sample::HERE);
    let rows = |a: &A| -> Vec<String> {
        (0..crate::screens::sonde::ROWS.len())
            .filter_map(|k| {
                let mut v = ferrite_ui::text::Buf::<64>::new();
                crate::screens::sonde::row_value(&a.app, &s, here, k, &mut v).map(|_| String::from_utf8_lossy(v.as_bytes()).into_owned())
            })
            .collect()
    };
    let r = rows(&a);
    assert_eq!(r[2..].to_vec(), ["18012 m by GPS", "5.2 m/s up", "45 km/h \u{b7} NE 65\u{b0}", "-56.3\u{b0}C \u{b7} 12%", "72.4 hPa", "4521", "3 bytes corrected"]);
    assert!(r[1].contains(" \u{b7} NE "), "{}", r[1]);
    a.app.set.units = 1;
    let r = rows(&a);
    assert_eq!(r[2..7].to_vec(), ["59097 ft by GPS", "1024 ft/min up", "28 mph \u{b7} NE 65\u{b0}", "-69.3\u{b0}F \u{b7} 12%", "72.4 hPa"]);
    let mut t = ferrite_ui::text::Buf::<32>::new();
    crate::screens::sonde::title_text(&s, &mut t);
    assert_eq!(t.as_bytes(), b"RS41-SGP S3450125");
    crate::screens::sonde::title_text(&a.s.sonde.get(1).unwrap(), &mut t);
    assert_eq!(t.as_bytes(), b"DFM (no serial yet)");
}

/// SONDE-5, UI rules 3 and 5: ◀▶ show the other sondes kept, wrapping; the one picked stays shown when another is
/// heard (it moves down the list); hints offer ◀▶ only with more than one kept.
#[test]
fn sonde_5_left_right_pick_and_follow() {
    let mut a = A::new(F1);
    a.listening();
    a.render();
    assert_eq!(a.s.sonde.len(), 2);
    a.tap(Key::Right);
    let pick = a.screen().pick;
    assert_eq!(a.s.sonde.find(pick), Some(1), "the second");
    a.tap(Key::Right);
    assert_eq!(a.s.sonde.find(a.screen().pick), Some(0), "wraps to the first");
    a.tap(Key::Left);
    assert_eq!(a.screen().pick, pick);
    a.app.sat_clock(None, false, None);
    a.heard(Heard::Report(rs41(b"S1212121", T, LAT, LON, 500)));
    a.render();
    assert_eq!(a.s.sonde.find(a.screen().pick), Some(2), "the pick followed down the list");
    a.s.sonde.clear();
    a.render();
    assert_eq!(a.hints(), ["Tune", "Back"]);
    a.tap(Key::Right);
    a.render();
    assert_eq!(a.app.sonde_freq(), START, "◀▶ never tune");
}

/// SONDE-5, UI rule 8: every value on one line and every row at once above the hint bar, with the longest values a
/// sonde can send: all ten rows (an old position kept, bytes corrected), far away in the southern and western
/// hemispheres, 50 km up, falling fast in the jet stream, in each unit system and position format; the band's
/// lines fit beside their neighbours.
#[test]
fn sonde_5_every_row_fits() {
    use crate::screens::sonde::{fix_text, row_style, row_value, title_text, ROWS, ROWS_Y};
    use ferrite_ui::assets::{UI_12, UI_15B};
    use ferrite_ui::gfx::text4_width;
    use ferrite_ui::widgets::{kv_h, HINT_Y};
    let a = A::new(F1);
    let l = SondeLive::new();
    let worst = |t: u32, gps: Gps, corrected: u8| {
        let r = rs41(b"W8888888", t, -455_559_999, -1_759_999_999, MAX_ALT_M);
        let pos = r.pos.map(|p| Pos { speed: 9_999, course: 31_500, climb: -9_999, ..p });
        let weather = Weather { temp: Some(-8_999), humidity: Some(10_000), pressure: NonZeroU32::new(107_000) };
        Report { gps, pos, weather, frame: 65_535, corrected, ..r }
    };
    // a good position, then a frame without a fix 1 h 23 min later, 255 bytes corrected
    l.heard(&Heard::Report(worst(T, Gps::Fix, 0)), 0, None);
    l.heard(&Heard::Report(worst(T + 4_980, Gps::NoFix, 255)), 4_980_000, None);
    let mut name = [0; MODEL];
    name.copy_from_slice(b"RS41-SGPE");
    l.heard(&Heard::Model { serial: *b"W8888888", name, len: MODEL as u8 }, 4_980_000, None);
    let s = l.get(0).unwrap();
    let here = Some(crate::sample::HERE);
    for units in 0..3 {
        for fmt in 0..4 {
            a.app.set.units = units;
            a.app.set.coord_fmt = fmt;
            let mut y = ROWS_Y;
            for k in 0..ROWS.len() {
                let mut v = ferrite_ui::text::Buf::<64>::new();
                let shown = row_value(&a.app, &s, here, k, &mut v);
                assert!(shown.is_some(), "row {k} shown");
                let t = String::from_utf8_lossy(v.as_bytes()).into_owned();
                let width = 232 - row_style(k).vx as i32;
                assert!(text4_width(v.as_bytes(), &UI_12) <= width, "units {units}, format {fmt}: {t:?} on one line");
                y += kv_h(row_style(k), v.as_bytes(), 0);
            }
            assert!(y <= HINT_Y, "units {units}, format {fmt}: the rows end at {y}");
        }
    }
    // the band: the title beside the age, the fix with "4 of 4"
    let mut t = ferrite_ui::text::Buf::<32>::new();
    title_text(&s, &mut t);
    assert!(text4_width(t.as_bytes(), &UI_15B) <= 224 - 8 - text4_width(b"1 h 23", &UI_12), "{:?}", t.as_bytes());
    let mut f = ferrite_ui::text::Buf::<32>::new();
    for fix in [Fix::Refused, Fix::Failed, Fix::Encrypted] {
        let mut s = s;
        s.fix = fix;
        fix_text(&s, &mut f);
        f.push(" \u{b7} 4 of 4".as_bytes());
        assert!(text4_width(f.as_bytes(), &UI_12) <= 224, "{:?}", f.as_bytes());
    }
}
