//! The band scope's trigger line (SCOPE-10): which point of a sweep is over the line, its confirmation, and the
//! hold while the scope listens there. The Radio task's sweep runs it point by point (`tasks/radio/scope.rs`), so a
//! signal is caught as the sweep passes it; the simulators' fake radio runs the same on its made-up levels. The
//! screen only draws the line and reacts to what this reports (`ferrite_app::screens::scope`).
//!
//! **SCOPE-10 (this build's change: Ferrite listened after three sweeps in a row with the strongest bar over the
//! line, about 7 s at 240 bars, so a short transmission was missed):** a long-pressed digit sets a line 1 (low) to 9
//! (high) above the sweep's noise floor, 0 clears it; MENU 0 3 1 4 sets what happens when a signal goes over it:
//! Off, Monitor or Log.
//!
//! - **Confirmed at once:** a point of the sweep read over the line is read twice more where it is, a dwell apart
//!   ([`CONFIRM_READS`]), before the sweep moves on; over the line all three times, it is a signal. Any point
//!   counts, the first found in sweep order, not only the strongest. One reading over the line is not enough (a
//!   spike). A signal already found is not found again while it stays: a point that was within the hold's margin
//!   last sweep ([`hold_level`]), or next to a point over the line just before it this sweep (a wide signal over
//!   several points), is the same signal.
//! - **Monitor** listens there at once with the scope's mode (the squelch decides the audio, as any listen), the
//!   bar shown as listened to and BACK in the hints. The level is read again every tick while it listens: the
//!   listen holds while the level stays above the line less [`HYST_DB`] (less half the line's height for the
//!   lowest lines, so the hold always stays above the floor), and the sweep goes on [`HOLD_MS`] after the level
//!   last held, from the point after it. The squelch is not waited on: a weak signal over the line may never open
//!   it. BACK stops listening too, and that signal is not found again until it has gone for a sweep.
//! - **Log** says so (a toast, "Over the line" and the frequency; the event log's store for it isn't built yet)
//!   once for each signal found, not once a sweep, and the sweep goes on.
//!
//! The scope stopping on a signal is the trigger action the user chose (UI rule 5): it never changes the slot, the
//! screen or the selection.

/// The trigger's actions (MENU 0 3 1 4).
pub const OFF: u8 = 0;
pub const MONITOR: u8 = 1;
pub const LOG: u8 = 2;

/// SCOPE-10: readings of a point over the line after the first, before it counts as a signal.
pub const CONFIRM_READS: u8 = 2;
/// SCOPE-10: a triggered listen holds while the level stays within this of the line (dB).
pub const HYST_DB: u8 = 6;
/// SCOPE-10: the sweep goes on this long after the level last held (ms).
pub const HOLD_MS: u32 = 1200;

/// The scope's graph as the screen draws it: this many pixels high, two pixels a dB (SCOPE-8): the line at step k
/// stands k tenths of the graph above the floor.
const GRAPH_PX: u16 = 112;
const PX_PER_DB: u16 = 2;

/// The line's height above the noise floor in dB (0 for none): step k is k tenths of the graph, about 5.6 dB a
/// step; a bar reaches the line drawn on the screen exactly when it is this far over the floor.
pub fn line_db(line: u8) -> u8 {
    let px = line.min(9) as u16 * GRAPH_PX / 10;
    px.div_ceil(PX_PER_DB) as u8
}

/// The hold's margin under the line: [`HYST_DB`], or half the line's height when that is less (lines 1 and 2).
pub fn hyst_db(line: u8) -> u8 {
    HYST_DB.min(line_db(line) / 2)
}

/// The sweep's noise floor: its lowest level, blank points (0) left out; 0 when every point is blank.
pub fn floor(bars: &[u8]) -> u8 {
    bars.iter().copied().filter(|&v| v != 0).min().unwrap_or(0)
}

/// What a reading of a point means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seen {
    /// Go on to the next point.
    Next,
    /// Read this point again at the next wait (a confirmation).
    Again,
    /// A signal over the line, confirmed here: Monitor listens, Log says so.
    Fire,
}

/// The trigger's state for one running sweep. Levels are the scope's: dBm + 160, 0 blank.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Trigger {
    act: u8,
    line: u8,
    /// The last whole sweep's noise floor (0: none yet, nothing triggers).
    floor: u8,
    /// A point being confirmed and the readings still to come.
    pending: Option<(u8, u8)>,
    /// A triggered listen runs, on point `at`, and when its level last held.
    listening: bool,
    at: u8,
    held_at: u32,
}

impl Trigger {
    /// Off: nothing triggers (home's strip).
    pub const OFF: Trigger = Trigger { act: OFF, line: 0, floor: 0, pending: None, listening: false, at: 0, held_at: 0 };

    pub const fn new(line: u8, act: u8) -> Trigger {
        Trigger { act, line, ..Trigger::OFF }
    }

    /// A new line or action (a long digit, MENU 0 3 1 4): a confirmation under way is dropped; a listen goes on.
    pub fn set(&mut self, line: u8, act: u8) {
        (self.line, self.act, self.pending) = (line, act, None);
    }

    /// At the end of each sweep (and from the bars kept when the scope starts again): the floor its line stands on.
    pub fn swept(&mut self, bars: &[u8]) {
        self.floor = floor(bars);
    }

    /// The line as a level, while it triggers anything.
    pub fn level(&self) -> Option<u8> {
        (self.act != OFF && self.line != 0 && self.floor != 0).then(|| self.floor.saturating_add(line_db(self.line)))
    }

    /// The level a triggered listen holds at: the line less [`hyst_db`].
    pub fn hold_level(&self) -> Option<u8> {
        self.level().map(|l| l - hyst_db(self.line))
    }

    /// Point `i` is being confirmed: its next reading is a confirmation, not a new point.
    pub fn confirming(&self, i: u8) -> bool {
        self.pending.is_some_and(|(p, _)| p == i)
    }

    /// A reading of point `i` (its level), in sweep order. `prev`: that point's reading the sweep before (0 none);
    /// `before`: the point before it this sweep (0 none, or the first point).
    pub fn point(&mut self, i: u8, level: u8, prev: u8, before: u8) -> Seen {
        let Some(line) = self.level() else {
            self.pending = None;
            return Seen::Next;
        };
        if let Some((p, left)) = self.pending.take() {
            if p == i {
                return match (level >= line, left) {
                    (false, _) => Seen::Next, // a spike: gone at the second look
                    (true, 0 | 1) => {
                        self.at = i;
                        Seen::Fire
                    }
                    (true, _) => {
                        self.pending = Some((p, left - 1));
                        Seen::Again
                    }
                };
            }
        }
        if level < line {
            return Seen::Next;
        }
        // The same signal: there last sweep (within the hold's margin), or beside the one just found.
        if prev >= line - hyst_db(self.line) || before >= line {
            return Seen::Next;
        }
        self.pending = Some((i, CONFIRM_READS));
        Seen::Again
    }

    /// Monitor's listen starts on the point that fired.
    pub fn listen(&mut self, now: u32) {
        (self.listening, self.held_at) = (true, now);
    }

    /// A triggered listen runs.
    pub fn listening(&self) -> bool {
        self.listening
    }

    /// The point a triggered listen is on (the last one fired).
    pub fn at(&self) -> u8 {
        self.at
    }

    /// The listen ended by the user (BACK, another listen, a new centre): no hold any more.
    pub fn stop(&mut self) {
        self.listening = false;
    }

    /// Each tick of a triggered listen: the level read there now. False once [`HOLD_MS`] have passed since the level
    /// last held: the sweep goes on.
    pub fn hold(&mut self, level: u8, now: u32) -> bool {
        if self.hold_level().is_some_and(|h| level >= h) {
            self.held_at = now;
        }
        self.listening = now.wrapping_sub(self.held_at) < HOLD_MS;
        self.listening
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    const FLOOR: u8 = 40;

    /// A trigger on line 3 (17 dB over a floor of 40: the line at 57, holding down to 51), Monitor.
    fn trig() -> Trigger {
        let mut t = Trigger::new(3, MONITOR);
        t.swept(&[FLOOR; 60]);
        assert_eq!(t.level(), Some(57));
        assert_eq!(t.hold_level(), Some(51));
        t
    }

    /// One sweep of `last.len()` points driven as the Radio task drives it: a reading each wait, `dwell` ms apart,
    /// a point read again while it is being confirmed, its last reading kept in `last`. `level(i, t)` is what point
    /// i reads at time t. Monitor stops at the first fire (it listens); Log goes on. Returns each fire's point and
    /// time.
    fn sweep(t: &mut Trigger, last: &mut [u8], from: u32, dwell: u32, level: impl Fn(u8, u32) -> u8) -> Vec<(u8, u32)> {
        let mut fired = Vec::new();
        let mut now = from;
        let mut i = 0u8;
        while (i as usize) < last.len() {
            let lv = level(i, now);
            let seen = if t.confirming(i) {
                t.point(i, lv, 0, 0)
            } else {
                let before = if i > 0 { last[i as usize - 1] } else { 0 };
                t.point(i, lv, last[i as usize], before)
            };
            last[i as usize] = lv;
            now += dwell;
            match seen {
                Seen::Again => continue,
                Seen::Fire => {
                    fired.push((i, now));
                    if t.act == MONITOR {
                        break;
                    }
                    i += 1;
                }
                Seen::Next => i += 1,
            }
        }
        fired
    }

    /// SCOPE-10: a point over the line is read twice more where it is and fires at once, within the sweep that
    /// found it: not the strongest bar, the first found in sweep order.
    #[test]
    fn scope_10_point_over_the_line_confirmed_within_one_sweep() {
        let mut t = trig();
        let mut last = [0u8; 60];
        let lv = |i: u8, _| match i {
            12 => 60,
            30 => 90, // stronger, but later in the sweep
            _ => FLOOR,
        };
        assert_eq!(sweep(&mut t, &mut last, 0, 10, lv), [(12, 12 * 10 + 30)], "point 12 at its third reading");
        assert_eq!(t.at(), 12);
    }

    /// SCOPE-10: a 300 ms transmission anywhere in a 240-point sweep at 10 ms a point (2.4 s a sweep) is caught as
    /// the sweep passes it: the three readings take 20 ms.
    #[test]
    fn scope_10_short_transmission_caught_as_the_sweep_passes() {
        for start in (0..2_350).step_by(37) {
            let mut t = Trigger::new(3, MONITOR);
            t.swept(&[FLOOR; 240]);
            let mut last = [0u8; 240];
            // the sweep reaches its point 50 ms into the transmission, and leaves 250 ms before its end
            let p = (start / 10 + 5) as u8;
            let lv = |i: u8, now: u32| if i == p && (start..start + 300).contains(&now) { 70 } else { FLOOR };
            assert_eq!(sweep(&mut t, &mut last, 0, 10, lv).first().map(|f| f.0), Some(p), "a transmission from {start} ms");
        }
    }

    /// SCOPE-10: one reading over the line (a spike) doesn't trigger, at the first look or the second; the low reading
    /// is the point's, so a signal there later is a new one.
    #[test]
    fn scope_10_one_reading_spike_does_not_trigger() {
        let mut t = trig();
        let mut last = [0u8; 60];
        let spike = |i: u8, now: u32| if i == 20 && now == 200 { 80 } else { FLOOR };
        assert_eq!(sweep(&mut t, &mut last, 0, 10, spike), []);
        assert_eq!(last[20], FLOOR, "the low second reading is the point's reading");
        let twice = |i: u8, now: u32| if i == 20 && (200..=210).contains(&now) { 80 } else { FLOOR };
        assert_eq!(sweep(&mut t, &mut last, 0, 10, twice), [], "gone at the third reading");
        let real = |i: u8, _| if i == 20 { 80 } else { FLOOR };
        assert_eq!(sweep(&mut t, &mut last, 0, 10, real).len(), 1, "a real signal there afterwards");
    }

    /// SCOPE-10: while it listens, the level within HYST_DB under the line holds; under that, the sweep goes on
    /// HOLD_MS after the level last held, never sooner; a level back within the margin holds again.
    #[test]
    fn scope_10_hold_with_hysteresis() {
        let mut t = trig();
        t.listen(1_000);
        assert!(t.listening());
        for k in 0..300u32 {
            assert!(t.hold(51 + (k % 6) as u8, 1_000 + k * 10), "51-56, under the line but within 6 dB, holds at {} ms", k * 10);
        }
        let held = 1_000 + 299 * 10;
        assert!(t.hold(50, held + 10), "under the margin: not yet");
        assert!(t.hold(50, held + HOLD_MS - 1));
        assert!(t.hold(51, held + HOLD_MS - 1 + 5), "within the margin again: held");
        let held = held + HOLD_MS - 1 + 5;
        assert!(t.hold(30, held + HOLD_MS - 1));
        assert!(!t.hold(30, held + HOLD_MS), "1.2 s since it last held");
        assert!(!t.listening());
    }

    /// SCOPE-10: the sweep goes on 1.2 s after the signal goes, whatever the squelch did (the hold is the level's),
    /// and the signal coming back later is a new one.
    #[test]
    fn scope_10_resumes_1200_ms_after_the_signal_goes() {
        let mut t = trig();
        let mut last = [0u8; 60];
        let on = |i: u8, _| if i == 9 { 75 } else { FLOOR };
        let [(p, at)] = sweep(&mut t, &mut last, 0, 10, on)[..] else { panic!("one fire") };
        t.listen(at);
        let mut now = at;
        while now < at + 3_000 {
            assert!(t.hold(75, now), "holds while the signal is there");
            now += 10;
        }
        let gone = now;
        let mut end = gone;
        while t.hold(FLOOR, end) {
            end += 10;
        }
        assert_eq!(end - (gone - 10), HOLD_MS, "1.2 s after the level last held (its last reading over the margin)");
        // The Radio task keeps the listened point's last reading: the signal is gone there.
        last[p as usize] = FLOOR;
        assert_eq!(sweep(&mut t, &mut last, end, 10, on).len(), 1, "back: found again");
    }

    /// SCOPE-10: Log (and Monitor after BACK) finds a signal once, not once a sweep: it stays found while it stays
    /// within the hold's margin, a wide signal over several points is one, and after a sweep without it, it is new.
    #[test]
    fn scope_10_log_logs_once_per_signal_not_per_sweep() {
        let mut t = Trigger::new(3, LOG);
        t.swept(&[FLOOR; 60]);
        let mut last = [0u8; 60];
        let wide = |i: u8, _| if (25..=27).contains(&i) { 70 } else { FLOOR };
        let fires: usize = (0..10).map(|_| sweep(&mut t, &mut last, 0, 10, wide).len()).sum();
        assert_eq!(fires, 1, "once for the signal, over three points, in ten sweeps");
        let fading = |i: u8, _| if (25..=27).contains(&i) { 53 } else { FLOOR };
        assert_eq!(sweep(&mut t, &mut last, 0, 10, fading), [], "under the line, within the margin");
        assert_eq!(sweep(&mut t, &mut last, 0, 10, wide), [], "still the same signal");
        let quiet = |_: u8, _| FLOOR;
        assert_eq!(sweep(&mut t, &mut last, 0, 10, quiet), []);
        assert_eq!(sweep(&mut t, &mut last, 0, 10, wide).len(), 1, "after a sweep without it: a new signal");
        let two = |i: u8, _| if i == 5 || i == 40 { 70 } else { FLOOR };
        let mut last = [0u8; 60];
        assert_eq!(sweep(&mut t, &mut last, 0, 10, two).iter().map(|f| f.0).collect::<Vec<_>>(), [5, 40], "two signals, two");
    }

    /// SCOPE-10: nothing triggers with the action Off, the line cleared, or before a sweep has set the floor; the
    /// lowest lines hold at half their height; a new line drops a confirmation under way.
    #[test]
    fn scope_10_line_off_and_margins() {
        let mut t = Trigger::new(3, OFF);
        t.swept(&[FLOOR; 4]);
        assert_eq!(t.point(1, 200, 0, 0), Seen::Next);
        let mut t = Trigger::new(0, MONITOR);
        t.swept(&[FLOOR; 4]);
        assert_eq!(t.point(1, 200, 0, 0), Seen::Next);
        let mut t = Trigger::new(3, MONITOR);
        assert_eq!(t.point(1, 200, 0, 0), Seen::Next, "no floor yet");
        assert_eq!(floor(&[0, 0]), 0);
        assert_eq!(floor(&[0, 44, 41, 0, 50]), 41);
        assert_eq!((line_db(1), hyst_db(1)), (6, 3));
        assert_eq!((line_db(2), hyst_db(2)), (11, 5));
        assert_eq!((line_db(9), hyst_db(9)), (50, 6));
        t.swept(&[FLOOR; 4]);
        assert_eq!(t.point(1, 200, 0, 0), Seen::Again);
        t.set(3, LOG);
        assert!(!t.confirming(1));
    }
}
