//! D-STAR (DSTAR-1 to DSTAR-4, on trial): the screen's radio mode, its list and a station's page, over the sample
//! traffic (five stations) and decoder events.

use super::*;
use crate::dstar::{Rx, NO_START};
use crate::sample::Sample;
use crate::screens::dstar::Dstar;
use crate::screens::nav::Dest;
use ferrite_core::dstar::udstar::{End, Header};
use ferrite_core::dstar::Heard;
use ferrite_core::msg::{ModeLive, RadioCmd};
use std::string::String;

/// 145.670 MHz and 146.520 MHz (10 Hz units).
const F1: u32 = 14_567_000;
const F2: u32 = 14_652_000;

/// An app on the sample records, slot A on its VFO at [`F1`], kept for the whole test.
struct A {
    app: App,
    s: Sample,
    t: u32,
    live: LiveAll,
}

impl A {
    fn new() -> Self {
        let mut app = App::new(crate::tests::set(), crate::tests::alert());
        app.set.backlight = 0;
        app.slots[0].vfo = F1;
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

    fn wait(&mut self, ms: u32) {
        let end = self.t + ms;
        while self.t < end {
            self.t += 100;
            self.app.tick(self.t, &self.live, &self.s);
        }
    }

    fn dstar(&self) -> Dstar {
        match self.app.screen() {
            Screen::Dstar(d) => d,
            s => panic!("not on D-STAR: {s:?}"),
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

    /// The top line's state.
    fn state(&self) -> String {
        let mut b = ferrite_ui::text::Buf::<32>::new();
        crate::screens::dstar::state_text(&self.app, &self.live, Some(&self.s.dstar), &mut b);
        String::from_utf8_lossy(b.as_bytes()).into_owned()
    }

    fn hints(&self) -> Vec<&'static str> {
        self.app.screen().hints(&self.app).as_slice().iter().map(|h| h.1).collect()
    }

    fn heard(&mut self, h: Heard) {
        self.app.dstar_heard(&self.s, &h);
    }

    /// The screen open and the radio listening on `f`.
    fn listening(&mut self, f: u32) {
        self.app.open(Dest::Dstar);
        self.live.mode = ModeLive::Dstar { freq: f, rssi: -110, open: false };
        self.wait(200);
        assert!(self.app.dstar_decoding(&self.live));
    }
}

fn hd(my: &[u8; 8], suffix: &[u8; 4]) -> Header {
    Header { flags: [0x40, 0, 0], rpt2: *b"VE7XXR G", rpt1: *b"VE7XXR B", ur: *b"CQCQCQ  ", my: *my, suffix: *suffix }
}

/// DSTAR-1: MENU 0 3 9 opens the list on the newest station, "D-STAR" in the status bar; the item is the last of
/// MENU 0 3's, after ACARS (UI rule 2); BACK leaves.
#[test]
fn dstar_1_the_menu_path_opens_the_list() {
    let mut a = A::new();
    assert_eq!(crate::screens::nav::menu0(&[3, 9]), Some(Dest::Dstar));
    assert_eq!(crate::screens::groups::GROUP_ITEMS[2].len(), 9, "the ninth of the Tools group");
    for k in [Key::Menu, Key::Digit(0), Key::Digit(3), Key::Digit(9)] {
        a.tap(k);
    }
    let d = a.dstar();
    assert!(!d.detail && d.cur.sel == 0);
    let mut b = ferrite_ui::text::Buf::<10>::new();
    a.app.screen().title(&a.app, &mut b);
    assert_eq!(b.as_bytes(), b"D-STAR");
    a.render();
    assert_eq!(a.hints(), ["Move", "Open", "Back"]);
    a.tap(Key::Exit);
    assert!(!matches!(a.app.screen(), Screen::Dstar(_)));
}

/// DSTAR-2, DSTAR-3: opening sends DstarRx(the active slot's frequency); the decoder isn't wanted until the radio
/// says it listens there (the top line says what the radio does, or that it can't listen there); the slot moved
/// retunes; BACK sends DstarRx(0).
#[test]
fn dstar_2_listens_on_the_active_slot() {
    let mut a = A::new();
    a.app.open(Dest::Dstar);
    a.wait(200);
    assert!(a.cmds().contains(&RadioCmd::DstarRx(F1)));
    assert!(!a.app.dstar_decoding(&a.live), "not before the radio listens");
    assert_eq!(a.state(), "not listening");
    a.live.mode = ModeLive::Dstar { freq: 0, rssi: -127, open: false };
    a.wait(100);
    assert!(!a.app.dstar_decoding(&a.live));
    assert_eq!(a.state(), "can't listen here");
    a.live.mode = ModeLive::Dstar { freq: F1, rssi: -110, open: false };
    a.wait(100);
    assert!(a.app.dstar_decoding(&a.live));
    assert_eq!(a.state(), "listening");
    a.app.slots[0].vfo = F2;
    a.wait(100);
    assert!(a.cmds().contains(&RadioCmd::DstarRx(F2)), "the slot's new frequency");
    assert!(!a.app.dstar_decoding(&a.live), "the radio still on the old frequency");
    a.live.mode = ModeLive::Dstar { freq: F2, rssi: -110, open: false };
    assert!(a.app.dstar_decoding(&a.live));
    a.tap(Key::Exit);
    assert!(a.cmds().contains(&RadioCmd::DstarRx(0)), "BACK stops it");
    assert!(!a.app.dstar_decoding(&a.live), "the screen left: no decoder");
}

/// DSTAR-2: not in Low Power Mode. Entering it with the screen open stops the radio's D-STAR mode; the screen
/// opened in it sends nothing, the decoder isn't wanted even with the radio still reporting the mode, and the top
/// line says why; leaving it starts the mode again.
#[test]
fn dstar_2_not_in_low_power_mode() {
    let mut a = A::new();
    a.listening(F1);
    a.cmds();
    a.app.set_lpm_mode(1);
    a.wait(100);
    assert!(a.app.low_power());
    assert!(a.cmds().contains(&RadioCmd::DstarRx(0)), "stopped on entering");
    a.app.open(Dest::Dstar);
    a.wait(300);
    assert!(matches!(a.app.screen(), Screen::Dstar(_)), "the list still opens");
    assert!(!a.cmds().iter().any(|c| matches!(c, RadioCmd::DstarRx(_))), "nothing sent in Low Power Mode");
    assert!(!a.app.dstar_decoding(&a.live));
    assert_eq!(a.state(), "off in Low Power Mode");
    a.app.set_lpm_mode(0);
    a.wait(100);
    assert!(a.cmds().contains(&RadioCmd::DstarRx(F1)), "out of it: listening again");
}

/// DSTAR-4: decoder events into the list: a header starts a transmission from its station (receiving it, the
/// newest); its message goes to it; the header's copy in the same transmission doesn't count again; End ends it. A
/// transmission heard by its sync alone is received with no callsign; its message, before any header, goes to the
/// station its header copy names (joined part-way: no corrected bits known). A station heard again moves to the
/// front and counts.
#[test]
fn dstar_4_events_fill_the_list() {
    let mut a = A::new();
    a.s.dstar.clear();
    a.listening(F1);
    let (va, ve) = (hd(b"VA7XYZ  ", b"FERR"), hd(b"VE7QQX  ", b"    "));
    a.heard(Heard::Header { header: va, wrong: 3, again: false });
    let l = &a.s.dstar;
    assert_eq!((l.len(), l.rx()), (1, Rx::Station));
    assert_eq!(a.state(), "receiving VA7XYZ/FERR");
    a.heard(Heard::Message(*b"Ferrite test 1      "));
    a.heard(Heard::Header { header: va, wrong: 0, again: true });
    let s = a.s.dstar.get(0).unwrap();
    assert_eq!((s.count, s.wrong, s.has_msg, &s.msg), (1, 3, true, b"Ferrite test 1      "), "the copy isn't another transmission");
    a.heard(Heard::End(End::Normal));
    assert_eq!(a.s.dstar.rx(), Rx::Idle);
    assert_eq!(a.state(), "listening");
    // joined part-way
    a.heard(Heard::Sync);
    assert_eq!(a.s.dstar.rx(), Rx::NoHeader);
    assert_eq!(a.state(), "receiving, no callsign");
    a.heard(Heard::Message(*b"Joined late         "));
    assert_eq!(a.s.dstar.len(), 1, "no station until its callsign is known");
    a.heard(Heard::Header { header: ve, wrong: 0, again: true });
    let s = a.s.dstar.get(0).unwrap();
    assert_eq!((&s.my, s.count, s.wrong, &s.msg), (b"VE7QQX  ", 1, NO_START, b"Joined late         "));
    assert_eq!(a.state(), "receiving VE7QQX");
    a.heard(Heard::End(End::Lost));
    // the first again: to the front, twice heard, its message kept
    a.heard(Heard::Header { header: va, wrong: 0, again: false });
    a.heard(Heard::End(End::Normal));
    let l = &a.s.dstar;
    let (s0, s1) = (l.get(0).unwrap(), l.get(1).unwrap());
    assert_eq!((&s0.my, s0.count, s0.wrong, s0.has_msg), (b"VA7XYZ  ", 2, 0, true));
    assert_eq!(&s1.my, b"VE7QQX  ");
    assert_eq!(l.len(), 2);
}

/// DSTAR-4: the decoder stopped part-way through a transmission says no End: the app ends it itself when the
/// screen is left, the radio stops listening there, or Low Power Mode comes, so the screen opened again never shows
/// a stale "receiving".
#[test]
fn dstar_4_a_transmission_cut_off_is_not_received_any_longer() {
    let mut a = A::new();
    let header = hd(b"VA7XYZ  ", b"FERR");
    // the screen left
    a.listening(F1);
    a.heard(Heard::Header { header, wrong: 0, again: false });
    assert_eq!(a.s.dstar.rx(), Rx::Station);
    a.tap(Key::Exit);
    assert_eq!(a.s.dstar.rx(), Rx::Idle, "ended with the screen");
    a.app.open(Dest::Dstar);
    a.wait(200);
    assert_eq!(a.state(), "listening", "opened again: not receiving");
    a.render();
    // the radio no longer listening there (a sync heard, so nothing is listed yet)
    a.heard(Heard::Sync);
    assert_eq!(a.s.dstar.rx(), Rx::NoHeader);
    a.live.mode = ModeLive::Dstar { freq: 0, rssi: -127, open: false };
    a.wait(100);
    assert_eq!(a.s.dstar.rx(), Rx::Idle);
    a.live.mode = ModeLive::Dstar { freq: F1, rssi: -110, open: false };
    a.wait(100);
    assert_eq!(a.state(), "listening");
    // Low Power Mode
    a.heard(Heard::Header { header, wrong: 0, again: false });
    a.app.set_lpm_mode(1);
    a.wait(100);
    assert_eq!(a.s.dstar.rx(), Rx::Idle);
    a.app.set_lpm_mode(0);
    a.app.open(Dest::Dstar);
    a.wait(200);
    assert_eq!(a.state(), "listening");
}

/// DSTAR-4, UI rules 3 and 5: the knob and ▲▼ move the selection a row a step and wrap; a station heard keeps the
/// selection on its station; OK opens the station's page (▲▼ do nothing there), BACK returns to the list and BACK
/// again leaves.
#[test]
fn dstar_4_rows_and_the_station_page() {
    let mut a = A::new();
    a.listening(F1);
    a.render();
    let n = a.s.dstar.len();
    assert_eq!(n, 5, "the sample's five stations");
    a.tap(Key::Up);
    assert_eq!(a.dstar().cur.sel, n - 1, "wraps to the last");
    a.tap(Key::Down);
    assert_eq!(a.dstar().cur.sel, 0, "and round to the first");
    a.tap(Key::Right); // ◀▶ are the knob here
    assert_eq!(a.dstar().cur.sel, 1);
    let picked = a.s.dstar.get(1).unwrap().my;
    a.heard(Heard::Header { header: hd(b"VE7ZXQ  ", b"    "), wrong: 0, again: false });
    a.heard(Heard::End(End::Normal));
    a.render();
    assert_eq!(a.dstar().cur.sel, 2, "the selection stays on its station");
    assert_eq!(a.s.dstar.get(2).unwrap().my, picked);
    a.tap(Key::Menu);
    assert!(a.dstar().detail);
    a.render();
    assert_eq!(a.hints(), ["List"]);
    a.tap(Key::Down);
    assert_eq!(a.dstar().cur.sel, 2, "the page doesn't move");
    a.tap(Key::Exit);
    assert!(!a.dstar().detail, "BACK: the list");
    a.tap(Key::Exit);
    assert!(!matches!(a.app.screen(), Screen::Dstar(_)), "BACK again leaves");
}

/// DSTAR-4: an empty list says so, and the hints offer BACK alone; OK opens nothing.
#[test]
fn dstar_4_an_empty_list() {
    let mut a = A::new();
    a.s.dstar.clear();
    a.listening(F1);
    let fb = a.render();
    assert!(fb.writes[130 * 240..170 * 240].iter().any(|&w| w > 0), "the empty list's line drawn");
    assert_eq!(a.hints(), ["Back"]);
    a.tap(Key::Menu);
    assert!(!a.dstar().detail);
}

/// DSTAR-4: the top line's state fits beside the frequency with the longest callsign and suffix heard: whole beside
/// 145.670, the suffix given way beside 446.00625. The station's page draws with every flag set.
#[test]
fn dstar_4_the_longest_text_fits() {
    use ferrite_ui::assets::UI_12;
    use ferrite_ui::gfx::text4_width;
    let fits = |a: &A| {
        let mut f = ferrite_ui::text::Buf::<16>::new();
        crate::screens::lists::mhz_text(a.app.dstar_freq(), &mut f);
        text4_width(a.state().as_bytes(), &UI_12) <= 224 - 12 - text4_width(f.as_bytes(), &UI_12)
    };
    let mut a = A::new();
    a.listening(F1);
    let mut h = hd(b"WWWWWWWW", b"WWWW");
    h.flags[0] = 0xF8; // every flag
    a.heard(Heard::Header { header: h, wrong: 660, again: false });
    a.heard(Heard::Message(*b"WWWWWWWWWWWWWWWWWWWW"));
    assert_eq!(a.state(), "receiving WWWWWWWW/WWWW");
    assert!(fits(&a));
    a.app.slots[0].vfo = 44_600_625;
    a.live.mode = ModeLive::Dstar { freq: 44_600_625, rssi: -110, open: false };
    a.wait(100);
    a.heard(Heard::Header { header: h, wrong: 660, again: false });
    assert_eq!(a.state(), "receiving WWWWWWWW");
    assert!(fits(&a));
    a.render();
    a.tap(Key::Menu);
    assert!(a.dstar().detail);
    let fb = a.render();
    assert!(fb.writes[80 * 240..280 * 240].iter().any(|&w| w > 0), "the page drawn");
}

/// DSTAR-5: the voice played after a transmission: the state line says "playing" with its whole seconds (370 frames
/// of 20 ms: 8 s, rounded up), the station played stays as it was in the list, and Played brings back "listening".
/// A Played with nothing playing changes nothing.
#[test]
fn dstar_5_play_then_played() {
    let mut a = A::new();
    a.listening(F1);
    a.heard(Heard::Header { header: hd(b"VA7XYZ  ", b"FERR"), wrong: 0, again: false });
    a.heard(Heard::End(End::Normal));
    let before = (a.s.dstar.len(), a.s.dstar.get(0));
    a.t += 300;
    a.heard(Heard::Play { frames: 370 });
    assert_eq!(a.state(), "playing 8 s");
    a.render();
    assert_eq!((a.s.dstar.len(), a.s.dstar.get(0)), before, "the station played stays as it was");
    a.heard(Heard::Play { frames: 25 });
    assert_eq!(a.state(), "playing 1 s");
    a.wait(1000);
    assert_eq!(a.state(), "playing 1 s", "until the radio says it has played");
    a.heard(Heard::Played);
    assert_eq!(a.state(), "listening");
    a.heard(Heard::Header { header: hd(b"VE7QQX  ", b"    "), wrong: 0, again: false });
    a.heard(Heard::Played);
    assert_eq!(a.state(), "receiving VE7QQX", "a stray Played doesn't end a transmission");
}

/// DSTAR-5: a Played dropped on the way doesn't stick: the next transmission's header, or its sync alone, means
/// the playing is over and shows receiving.
#[test]
fn dstar_5_a_lost_played_does_not_stick() {
    let mut a = A::new();
    a.listening(F1);
    a.heard(Heard::Play { frames: 120 });
    assert_eq!(a.state(), "playing 3 s");
    a.heard(Heard::Header { header: hd(b"VE7QQX  ", b"    "), wrong: 0, again: false });
    assert_eq!(a.state(), "receiving VE7QQX");
    a.heard(Heard::End(End::Normal));
    a.heard(Heard::Play { frames: 120 });
    a.heard(Heard::Sync);
    assert_eq!(a.state(), "receiving, no callsign");
}

/// DSTAR-5: the voice's Play heard with the screen closed (the radio stops it as the screen goes) leaves the screen
/// up as it is, draws nothing on it, and the D-STAR screen opened again isn't "playing".
#[test]
fn dstar_5_play_with_the_screen_closed() {
    let mut a = A::new();
    a.listening(F1);
    a.tap(Key::Exit);
    let home = a.app.screen();
    assert!(!matches!(home, Screen::Dstar(_)));
    a.wait(200);
    a.render();
    a.cmds();
    a.heard(Heard::Play { frames: 200 });
    let fb = a.render();
    assert_eq!(fb.writes.iter().filter(|&&w| w > 0).count(), 0, "nothing drawn for it");
    a.wait(200);
    assert_eq!(a.app.screen(), home);
    assert!(!a.cmds().iter().any(|c| matches!(c, RadioCmd::DstarRx(_))), "no D-STAR mode for it");
    assert_eq!(a.s.dstar.rx(), Rx::Idle, "ended: the screen isn't open");
    a.app.open(Dest::Dstar);
    a.wait(200);
    assert_eq!(a.state(), "listening");
}

/// The D-PRS specification's example line: AE5PL at 33°02.39'N 96°44.66'W.
const DPRS: &[u8] = b"$$CRCCE3E,AE5PL-T>API282,DSTAR*:!3302.39N/09644.66W>/\r";
const DPRS_POS: crate::data::Pos = crate::data::Pos { lat: 330_398_330, lon: -967_443_330 };

impl A {
    /// Data bytes beside the voice, `chunk` at a time.
    fn data(&mut self, bytes: &[u8], chunk: usize) {
        for c in bytes.chunks(chunk) {
            let mut b = [0u8; ferrite_core::dstar::DATA];
            b[..c.len()].copy_from_slice(c);
            self.heard(Heard::Data { n: c.len() as u8, bytes: b });
        }
    }

    /// Row `name` of the station page for station `i`, as drawn.
    fn row(&self, i: u16, name: &[u8]) -> Option<String> {
        let s = self.s.dstar.get(i)?;
        let k = crate::screens::dstar::ROWS.iter().position(|r| *r == name)?;
        let mut v = ferrite_ui::text::Buf::<64>::new();
        let fix = crate::data::Data::fix(&self.s).map(|f| f.pos);
        crate::screens::dstar::row_value(&self.app, &s, fix, k, &mut v)?;
        Some(String::from_utf8_lossy(v.as_bytes()).into_owned())
    }
}

/// DSTAR-6: a D-PRS line beside a transmission's voice, its bytes in any events, puts the position with the
/// transmission's station; it survives the end and a newer one (GPS sentences, this time) replaces it. A station with
/// none has neither row.
#[test]
fn dstar_6_the_position_is_kept_and_replaced() {
    let mut a = A::new();
    a.s.dstar.clear();
    a.listening(F1);
    let h = hd(b"AE5PL   ", b"    ");
    for chunk in [1, 3, 7, 40] {
        a.s.dstar.clear();
        a.heard(Heard::Header { header: h, wrong: 0, again: false });
        assert_eq!(a.row(0, b"Position"), None, "no position yet: no row");
        a.data(DPRS, chunk);
        a.heard(Heard::End(End::Normal));
        assert_eq!(a.s.dstar.get(0).unwrap().pos(), Some(DPRS_POS), "{chunk} at a time");
    }
    // the next transmission's GPS sentences: the newer position
    a.heard(Heard::Header { header: h, wrong: 0, again: false });
    a.data(b"$GPRMC,183205.00,A,4907.0760,N,12310.7900,W,0.02,,101226,,,A*", 40);
    let x = b"GPRMC,183205.00,A,4907.0760,N,12310.7900,W,0.02,,101226,,,A".iter().fold(0u8, |x, b| x ^ b);
    a.data(std::format!("{x:02X}\r\n").as_bytes(), 40);
    a.heard(Heard::End(End::Normal));
    assert_eq!(a.s.dstar.get(0).unwrap().pos(), Some(crate::data::Pos { lat: 491_179_333, lon: -1_231_798_333 }));
    // a line cut by a missing byte, or after the transmission's end, changes nothing
    a.heard(Heard::Header { header: h, wrong: 0, again: false });
    a.data(&[&DPRS[..20], &DPRS[21..]].concat(), 40);
    a.heard(Heard::End(End::Normal));
    a.data(DPRS, 40);
    assert_eq!(a.s.dstar.get(0).unwrap().pos(), Some(crate::data::Pos { lat: 491_179_333, lon: -1_231_798_333 }));
}

/// DSTAR-6 (with no header): a transmission heard by its sync alone has no station of its own; a D-PRS line in it
/// gives its position to the station it names when that station is listed (AE5PL-T is AE5PL), not moving it or
/// counting a transmission; one naming a station not listed, and GPS sentences (which name nobody), go nowhere.
#[test]
fn dstar_6_a_sync_only_transmission() {
    let mut a = A::new();
    a.s.dstar.clear();
    a.listening(F1);
    a.heard(Heard::Header { header: hd(b"AE5PL   ", b"    "), wrong: 0, again: false });
    a.heard(Heard::End(End::Normal));
    a.heard(Heard::Header { header: hd(b"VA7XYZ  ", b"FERR"), wrong: 0, again: false });
    a.heard(Heard::End(End::Normal));
    let before = a.s.dstar.get(1).unwrap();
    a.heard(Heard::Sync);
    a.data(DPRS, 9);
    a.heard(Heard::End(End::Lost));
    let s = a.s.dstar.get(1).unwrap();
    assert_eq!((&s.my, s.count, s.at_s, s.pos()), (&before.my, before.count, before.at_s, Some(DPRS_POS)), "AE5PL's position, nothing else");
    assert_eq!(a.s.dstar.get(0).unwrap().pos(), None);
    a.s.dstar.clear();
    a.heard(Heard::Sync);
    a.data(DPRS, 40);
    a.heard(Heard::End(End::Lost));
    assert_eq!(a.s.dstar.len(), 0, "nobody listed: dropped");
}

/// DSTAR-6: the station page shows the position as an APRS station's does: its Position in the coordinate format
/// (0 6 3), and the distance, compass point and bearing from the radio's fix; without a fix, "No GPS fix here".
#[test]
fn dstar_6_the_station_page() {
    let mut a = A::new();
    a.s.dstar.clear();
    a.listening(F1);
    a.heard(Heard::Header { header: hd(b"AE5PL   ", b"    "), wrong: 0, again: false });
    a.data(DPRS, 40);
    a.heard(Heard::End(End::Normal));
    let pos = a.row(0, b"Position").expect("a Position row");
    // as the APRS page draws it: DDM to a thousandth of a minute, cut (02.39' sent: 02.389' after APRS's microdegrees)
    assert_eq!(pos, "33\u{b0}02.389'N 96\u{b0}44.659'W");
    let here = crate::data::Data::fix(&a.s).expect("the sample has a fix").pos;
    let (m, deg) = crate::screens::lists::dist_bearing(here, DPRS_POS);
    let d = a.row(0, b"Distance").expect("a Distance row");
    assert!(m > 1_000_000 && d.contains(" km \u{b7} ") && d.ends_with(&std::format!(" {deg}\u{b0}")), "{d}");
    a.s.fix.set(None);
    assert_eq!(a.row(0, b"Distance").as_deref(), Some("No GPS fix here"));
    // the page draws with the rows, and with them redrawn as the fix comes back
    a.tap(Key::Menu);
    a.render();
    a.s.fix.set(Some(crate::sample::Sample::sample_fix().unwrap()));
    assert!(a.render().writes.iter().any(|&w| w > 0), "the distance redrawn with the fix");
}

/// DSTAR-6: the RAM the positions add to the D-STAR list: at most 150 bytes over its 584 before them (a position a
/// station, and the line being assembled).
#[test]
fn dstar_6_ram() {
    let n = core::mem::size_of::<crate::dstar::DstarLive>();
    std::println!("DstarLive: {n} bytes");
    assert!(n <= 584 + 150, "DstarLive is {n} bytes");
}
