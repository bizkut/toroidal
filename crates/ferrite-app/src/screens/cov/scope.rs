//! The band scope (chapter 21): listening and its hints, the trigger (listen and log), the waterfall, the
//! trigger line, and the labels.

use super::*;
use crate::screens::scope::{self, Scope};
use ferrite_core::msg::{ModeLive, SCOPE_BARS};
use ferrite_ui::text::Buf;

fn open() -> T {
    let mut t = T::ready();
    t.open(Dest::BandScope);
    assert_eq!(t.name(), "Scope");
    t
}

fn sc(t: &T) -> Scope {
    match t.screen() {
        Screen::Scope(s) => s,
        s => panic!("not the scope: {}", s.name()),
    }
}

/// A sweep: noise at 40 with a peak of `peak` on bar `at`, sweep number `sweeps`.
fn sweep(t: &mut T, at: usize, peak: u8, sweeps: u8, open: bool) {
    sweep_trig(t, at, peak, sweeps, open, false, 0);
}

/// [`sweep`] with the Radio task's trigger report (SCOPE-10): on one frequency (`listen`), and its signals so far
/// (`trig`), the last on bar `at`.
fn sweep_trig(t: &mut T, at: usize, peak: u8, sweeps: u8, open: bool, listen: bool, trig: u8) {
    let n = scope::bars_n(&t.app);
    let mut bars = [0u8; SCOPE_BARS];
    bars[..n].fill(40);
    bars[at] = peak;
    let c = t.app.radio.centre;
    t.live.mode = ModeLive::Scope { centre: c, bars, n: n as u8, sweeps, listen, open, trig, at: at as u8 };
    t.wait(100);
}

/// SCOPE-3, SCOPE-12: SIDE1 listens at the marker, SIDE2 at the strongest, each with its own hints; the box
/// says Listen and whether a signal is there; SIDE again, BACK, # or the knob go back to sweeping.
#[test]
fn listening() {
    let mut t = open();
    assert_eq!(t.screen().mockup(), Some("Scope.png"));
    sweep(&mut t, 5, 90, 1, false);
    t.tap(Key::Side(1));
    assert_eq!(sc(&t).listen, 1);
    t.reads("hints \"PTT\" \"Talk\" \"SIDE1\" \"Stop\" \"OK\" \"Go\"");
    t.shows("Listen");
    t.shows("Quiet  \u{b7} PTT talks here");
    sweep(&mut t, 5, 90, 2, true);
    t.shows("Signal \u{b7} PTT talks here");
    t.tap(Key::Hash); // centre on the strongest: listening stops
    assert_eq!(sc(&t).listen, 0);
    sweep(&mut t, 5, 90, 3, false);
    t.tap(Key::Side(2));
    assert_eq!(sc(&t).listen, 2);
    t.reads("hints \"PTT\" \"Talk\" \"SIDE2\" \"Stop\" \"OK\" \"Go\"");
    t.knob(1);
    assert_eq!(sc(&t).listen, 0, "the knob moves the centre and sweeps");
    t.tap(Key::Side(1));
    t.tap(Key::Exit);
    assert_eq!(sc(&t).listen, 0, "BACK stops listening first");
    assert_eq!(t.name(), "Scope");
}

/// SCOPE-3: a centre typed while listening stops the listening and sweeps there.
#[test]
fn recentre_while_listening() {
    let mut t = open();
    sweep(&mut t, 5, 90, 1, false);
    t.tap(Key::Side(1));
    t.cmds();
    let cur = sc(&t);
    let s = scope::recentre(&mut t.app, cur, ferrite_core::freq::mhz(146));
    assert!(matches!(s, Screen::Scope(x) if x.listen == 0));
    assert!(t.cmds().iter().any(|c| matches!(c, RadioCmd::ScopeListen { freq: 0, .. })), "listening off");
}

/// SCOPE-10 (this build's change): the trigger set to listen: the Radio task found a signal over the line and
/// listens there (its report says so): the screen shows the listen on that bar (BACK in the hints), held while the
/// Radio task holds it, open or not, and sweeping again once it sweeps on. (Was: three sweeps with the strongest bar
/// over the line, then until its squelch closed; that timing is the Radio task's now, `ferrite_core::scopetrig`.)
#[test]
fn scope_10_trigger_listens() {
    let mut t = open();
    t.app.set.scope_trig = 1;
    t.hold(Key::Digit(2)); // the trigger line low
    sweep_trig(&mut t, 7, 120, 1, false, false, 0);
    assert_eq!(sc(&t).listen, 0);
    sweep_trig(&mut t, 7, 120, 1, false, true, 1);
    assert_eq!((sc(&t).listen, sc(&t).at), (3, 7), "{:?}", sc(&t));
    t.reads("hints \"PTT\" \"Talk\" \"BACK\" \"Stop\" \"OK\" \"Go\"");
    t.shows("60 bars \u{b7} 25k \u{b7} 10.0 ms \u{b7} Mon"); // the trigger named in the info line, all of it shown
    t.hides("Monitor");
    assert!(t.px(50, 162, ferrite_ui::gfx::RED) > 0, "the trigger line red");
    sweep_trig(&mut t, 7, 120, 1, true, true, 1);
    t.shows("Signal \u{b7} PTT talks here");
    sweep_trig(&mut t, 7, 120, 1, false, true, 1);
    assert_eq!(sc(&t).listen, 3, "the squelch closing doesn't end it: the level's hold does");
    sweep_trig(&mut t, 7, 120, 2, false, false, 1);
    assert_eq!(sc(&t).listen, 0, "the Radio task swept on: sweeping again");
}

/// SCOPE-10: the trigger set to log says so in a toast, once for each signal the Radio task finds (not once a
/// sweep), and the sweep goes on.
#[test]
fn scope_10_trigger_logs_once_per_signal() {
    let mut t = open();
    t.app.set.scope_trig = 2;
    t.hold(Key::Digit(2));
    sweep_trig(&mut t, 7, 120, 1, false, false, 3);
    assert_eq!(t.toast(), "", "signals found before the screen opened aren't news");
    sweep_trig(&mut t, 7, 120, 2, false, false, 4);
    let f = scope::bar_freq(t.app.radio.centre, scope::step_of(&t.app), scope::bars_n(&t.app), 7);
    assert_eq!(t.toast(), std::format!("Over the line / {}", String::from_utf8_lossy(ferrite_ui::widgets::freq3(f).as_bytes())));
    assert_eq!(sc(&t).listen, 0);
    t.wait(3_500);
    for k in 3..8 {
        sweep_trig(&mut t, 7, 120, k, false, false, 4);
    }
    assert_eq!(t.toast(), "", "the same signal, sweep after sweep: no more");
    sweep_trig(&mut t, 7, 120, 9, false, false, 5);
    assert!(t.toast().starts_with("Over the line / "), "the next signal: {}", t.toast());
}

/// SCOPE-6, SCOPE-6.2: on out of the box; each sweep paints one 3 px row of the levels' colours in the band
/// under the graph's labels (y 144 to 222), the row after it dark; after the band's 26 rows it starts at the top.
#[test]
fn waterfall_rows() {
    let mut t = open();
    assert!(t.app.set.scope_wf, "on by default (decision 533)");
    let band = |t: &T, c: u16| t.px(144, 222, c);
    sweep(&mut t, 3, 200, 1, false);
    let bw = 240 / scope::bars_n(&t.app);
    assert_eq!(band(&t, scope::heat(200)), bw * 3, "one row's peak: one bar wide, 3 px high");
    assert!(band(&t, scope::heat(40)) > 0, "the noise's colour");
    // Row k of the band holds sweep k (mod 26); the one after the newest is background.
    let row_has = |t: &T, k: i32, c: u16| t.px(144 + 3 * k, 147 + 3 * k, c);
    assert_eq!(row_has(&t, 1, scope::heat(200)), bw * 3, "sweep 1 in row 1");
    for k in 2..=27u8 {
        sweep(&mut t, k as usize, 200, k, false);
    }
    assert_eq!(row_has(&t, 1, scope::heat(200)), bw * 3, "sweep 27 wrapped to row 1");
    assert_eq!(row_has(&t, 2, ferrite_ui::gfx::BG), 240 * 3, "the next row's place dark");
    assert_eq!(row_has(&t, 25, scope::heat(200)), bw * 3, "sweep 25 still in the last row");
    let colours: std::collections::BTreeSet<u16> = (0..=255u8).step_by(8).map(scope::heat).collect();
    assert!(colours.len() >= 5, "dark blue through teal and green to amber: {colours:?}");
}

/// SCOPE-6.1: the waterfall on draws the graph 72 px high (base at y 122, labels under it); off, the graph is
/// the full 112 px (base 162) with nothing under its labels. Turning it either way with the scope up redraws
/// the area once: no line, bar or row is left where the other layout had it.
#[test]
fn waterfall_layout() {
    use ferrite_ui::gfx::{BG, LINE};
    let mut t = open();
    let base_line = |t: &T, y: i32| t.px(y, y + 1, LINE) == 240;
    let tallest = |t: &T| (50..170).find(|&y| t.px(y, y + 1, ferrite_ui::gfx::AMBER) > 0);
    // the marker's bar at the centre, as strong as the graph goes
    let mid = scope::bars_n(&t.app) / 2;
    sweep(&mut t, mid, 255, 1, false);
    assert!(base_line(&t, 122) && !base_line(&t, 162), "on: the base at 122");
    assert_eq!(tallest(&t), Some(122 - 72), "on: a full bar is 72 px");
    assert!(t.px(144, 222, scope::heat(40)) > 0, "on: a row in the band");
    for (wf, sweeps) in [(false, 2u8), (true, 3)] {
        t.app.set.scope_wf = wf;
        sweep(&mut t, mid, 255, sweeps, false);
        let base = scope::graph_base(wf);
        let other = scope::graph_base(!wf);
        assert!(base_line(&t, base) && !base_line(&t, other), "{wf}: its base line, not the other's");
        assert_eq!(tallest(&t), Some(50), "{wf}: a full bar reaches the graph's top");
        if wf {
            assert!(t.px(144, 222, scope::heat(255)) > 0, "on again: the row at once");
            assert_eq!(t.px(162, 163, LINE), 0, "no line left from the taller graph");
        } else {
            assert_eq!(t.px(182, 224, BG), 240 * 42, "off: nothing under the labels");
        }
    }
}

/// SCOPE-6.1, SCOPE-10: heights count on the full graph whichever way it is drawn: the same bar is over the
/// same trigger line (red) in both layouts, only drawn shorter with the waterfall on.
#[test]
fn trigger_level_same_either_way() {
    assert_eq!(scope::drawn_h(112, 112), 112);
    assert_eq!(scope::drawn_h(112, 72), 72);
    assert_eq!(scope::drawn_h(1, 72), 1, "a bar that shows keeps a pixel");
    assert_eq!(scope::drawn_h(0, 72), 0);
    for wf in [false, true] {
        let mut t = open();
        t.app.set.scope_wf = wf;
        t.app.set.scope_line = 5;
        let h = scope::line_h(5);
        // bars 2 px a dB over the floor of 40: one a dB under the line, one on it
        for (k, (peak, red)) in [(40 + (h / 2) as u8 - 1, false), (40 + (h / 2) as u8, true)].into_iter().enumerate() {
            sweep(&mut t, 7, peak, k as u8 + 1, false);
            // the dashed line is one red row; a red bar is many
            let bar_red = (50..scope::graph_base(wf)).filter(|&y| t.px(y, y + 1, ferrite_ui::gfx::RED) > 0).count();
            assert_eq!(bar_red > 1, red, "{wf}: peak {peak} against the line at {h}");
        }
    }
}

/// SCOPE-2: the step label, short: hundreds of kHz in M, fractions kept.
#[test]
fn step_labels() {
    let mut b = Buf::<40>::new();
    for (f, want) in [(140_000u32, "1.4M"), (100_000, "1M"), (1_250, "12.5k"), (80_000, "800k"), (125, "1.25k")] {
        b.clear();
        scope::khz(f, &mut b);
        assert_eq!(b.as_bytes(), want.as_bytes(), "{f}");
    }
}
