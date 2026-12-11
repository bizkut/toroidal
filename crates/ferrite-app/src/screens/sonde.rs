//! Radiosondes (MENU 0 4 6; on trial; B28; the rules are SONDE-1 to SONDE-5 in [`ferrite_core::sonde`]): the
//! frequency listened on, the signal there and what the radio hears (a sonde received now, a signal that doesn't
//! decode, nothing); then one sonde: the newest, or one picked with ◀▶ when more are kept (the knob and ▲▼ tune,
//! SONDE-2, so the sondes are a page each rather than a list), its type and serial, its position and the distance
//! and bearing to it from here, height, climb, speed and course, what it measures, and its frame. While it is open
//! the radio listens on the screen's own frequency in 400 to 406 MHz; the simulator gives it sample sondes.

use super::lists::*;
use super::shared::*;
use super::{Cx, Hints, View};
use crate::chan::ChannelStore;
use crate::data::Pos as Here;
use crate::keys::{KeyEvent, Press};
use crate::sonde::{Fix, Rx, Sonde as Kept, SondeLive, NOW_MS};
use crate::{App, Screen};
use ferrite_core::keys::Key;
use ferrite_core::msg::{LiveAll, ModeLive};
use ferrite_core::sonde::usonde::Kind;
use ferrite_ui::assets::*;
use ferrite_ui::gfx::*;
use ferrite_ui::panel::Panel;
use ferrite_ui::text::Buf;
use ferrite_ui::widgets as w;
use ufmt::uwrite;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Sonde {
    /// The sonde picked with ◀▶, by [`Kept::key`] (0: none, the newest shown): followed while it is kept (UI rule 5).
    pub pick: u32,
    /// The sondes kept when last drawn (the hints offer ◀▶ only with more than one).
    pub n: u8,
}

crate::screens::shared::mix_fields!(Sonde { pick, n });

/// SONDE-1, SONDE-2: the newest sonde, the radio listening on the active slot's frequency when it is in the
/// sondes' band, else on 403.00 MHz.
pub fn open(app: &mut App) -> Screen {
    let f = ferrite_core::sonde::start(app.slot(app.active).freq());
    app.set_sonde_freq(f);
    Screen::Sonde(Sonde { pick: 0, n: 0 })
}

/// The top band: the frequency and signal level, then what the radio hears (y 20-61).
const TOP_H: i32 = 42;
/// The sonde's band: its type and serial, how long ago, its fix (y 62-101).
const BAND_Y: i32 = 62;
const BAND_H: i32 = 40;
pub(crate) const ROWS_Y: i32 = BAND_Y + BAND_H;

/// What the radio does, for the top band (SONDE-2, SONDE-5), and its colour.
pub(crate) fn state_text(app: &App, live: &LiveAll, l: Option<&SondeLive>, b: &mut Buf<32>) -> u16 {
    let (t, c): (&[u8], u16) = if !ferrite_core::sonde::BUILT {
        (b"Not in the bench build", SUB)
    } else if app.low_power() {
        (b"Off in Low Power Mode", SUB)
    } else {
        match app.sonde_rx(live, l) {
            Rx::Receiving => (b"Receiving a sonde", GREEN),
            Rx::Signal => (b"Signal, not decoded", AMBER),
            Rx::Quiet => (b"Listening", SUB),
            Rx::Off if app.radio.mode == super::activity::Mode::Sonde && matches!(live.mode, ModeLive::Sonde { freq: 0, .. }) => (b"Can't listen here", SUB),
            Rx::Off => (b"Not listening", SUB),
        }
    };
    b.set(t);
    c
}

/// A sonde's type and serial: "RS41-SGP S3450125"; a DFM whose serial hasn't come: "DFM (no serial yet)".
pub(crate) fn title_text(s: &Kept, b: &mut Buf<32>) {
    b.set(s.name());
    let mut n = Buf::<12>::new();
    if s.serial(&mut n) {
        let _ = uwrite!(b, " {}", Txt(n.as_bytes()));
    } else {
        b.push(b" (no serial yet)");
    }
}

/// Its fix in words (SONDE-5): "Fix, 9 satellites", "No fix", "Position encrypted".
pub(crate) fn fix_text(s: &Kept, b: &mut Buf<32>) {
    match s.fix {
        Fix::Good => match s.pos().and_then(|p| p.sats) {
            Some(n) => {
                let _ = uwrite!(b, "Fix, {} satellites", n.get());
            }
            None => b.set(b"Fix"),
        },
        Fix::Waiting => b.set(b"No position yet"),
        Fix::NoFix => b.set(b"No fix"),
        Fix::Encrypted => b.set(b"Position encrypted"),
        Fix::Failed => b.set(b"Position not received"),
        Fix::Refused => b.set(b"Position not believed"),
    }
}

/// The page's rows (SONDE-5), each value on one line: those the sonde has nothing for are left out, and all ten
/// fit above the hint bar at once (`sonde_5_every_row_fits`). The first is the position across the whole width, no
/// label (the coordinates say what they are): in 0 6 3's minutes format a longitude past 99° is one character too
/// wide beside a label.
pub(crate) const ROWS: [&[u8]; 10] = [b"", b"Last fix", b"Distance", b"Height", b"Climb", b"Speed", b"Weather", b"Pressure", b"Frame", b"Errors"];

/// The position's row: a value from the left edge.
const POS_ROW: w::KvStyle = w::KvStyle { vx: 8, ..w::KV_DETAIL };

/// Row `k`'s style.
pub(crate) fn row_style(k: usize) -> &'static w::KvStyle {
    if k == 0 { &POS_ROW } else { &w::KV_DETAIL }
}

/// Row `k` of [`ROWS`] for sonde `s` into `v`, and its colour; None when the sonde has nothing for it (no
/// position, no weather, nothing corrected). `fix`: the radio's own position.
pub(crate) fn row_value(app: &App, s: &Kept, fix: Option<Here>, k: usize, v: &mut Buf<64>) -> Option<u16> {
    v.clear();
    let units = app.set.units;
    let p = s.pos();
    let here = p.map(|p| Here { lat: p.lat, lon: p.lon });
    // the believed position is older than the last report (no fix since, or not believed)
    let stale = p.is_some() && s.fix != Fix::Good && s.pos_age_s() > 0;
    match k {
        // in 0 6 3's format, as an APRS station's (C4); without one, why
        0 => match here {
            Some(h) => {
                let mut pb = Buf::<32>::new();
                pos_text(h, app.set.coord_fmt, &mut pb);
                v.set(pb.as_bytes());
                if stale {
                    return Some(SUB);
                }
            }
            None => {
                let mut f = Buf::<32>::new();
                fix_text(s, &mut f);
                v.set(f.as_bytes());
                return Some(SUB);
            }
        },
        // an old position: how old (the band above says why)
        1 if stale => {
            let mut a = Buf::<12>::new();
            age_text(s.pos_age_s(), &mut a);
            let _ = uwrite!(v, "{} ago", Txt(a.as_bytes()));
        }
        1 => return None,
        // the distance on the ground, the compass point and the bearing from here, as D-STAR's and APRS's
        2 => match (here?, fix) {
            (h, Some(f)) => {
                let (m, deg) = dist_bearing(f, h);
                let mut d = Buf::<12>::new();
                dist_text(m, units, &mut d);
                let _ = uwrite!(v, "{} \u{b7} {} {}\u{b0}", Txt(d.as_bytes()), compass_name(deg), deg);
            }
            (_, None) => v.set(b"No GPS fix here"),
        },
        // the GPS's height, as sent: above the GPS's model of the earth, not above sea level (tens of metres apart)
        3 => {
            let mut a = Buf::<40>::new();
            super::gps::alt_u(p?.alt / 100, units, &mut a);
            let _ = uwrite!(v, "{} by GPS", Txt(a.as_bytes()));
        }
        4 => climb_text(p?.climb, units, v),
        5 => {
            let p = p?;
            let kmh = ((p.speed as u32 * 36 + 500) / 1000) as u16;
            let mut a = Buf::<40>::new();
            super::gps::speed_u(kmh, units, &mut a);
            v.set(a.as_bytes());
            if kmh >= 3 {
                let deg = ((p.course as u32 + 50) / 100 % 360) as u16;
                let _ = uwrite!(v, " \u{b7} {} {}\u{b0}", compass_name(deg), deg);
            }
        }
        6 => weather_text(s, units, v)?,
        // hectopascals in every unit system, as an APRS weather station's
        7 => {
            let p = (s.weather.pressure?.get() + 5) / 10; // tenths of a hectopascal
            let _ = uwrite!(v, "{}.{} hPa", p / 10, p % 10);
        }
        8 => {
            let _ = uwrite!(v, "{}", s.frame);
        }
        // what the error correction repaired in the last frame, only when it did
        _ => {
            let unit = if s.kind == Kind::Rs41 { "byte" } else { "bit" };
            let _ = match s.corrected {
                0 => return None,
                1 => uwrite!(v, "1 {} corrected", unit),
                n => uwrite!(v, "{} {}s corrected", n, unit),
            };
        }
    }
    Some(TEXT)
}

/// Climb: "5.2 m/s up", "12.0 m/s down" (cm/s in); feet a minute in imperial units (0 6 4).
fn climb_text(c: i16, units: u8, v: &mut Buf<64>) {
    let way = match c {
        _ if c.unsigned_abs() < 5 => "",
        0.. => " up",
        _ => " down",
    };
    let a = c.unsigned_abs() as u32;
    let _ = if units == 1 { uwrite!(v, "{} ft/min{}", (a * 19_685 + 5_000) / 10_000, way) } else { uwrite!(v, "{}.{} m/s{}", (a + 5) / 100, (a + 5) / 10 % 10, way) };
}

/// What it measured (SONDE-5): "-56.3°C · 12%", in 0 6 4's units as an APRS weather station's; None with nothing
/// measured yet. The pressure has its own row.
fn weather_text(s: &Kept, units: u8, v: &mut Buf<64>) -> Option<()> {
    let w = s.weather;
    let sep = |v: &mut Buf<64>| {
        if !v.is_empty() {
            v.push(" \u{b7} ".as_bytes());
        }
    };
    if let Some(t) = w.temp {
        // tenths of a degree, rounded half away from zero (hundredths of a degree Celsius in)
        let round = |x: i32, d: i32| (x + x.signum() * d / 2) / d;
        let tenths = if units == 1 { round(t as i32 * 9, 50) + 320 } else { round(t as i32, 10) };
        let neg = tenths < 0;
        let a = tenths.unsigned_abs();
        let _ = uwrite!(v, "{}{}.{}\u{b0}{}", if neg { "-" } else { "" }, a / 10, a % 10, if units == 1 { "F" } else { "C" });
    }
    if let Some(h) = w.humidity {
        sep(v);
        let _ = uwrite!(v, "{}%", (h as u32 + 50) / 100);
    }
    (!v.is_empty()).then_some(())
}

impl Sonde {
    /// The sonde shown: the one picked while it is kept, else the newest.
    fn shown(self, l: Option<&SondeLive>) -> Option<(u16, Kept)> {
        let l = l?;
        let i = Some(self.pick).filter(|&k| k != 0).and_then(|k| l.find(k)).unwrap_or(0);
        Some((i, l.get(i)?))
    }

    fn draw(self, app: &mut App, lcd: &mut impl Panel, live: &LiveAll, l: Option<&SondeLive>, fix: Option<Here>) {
        let n = l.map_or(0, |l| l.len());
        app.page(lcd, n == 0);
        let mut state = Buf::<32>::new();
        let state_c = state_text(app, live, l, &mut state);
        let f = app.sonde_freq();
        let rssi = match live.mode {
            ModeLive::Sonde { freq, rssi, .. } if app.sonde_decoding(live) && freq == f => Some(rssi),
            _ => None,
        };
        // the age moves on each second; the rows draw only where their text changed
        let now_s = app.now / 1000;
        let key = (self, l.map_or(0, |l| l.version()), state.as_bytes(), f, rssi, now_s, fix, app.set.units, app.set.coord_fmt);
        if !app.gate(key) {
            return;
        }
        let mut fb = Buf::<16>::new();
        mhz_text(f, &mut fb);
        fb.push(b" MHz");
        let mut lv = Buf::<12>::new();
        if let Some(r) = rssi {
            let _ = uwrite!(lv, "{} dBm", r);
        }
        if app.dirty(R_TOP, Mix::new().h(&fb.as_bytes()).h(&lv.as_bytes()).h(&state.as_bytes()).h(&state_c).get()) {
            ferrite_ui::canvas::banded(lcd, 0, 20, 240, TOP_H, BG, |lcd| {
                let rw = text4_width(lv.as_bytes(), &UI_12);
                lcd.text4(8, 40, w::fit(fb.as_bytes(), &UI_15B, 224 - rw - 12), &UI_15B, TEXT, BG);
                lcd.text4(232 - rw, 40, lv.as_bytes(), &UI_12, SUB, BG);
                lcd.text4(8, 56, state.as_bytes(), &UI_12, state_c, BG);
                lcd.fill(0, 20 + TOP_H - 1, 240, 1, LINE);
            });
        }
        if !ferrite_core::sonde::BUILT {
            return app.empty(lcd, b"No sonde decoder in this image", b""); // nor the rows' code
        }
        let Some((i, s)) = self.shown(l) else {
            return app.empty(lcd, b"No sondes heard yet", b"");
        };
        // the sonde's band: type and serial, now or how long ago; its fix, and which of those kept
        let mut title = Buf::<32>::new();
        title_text(&s, &mut title);
        let mut when = Buf::<12>::new();
        if i == 0 && app.sonde_rx(live, l) == Rx::Receiving && app.now.wrapping_sub(s.heard_ms) < NOW_MS {
            when.set(b"now");
        } else {
            age_text(app.now.wrapping_sub(s.heard_ms) / 1000, &mut when);
        }
        let mut sub = Buf::<32>::new();
        fix_text(&s, &mut sub);
        if n > 1 {
            let _ = uwrite!(sub, " \u{b7} {} of {}", i + 1, n);
        }
        if app.dirty(R_HELP, Mix::new().h(&title.as_bytes()).h(&when.as_bytes()).h(&sub.as_bytes()).get()) {
            ferrite_ui::canvas::banded(lcd, 0, BAND_Y, 240, BAND_H, BG, |lcd| {
                let rw = text4_width(when.as_bytes(), &UI_12);
                lcd.text4(8, BAND_Y + 20, w::fit(title.as_bytes(), &UI_15B, 224 - rw - 8), &UI_15B, TEXT, BG);
                lcd.text4(232 - rw, BAND_Y + 20, when.as_bytes(), &UI_12, SUB, BG);
                lcd.text4(8, BAND_Y + 34, sub.as_bytes(), &UI_12, SUB, BG);
                lcd.fill(0, BAND_Y + BAND_H - 1, 240, 1, LINE);
            });
        }
        // the rows, one value built at a time (those the sonde has nothing for left out)
        let mut v = Buf::<64>::new();
        let (mut y, mut row) = (ROWS_Y, 0);
        for (k, name) in ROWS.iter().enumerate() {
            let Some(c) = row_value(app, &s, fix, k, &mut v) else { continue };
            y = app.kv(lcd, row, y, 0, row_style(k), name, v.as_bytes(), c, false);
            row += 1;
        }
        // fewer or shorter rows than before: what they left below goes
        if app.dirty(R_NOTE, y as u32 | 0x1_0000) {
            lcd.fill(0, y, 240, w::HINT_Y - y, BG);
        }
    }

    /// SONDE-2: the frequency `d` steps on, in the band; the radio retunes (App::reconcile_mode).
    fn tune(app: &mut App, d: i32) {
        let f = match app.sonde_freq() {
            0 => ferrite_core::sonde::START,
            f => f,
        };
        app.set_sonde_freq(ferrite_core::sonde::step(f, d));
    }
}

impl View for Sonde {
    fn name(self) -> &'static str {
        "Radiosondes"
    }

    fn title(self, _: &App, b: &mut Buf<10>) {
        b.set(b"Sondes");
    }

    /// ◀▶ pick the sonde shown; the knob and ▲▼ tune.
    fn own_arrows(self) -> bool {
        true
    }

    fn key(self, app: &mut App, e: KeyEvent, st: &impl ChannelStore) {
        use Press::*;
        match (e.key, e.press) {
            (Key::Up | Key::Down, Short | Repeat) => Self::tune(app, if e.key == Key::Up { 1 } else { -1 }),
            // the next or previous sonde kept, wrapping (UI rule 3)
            (Key::Left | Key::Right, Short | Repeat) => {
                let Some(l) = st.data().sonde() else { return };
                let n = l.len();
                let Some((i, _)) = self.shown(Some(l)) else { return };
                if n > 1 {
                    let j = (i as i32 + if e.key == Key::Right { 1 } else { -1 }).rem_euclid(n as i32) as u16;
                    let pick = l.get(j).map_or(0, |s| s.key());
                    app.screen = Screen::Sonde(Sonde { pick, ..self });
                }
            }
            (Key::Exit, Short) => app.back(),
            _ => {}
        }
    }

    fn knob(self, app: &mut App, d: i32, _: &impl ChannelStore) {
        Self::tune(app, d);
    }

    fn render(self, app: &mut App, lcd: &mut impl Panel, cx: &Cx<impl ChannelStore>) {
        let l = cx.store.data().sonde();
        let me = Sonde { n: l.map_or(0, |l| l.len()) as u8, ..self };
        if me != self && app.screen == Screen::Sonde(self) {
            app.screen = Screen::Sonde(me);
        }
        me.draw(app, lcd, cx.live, l, cx.store.data().fix().map(|f| f.pos));
    }

    fn hints(self, _: &App) -> Hints {
        if self.n > 1 {
            Hints::new(&[("Knob", "Tune"), (ARROWS_LR, "Sonde"), ("BACK", "Back")])
        } else {
            Hints::new(&[("Knob", "Tune"), ("BACK", "Back")])
        }
    }
}
