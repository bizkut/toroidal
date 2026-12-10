//! D-STAR (MENU 0 3 9; on trial; B27; the rules are DSTAR-1 to DSTAR-5 in [`ferrite_core::dstar`]): the
//! frequency listened on and what the radio hears there, then the stations heard since power-on, newest first, a
//! two-line row each (the callsign and how long ago; who it was for, the repeater and the message under it); OK
//! opens a station's page with every field in words. While it is open the radio listens on the active slot's
//! frequency (DSTAR-2); the simulator gives it sample traffic.

use super::aprs::call_key;
use super::lists::*;
use super::shared::*;
use super::{Cx, Hints, View};
use crate::chan::ChannelStore;
use crate::dstar::{DstarLive, Rx, Station, NO_START};
use crate::keys::{KeyEvent, Press};
use crate::{App, Screen};
use ferrite_core::dstar::udstar::header::{FLAG_BREAK, FLAG_CONTROL, FLAG_DATA, FLAG_EMERGENCY, FLAG_REPEATER};
use ferrite_core::keys::Key;
use ferrite_core::msg::{LiveAll, ModeLive};
use ferrite_ui::assets::*;
use ferrite_ui::gfx::*;
use ferrite_ui::panel::Panel;
use ferrite_ui::text::Buf;
use ferrite_ui::widgets as w;
use ufmt::uwrite;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Dstar {
    pub cur: Cursor,
    /// The selected station's page.
    pub detail: bool,
    /// The selected station, as [`call_key`] of its callsign (0: none yet): followed when a station heard moves the
    /// list (UI rule 5).
    pub call: u16,
    /// The stations listed when last drawn (the hints offer OK only with one to open).
    pub n: u8,
}

/// DSTAR-1: the list, on the newest station.
pub fn open(_app: &mut App) -> Screen {
    Screen::Dstar(Dstar { cur: Cursor::default(), detail: false, call: 0, n: 0 })
}

const ALL: fn(u16) -> bool = |_| true;

/// A station's callsign, with the four characters after the slash when it sent any: "VA7XYZ/FERR".
fn call_text(s: &Station, b: &mut Buf<16>) {
    b.clear();
    let my = s.my.trim_ascii();
    b.push(if my.is_empty() { b"no callsign" } else { my });
    let suffix = s.suffix.trim_ascii();
    if !suffix.is_empty() {
        b.push(b"/");
        b.push(suffix);
    }
}

/// A repeater field as sent: None for none ("DIRECT", or blank).
fn repeater(r: &[u8; 8]) -> Option<&[u8]> {
    Some(r.trim_ascii()).filter(|r| !r.is_empty() && *r != b"DIRECT")
}

/// Who it is for: everyone for CQCQCQ, else the callsign as sent.
fn to_text(s: &Station) -> &[u8] {
    match s.ur.trim_ascii() {
        b"CQCQCQ" => b"all",
        b"" => b"-",
        ur => ur,
    }
}

/// Flag 1 in words (DSTAR-3): "voice, by a repeater, emergency".
fn flags_text(f: u8, b: &mut Buf<64>) {
    b.set(if f & FLAG_DATA != 0 { b"data" } else { b"voice" });
    b.push(if f & FLAG_REPEATER != 0 { b", by a repeater" } else { b", direct" });
    for (bit, word) in [(FLAG_BREAK, &b", break-in"[..]), (FLAG_CONTROL, b", control"), (FLAG_EMERGENCY, b", emergency")] {
        if f & bit != 0 {
            b.push(word);
        }
    }
}

/// What the radio does, for the top line (DSTAR-2, DSTAR-4): listening, receiving and from whom, or why not. The
/// callsign's suffix gives way when it wouldn't fit beside the frequency.
pub(crate) fn state_text(app: &App, live: &LiveAll, l: Option<&DstarLive>, b: &mut Buf<32>) {
    b.clear();
    if app.low_power() {
        b.set(b"off in Low Power Mode");
    } else if app.dstar_decoding(live) {
        match (l.map_or(Rx::Idle, |l| l.rx()), l.and_then(|l| l.get(0))) {
            (Rx::Station, Some(s)) => {
                let mut c = Buf::<16>::new();
                call_text(&s, &mut c);
                let _ = uwrite!(b, "receiving {}", Txt(c.as_bytes()));
                let mut f = Buf::<16>::new();
                mhz_text(app.dstar_freq(), &mut f);
                // the top line's room (lists::head_at): the frequency, a 12 px gap, the state
                if text4_width(b.as_bytes(), &UI_12) > 224 - 12 - text4_width(f.as_bytes(), &UI_12) {
                    b.clear();
                    let _ = uwrite!(b, "receiving {}", Txt(s.my.trim_ascii()));
                }
            }
            (Rx::NoHeader, _) => b.set(b"receiving, no callsign"),
            // DSTAR-5: the last transmission's voice, its length in whole seconds (frames of 20 ms, rounded up)
            (Rx::Playing(frames), _) => {
                let _ = uwrite!(b, "playing {} s", frames.div_ceil(50));
            }
            _ => b.set(b"listening"),
        }
    } else if app.radio.mode == super::activity::Mode::Dstar && matches!(live.mode, ModeLive::Dstar { freq: 0, .. }) {
        b.set(b"can't listen here");
    } else {
        b.set(b"not listening");
    }
}

impl Dstar {
    /// UI rule 5: the selection stays on its station when one heard moves to the top; one no longer listed
    /// leaves the place as it was.
    fn follow(self, l: Option<&DstarLive>) -> Dstar {
        let Some(l) = l else { return self };
        let key = |i: u16| l.get(i).map(|s| call_key(&s.my));
        if self.call == 0 {
            return Dstar { call: key(self.cur.sel).unwrap_or(0), ..self };
        }
        if key(self.cur.sel) == Some(self.call) {
            return self;
        }
        match (0..l.len()).find(|&i| key(i) == Some(self.call)) {
            Some(i) => Dstar { cur: Cursor { sel: i, top: 0 }.shown(l.len(), ROWS2, &ALL), ..self },
            None => self,
        }
    }

    /// Receiving from station `i` now.
    fn on_air(app: &App, live: &LiveAll, l: &DstarLive, i: u16) -> bool {
        i == 0 && l.rx() == Rx::Station && app.dstar_decoding(live)
    }

    fn draw(self, app: &mut App, lcd: &mut impl Panel, live: &LiveAll, l: Option<&DstarLive>) {
        app.page(lcd, self.detail);
        // each station's age moves on its own minute (heard at any second): looked at each second, drawn only where
        // the text changed (the rows' own hashes); eight stations in RAM cost nothing to read
        let now_s = app.now / 1000;
        let mut state = Buf::<32>::new();
        state_text(app, live, l, &mut state);
        let f = app.dstar_freq();
        if !app.gate((self, l.map_or(0, |l| l.version()), state.as_bytes(), f, now_s)) {
            return;
        }
        if self.detail {
            self.draw_detail(app, lcd, live, l)
        } else {
            self.draw_list(app, lcd, live, l, &state, f)
        }
    }

    /// DSTAR-4: the frequency and what the radio does, then the stations.
    fn draw_list(self, app: &mut App, lcd: &mut impl Panel, live: &LiveAll, l: Option<&DstarLive>, state: &Buf<32>, f: u32) {
        let mut fb = Buf::<16>::new();
        mhz_text(f, &mut fb);
        app.list_head(lcd, fb.as_bytes(), state.as_bytes());
        let n = l.map_or(0, |l| l.len());
        let now_s = app.now / 1000;
        let rows = self.cur.rows(n, ROWS2, &ALL, |row, i| {
            let Some((l, s)) = l.and_then(|l| Some((l, l.get(i)?))) else { return };
            let mut title = Buf::<16>::new();
            call_text(&s, &mut title);
            let mut when = Buf::<12>::new();
            if Self::on_air(app, live, l, i) {
                when.set(b"now");
            } else {
                age_text(now_s.wrapping_sub(s.at_s), &mut when);
            }
            // who it was for and by which repeater, then the message where it fits
            let mut sub = Buf::<64>::new();
            let _ = uwrite!(sub, "to {}", Txt(to_text(&s)));
            match repeater(&s.rpt1) {
                Some(r) => {
                    let _ = uwrite!(sub, " via {}", Txt(r));
                }
                None => sub.push(b", direct"),
            }
            if s.has_msg {
                let _ = uwrite!(sub, " \u{b7} {}", Txt(s.msg.trim_ascii()));
            }
            let r = Row2 {
                title: title.as_bytes(),
                big: true,
                right: when.as_bytes(),
                sub: sub.as_bytes(),
                sub_c: if s.flags[0] & FLAG_EMERGENCY != 0 { RED } else { 0 },
                selected: i == self.cur.sel,
                ..Row2::default()
            };
            app.row2(lcd, row, &r);
        });
        app.rows_end(lcd, rows, ROWS2, ROW2_H);
        app.list_cue(lcd, self.cur, n, ROWS2, ROW2_H, rows, &ALL);
        if n == 0 {
            app.empty(lcd, b"No stations heard yet", b"");
        }
    }

    /// DSTAR-4: one station, every field in words.
    fn draw_detail(self, app: &mut App, lcd: &mut impl Panel, live: &LiveAll, l: Option<&DstarLive>) {
        let Some((l, s)) = l.and_then(|l| Some((l, l.get(self.cur.sel)?))) else {
            return app.empty(lcd, b"No such station", b"");
        };
        let mut title = Buf::<16>::new();
        call_text(&s, &mut title);
        let mut who = Buf::<32>::new();
        if Self::on_air(app, live, l, self.cur.sel) {
            who.set(b"Receiving now");
        } else {
            let mut a = Buf::<12>::new();
            age_text((app.now / 1000).wrapping_sub(s.at_s), &mut a);
            let _ = uwrite!(who, "Heard {} ago", Txt(a.as_bytes()));
        }
        if app.dirty(R_TOP, Mix::new().h(&title).h(&who).get()) {
            ferrite_ui::canvas::banded(lcd, 0, 20, 240, 50, BG, |lcd| {
                lcd.text4(8, 42, w::fit(title.as_bytes(), &UI_15B, 224), &UI_15B, TEXT, BG);
                lcd.text4(8, 61, who.as_bytes(), &UI_12, SUB, BG);
                lcd.fill(0, 69, 240, 1, LINE);
            });
        }
        // the rows: label, value, colour (TEXT unless said)
        let names: [&[u8]; 7] = [b"To", b"Repeater", b"Out by", b"Flags", b"Message", b"Count", b"Header"];
        let mut rows: [(Buf<64>, u16); 7] = Default::default();
        match s.ur.trim_ascii() {
            b"CQCQCQ" => rows[0].0.set(b"all (CQCQCQ)"),
            _ => rows[0].0.set(to_text(&s)),
        }
        for (k, r) in [(1, &s.rpt1), (2, &s.rpt2)] {
            rows[k].0.set(repeater(r).unwrap_or(b"none (direct)"));
        }
        flags_text(s.flags[0], &mut rows[3].0);
        if s.flags[0] & FLAG_EMERGENCY != 0 {
            rows[3].1 = RED;
        }
        rows[4].0.set(if s.has_msg { s.msg.trim_ascii() } else { b"none" });
        let _ = uwrite!(rows[5].0, "{} {}", s.count, if s.count == 1 { "transmission" } else { "transmissions" });
        match s.wrong {
            NO_START => rows[6].0.set(b"joined part-way"),
            0 => rows[6].0.set(b"no bits corrected"),
            1 => rows[6].0.set(b"1 bit corrected"),
            k => {
                let _ = uwrite!(rows[6].0, "{} bits corrected", k);
            }
        }
        let mut y = 70;
        for (k, (v, c)) in rows.iter().enumerate() {
            y = app.kv(lcd, k, y, 0, &w::KV_DETAIL, names[k], v.as_bytes(), if *c == 0 { TEXT } else { *c }, false);
        }
    }
}

impl View for Dstar {
    fn name(self) -> &'static str {
        if self.detail { "D-STAR station" } else { "D-STAR" }
    }

    fn title(self, _: &App, b: &mut Buf<10>) {
        b.set(b"D-STAR");
    }

    fn key(self, app: &mut App, e: KeyEvent, st: &impl ChannelStore) {
        use Press::*;
        let l = st.data().dstar();
        let me = self.follow(l);
        if me != self {
            app.screen = Screen::Dstar(me);
        }
        let n = l.map_or(0, |l| l.len());
        match (e.key, e.press, me.detail) {
            (Key::Up | Key::Down, Short | Repeat, false) => me.knob(app, if e.key == Key::Up { -1 } else { 1 }, st),
            (Key::Menu, Short, false) if me.cur.sel < n => app.screen = Screen::Dstar(Dstar { detail: true, ..me }),
            (Key::Exit, Short, true) => app.screen = Screen::Dstar(Dstar { detail: false, ..me }),
            (Key::Exit, Short, false) => app.back(),
            _ => {}
        }
    }

    /// UI rule 3: the knob (and ▲▼, ◀▶) move the selection a row a step, wrapping.
    fn knob(self, app: &mut App, d: i32, st: &impl ChannelStore) {
        if self.detail {
            return;
        }
        let l = st.data().dstar();
        let me = self.follow(l);
        let n = l.map_or(0, |l| l.len());
        let cur = me.cur.step(d, n, ROWS2, &ALL);
        let call = l.and_then(|l| l.get(cur.sel)).map_or(0, |s| call_key(&s.my));
        app.screen = Screen::Dstar(Dstar { cur, call, ..me });
    }

    fn render(self, app: &mut App, lcd: &mut impl Panel, cx: &Cx<impl ChannelStore>) {
        let l = cx.store.data().dstar();
        let n = l.map_or(0, |l| l.len()) as u8;
        let me = Dstar { n, ..self.follow(l) };
        if me != self && app.screen == Screen::Dstar(self) {
            app.screen = Screen::Dstar(me);
        }
        me.draw(app, lcd, cx.live, l);
    }

    fn hints(self, _: &App) -> Hints {
        if self.detail {
            Hints::new(&[("BACK", "List")])
        } else if self.n > 0 {
            Hints::new(&[(ARROWS_UD, "Move"), ("OK", "Open"), ("BACK", "Back")])
        } else {
            Hints::new(&[("BACK", "Back")])
        }
    }
}
