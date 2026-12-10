//! RADAR-1 to RADAR-9 on the sample records (around Ottawa: the radio on Parliament Hill, ten stations with a
//! position from 1.8 to 63 km away and one without).

use super::*;
use crate::data::{Station, Sym};
use crate::screens::cov::T;
use crate::screens::nav::Dest;
use ferrite_core::keys::Key;
use std::string::String;
use std::vec::Vec;

/// The callsign selected on the APRS screen.
fn picked(t: &T) -> String {
    match t.screen() {
        Screen::Aprs(a) => t.s.station(a.cur.sel).map(|s| String::from_utf8_lossy(s.call.as_bytes()).into_owned()).unwrap_or_default(),
        s => panic!("not the APRS screen: {}", s.name()),
    }
}

fn hints(t: &T) -> Vec<(&'static str, &'static str)> {
    t.screen().hints(&t.app).as_slice().to_vec()
}

/// The heard list, then ▶ to the radar.
fn radar() -> T {
    let mut t = T::new();
    t.open(Dest::AprsHeard);
    t.tap(Key::Right);
    t
}

fn pos(lat: f64, lon: f64) -> Pos {
    Pos { lat: (lat * 1e7) as i32, lon: (lon * 1e7) as i32 }
}

/// RADAR-1: ◀▶ turn the heard list to the radar and back; BACK leaves from either.
#[test]
fn radar_1_arrows_turn_the_list_to_the_radar_and_back() {
    let mut t = T::new();
    t.open(Dest::AprsHeard);
    assert!(hints(&t).contains(&(ARROWS_LR, "Radar")), "the list names its other page: {:?}", hints(&t));
    t.tap(Key::Right);
    assert_eq!(t.name(), "APRS radar");
    t.tap(Key::Left);
    assert_eq!(t.name(), "APRS heard");
    t.tap(Key::Left);
    assert_eq!(t.name(), "APRS radar", "either arrow");
    t.tap(Key::Exit);
    assert!(!matches!(t.screen(), Screen::Aprs(_)), "BACK leaves: {}", t.name());
}

/// RADAR-2: a station due east at half the range is half way to the right of the outer ring; north, south and
/// west likewise.
#[test]
fn radar_2_due_east_at_half_the_range_lands_half_way() {
    let own = pos(45.0, -75.0);
    // 5 km east and west at 45 degrees: 5000 / (111 195 cos 45) degrees of longitude
    let dlon = 5000.0 / (111_195.0 * core::f64::consts::FRAC_1_SQRT_2);
    let dlat = 5000.0 / 111_195.0;
    for (p, want) in [(pos(45.0, -75.0 + dlon), (R / 2, 0)), (pos(45.0, -75.0 - dlon), (-R / 2, 0)), (pos(45.0 + dlat, -75.0), (0, -R / 2)), (pos(45.0 - dlat, -75.0), (0, R / 2))] {
        let (m, _, at) = place(own, p, 10_000);
        let (x, y) = at.expect("within the range");
        assert!((x - want.0).abs() <= 1 && (y - want.1).abs() <= 1, "{m} m lands at {x},{y}, not {want:?}");
    }
    let (_, _, at) = place(own, pos(45.0, -75.0 + 2.0 * dlon), 10_000);
    assert!(at.is_some_and(|(x, y)| (x - R).abs() <= 1 && y.abs() <= 1), "at the range: on the ring: {at:?}");
}

/// RADAR-2: one past the range is counted at the top, not drawn; one without a position is neither.
#[test]
fn radar_2_beyond_is_counted_not_drawn() {
    let own = pos(45.0, -75.0);
    assert_eq!(place(own, pos(45.0, -74.8), 10_000).2, None, "16 km east is past 10 km");
    let mut t = radar();
    // 10 km: ZZB 1.8, TCJ 2.9, KPW 4.2, JLH 6.5 and MAR 9.4 km in; RTX, OBW, RSB, GPA, TOS out; XK has no position
    t.shows("5 in range");
    t.shows("5 beyond");
    t.tap(Key::Star);
    t.tap(Key::Star);
    t.shows("1 in range"); // 2 km: ZZB alone (TCJ is 2.9 km)
    t.shows("9 beyond");
}

/// RADAR-2: across the date line the shorter way counts; at and near the poles nothing overflows or blows up.
#[test]
fn radar_2_date_line_and_poles() {
    // 0.02 degrees of longitude at the equator, across 180: 2.2 km east (and back west)
    let (m, deg) = dist_bearing(pos(0.0, 179.99), pos(0.0, -179.99));
    assert!((2_200..2_250).contains(&m) && deg == 90, "{m} m {deg}");
    let (m, deg) = dist_bearing(pos(0.0, -179.99), pos(0.0, 179.99));
    assert!((2_200..2_250).contains(&m) && deg == 270, "{m} m {deg}");
    let at = place(pos(0.0, 179.99), pos(0.0, -179.99), 5_000).2;
    assert!(at.is_some_and(|(x, y)| (x - 44).abs() <= 1 && y == 0), "{at:?}");
    // near the north pole: 556 m due south lands south
    let (m, deg) = dist_bearing(pos(89.999, 0.0), pos(89.994, 0.0));
    assert!((550..562).contains(&m) && deg == 180, "{m} m {deg}");
    // from the pole itself, 556 m away at any longitude: within a kilometre, not tens (a tenth of a degree's cosine)
    for lon in [-180.0, -90.0, 45.0, 90.0, 179.0] {
        let (m, _) = dist_bearing(pos(90.0, 0.0), pos(89.995, lon));
        assert!((550..1_000).contains(&m), "at {lon}: {m} m");
        let (m, _) = dist_bearing(pos(-90.0, 0.0), pos(-89.995, lon));
        assert!((550..1_000).contains(&m), "south, at {lon}: {m} m");
    }
    // every corner of the globe against every other: no overflow, a distance at most half way round
    let corners = [-90.0, 0.0, 90.0].iter().flat_map(|&a| [-180.0, 0.0, 179.9999999].map(move |o| pos(a, o)));
    for a in corners.clone() {
        for b in corners.clone() {
            let (m, deg, at) = place(a, b, 100_000);
            assert!(m < 29_000_000 && deg < 360, "{a:?} {b:?}: {m} {deg}"); // flat earth's longest: 180 by 180 degrees
            assert!(at.is_none_or(|(x, y)| x.abs() <= R && y.abs() <= R));
        }
    }
}

/// RADAR-3: ten steps in each unit system, 100 m to 100 km, 0.1 to 100 mi or nmi.
#[test]
fn radar_3_steps_in_each_unit_system() {
    let text = |u: u8| (0..STEPS).map(|i| {
        let mut b = Buf::<12>::new();
        range_text(u, i, &mut b);
        String::from_utf8_lossy(b.as_bytes()).into_owned()
    }).collect::<Vec<_>>();
    assert_eq!(text(0), ["100 m", "200 m", "500 m", "1 km", "2 km", "5 km", "10 km", "20 km", "50 km", "100 km"]);
    assert_eq!(text(1), ["0.1 mi", "0.2 mi", "0.5 mi", "1 mi", "2 mi", "5 mi", "10 mi", "20 mi", "50 mi", "100 mi"]);
    assert_eq!(text(2), ["0.1 nmi", "0.2 nmi", "0.5 nmi", "1 nmi", "2 nmi", "5 nmi", "10 nmi", "20 nmi", "50 nmi", "100 nmi"]);
    assert_eq!((range_m(0, 0), range_m(0, 9)), (100, 100_000));
    assert_eq!((range_m(1, 3), range_m(1, 9)), (1_609, 160_934));
    assert_eq!((range_m(2, 3), range_m(2, 9)), (1_852, 185_200));
    for u in 0..3 {
        assert!((1..STEPS).all(|i| range_m(u, i) > range_m(u, i - 1)), "units {u}: rising");
    }
}

/// RADAR-3: the first opening takes the step holding half the stations; * and # step it, stopping at the ends;
/// it is kept when the radar closes and opens again, and through a change of units.
#[test]
fn radar_3_range_kept_and_stepped_by_star_and_hash() {
    let mut t = radar();
    assert_eq!(step_of(&t.app), 6, "10 km holds 5 of the 10 stations with a position");
    for _ in 0..12 {
        t.tap(Key::Star);
    }
    assert_eq!(step_of(&t.app), 0, "* stops at 100 m");
    t.shows("100 m");
    for _ in 0..12 {
        t.tap(Key::Hash);
    }
    assert_eq!(step_of(&t.app), STEPS - 1, "# stops at 100 km");
    t.shows("100 km");
    t.tap(Key::Star);
    t.tap(Key::Exit);
    t.open(Dest::AprsHeard);
    t.tap(Key::Right);
    assert_eq!(step_of(&t.app), 8, "kept, not chosen again");
    t.shows("50 km");
    t.app.set.units = 1;
    t.draw();
    t.shows("50 mi");
    t.hides("50 km");
}

/// RADAR-4: the knob and ▲▼ step through the stations drawn, nearest first, wrapping; from one not drawn the first
/// step goes to the nearest or the farthest.
#[test]
fn radar_4_selection_nearest_first_and_wrapping() {
    let mut t = radar();
    assert_eq!(picked(&t), "VE3KPW-9", "the list's selection");
    let mut seen = Vec::new();
    for _ in 0..5 {
        t.tap(Key::Down);
        seen.push(picked(&t));
    }
    assert_eq!(seen, ["VE3JLH", "VA3MAR", "VA3ZZB-7", "VA3TCJ", "VE3KPW-9"], "nearest first, round past the farthest");
    t.tap(Key::Up);
    t.tap(Key::Up);
    t.tap(Key::Up);
    assert_eq!(picked(&t), "VA3MAR", "back round past the nearest");
    t.knob(5);
    assert_eq!(picked(&t), "VA3MAR", "a whole turn");
    t.knob(2);
    assert_eq!(picked(&t), "VA3TCJ");
    // a station not drawn (no position): ▼ the nearest, ▲ the farthest
    for (k, want) in [(Key::Down, "VA3ZZB-7"), (Key::Up, "VA3MAR")] {
        t.tap(Key::Left);
        while picked(&t) != "VE3XK-9" {
            t.tap(Key::Down);
        }
        t.tap(Key::Right);
        t.shows("No position");
        t.tap(k);
        assert_eq!(picked(&t), want, "{k:?}");
    }
}

/// RADAR-4: OK opens the selected station's page; BACK comes back to the radar, the same station selected.
#[test]
fn radar_4_station_page_and_back() {
    let mut t = radar();
    t.tap(Key::Down);
    assert_eq!(picked(&t), "VE3JLH");
    t.shows("VE3JLH");
    t.shows("6.5 km \u{b7} NE 40\u{b0}");
    t.tap(Key::Menu);
    assert_eq!(t.name(), "APRS station");
    assert_eq!(picked(&t), "VE3JLH");
    t.tap(Key::Exit);
    assert_eq!(t.name(), "APRS radar");
    assert_eq!(picked(&t), "VE3JLH");
    assert!(hints(&t).contains(&("OK", "Open")));
}

/// RADAR-4: the band's and the plot's labels fit at the longest callsign and the largest distance, in each unit;
/// the selected name stays in the plot and off the range's label, which stays outside the marks.
#[test]
fn radar_4_labels_fit() {
    let own = pos(45.0, -75.0);
    let base = crate::sample::Sample::new().station(0).unwrap();
    let s = Station { call: Buf::from(&b"VE3ABC-15"[..]), sym: Sym::Truck, pos: Some(pos(-44.9, 105.0)), ago_s: 9 * 3600 + 59 * 60, ..base };
    for units in 0..3 {
        let (top, sub) = band_text(&s, own, range_m(units, STEPS - 1), units);
        assert!(sub.as_bytes().ends_with(" \u{b7} beyond".as_bytes()), "{:?}", sub.as_bytes());
        let tw = text4_width(top.as_bytes(), &UI_12);
        assert!(text4_width(s.call.as_bytes(), &UI_15B) <= 224 - tw - 8, "the callsign beside {:?}", top.as_bytes());
        assert!(text4_width(sub.as_bytes(), &UI_12) <= 224, "{:?}", sub.as_bytes());
        for i in 0..STEPS {
            let mut b = Buf::<12>::new();
            range_text(units, i, &mut b);
            let x0 = LABEL.0 - text4_width(b.as_bytes(), &UI_12);
            let y0 = LABEL.1 - UI_12.ascent as i32;
            let (dx, dy) = ((x0 - CX) as i64 * 2 - 1, (y0 - CY) as i64 * 2 - 1);
            assert!(dx * dx + dy * dy > ((R + 6) as i64 * 2).pow(2), "{:?} reaches into the marks", b.as_bytes());
            assert!(x0 >= PLOT.0 && y0 + UI_12.line_h as i32 <= PLOT.1 + PLOT.2, "{:?} in the plot", b.as_bytes());
        }
    }
    for line in no_position_text(GpsState::Searching).iter().chain(&no_position_text(GpsState::Off)) {
        assert!(text4_width(line, &UI_12B) <= 224, "{line:?}");
    }
    // the name beside a mark anywhere within the range: inside the plot, never over the range's label
    let label_x = LABEL.0 - text4_width(b"100 nmi", &UI_12);
    for deg in (0..360).step_by(5) {
        for d in [0, R / 3, R * 2 / 3, R] {
            let (x, y) = (CX + d * sin10(deg * 10) / 4096, CY - d * cos10(deg * 10) / 4096);
            let (lx, base) = name_at(x, y, b"VE3ABC-15");
            let (top, w) = (base - UI_12.ascent as i32, text4_width(b"VE3ABC-15", &UI_12));
            assert!(lx >= PLOT.0 && lx + w <= PLOT.0 + PLOT.2 && top >= PLOT.1 && top + UI_12.line_h as i32 <= PLOT.1 + PLOT.2, "{deg} {d}: {lx},{base}");
            let over = lx < LABEL.0 && lx + w > label_x && top < LABEL.1 + 4 && top + UI_12.line_h as i32 > LABEL.1 - UI_12.ascent as i32;
            assert!(!over, "{deg} {d}: over the range's label");
        }
    }
}

/// RADAR-5: the marks' colours by age.
#[test]
fn radar_5_age_colours() {
    assert_eq!([0, 600, 601, 3600, 3601, 86_400, AGO_UNKNOWN].map(age_colour), [TEXT, TEXT, SUB, SUB, DIM, DIM, DIM]);
}

/// RADAR-6: no position of its own: it says so and where to set one, and draws no station.
#[test]
fn radar_6_no_position() {
    let mut t = T::new();
    t.s.fix.set(None);
    t.open(Dest::AprsHeard);
    t.tap(Key::Right);
    t.shows("No position of your own");
    t.shows("GPS fix (0 6 1)");
    t.shows("fixed position (0 6 9)");
    t.hides("VE3KPW-9");
    t.hides("in range");
    assert_eq!(hints(&t), [(ARROWS_LR, "List"), ("BACK", "Back")]);
    t.dev.gps = GpsState::Searching;
    t.draw();
    t.shows("Waiting for a GPS fix");
    // a position comes: the plot
    t.s.fix.set(crate::sample::Sample::sample_fix());
    t.draw();
    t.hides("Waiting for a GPS fix");
    t.shows("in range");
    assert!(hints(&t).contains(&("*/#", "Range")));
}

/// RADAR-7: drawn again only when what it shows changes, with no blank-then-draw (DISP-25).
#[test]
fn radar_7_redraws_only_on_change() {
    let mut t = radar();
    let below = |t: &T| (PLOT.1 * 240..w::HINT_Y * 240).filter(|&i| t.fb.writes[i as usize] > 0).count();
    let again = |t: &mut T| {
        t.fb.writes.fill(0);
        t.draw();
        below(t)
    };
    assert_eq!(again(&mut t), 0, "nothing changed");
    // the radio moves 20 m at 10 km (a pixel is 100 m): the same
    let f = t.s.fix.get().unwrap();
    t.s.fix.set(Some(crate::data::Fix { pos: Pos { lat: f.pos.lat + 1_800, ..f.pos }, ..f }));
    assert_eq!(again(&mut t), 0, "less than a pixel");
    t.s.fix.set(Some(crate::data::Fix { pos: Pos { lat: f.pos.lat + 18_000, ..f.pos }, ..f }));
    assert!(again(&mut t) > 0, "two pixels");
    assert_eq!(again(&mut t), 0);
    t.fb.begin_pass();
    t.tap(Key::Down);
    let r = t.fb.end_pass(true);
    assert!(r.writes > 0 && r.flicker == 0, "the selection moves without a flicker: {r:?}");
    t.dev.clock_min = Some(14 * 60 + 33);
    assert!(again(&mut t) > 0, "a minute on: the ages");
}

/// RADAR-8: open, the radar is a GPS screen for Auto.
#[test]
fn radar_8_counts_as_a_gps_screen() {
    let mut t = T::new();
    t.open(Dest::AprsHeard);
    assert!(!crate::gpsdata::needs(&t.app, false, false).screen, "the list isn't");
    t.tap(Key::Right);
    assert!(crate::gpsdata::needs(&t.app, false, false).screen);
    t.tap(Key::Menu);
    assert!(!crate::gpsdata::needs(&t.app, false, false).screen, "the station page isn't");
}

/// RADAR-9: the radar is in every image but the bench radio's; there its page says so and nothing else. (The host
/// tests build with the extras; `cargo test -p ferrite-app --features ferrite-core/lean radar_9` takes the other
/// branch.)
#[test]
fn radar_9_bench_build_says_so() {
    assert_eq!(BUILT, ferrite_core::EXTRAS);
    let mut t = radar();
    if BUILT {
        t.shows("in range");
    } else {
        t.shows("Not in the bench build");
        t.hides("in range");
        t.tap(Key::Hash);
        t.tap(Key::Down);
        assert_eq!(t.app.radio.radar_range, 0, "nothing chosen");
        assert_eq!(hints(&t), [(ARROWS_LR, "List"), ("BACK", "Back")]);
    }
}
