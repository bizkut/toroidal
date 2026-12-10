//! HF-6, HF-23, HF-24, KEY-7.7 with slot C active (Discord report, Ken, 0.9.11: with C, the APRS slot, active in HF
//! mode, APRS kept going and PTT B left HF mode).

use super::*;
use crate::aprs::APRS_SLOT;
use crate::screens::activity::Mode;
use crate::screens::nav::Dest;
use ferrite_core::keys::{PTT_A, PTT_ACTIVE, PTT_B};
use ferrite_core::txplan::{Refusal, Region};

/// HF mode with slot C active: C the APRS slot (APRS mode on) or, `aprs` false, a plain VFO.
fn hf_on_c(aprs: bool) -> T {
    let mut t = T::new();
    t.app.radio.tx_built = true;
    t.app.set_region(Some(Region::Us), false);
    if aprs {
        t.app.set_aprs_mode(true);
        t.wait(100);
    }
    t.tap(Key::Slot);
    t.tap(Key::Slot);
    assert_eq!(t.app.active(), APRS_SLOT);
    assert_eq!(t.app.aprs_slot(APRS_SLOT), aprs);
    t.open(Dest::HfMode);
    assert!(matches!(t.app.screen(), Screen::Hf(_)));
    t.cmds();
    t
}

fn refused(t: &T) -> Option<Refusal> {
    match t.app.screen() {
        Screen::TxRefused(r) => Some(r.why),
        _ => None,
    }
}

/// One press and release of PTT `k`, the screen while held and the Radio task's commands.
fn ptt(t: &mut T, k: u8) -> (Screen, Vec<RadioCmd>) {
    let s = store();
    t.app.key_down(Key::Ptt(k), t.t, &s);
    t.wait(200);
    let held = t.app.screen();
    t.app.key_up(Key::Ptt(k), t.t, &s);
    t.wait(200);
    (held, t.cmds())
}

/// HF-23, HF-24 (Discord report): in HF mode on an SI4732 frequency every PTT refuses "Receive only here" and BACK
/// returns to HF mode, whichever slot is active, C the APRS slot included: none goes home, keys a slot or opens
/// APRS compose.
#[test]
fn hf_23_every_ptt_stays_in_hf_mode_with_c_active() {
    for aprs in [true, false] {
        for k in [PTT_A, PTT_B, PTT_ACTIVE] {
            let mut t = hf_on_c(aprs);
            let (held, c) = ptt(&mut t, k);
            assert_eq!(refused(&t).or(match held {
                Screen::TxRefused(r) => Some(r.why),
                _ => None,
            }), Some(Refusal::ReceiveOnlyHere), "aprs {aprs}, PTT {k}: {held:?}");
            assert!(!c.iter().any(|c| matches!(c, RadioCmd::Transmit { on: true, .. })), "aprs {aprs}, PTT {k}: {c:?}");
            t.tap(Key::Exit);
            assert!(matches!(t.app.screen(), Screen::Hf(_)), "aprs {aprs}, PTT {k}: {:?}", t.app.screen());
        }
    }
}

/// HF-23 (Discord report): in HF mode on 10 m FM any PTT transmits on the HF frequency (slot 3), with C, A or B
/// active, never on slot B or C, and the release returns to HF mode.
#[test]
fn hf_23_every_ptt_keys_the_hf_frequency() {
    for active in [0u8, 1, 2] {
        for k in [PTT_A, PTT_B, PTT_ACTIVE] {
            let mut t = hf_on_c(true);
            if active != APRS_SLOT {
                t.app.active = active;
            }
            t.app.set.hf.freq = ferrite_core::freq::mhz(29) + 60_000;
            t.app.set.hf.mode = crate::screens::hf::FM;
            let (held, c) = ptt(&mut t, k);
            assert!(matches!(held, Screen::Transmit(_)), "active {active}, PTT {k}: {held:?}");
            assert!(c.contains(&RadioCmd::Transmit { slot: 3, on: true }), "active {active}, PTT {k}: {c:?}");
            assert!(!c.iter().any(|c| matches!(c, RadioCmd::Transmit { slot: 0..=2, on: true })), "active {active}, PTT {k}: {c:?}");
            assert!(matches!(t.app.screen(), Screen::Hf(_)), "active {active}, PTT {k}: {:?}", t.app.screen());
        }
    }
}

/// KEY-7.7 (Discord report): PTT B Off does nothing in HF mode either: no refusal, still HF mode.
#[test]
fn key_7_7_off_in_hf_mode() {
    let mut t = hf_on_c(true);
    t.app.set.ptt_b = 1;
    let (held, c) = ptt(&mut t, PTT_B);
    assert!(matches!(held, Screen::Hf(_)) && matches!(t.app.screen(), Screen::Hf(_)), "{held:?}");
    assert!(!c.iter().any(|c| matches!(c, RadioCmd::Transmit { .. })), "{c:?}");
}

/// HF-23.2 (Discord report): on a screen over HF mode (its recent list, the Status page) every PTT is still HF
/// mode's: it refuses "Receive only here" on the SI4732's frequency, never going home to key slot B (PTT B) or the
/// active slot, and HF mode stays on; BACK returns to the screen it was on.
#[test]
fn hf_23_2_ptt_over_hf_mode_stays_in_hf_mode() {
    for over in [Dest::Status, Dest::HfRecent] {
        for aprs in [true, false] {
            for k in [PTT_A, PTT_B, PTT_ACTIVE] {
                let mut t = hf_on_c(aprs);
                t.open(over);
                let here = t.app.screen();
                assert_eq!(t.app.radio.mode, Mode::Hf);
                let (held, c) = ptt(&mut t, k);
                let what = std::format!("{over:?}, aprs {aprs}, PTT {k}: {held:?} {c:?}");
                assert_eq!(refused(&t), Some(Refusal::ReceiveOnlyHere), "{what}");
                assert!(matches!(held, Screen::TxRefused(r) if r.slot == 3), "{what}");
                assert!(!c.iter().any(|c| matches!(c, RadioCmd::Transmit { on: true, .. } | RadioCmd::Hf { on: false, .. })), "{what}");
                assert_eq!(t.app.radio.mode, Mode::Hf, "{what}");
                t.tap(Key::Exit);
                assert_eq!(t.app.screen(), here, "{what}");
            }
        }
    }
}

/// HF-23.2 (Discord report): over HF mode on 10 m FM, PTT B keys HF mode's frequency (slot 3), not slot B, and
/// the release returns to the screen it was on, still in HF mode.
#[test]
fn hf_23_2_ptt_b_over_hf_mode_keys_the_hf_frequency() {
    let mut t = hf_on_c(true);
    t.app.set.hf.freq = ferrite_core::freq::mhz(29) + 60_000;
    t.app.set.hf.mode = crate::screens::hf::FM;
    t.open(Dest::Status);
    let (held, c) = ptt(&mut t, PTT_B);
    assert!(matches!(held, Screen::Transmit(_)), "{held:?}");
    assert!(c.contains(&RadioCmd::Transmit { slot: 3, on: true }), "{c:?}");
    assert!(!c.iter().any(|c| matches!(c, RadioCmd::Transmit { slot: 0..=2, on: true } | RadioCmd::Hf { on: false, .. })), "{c:?}");
    assert!(matches!(t.app.screen(), Screen::Status(_)), "{:?}", t.app.screen());
    assert_eq!(t.app.radio.mode, Mode::Hf);
}

/// HF-6.1 (Discord report): with C the active APRS slot, HF mode pauses APRS: automatic transmissions (TX-51),
/// receive and its decoder, and the Status page says "Paused: HF mode"; BACK resumes them.
#[test]
fn hf_6_1_aprs_paused_with_c_active() {
    let mut t = hf_on_c(true);
    assert!(t.app.auto_tx_paused(), "TX-51: beacons and messages wait");
    assert!(!t.app.aprs_decoding(), "APRS receive and its decoder pause");
    t.open(Dest::Status);
    let s = store();
    let dev = ferrite_core::msg::Device::default();
    let mut l = crate::term::cmd::Line::new();
    let mut lines = std::string::String::new();
    let mut i = 0;
    while crate::uistate::line(&t.app, &s, &dev, &t.live, i, &mut l) && i < 200 {
        lines.push_str(&std::string::String::from_utf8_lossy(l.as_bytes()));
        lines.push('\n');
        i += 1;
    }
    assert!(lines.contains("Paused: HF mode"), "{lines}");
    t.tap(Key::Exit);
    t.tap(Key::Exit);
    t.wait(200);
    assert_ne!(t.app.radio.mode, Mode::Hf);
    assert!(!t.app.auto_tx_paused());
    assert!(t.app.aprs_decoding(), "out of HF mode: APRS receives again");
}
