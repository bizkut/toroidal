//! The APRS radar: the heard list's second page (◀▶ from it), the stations heard plotted around the radio.
//!
//! The manual has no chapter for it. These are the rules the code follows and the tests name:
//!
//! - **RADAR-1:** ◀▶ on the APRS heard list (MENU 0 5 1) turn it to the radar and back, as ◀▶ turn the GPS
//!   position page to its satellites (KEY-19): the APRS menu is full, so the radar is a page of the list, not a menu
//!   item. BACK leaves, as from the list; hold MENU opens the list's options.
//! - **RADAR-2:** North is up: the plot never turns with the course. The radio's own position (the GPS fix, else
//!   the phone's or the fixed position, GPS-3) is the centre, with a ring at half the range and one at the range,
//!   the range written beside the outer ring, and N at the top. A station with a position within the range is a mark
//!   at its bearing and distance from the centre (`dist_bearing`, as the list's distances): one due east at half
//!   the range is half way from the centre to the outer ring's right. One farther away is not drawn but counted at
//!   the top ("3 beyond"); one without a position is not drawn either. Across the date line the shorter way round
//!   counts; near a pole nothing breaks (east-west distances there are approximate).
//! - **RADAR-3:** The range is one of ten steps, the outer ring at 100 m, 200 m, 500 m, 1, 2, 5, 10, 20, 50 or
//!   100 km; in Imperial 0.1 to 100 mi and in Nautical 0.1 to 100 nmi in the same steps (0 6 4). * narrows it a
//!   step and # widens it, stopping at either end (a level, UI rule 3; * and # as HF mode's filter, HF-12). Nothing
//!   else changes it: the first time the radar opens after power-on it takes the smallest step that holds at least
//!   half the stations with a position (10 km, 10 mi or 10 nmi when there are none, or no position of its own); it
//!   is kept after that, in RAM only, until the radio is turned off.
//! - **RADAR-4:** One station is selected, the heard list's (one selection for both pages). The knob and ▲▼ step it
//!   through the stations drawn, nearest first, wrapping at both ends (UI rule 3); from a station not drawn the
//!   first step goes to the nearest (▼, clockwise) or the farthest (▲, anticlockwise). Its mark is ringed, with its
//!   callsign beside it inside the plot. The band under the plot gives its callsign, how long ago it was heard, and
//!   its distance and bearing as its station page gives them ("4.2 km · NE 45°"; "· beyond" past the range;
//!   "No position"). OK opens its station page; BACK there comes back to the radar, the same station selected.
//! - **RADAR-5:** A mark's colour says when the station was last heard: within 10 minutes the text colour, within
//!   the hour the secondary one, earlier (or not known) dim. The heard list has no "stale" step of its own; the hour
//!   is the APRS card's "/hr" count (APRS-17.2).
//! - **RADAR-6:** With no position of its own the radio draws no plot and no stations, and says so ("Waiting for a
//!   GPS fix" while the GPS searches, else "No position of your own") and where one comes from: a GPS fix (0 6 1)
//!   or the fixed position (0 6 9).
//! - **RADAR-7:** The page is drawn again only when what it shows changes: the heard list (its version), the clock
//!   minute (ages), the radio's own position by a pixel at the range, the selection, the range or the units.
//! - **RADAR-8:** While the radar is open, GPS Auto (0 6 1) counts it as a GPS screen (GPS-1.5 (b)).
//! - **RADAR-9:** The bench build has no radar ([`BUILT`]): its page says so and draws nothing else.

use super::aprs::{call_key, Aprs};
use super::lists::*;
use super::shared::*;
use super::Cx;
use crate::chan::ChannelStore;
use crate::data::{Data, Pos, Station, AGO_UNKNOWN};
use crate::{App, Screen};
use ferrite_core::msg::GpsState;
use ferrite_ui::assets::*;
use ferrite_ui::gfx::*;
use ferrite_ui::panel::Panel;
use ferrite_ui::text::Buf;
use ferrite_ui::widgets as w;
use ufmt::uwrite;

/// RADAR-9: whether this image has the radar ([`ferrite_core::EXTRAS`]: all but the bench radio's).
pub const BUILT: bool = ferrite_core::EXTRAS;

/// [`Aprs::radar`]'s bits: the radar page is up; it has a position of its own (RADAR-6); a station is selected
/// (OK opens it). The last two are as last drawn, for the hints (UI rule 9).
pub const ON: u8 = 1;
pub const HERE: u8 = 2;
pub const PICK: u8 = 4;

/// The plot's square (x, y, side), under the list's head and over the band.
pub(crate) const PLOT: (i32, i32, i32) = (12, 41, 216);
/// The centre: rings and marks have even sizes, centred on the corner (CX + ½, CY + ½).
pub(crate) const CX: i32 = PLOT.0 + PLOT.2 / 2 - 1;
pub(crate) const CY: i32 = PLOT.1 + PLOT.2 / 2 - 1;
/// The outer ring's radius: the range.
pub(crate) const R: i32 = 100;
/// The range's label: right-aligned at x, on this baseline (UI_12), in the plot's corner outside the ring.
pub(crate) const LABEL: (i32, i32) = (PLOT.0 + PLOT.2 - 2, PLOT.1 + PLOT.2 - 5);
/// The band under the plot: the selected station.
pub(crate) const BAND_Y: i32 = PLOT.1 + PLOT.2;
const BAND_H: i32 = w::HINT_Y - BAND_Y;

/// RADAR-3: the steps, metres in metric; tenths of a mile or a nautical mile otherwise.
const STEPS_M: [u32; 10] = [100, 200, 500, 1_000, 2_000, 5_000, 10_000, 20_000, 50_000, 100_000];
const STEPS_T: [u32; 10] = [1, 2, 5, 10, 20, 50, 100, 200, 500, 1_000];
pub(crate) const STEPS: u8 = 10;
/// RADAR-3: 10 km, 10 mi or 10 nmi.
pub(crate) const DEFAULT: u8 = 6;

/// RADAR-5: heard within this long: the text colour; within [`HOUR_S`]: secondary; else dim.
pub(crate) const FRESH_S: u32 = 10 * 60;
pub(crate) const HOUR_S: u32 = 60 * 60;

/// RADAR-3: step `i`'s range in metres, in 0 6 4's units.
pub(crate) fn range_m(units: u8, i: u8) -> u32 {
    let i = (i.min(STEPS - 1)) as usize;
    match units {
        1 => STEPS_T[i] * 160_934 / 1_000,
        2 => STEPS_T[i] * 1_852 / 10,
        _ => STEPS_M[i],
    }
}

/// RADAR-3: step `i` as the ring's label: "500 m", "20 km", "0.2 mi", "100 nmi".
pub(crate) fn range_text(units: u8, i: u8, b: &mut Buf<12>) {
    let i = (i.min(STEPS - 1)) as usize;
    b.clear();
    let unit = if units == 1 { "mi" } else { "nmi" };
    let _ = match (units, STEPS_M[i], STEPS_T[i]) {
        (1 | 2, _, t) if t < 10 => uwrite!(b, "0.{} {}", t, unit),
        (1 | 2, _, t) => uwrite!(b, "{} {}", t / 10, unit),
        (_, m, _) if m < 1_000 => uwrite!(b, "{} m", m),
        (_, m, _) => uwrite!(b, "{} km", m / 1_000),
    };
}

/// The range step in use (RADAR-3): the one kept, else the default.
pub(crate) fn step_of(app: &App) -> u8 {
    app.radio.radar_range.checked_sub(1).unwrap_or(DEFAULT).min(STEPS - 1)
}

/// RADAR-2: where `p` lands from `own` at `range` metres: its distance and bearing, and its offset from the centre
/// in pixels (x right, y down) when it is within the range.
pub(crate) fn place(own: Pos, p: Pos, range: u32) -> (u32, u16, Option<(i32, i32)>) {
    let (m, deg) = dist_bearing(own, p);
    if m > range || range == 0 {
        return (m, deg, None);
    }
    let d = (m as i64 * R as i64 / range as i64) as i32;
    let round = |v: i32| (v + if v < 0 { -2048 } else { 2048 }) / 4096;
    (m, deg, Some((round(d * sin10(deg as i32 * 10)), round(-d * cos10(deg as i32 * 10)))))
}

/// RADAR-5: a mark's colour by the station's age.
pub(crate) fn age_colour(ago_s: u32) -> u16 {
    match ago_s {
        0..=FRESH_S => TEXT,
        _ if ago_s <= HOUR_S => SUB,
        _ => DIM,
    }
}

/// RADAR-3: the first range: the smallest step holding at least half the stations with a position.
fn first_step(d: &dyn Data, own: Option<Pos>, units: u8) -> u8 {
    let Some(own) = own else { return DEFAULT };
    let mut held = [0u8; STEPS as usize];
    let mut k = 0u16;
    for i in 0..d.stations() {
        let Some(p) = d.station_ram(i).and_then(|s| s.pos) else { continue };
        k += 1;
        let m = dist_bearing(own, p).0;
        if let Some(j) = (0..STEPS).find(|&j| m <= range_m(units, j)) {
            held[j as usize] += 1;
        }
    }
    if k == 0 {
        return DEFAULT;
    }
    let mut n = 0u16;
    for j in 0..STEPS {
        n += held[j as usize] as u16;
        if n * 2 >= k {
            return j;
        }
    }
    STEPS - 1
}

/// RADAR-1, RADAR-3: ◀▶ on the heard list's two pages: to the radar (its range chosen the first time) and back.
pub(crate) fn turn(app: &mut App, d: &dyn Data, a: Aprs) {
    if a.radar == 0 && BUILT && app.radio.radar_range == 0 {
        app.radio.radar_range = first_step(d, d.fix().map(|f| f.pos), app.set.units) + 1;
    }
    app.screen = Screen::Aprs(Aprs { radar: if a.radar == 0 { ON } else { 0 }, ..a });
}

/// RADAR-3: * (`wider` false) or # a step, stopping at the ends.
pub(crate) fn zoom(app: &mut App, wider: bool) {
    if BUILT {
        let i = step_of(app);
        app.radio.radar_range = if wider { (i + 1).min(STEPS - 1) } else { i.saturating_sub(1) } + 1;
    }
}

/// RADAR-4: the selection `dir` steps on from `call` among the stations drawn (nearest first, wrapping): the
/// station's index and key. None with none drawn.
pub(crate) fn step(d: &dyn Data, own: Pos, range: u32, call: u16, dir: i32) -> Option<(u16, u16)> {
    if !BUILT || dir == 0 {
        return None;
    }
    // each drawn station's order: distance, then callsign key, then index (a total order within this look)
    let drawn = |i: u16| -> Option<(u32, u16, u16)> {
        let s = d.station_ram(i)?;
        let m = dist_bearing(own, s.pos?).0;
        (m <= range).then(|| (m, call_key(s.call.as_bytes()), i))
    };
    let n = d.stations();
    let (mut count, mut cur) = (0u32, None);
    for i in 0..n {
        if let Some(k) = drawn(i) {
            count += 1;
            if k.1 == call && cur.is_none() {
                cur = Some(k);
            }
        }
    }
    if count == 0 {
        return None;
    }
    // whole turns come back where they began: only the steps past them count
    let mut left = match cur {
        Some(_) => dir.unsigned_abs() % count,
        None => (dir.unsigned_abs() - 1) % count + 1,
    };
    while left > 0 {
        left -= 1;
        let (mut best, mut wrap) = (None, None);
        for i in 0..n {
            let Some(k) = drawn(i) else { continue };
            let first = |b: Option<(u32, u16, u16)>| b.is_none_or(|b| if dir > 0 { k < b } else { k > b });
            if cur.is_none_or(|c| if dir > 0 { k > c } else { k < c }) && first(best) {
                best = Some(k);
            }
            if first(wrap) {
                wrap = Some(k);
            }
        }
        cur = best.or(wrap);
    }
    cur.map(|(_, key, i)| (i, key))
}

/// The radio's own position on a grid of this range's pixels (RADAR-7): the plot is drawn again when it moves a
/// cell.
fn own_cell(p: Pos, range: u32) -> (i32, i32) {
    let per = (range as i64 * 10_000_000 / 111_195 / R as i64).max(1); // 1e-7 degrees a pixel
    let x = p.lon as i64 * cos10(p.lat / 1_000_000) as i64 / 4096;
    ((x / per) as i32, (p.lat as i64 / per) as i32)
}

/// RADAR-4: the band's lines beside the callsign: the age ("4 min ago"), and where it is ("4.2 km · NE 45°",
/// "· beyond" past the range, "No position").
pub(crate) fn band_text(s: &Station, own: Pos, range: u32, units: u8) -> (Buf<32>, Buf<40>) {
    let mut top = Buf::<32>::new();
    let mut age = Buf::<12>::new();
    age_text(s.ago_s, &mut age);
    top.push(age.as_bytes());
    if s.ago_s != AGO_UNKNOWN {
        top.push(b" ago");
    }
    let mut sub = Buf::<40>::new();
    match s.pos {
        Some(p) => {
            let (m, deg, at) = place(own, p, range);
            let mut d = Buf::<12>::new();
            dist_text(m, units, &mut d);
            let _ = uwrite!(sub, "{} \u{b7} {} {}\u{b0}", Txt(d.as_bytes()), compass_name(deg), deg);
            if at.is_none() {
                sub.push(" \u{b7} beyond".as_bytes());
            }
        }
        None => sub.push(b"No position"),
    }
    (top, sub)
}

/// RADAR-6: what the plot says without a position of its own.
pub(crate) fn no_position_text(gps: GpsState) -> [&'static [u8]; 3] {
    let first: &[u8] = if gps == GpsState::Searching { b"Waiting for a GPS fix" } else { b"No position of your own" };
    [first, b"It needs a GPS fix (0 6 1)", b"or the fixed position (0 6 9)"]
}

/// The radar page (RADAR-2 to RADAR-7). `me` is the screen as followed to its station (APRS-3.1). Never called in
/// the bench build (RADAR-9: [`Aprs`]'s page says so instead), so none of this is in it.
#[inline(never)]
pub(crate) fn draw(app: &mut App, lcd: &mut impl Panel, cx: &Cx<impl ChannelStore>, me: Aprs) {
    let data = cx.store.data();
    let own = data.fix().map(|f| f.pos);
    let (units, i) = (app.set.units, step_of(app));
    let range = range_m(units, i);
    let sel = data.station_ram(me.cur.sel);
    // UI rule 9: OK opens a selected station, * and # need a position of our own; kept for the hints
    let flags = ON | if own.is_some() { HERE } else { 0 } | if sel.is_some() { PICK } else { 0 };
    let flagged = Aprs { radar: flags, ..me };
    if flagged != me && app.screen == Screen::Aprs(me) {
        app.screen = Screen::Aprs(flagged);
    }
    let me = flagged;
    let cell = own.map(|p| own_cell(p, range));
    if !app.gate((me, data.version(), cx.dev.clock_min, cx.dev.gps as u8, cell, units, i)) {
        return;
    }
    let n = data.stations();
    let Some(own) = own else {
        let mut l = Buf::<16>::new();
        let _ = uwrite!(l, "{} heard", n);
        app.list_head(lcd, l.as_bytes(), b"");
        let lines = no_position_text(cx.dev.gps);
        if app.dirty(R_ROW, Mix::new().b(lines[0]).get()) {
            ferrite_ui::canvas::banded(lcd, PLOT.0, PLOT.1, PLOT.2, PLOT.2, BG, |lcd| {
                w::field(lcd, 8, 224, 112, 129, 125, lines[0], const { &w::st(&UI_12B, SUB, BG, Align::Center) });
                w::field(lcd, 8, 224, 134, 151, 147, lines[1], const { &w::st(&UI_12, DIM, BG, Align::Center) });
                w::field(lcd, 8, 224, 153, 170, 166, lines[2], const { &w::st(&UI_12, DIM, BG, Align::Center) });
            });
        }
        if app.dirty(R_HELP, 1) {
            lcd.fill(0, BAND_Y, 240, BAND_H, BG);
        }
        return;
    };
    // the head: how many drawn, how many past the range
    let (mut inside, mut beyond) = (0u16, 0u16);
    for k in 0..n {
        if let Some(p) = data.station_ram(k).and_then(|s| s.pos) {
            match place(own, p, range).2 {
                Some(_) => inside += 1,
                None => beyond += 1,
            }
        }
    }
    let (mut l, mut r) = (Buf::<16>::new(), Buf::<16>::new());
    let _ = uwrite!(l, "{} in range", inside);
    if beyond > 0 {
        let _ = uwrite!(r, "{} beyond", beyond);
    }
    app.list_head(lcd, l.as_bytes(), r.as_bytes());
    if app.dirty(R_ROW, Mix::new().n(data.version()).h(&cx.dev.clock_min).h(&cell).n(i as u32).n(units as u32).n(me.cur.sel as u32).n(me.call as u32).get()) {
        let mut label = Buf::<12>::new();
        range_text(units, i, &mut label);
        ferrite_ui::canvas::banded(lcd, PLOT.0, PLOT.1, PLOT.2, PLOT.2, BG, |lcd| plot(lcd, data, own, range, me.cur.sel, label.as_bytes()));
    }
    // the band: the selected station
    let (call, top, sub) = match sel {
        Some(s) => {
            let (top, sub) = band_text(&s, own, range, units);
            (s.call, top, sub)
        }
        None => (Buf::new(), Buf::new(), Buf::from(&b"No stations heard yet"[..])),
    };
    if app.dirty(R_HELP, Mix::new().b(call.as_bytes()).b(top.as_bytes()).b(sub.as_bytes()).get()) {
        ferrite_ui::canvas::banded(lcd, 0, BAND_Y, 240, BAND_H, BG, |lcd| {
            lcd.fill(0, BAND_Y, 240, 1, LINE);
            let tw = text4_width(top.as_bytes(), &UI_12);
            lcd.text4(8, BAND_Y + 21, w::fit(call.as_bytes(), &UI_15B, 224 - tw - 8), &UI_15B, TEXT, BG);
            lcd.text4(232 - tw, BAND_Y + 21, top.as_bytes(), &UI_12, SUB, BG);
            // with no station: the note alone, on the first line
            let y = if call.is_empty() { BAND_Y + 21 } else { BAND_Y + 37 };
            lcd.text4(8, y, w::fit(sub.as_bytes(), &UI_12, 224), &UI_12, SUB, BG);
        });
    }
}

/// The plot (RADAR-2, RADAR-4, RADAR-5): rings, N, the range, the radio, the stations within the range, the
/// selected one ringed and named. Nothing leaves the square (UI rule 8): marks reach R + 5 from the centre at most,
/// the range's label sits outside R + 6, and the name is kept inside.
fn plot(lcd: &mut ferrite_ui::canvas::Band, d: &dyn Data, own: Pos, range: u32, sel: u16, label: &[u8]) {
    for r in [R / 2, R] {
        lcd.frame_r(CX - r, CY - r, 2 * r + 2, 2 * r + 2, r, LINE);
    }
    lcd.text4(CX + 1 - text4_width(b"N", &UI_12) / 2, CY - R + 16, b"N", &UI_12, SUB, BG);
    lcd.text4(LABEL.0 - text4_width(label, &UI_12), LABEL.1, label, &UI_12, SUB, BG);
    // the radio: a cross
    lcd.fill(CX - 3, CY, 8, 2, TEXT);
    lcd.fill(CX, CY - 3, 2, 8, TEXT);
    let mut picked = None;
    for i in 0..d.stations() {
        let Some(s) = d.station_ram(i) else { continue };
        let Some((x, y)) = s.pos.and_then(|p| place(own, p, range).2) else { continue };
        let (x, y) = (CX + x, CY + y);
        if i == sel {
            picked = Some((x, y, s.call));
        } else {
            lcd.fill_r(x - 1, y - 1, 4, 4, 1, age_colour(s.ago_s));
        }
    }
    if let Some((x, y, call)) = picked {
        lcd.frame_r(x - 4, y - 4, 10, 10, 4, BLUE);
        lcd.fill_r(x - 1, y - 1, 4, 4, 1, BLUE);
        let (lx, base) = name_at(x, y, call.as_bytes());
        lcd.text4(lx, base, call.as_bytes(), &UI_12, TEXT, BG);
    }
}

/// RADAR-4: where the selected station's name goes beside its mark at (x, y): right of it, or left where that
/// would leave the plot or cover the range's label; its line box kept inside the plot. (pen x, baseline)
pub(crate) fn name_at(x: i32, y: i32, call: &[u8]) -> (i32, i32) {
    let tw = text4_width(call, &UI_12);
    let base = (y + 5).clamp(PLOT.1 + UI_12.ascent as i32, PLOT.1 + PLOT.2 - (UI_12.line_h - UI_12.ascent) as i32);
    let top = base - UI_12.ascent as i32;
    let right = x + 7;
    let lw = text4_width(b"100 nmi", &UI_12);
    let over_label = right + tw > LABEL.0 - lw && top + UI_12.line_h as i32 > LABEL.1 - UI_12.ascent as i32;
    let lx = if right + tw > PLOT.0 + PLOT.2 || over_label { x - 6 - tw } else { right };
    (lx.max(PLOT.0), base)
}

#[cfg(test)]
#[path = "radar_tests.rs"]
mod tests;
