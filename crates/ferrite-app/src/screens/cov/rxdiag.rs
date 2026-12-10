//! Receive diagnostics (DIAG-1 to DIAG-5, `ferrite_core::rxdiag`): the page from its menu number, the reads asked
//! for only while it is up, its rows that never come and go, and each reason the audio is muted in words.

use super::*;
use crate::screens::info::{Info, Page};
use ferrite_core::msg::ModeLive;
use ferrite_core::rxdiag::{By, RxDiag, Tone, Why};

const PAGE: Screen = Screen::Info(Info { page: Page::RxDiag });

/// A reading as the Radio task reports it: A open on the chip's squelch, its thresholds from the calibration
/// (-118/-120 dBm, noise 30/45).
fn heard() -> RxDiag {
    RxDiag { reads: 7, noise: 9, glitch: 1, by: By::Chip, open: true, tone: Tone::None, why: Why::Heard, rssi_open: 84, rssi_close: 80, noise_open: 30, noise_close: 45 }
}

fn diag(t: &mut T, d: RxDiag, rssi: i16) {
    t.live.mode.set_diag(d);
    t.live.slots[0].rssi_raw = rssi;
    t.wait(200);
}

fn opened() -> T {
    let mut t = T::ready();
    t.open(Dest::RxDiag);
    assert_eq!(t.screen(), PAGE);
    t
}

/// DIAG-1: MENU 0 9 9 5 opens it (the end of System's Advanced list, Advanced squelch its first item); its name in the
/// status bar is "Receive"; BACK leaves; the only key in the hints is BACK.
#[test]
fn diag_1_menu_number_opens_the_page() {
    assert_eq!(crate::screens::nav::menu0(&[9, 9, 5]), Some(Dest::RxDiag));
    assert_eq!(crate::screens::nav::menu0(&[9, 9, 1]), Some(Dest::AdvSquelch), "Advanced squelch keeps its number");
    let items = crate::screens::groups::items(9, 9);
    assert_eq!(items[4].name(), "Receive diagnostics");
    let mut t = T::ready();
    t.hold(Key::Menu);
    t.taps(&[Key::Digit(9), Key::Digit(9), Key::Digit(5)]);
    assert_eq!(t.screen(), PAGE, "typed ahead from MENU 0");
    assert_eq!(t.name(), "Receive");
    t.reads("hints \"BACK\" \"Back\"");
    t.tap(Key::Exit);
    assert_ne!(t.screen(), PAGE);
}

/// DIAG-3: the Radio task is asked for the extra reads when the page opens and told when it goes, whichever way it
/// goes (BACK, hold BACK home, PTT's way home); no other screen asks.
#[test]
fn diag_3_reads_only_while_the_page_is_open() {
    let mut t = T::ready();
    t.open(Dest::AdvSquelch);
    t.wait(200);
    assert!(!t.cmds().iter().any(|c| matches!(c, RadioCmd::RxDiag(_))), "another page: no reads");
    t.open(Dest::RxDiag);
    assert!(t.cmds().contains(&RadioCmd::RxDiag(true)));
    t.wait(1_000);
    assert!(!t.cmds().iter().any(|c| matches!(c, RadioCmd::RxDiag(_))), "asked once, not every tick");
    t.tap(Key::Exit);
    assert!(t.cmds().contains(&RadioCmd::RxDiag(false)), "BACK: off");
    t.open(Dest::RxDiag);
    t.cmds();
    t.hold(Key::Exit);
    assert!(t.cmds().contains(&RadioCmd::RxDiag(false)), "hold BACK: off");
    t.open(Dest::RxDiag);
    t.cmds();
    t.ptt(true);
    t.ptt(false);
    assert!(t.cmds().contains(&RadioCmd::RxDiag(false)), "PTT's way home: off");
}

/// DIAG-2: the readings in place, each row's words: the signal, noise and glitch, the decision and who made it,
/// the thresholds, the tone and the audio; with nothing read yet, dashes.
#[test]
fn diag_2_rows_show_the_readings() {
    let mut t = opened();
    t.wait(200);
    let s = t.texts();
    for want in ["Slot", "Signal", "Noise", "Glitch", "Squelch", "Opens at", "Closes at", "Tone", "Audio", "Not read yet"] {
        assert!(s.contains(want), "{want}: {s}");
    }
    diag(&mut t, heard(), -87);
    let s = t.texts();
    for want in ["-87 dBm", "Open (the chip)", "-118 dBm, noise 30", "-120 dBm, noise 45", "None set", "On the speaker"] {
        assert!(s.contains(want), "{want}: {s}");
    }
    diag(&mut t, RxDiag { by: By::Soft, open: false, why: Why::Closed, noise: 61, glitch: 24, ..heard() }, -121);
    let s = t.texts();
    for want in ["Closed (software)", "61", "24", "Squelch closed"] {
        assert!(s.contains(want), "{want}: {s}");
    }
    for (by, words) in [(By::Aprs, "(APRS squelch)"), (By::Level0, "(level 0)"), (By::Monitor, "(monitor)")] {
        diag(&mut t, RxDiag { by, ..heard() }, -90);
        t.shows(words);
    }
}

/// DIAG-2, UI rule 5: the rows are the same nine whatever the slot does: read or not, open or closed, heard or
/// muted; only values change.
#[test]
fn diag_2_rows_never_come_and_go() {
    let mut t = opened();
    let labels = |t: &mut T| {
        let s = t.texts();
        ["Slot", "Signal", "Noise", "Glitch", "Squelch", "Opens at", "Closes at", "Tone", "Audio"].map(|l| s.contains(l))
    };
    let first = labels(&mut t);
    assert_eq!(first, [true; 9]);
    for d in [heard(), RxDiag { why: Why::Asleep, ..heard() }, RxDiag { open: false, why: Why::Closed, ..heard() }, RxDiag::default()] {
        diag(&mut t, d, -100);
        assert_eq!(labels(&mut t), first, "{d:?}");
    }
}

/// DIAG-4: every reason the audio is muted, in its words: the Radio task's (from the audio decision) and the
/// screen's own (transmitting, a mode with the receivers); the mutes told apart (by you, APRS packets, the
/// broadcast with radio monitor off).
#[test]
fn diag_4_each_mute_reason_in_words() {
    let mut t = opened();
    for (why, words) in [
        (Why::Heard, "On the speaker"),
        (Why::NotRead, "Not read yet"),
        (Why::Off, "Muted: slot off"),
        (Why::Broadcast, "Muted: FM broadcast"),
        (Why::Asleep, "Asleep: Battery Save"),
        (Why::Turn, "Another slot's turn"),
        (Why::Held, "Muted: APRS has it"),
        (Why::Closed, "Squelch closed"),
        (Why::Probing, "Finding its tone"),
        (Why::Tone, "Tone not matched"),
        (Why::Other, "Another slot heard"),
        (Why::Path, "Muted: after TX"),
    ] {
        diag(&mut t, RxDiag { why, ..heard() }, -90);
        t.shows(words);
    }
    // Muted: by whom
    t.app.mute = 1;
    diag(&mut t, RxDiag { why: Why::Muted, ..heard() }, -90);
    t.shows("Muted by you");
    t.app.mute = 0;
    diag(&mut t, RxDiag { why: Why::Muted, ..heard() }, -91);
    t.shows("Muted: FM broadcast");
    // Transmitting, whatever the last reading said, and the readings dashed
    t.live.tx.keyed = true;
    diag(&mut t, heard(), -90);
    t.shows("Muted: transmitting");
    t.hides("-90 dBm");
    t.live.tx.keyed = false;
    // A mode with the receivers: the page opened over the band scope (MODE-1: a mode screen under it keeps its mode,
    // as HF mode's menu keeps HF mode under MENU 0)
    t.hold(Key::Exit);
    t.hold(Key::Digit(1));
    t.app.open(Dest::RxDiag);
    t.wait(200);
    assert_eq!((t.screen(), t.app.radio.mode), (PAGE, crate::screens::activity::Mode::Scope));
    diag(&mut t, heard(), -90);
    t.shows("Muted: band scope");
    t.hides("-90 dBm");
}

/// DIAG-4: APRS packets kept off the speaker (0 5 9 6) are told apart from your own mute on the APRS slot.
#[test]
fn diag_4_aprs_packets_muted() {
    let mut t = T::ready();
    t.app.set.aprs_mode = true;
    t.app.set.aprs_mute = true;
    t.app.active = crate::aprs::APRS_SLOT;
    t.app.mute = 1 << crate::aprs::APRS_SLOT;
    t.open(Dest::RxDiag);
    t.live.mode.set_diag(RxDiag { why: Why::Muted, ..heard() });
    t.wait(200);
    t.shows("Muted: APRS packets");
}

/// DIAG-5: beside the broadcast the readings come in its report, and the page shows them the same.
#[test]
fn diag_5_beside_the_broadcast() {
    let mut t = opened();
    t.live.mode = ModeLive::Fm { freq: 9_810, ps: [b' '; 8], rt: [0; 64], rssi: 40, snr: 20, stereo: true, pty: 0, heard: false, diag: Default::default() };
    diag(&mut t, RxDiag { noise: 12, ..heard() }, -95);
    assert!(matches!(t.live.mode, ModeLive::Fm { .. }));
    t.shows("-95 dBm");
    t.shows("On the speaker");
}
