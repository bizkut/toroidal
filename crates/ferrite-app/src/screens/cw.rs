//! The CW keyer (MENU 0 4 7 5; B29; the rules are CW-1 to CW-7 in [`ferrite_core::keyer`]): practice with the
//! sidetone each time it opens, on the air as a tone on the FM carrier once # arms it (the transmit build's). The
//! Radio task reads the paddles and runs the keyer while this screen is up (MODE-1: [`App::reconcile_mode`] starts
//! and ends it with the screen); the screen shows the mode, the keyer's settings and what it read back.
//!
//! Keys: the knob, ◀▶ and ▲▼ the speed (a level: it stops at 5 and 40 wpm); # on air or back to practice; BACK
//! leaves (and drops everything). PTT and SIDE1 are the paddles here and do nothing else; PTT B does nothing.

use super::activity::Mode;
use super::shared::*;
use super::transmit::{power_name, short, tx_freq};
use super::{Cx, Hints, View};
use crate::chan::ChannelStore;
use crate::keys::{KeyEvent, Press};
use crate::{App, Screen};
use ferrite_core::keyer::{Kind, BUILT, WPM_MAX, WPM_MIN};
use ferrite_core::keys::Key;
use ferrite_core::msg::{LiveAll, ModeLive, RadioCmd};
use ferrite_core::txplan::{self, Refusal};
use ferrite_ui::assets::*;
use ferrite_ui::gfx::*;
use ferrite_ui::panel::Panel;
use ferrite_ui::text::Buf;
use ferrite_ui::widgets as w;
use ufmt::uwrite;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Cw;

/// [`crate::screens::activity::RadioUi::cw_air`]: practice.
pub(crate) const PRACTICE: u8 = 0;
/// On air asked for, the Radio task not yet armed.
pub(crate) const ASKED: u8 = 1;
/// On air, armed.
pub(crate) const ARMED: u8 = 2;

/// CW-2: the screen opens in practice (its mode starts with it).
pub fn open(_: &mut App) -> Screen {
    Screen::Cw(Cw)
}

/// CW-2: the keyer's start, from the settings (MODE-2's start; never on the air).
pub(crate) fn start(app: &mut App) {
    app.radio.cw_air = PRACTICE;
    send_now(app);
}

/// CW-1: new settings (0 4 7, the knob here) to the keyer while it runs.
pub(crate) fn send(app: &mut App) {
    if app.radio.mode == Mode::Cw {
        send_now(app);
    }
}

fn send_now(app: &mut App) {
    if !BUILT {
        return; // CW-7
    }
    let c = app.set.keyer();
    let air = if on_air(app) { ferrite_core::keyer::air_flags(app.active) } else { 0 };
    app.out.push(RadioCmd::Keyer { wpm: c.wpm, flags: c.flags() | air, pitch: app.set.cw_pitch_hz() });
}

/// On the air now, or asked for.
fn on_air(app: &App) -> bool {
    app.radio.cw_air != PRACTICE
}

/// CW-6, CW-7: # on the air, after the checks PTT makes; each refusal in PTT's own words.
fn arm(app: &mut App) {
    let slot = app.active;
    if app.remote_tx_refused() || app.off_refuse(slot) {
        return; // LINK-19, HOME-15.4
    }
    let why: &[u8] = if let Some(r) = super::transmit::key_refusal(app, slot) {
        short(r).as_bytes()
    } else if app.lock_mode().is_some_and(|l| l != crate::settings::Lock::Keypad) {
        b"keys locked" // KEY-14.2, KEY-14.3: the paddles are locked keys
    } else if txplan::emergency(tx_freq(app, slot)) {
        b"emergency frequency" // TX-3's second PTT is for a voice
    } else if app.aprs_slot(slot) || app.aprs_voice_gate(slot) {
        b"APRS frequency" // APRS-18, APRS-21.3
    } else {
        app.radio.refusals_at_key = app.radio.refusals_seen; // TX-50: a refusal after this one is this arming's
        let region = txplan::Region::ALL.iter().position(|&r| r == app.set.tx_region()).unwrap_or(0) as u8;
        app.out.push(RadioCmd::TxPlan { tx: tx_freq(app, slot), region, extend: app.set.extend_tx, confirmed: false });
        app.radio.cw_air = ASKED;
        send_now(app);
        return;
    };
    off_toast(app, b"Not on air:", why);
}

/// CW-6: back to practice (# again, or the keys locked).
fn disarm(app: &mut App) {
    app.radio.cw_air = PRACTICE;
    send_now(app);
}

fn off_toast(app: &mut App, head: &[u8], why: &[u8]) {
    app.show_toast(head, w::fit(why, &UI_12, w::toast_room(head, false)), false);
}

/// A refusal's words for leaving the air (CW-6): the timeout's own name, PTT's words for the rest.
fn left_why(r: Option<Refusal>) -> &'static [u8] {
    match r {
        Some(Refusal::ReleasePtt) => b"transmit timeout",
        Some(r) => short(r).as_bytes(),
        None => b"",
    }
}

/// The speed `d` steps on (a level: CW-1).
fn speed(app: &mut App, d: i32) {
    let v = (app.set.cw.wpm as i32 + d).clamp(WPM_MIN as i32, WPM_MAX as i32) as u8;
    if v != app.set.cw.wpm {
        app.set.cw.wpm = v;
        send(app);
    }
}

/// The keyer's report, when it runs.
fn report(live: &LiveAll) -> Option<&ferrite_core::keyer::CwLive> {
    match &live.mode {
        ModeLive::Cw(c) => Some(c),
        _ => None,
    }
}

/// The top band: practice, or on air with the frequency and power (y 20-71).
const TOP_H: i32 = 52;
/// The settings band (y 72-121).
const SET_Y: i32 = 72;
const SET_H: i32 = 50;
/// What was read back, from here to the hint bar.
const TEXT_Y: i32 = SET_Y + SET_H;
/// The read-back text's lines and their width.
const TEXT_LINES: usize = 6;
const TEXT_W: i32 = 224;

impl View for Cw {
    fn name(self) -> &'static str {
        "CW keyer"
    }

    fn title(self, _: &App, b: &mut Buf<10>) {
        b.set(b"CW");
    }

    /// CW-3: SIDE1 is the dah paddle here.
    fn own_side1(self) -> bool {
        true
    }

    fn key(self, app: &mut App, e: KeyEvent, _: &impl ChannelStore) {
        use Press::*;
        match (e.key, e.press) {
            (Key::Up | Key::Down, Short | Repeat) if BUILT => speed(app, if e.key == Key::Up { 1 } else { -1 }),
            (Key::Hash, Short) if BUILT && on_air(app) => disarm(app),
            (Key::Hash, Short) if BUILT => arm(app),
            (Key::Exit, Short) => app.back(),
            _ => {}
        }
    }

    fn knob(self, app: &mut App, d: i32, _: &impl ChannelStore) {
        if BUILT {
            speed(app, d);
        }
    }

    /// CW-3: PTT is the straight key and dit paddle here (the Radio task reads it): nothing else.
    fn ptt(self, _: &mut App, _: bool) {}

    fn tick(self, app: &mut App, live: &LiveAll) {
        if !BUILT {
            return; // CW-7
        }
        let Some(c) = report(live).filter(|_| app.radio.mode == Mode::Cw) else { return };
        match app.radio.cw_air {
            ASKED if c.air => app.radio.cw_air = ARMED,
            // CW-6: the Radio task left the air by itself (a refusal at the key-up, the timeout, the battery, the
            // duty limit, a fault): practice, and why
            ARMED if !c.air => {
                app.radio.cw_air = PRACTICE;
                let r = live.tx.refused.filter(|_| live.tx.refusals != app.radio.refusals_at_key);
                off_toast(app, b"Off the air:", left_why(r));
            }
            _ => {}
        }
        // CW-6: a key lock over PTT or the side keys (KEY-14.2, KEY-14.3) ends the air
        if on_air(app) && app.lock_mode().is_some_and(|l| l != crate::settings::Lock::Keypad) {
            disarm(app);
            off_toast(app, b"Off the air:", b"keys locked");
        }
    }

    fn render(self, app: &mut App, lcd: &mut impl Panel, cx: &Cx<impl ChannelStore>) {
        let live = cx.live;
        if !BUILT {
            // CW-7: the bench build has no keyer (nor this page's code)
            return app.empty(lcd, b"Not in the bench build", b"");
        }
        let air = on_air(app) && app.radio.tx_built;
        let keyed = air && live.tx.keyed;
        // the mode: practice, or on the air with what it sends on
        let slot = app.active;
        let mut sub = Buf::<40>::new();
        if air {
            sub.push(w::freq3(tx_freq(app, slot)).as_bytes());
            let _ = uwrite!(sub, " MHz \u{b7} {}", power_name(app, slot));
        } else if app.radio.tx_built {
            sub.set(b"Sidetone only: nothing is sent");
        } else {
            sub.set(b"Receive-only build: practice only");
        }
        if app.dirty(R_TOP, Mix::new().h(&air).h(&keyed).h(&sub.as_bytes()).get()) {
            ferrite_ui::canvas::banded(lcd, 0, 20, 240, TOP_H, BG, |lcd| {
                if air {
                    lcd.fill_r(6, 24, 228, 44, 3, RED);
                    lcd.text4(14, 44, b"ON AIR", &UI_15B, WHITE, RED);
                    if keyed {
                        let tw = text4_width(b"Sending", &UI_12B);
                        lcd.text4(226 - tw, 44, b"Sending", &UI_12B, WHITE, RED);
                    }
                    lcd.text4(14, 62, w::fit(sub.as_bytes(), &UI_12, 212), &UI_12, WHITE, RED);
                } else {
                    lcd.text4(8, 44, b"PRACTICE", &UI_15B, TEXT, BG);
                    lcd.text4(8, 62, w::fit(sub.as_bytes(), &UI_12, 224), &UI_12, SUB, BG);
                }
            });
        }
        // the keyer: its kind and speed; the pitch and which key does what
        let c = app.set.keyer();
        let kind = crate::settings::CW_KINDS[app.set.cw.kind as usize % crate::settings::CW_KINDS.len()];
        let mut wpm = Buf::<12>::new();
        let _ = uwrite!(wpm, "{} wpm", c.wpm);
        let mut keys = Buf::<40>::new();
        let _ = uwrite!(keys, "{} Hz \u{b7} ", app.set.cw_pitch_hz());
        let which: &[u8] = match (c.kind, c.swap) {
            (Kind::Straight, _) => b"PTT: the key",
            (_, false) => b"PTT dit, SIDE1 dah",
            (_, true) => b"SIDE1 dit, PTT dah",
        };
        keys.push(which);
        if app.dirty(R_HELP, Mix::new().h(&kind).h(&wpm.as_bytes()).h(&keys.as_bytes()).get()) {
            ferrite_ui::canvas::banded(lcd, 0, SET_Y, 240, SET_H, BG, |lcd| {
                lcd.text4(8, SET_Y + 22, kind.as_bytes(), &UI_15B, TEXT, BG);
                let ww = text4_width(wpm.as_bytes(), &UI_15B);
                lcd.text4(232 - ww, SET_Y + 22, wpm.as_bytes(), &UI_15B, TEXT, BG);
                lcd.text4(8, SET_Y + 40, w::fit(keys.as_bytes(), &UI_12, 224), &UI_12, SUB, BG);
                lcd.fill(0, SET_Y + SET_H - 1, 240, 1, LINE);
            });
        }
        // CW-5: what was read back, the last lines; the sender's speed as read once there is any
        let r = report(live).filter(|_| app.radio.mode == Mode::Cw);
        let text = r.map_or(&b""[..], |r| r.text());
        let mut head = Buf::<24>::new();
        if let Some(r) = r.filter(|r| r.len > 0) {
            let _ = uwrite!(head, "read at {} wpm", r.wpm);
        }
        if app.dirty(R_NOTE, Mix::new().h(&text).h(&head.as_bytes()).get()) {
            let lines = wrap(text);
            ferrite_ui::canvas::banded(lcd, 0, TEXT_Y, 240, w::HINT_Y - TEXT_Y, BG, |lcd| {
                lcd.text4(8, TEXT_Y + 18, b"Read back", &UI_12, SUB, BG);
                let hw = text4_width(head.as_bytes(), &UI_12);
                lcd.text4(232 - hw, TEXT_Y + 18, head.as_bytes(), &UI_12, SUB, BG);
                if text.is_empty() {
                    lcd.text4(8, TEXT_Y + 44, b"Key something: it reads here", &UI_12, DIM, BG);
                }
                for (i, l) in lines.iter().enumerate().filter(|(_, l)| l.1 > l.0) {
                    lcd.text4(8, TEXT_Y + 44 + i as i32 * UI_15B.line_h as i32, &text[l.0..l.1], &UI_15B, TEXT, BG);
                }
            });
        }
    }

    fn hints(self, app: &App) -> Hints {
        match (BUILT, app.radio.tx_built, on_air(app)) {
            (false, ..) => Hints::new(&[("BACK", "Back")]),
            (true, false, _) => Hints::new(&[("Knob", "Speed"), ("BACK", "Back")]),
            (true, true, false) => Hints::new(&[("Knob", "Speed"), ("#", "On air"), ("BACK", "Back")]),
            (true, true, true) => Hints::new(&[("Knob", "Speed"), ("#", "Practice"), ("BACK", "Back")]),
        }
    }
}

/// CW-5: the read-back text in lines that fit [`TEXT_W`] (broken at a space where one is, else at the width), the
/// last [`TEXT_LINES`] of them: (start, end) in `text`, unused ones empty.
fn wrap(text: &[u8]) -> [(usize, usize); TEXT_LINES] {
    let mut all = [(0usize, 0usize); 8];
    let (mut n, mut at) = (0, 0);
    while at < text.len() && n < all.len() {
        let mut end = at;
        while end < text.len() && text4_width(&text[at..end + 1], &UI_15B) <= TEXT_W {
            end += 1;
        }
        if end < text.len() {
            if let Some(sp) = text[at..end].iter().rposition(|&c| c == b' ').filter(|&p| p > 0) {
                end = at + sp + 1;
            }
        }
        all[n] = (at, end.max(at + 1));
        at = end.max(at + 1);
        n += 1;
    }
    let mut out = [(0, 0); TEXT_LINES];
    let skip = n.saturating_sub(TEXT_LINES);
    out[..n - skip].copy_from_slice(&all[skip..n]);
    out
}
