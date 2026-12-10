//! The CW keyer's screen (CW-1 to CW-7): practice sends nothing to the air, arming and its refusals, the key lock
//! and the radio leaving the air, and leaving the screen.

use super::*;
use crate::sample::Sample;
use crate::screens::nav::Dest;
use crate::settings::Lock;
use ferrite_core::keyer::{CwLive, AIR};
use ferrite_core::msg::{ModeLive, RadioCmd};
use ferrite_core::txplan::Refusal;
use std::string::String;

/// 146.520 MHz, 10 Hz units.
const F: u32 = 14_652_000;

struct A {
    app: App,
    s: Sample,
    t: u32,
    live: LiveAll,
}

impl A {
    /// The keyer's screen open on slot A's VFO at 146.520 MHz, in the transmit build (`tx`) or not.
    fn new(tx: bool) -> Self {
        let mut app = App::new(crate::tests::set(), crate::tests::alert());
        app.set.backlight = 0;
        app.slots[0].vfo = F;
        app.radio.tx_built = tx;
        app.set_region(Some(ferrite_core::txplan::Region::Us), false);
        let mut a = A { app, s: Sample::new(), t: 1000, live: LiveAll::default() };
        a.wait(100);
        a.cmds();
        a.app.open(Dest::Cw);
        a.wait(100);
        a.live.mode = ModeLive::Cw(CwLive::default());
        a.wait(100);
        // CW-2: the screen starts the keyer in practice with the saved settings
        let c = a.cmds();
        assert!(c.iter().any(|c| matches!(c, RadioCmd::Keyer { wpm: 20, flags: 2, pitch: 700 })), "{c:?}");
        assert!(!c.iter().any(transmits), "{c:?}");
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

    fn cmds(&mut self) -> Vec<RadioCmd> {
        let mut v = Vec::new();
        while let Some(c) = self.app.pop_cmd() {
            v.push(c);
        }
        v
    }

    /// The radio's report: armed or not.
    fn air(&mut self, on: bool) {
        if let ModeLive::Cw(c) = &mut self.live.mode {
            c.air = on;
        }
        self.wait(100);
    }

    fn toast(&self) -> String {
        self.app.toast.map(|t| String::from_utf8_lossy(t.head.as_bytes()).into_owned() + " " + &String::from_utf8_lossy(t.body.as_bytes())).unwrap_or_default()
    }

    fn hints(&self) -> Vec<&'static str> {
        self.app.screen().hints(&self.app).as_slice().iter().map(|h| h.1).collect()
    }
}

/// A command that could put anything on the air.
fn transmits(c: &RadioCmd) -> bool {
    matches!(c, RadioCmd::TxPlan { .. } | RadioCmd::Transmit { .. } | RadioCmd::TransmitData { .. })
        || matches!(c, RadioCmd::Keyer { flags, .. } if flags & AIR != 0)
}

/// CW-1, CW-2: the screen opens in practice: the keyer started with the saved settings, nothing for the air; the
/// paddles, the speed and leaving add nothing for the air either.
#[test]
fn cw_2_practice_sends_no_transmit_command() {
    let mut a = A::new(true);
    assert!(matches!(a.app.screen(), Screen::Cw(_)));
    let mut all = Vec::new();
    for _ in 0..20 {
        a.tap(Key::Ptt(0));
        a.tap(Key::Side(1));
        a.tap(Key::Up);
        a.app.knob(-1, a.t, &a.s);
        a.wait(100);
        all.extend(a.cmds());
    }
    a.tap(Key::Exit);
    all.extend(a.cmds());
    assert!(!all.iter().any(transmits), "{all:?}");
    assert!(all.iter().any(|c| matches!(c, RadioCmd::Keyer { wpm: 21, flags: 2, pitch: 700 })), "the speed sent: {all:?}");
    assert!(!matches!(a.app.screen(), Screen::Cw(_)));
}

/// CW-6: # arms: the plan for slot A's frequency, then the keyer on the air for slot A; the screen shows it armed
/// once the radio says so, and # again is practice (the keyer's command without the air).
#[test]
fn cw_6_hash_arms_and_disarms() {
    let mut a = A::new(true);
    assert!(a.hints().contains(&"On air"), "{:?}", a.hints());
    a.tap(Key::Hash);
    let c: Vec<_> = a.cmds().into_iter().filter(|c| matches!(c, RadioCmd::TxPlan { .. } | RadioCmd::Keyer { .. })).collect();
    assert!(matches!(c[..], [RadioCmd::TxPlan { tx, confirmed: false, .. }, RadioCmd::Keyer { wpm: 20, flags, .. }] if tx == F && flags == 2 | AIR), "{c:?}");
    a.air(true);
    assert!(a.hints().contains(&"Practice"), "{:?}", a.hints());
    a.tap(Key::Hash);
    let c: Vec<_> = a.cmds().into_iter().filter(|c| matches!(c, RadioCmd::TxPlan { .. } | RadioCmd::Keyer { .. })).collect();
    assert!(matches!(c[..], [RadioCmd::Keyer { wpm: 20, flags: 2, .. }]), "{c:?}");
    a.air(false);
    assert_eq!(a.toast(), "", "a disarm the screen asked for says nothing");
}

/// CW-7: the receive-only build has no on-air choice: no # hint, and # gives PTT's refusal words.
#[test]
fn cw_7_receive_only_build_refuses_the_air() {
    let mut a = A::new(false);
    assert!(!a.hints().contains(&"On air"), "{:?}", a.hints());
    a.tap(Key::Hash);
    assert!(!a.cmds().iter().any(transmits));
    assert_eq!(a.toast(), "Not on air: receive-only build");
}

/// CW-6, KEY-14: a lock over the side keys or PTT refuses arming; the keypad lock doesn't (the paddles aren't on
/// it); a lock taken while armed ends the air.
#[test]
fn cw_6_key_lock_refuses_and_disarms() {
    let mut a = A::new(true);
    a.app.lock = Some(Lock::AllButPtt);
    a.app.screen().key(&mut a.app, KeyEvent { key: Key::Hash, press: Press::Short }, &a.s);
    assert!(!a.cmds().iter().any(transmits));
    assert_eq!(a.toast(), "Not on air: keys locked");
    a.app.lock = Some(Lock::Keypad);
    a.app.screen().key(&mut a.app, KeyEvent { key: Key::Hash, press: Press::Short }, &a.s);
    assert!(a.cmds().iter().any(transmits), "the keypad lock leaves the paddles");
    a.air(true);
    a.app.lock = Some(Lock::All);
    a.wait(100);
    let c = a.cmds();
    assert!(matches!(c[..], [RadioCmd::Keyer { flags: 2, .. }]), "back to practice: {c:?}");
    assert_eq!(a.toast(), "Off the air: keys locked");
}

/// CW-6: the radio leaving the air by itself (the timeout, a refusal at the key-up) is practice on the screen, with
/// why in the timeout's or PTT's words.
#[test]
fn cw_6_radio_leaving_the_air_says_why() {
    for (r, why) in [(Refusal::ReleasePtt, "transmit timeout"), (Refusal::Busy, "channel busy")] {
        let mut a = A::new(true);
        a.tap(Key::Hash);
        a.air(true);
        a.cmds();
        a.live.tx.refused = Some(r);
        a.live.tx.refusals += 1;
        a.air(false);
        assert_eq!(a.toast(), String::from("Off the air: ") + why);
        assert!(a.hints().contains(&"On air"), "practice again");
        assert!(!a.cmds().iter().any(transmits));
    }
}

/// CW-6: leaving the screen stops the keyer (the Radio task cuts a carrier it has up), armed or not.
#[test]
fn cw_6_leaving_stops_the_keyer() {
    for arm in [false, true] {
        let mut a = A::new(true);
        if arm {
            a.tap(Key::Hash);
            a.air(true);
        }
        a.cmds();
        a.tap(Key::Exit);
        let c = a.cmds();
        assert!(c.iter().any(|c| matches!(c, RadioCmd::Keyer { wpm: 0, .. })), "{c:?}");
        assert!(!c.iter().any(transmits), "{c:?}");
    }
}
