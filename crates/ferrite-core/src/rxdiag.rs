//! Receive diagnostics: what the active slot's receiver sees and why the speaker is or isn't open, for the screen
//! that shows them (`ferrite_app::screens::info`, its Receive page). The Radio task fills [`RxDiag`] in its receive
//! tick while the screen asks for it ([`crate::msg::RadioCmd::RxDiag`]); the reason the audio is muted is decided
//! here ([`why`]) from the same facts the audio decision uses (`crate::audioout::home`), and a test holds the two
//! together.
//!
//! The manual has no chapter for it. These are the rules the code follows and the tests name:
//!
//! - **DIAG-1:** MENU 0 9 9 5 opens Receive diagnostics, after Advanced squelch, Calibration, Terminal colour and
//!   MCU clock (the end of System's Advanced list; the bench build's Cable log stays after it, at 0 9 9 6).
//! - **DIAG-2:** The page shows, for the active slot: its frequency and mode; the signal (dBm, as read); the
//!   chip's noise reading (0 to 127, less is a cleaner signal) and glitch reading (glitches in its last 10 ms); the
//!   squelch's decision and who made it (the chip, the software squelch, the APRS slot's squelch, level 0's
//!   always open, or the monitor); the thresholds the chip was given for the slot's level and band, from the
//!   calibration (open: the RSSI at or above and the noise at or below; close: the RSSI below or the noise at or
//!   above; the software squelch uses them as the chip does); the receive tone wanted and whether it is heard;
//!   and whether the slot is on the speaker, or the one reason it isn't (DIAG-4). The rows are the same whatever
//!   the slot does: a value that doesn't apply, or isn't read yet, shows a dash. Values change in place; nothing
//!   on the page moves on its own. Read only: BACK leaves.
//! - **DIAG-3:** The noise and glitch are read only while the page is open, on the active slot's chip in a receive
//!   tick that reads it, at most every [`READ_MS`]: the glitch, and the noise unless the software squelch reads it
//!   anyway; two register reads at the most, about 0.5 ms, so under 0.5 % of the time. Never while transmitting,
//!   and not while an exclusive mode (the band scope, HF mode and the like) has the receivers.
//! - **DIAG-4:** Why the slot isn't heard, the first that applies: transmitting; an exclusive mode has the
//!   receivers (named); the slot is off; FM broadcast has its band (BCR-23); Battery Save has the receivers
//!   asleep; muted (by you, APRS packets kept off the speaker, or the broadcast playing with radio monitor off);
//!   another slot's turn on the chip, or the APRS slot holding the chip for a packet; the squelch closed; the tone
//!   hint finding the tone (TSRCH-12); the tone not matched; another slot heard; the receive path coming back after
//!   a transmission. Otherwise it is on the speaker.
//! - **DIAG-5:** The readings travel in the Radio task's snapshot ([`crate::msg::LiveAll`]) in its mode report:
//!   [`crate::msg::ModeLive::Diag`] while no exclusive mode runs, or inside the FM broadcast's report while the
//!   broadcast plays beside the slots ([`crate::msg::ModeLive::set_diag`]); the snapshot doesn't grow.

use crate::audioout::{self, Home};

/// DIAG-3: the extra register reads at most this often (ms).
pub const READ_MS: u32 = 100;

/// DIAG-2: who decided the squelch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum By {
    /// The chip's own squelch bit with stock's debounce (SQL-18.7, 0 9 5 Chip; always on AM).
    #[default]
    Chip,
    /// The software squelch (SQL-18, 0 9 5 Software) on the thresholds below.
    Soft,
    /// The APRS slot's own squelch over the chip's bit (SQL-19).
    Aprs,
    /// Level 0: always open (SQL-13.2).
    Level0,
    /// The monitor holds it open (SQL-2).
    Monitor,
}

/// DIAG-2: the receive tone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tone {
    /// No receive tone or code set: any carrier opens.
    #[default]
    None,
    /// Set, and heard now.
    Heard,
    /// Set, and not heard now.
    Missing,
}

/// DIAG-4: why the slot isn't on the speaker (or that it is).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Why {
    /// No reading yet.
    #[default]
    NotRead,
    Heard,
    Off,
    /// FM broadcast has the slot's band, or plays this slot itself (BCR-23).
    Broadcast,
    Asleep,
    Muted,
    /// Another slot's turn on the chip (WATCH-2).
    Turn,
    /// The APRS slot holds the chip for a packet (APRS-21.1).
    Held,
    Closed,
    /// The tone hint is finding the tone (TSRCH-12).
    Probing,
    Tone,
    /// Another slot is heard.
    Other,
    /// The receive path is coming back after a transmission.
    Path,
}

/// What the screen shows (DIAG-2). 11 bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RxDiag {
    /// Counts the noise and glitch readings (wrapping): 0 until the first.
    pub reads: u8,
    pub noise: u8,
    pub glitch: u8,
    pub by: By,
    /// The decision of `by`.
    pub open: bool,
    pub tone: Tone,
    pub why: Why,
    /// The thresholds the chip was given (`crate::softsq::Limits`): RSSI open and close on REG_67's scale (dBm =
    /// v / 2 - 160), noise open and close on REG_65's. All 0: none given (the chip asleep).
    pub rssi_open: u8,
    pub rssi_close: u8,
    pub noise_open: u8,
    pub noise_close: u8,
}

/// The facts the receive tick has when it decides the audio (its step 5), for the active slot `slot`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    pub home: Home,
    pub slot: u8,
    /// The slot's squelch now, as the watch has it (monitor and level 0 included).
    pub open: bool,
    /// The tone hint probes its chip's detectors (TSRCH-12).
    pub probing: bool,
    /// FM broadcast leaves no chip for it (BCR-23).
    pub bcast_off: bool,
    /// Battery Save has it asleep.
    pub asleep: bool,
    /// The receive path is muted (a key-up's plan, until the receive path is back).
    pub path_muted: bool,
}

/// DIAG-4: why the slot isn't heard, the first that applies, or [`Why::Heard`]. The exclusive modes and transmit
/// never reach the receive tick: the screen says those itself.
pub fn why(f: &Facts) -> Why {
    let h = &f.home;
    let bit = 1u8 << (f.slot & 7);
    let chip = (0..2u8).find(|&n| h.tuned[n as usize] == Some(f.slot));
    if chip.is_some() && audioout::home(h).audio_chip == chip {
        return if f.path_muted { Why::Path } else { Why::Heard };
    }
    match chip {
        _ if h.user_off & bit != 0 => Why::Off,
        _ if f.bcast_off => Why::Broadcast,
        _ if f.asleep => Why::Asleep,
        _ if h.user_mute & bit != 0 => Why::Muted,
        None if h.hold.is_some() => Why::Held,
        None => Why::Turn,
        Some(_) if !f.open => Why::Closed,
        Some(_) if f.probing => Why::Probing,
        Some(n) if !h.toned[n as usize] => Why::Tone,
        Some(_) => Why::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A on chip 0, open and heard; B on chip 1.
    fn heard() -> Facts {
        let home = Home { tuned: [Some(0), Some(1)], toned: [true; 2], watch_audio: Some(0), ..Home::default() };
        Facts { home, slot: 0, open: true, ..Facts::default() }
    }

    /// DIAG-4: each reason in its words' order, each the first that applies.
    #[test]
    fn diag_4_each_reason() {
        let f = heard();
        assert_eq!(why(&f), Why::Heard);
        assert_eq!(why(&Facts { path_muted: true, ..f }), Why::Path);
        let closed = Facts { open: false, home: Home { watch_audio: None, ..f.home }, ..f };
        assert_eq!(why(&closed), Why::Closed);
        let off = Facts { home: Home { user_off: 1, watch_audio: None, ..f.home }, ..f };
        assert_eq!(why(&off), Why::Off);
        assert_eq!(why(&Facts { bcast_off: true, home: Home { tuned: [None, Some(1)], ..closed.home }, ..closed }), Why::Broadcast);
        assert_eq!(why(&Facts { asleep: true, home: Home { tuned: [None; 2], ..closed.home }, ..closed }), Why::Asleep);
        let muted = Facts { home: Home { user_mute: 1, watch_audio: None, ..f.home }, ..f };
        assert_eq!(why(&muted), Why::Muted);
        assert_eq!(why(&Facts { home: Home { user_off: 1, user_mute: 1, ..muted.home }, ..muted }), Why::Off, "off before muted");
        let turn = Facts { home: Home { tuned: [Some(2), Some(1)], watch_audio: Some(2), ..f.home }, ..f };
        assert_eq!(why(&turn), Why::Turn);
        assert_eq!(why(&Facts { home: Home { hold: Some(0), ..turn.home }, ..turn }), Why::Held);
        let tone = Facts { home: Home { toned: [false, true], ..f.home }, ..f };
        assert_eq!(why(&tone), Why::Tone);
        assert_eq!(why(&Facts { probing: true, ..tone }), Why::Probing);
        assert_eq!(why(&Facts { home: Home { watch_audio: Some(1), ..f.home }, ..f }), Why::Other);
        let monitored = Facts { home: Home { monitor: 1, toned: [false; 2], watch_audio: None, ..f.home }, ..f };
        assert_eq!(why(&monitored), Why::Heard, "monitor: heard whatever the tone");
    }

    /// DIAG-4: the reason is "heard" exactly when the audio decision puts the slot's chip on the speaker, over every
    /// combination of the decision's inputs for slot A.
    #[test]
    fn diag_4_heard_matches_the_audio_decision() {
        let chips = [None, Some(0), Some(1), Some(2)];
        let mut n = 0;
        for t0 in chips {
            for t1 in chips {
                for bits in 0..256u32 {
                    let b = |k: u32| bits >> k & 1 != 0;
                    let home = Home {
                        tuned: [t0, t1],
                        toned: [b(0), b(1)],
                        watch_audio: [None, Some(0), Some(1), Some(2)][(bits >> 2 & 3) as usize],
                        hold: b(4).then_some(1),
                        monitor: b(5) as u8,
                        user_mute: b(6) as u8,
                        user_off: b(7) as u8,
                        ..Home::default()
                    };
                    let f = Facts { home, slot: 0, open: b(0) || b(5), ..Facts::default() };
                    let chip = (0..2u8).find(|&c| home.tuned[c as usize] == Some(0));
                    let on = chip.is_some() && audioout::home(&home).audio_chip == chip;
                    assert_eq!(why(&f) == Why::Heard, on, "{home:?}");
                    n += 1;
                }
            }
        }
        assert_eq!(n, 16 * 256);
    }
}
