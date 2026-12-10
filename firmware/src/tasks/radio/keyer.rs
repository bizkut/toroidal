//! The CW keyer (the rules are CW-1 to CW-7 in `ferrite_core::keyer`, whose `Cw` decides; this carries it out):
//! while its screen is up this task reads the paddles itself every millisecond and steps the keyer on its wait, as
//! the DTMF dialler is stepped (`Radio::dial_step`): a step never waits for an element, so a command, an unkey or the
//! tick is taken between two steps (MODE-7).
//!
//! - Practice (CW-2): the sidetone from DAC1 (`hal::tone`, the beep's) into the speaker amp at the beep volume. DAC1
//!   comes on, paused, with the screen and the amp 30 ms after it (as a beep's); each element runs and pauses the
//!   tone's timer (`tone::pause`), so DAC1 holds its level between elements and nothing steps to click; at the end
//!   the amp goes off, then DAC1 30 ms later. Practice's acts are the sidetone's: it has no key-up to ask for.
//! - On air (CW-6, the `tx` build's): DAC1 and the amp are let go at arming. The first element keys up through
//!   [`Radio::transmit`], PTT's own (`Tx::keyer` keeps the microphone off and plays no talk permit), then the keyed
//!   chip's tone generator carries the tone (`tones_begin`: TONE-19's deviation, tone transmit) with its sidetone
//!   (REG_47's route) on the speaker; each edge is one write of the tone register (`tone_tx`). At the hang the
//!   release unkeys (`keyer::over_cfg`: no end tone or CW ID); leaving the screen or disarming cuts at once.

use super::*;
use ferrite_core::keyer::{Act, Cfg, Cw, CwLive, BUILT, POLL_MS};

// CW-7: this module is compiled where the keyer is built (not the bench build: `super`).
const _: () = assert!(BUILT, "the keyer's builds");

/// CW-3: a tick due this close to one of the keyer's own times waits until just after it, so its register reads
/// don't land on an element's edge (an element is 30 ms or more: the tick is never held more than this once).
const CW_GUARD_MS: u32 = 5;

/// The keyer while its screen is up: its state, the tone's pitch (Hz), and on air the slot and the plan every
/// key-up uses (frequency, region, Extend TX, confirmed).
#[derive(Clone, Copy)]
pub(super) struct CwRun {
    cw: Cw,
    pitch: u16,
    #[cfg(feature = "tx")]
    air: Option<(u8, (Freq10, Region, bool, bool))>,
}

/// CW-2: the practice sidetone holds the speaker amp on for the keyer's screen, whatever the receive audio says.
static SIDETONE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// The amp's part the sidetone holds ([`speaker`] takes it in).
pub(super) fn sidetone_held() -> bool {
    SIDETONE.load(core::sync::atomic::Ordering::Relaxed)
}

fn sidetone_amp(on: bool) {
    SIDETONE.store(on, core::sync::atomic::Ordering::Relaxed);
    speaker(SPEAKER_ON.load(core::sync::atomic::Ordering::Relaxed));
}

/// CW-3: the keys as the keyer reads them, straight from their pins (low when pressed): PTT A (PE3) or the side
/// connector's PTT line (PE6), and SIDE1 (PE5).
fn paddles() -> (bool, bool) {
    use crate::board::{KEY_DIRECT0, KEY_PTT, KEY_SIDE2};
    (!KEY_PTT.read() || !KEY_SIDE2.read(), !KEY_DIRECT0.read())
}

impl Radio {
    /// The keyer's screen is up: DAC1 and the amp take the sidetone (CW-2).
    pub(super) fn cw_dac(&self) -> bool {
        self.cw.is_some()
    }

    /// The key-up now is the keyer's (CW-6: `Tx::keyer`).
    #[cfg(feature = "tx")]
    pub(super) fn cw_keyed(&self) -> bool {
        self.tx.keyer
    }

    /// The keyer's report in the snapshot (a new one when another mode's is there).
    fn cw_live(&self) -> CwLive {
        match self.live.mode {
            ModeLive::Cw(c) => c,
            _ => CwLive::default(),
        }
    }

    /// [`RadioCmd::Keyer`]: practice from the screen's start, new settings or on air (CW-6, with the plan sent just
    /// before) while it runs, or the end (`wpm` 0: a carrier the keyer has up cut at once).
    pub(super) async fn keyer(&mut self, wpm: u8, flags: u8, pitch: u16) {
        if wpm == 0 {
            let Some(run) = self.cw.take() else { return };
            if run.cw.end() {
                self.cw_cut().await;
            } else if !run.cw.air() {
                self.sidetone_down().await;
            }
            if matches!(self.live.mode, ModeLive::Cw(_)) {
                self.live.mode = ModeLive::Off;
            }
            return log(b"cw keyer off", 0);
        }
        let cfg = Cfg::from_flags(wpm, flags);
        let Some(mut run) = self.cw else {
            #[cfg(feature = "tx")]
            let run = CwRun { cw: Cw::new(cfg), pitch, air: None };
            #[cfg(not(feature = "tx"))]
            let run = CwRun { cw: Cw::new(cfg), pitch };
            self.cw = Some(run);
            self.live.mode = ModeLive::Cw(CwLive::default());
            self.sidetone_up(pitch).await;
            return log(b"cw keyer on, wpm ", wpm as u32);
        };
        // CW-6: on air only in the transmit build, and only with a plan to key up on (taken now, kept while armed)
        #[cfg(feature = "tx")]
        let air = flags & ferrite_core::keyer::AIR != 0 && (run.air.is_some() || self.tx.plan.is_some());
        #[cfg(not(feature = "tx"))]
        let air = false;
        #[cfg(feature = "tx")]
        if air && run.air.is_none() {
            run.air = self.tx.plan.take().map(|p| (ferrite_core::keyer::air_slot(flags), p));
        }
        let mut live = self.cw_live();
        let c = run.cw.set(cfg, air, &mut live);
        self.live.mode = ModeLive::Cw(live);
        let retune = pitch != run.pitch;
        run.pitch = pitch;
        self.cw = Some(run);
        if c.cut {
            self.cw_cut().await;
        }
        match c.practice {
            Some(true) => {
                #[cfg(feature = "tx")]
                if let Some(r) = self.cw.as_mut() {
                    r.air = None;
                }
                self.sidetone_up(pitch).await;
                log(b"cw practice", 0);
            }
            Some(false) => {
                self.sidetone_down().await;
                log(b"cw on air", 0);
            }
            None if retune && !air => self.sidetone_tone(pitch),
            None => {}
        }
    }

    /// Power off (TX-33's unkey already done): nothing of the keyer's left on.
    pub(super) fn keyer_shutdown(&mut self) {
        if self.cw.take().is_some() {
            sidetone_amp(false);
            crate::hal::tone::stop();
        }
    }

    /// CW-2: the sidetone's DAC tone at `pitch`, paused (an element runs it: [`Radio::sidetone_key`]).
    fn sidetone_tone(&self, pitch: u16) {
        crate::hal::tone::start(pitch as u32, self.beep_level);
        crate::hal::tone::pause(true);
    }

    /// CW-2: an element's edge in practice: the tone's timer runs or pauses (DAC1 holds its level between).
    fn sidetone_key(&self, on: bool) {
        crate::hal::tone::pause(!on);
    }

    /// CW-2: DAC1 on with the tone paused, the amp 30 ms after (as a beep's order).
    async fn sidetone_up(&mut self, pitch: u16) {
        self.sidetone_tone(pitch);
        Timer::after_millis(30).await;
        sidetone_amp(true);
    }

    /// CW-2: the amp off, DAC1 off 30 ms after.
    async fn sidetone_down(&mut self) {
        sidetone_amp(false);
        Timer::after_millis(30).await;
        crate::hal::tone::stop();
    }

    /// When the keyer must be stepped next (the main loop's wait): the poll, or one of its own times if sooner.
    pub(super) fn cw_due(&self) -> Option<u64> {
        let run = self.cw.as_ref()?;
        let now = now_ms();
        let poll = now + POLL_MS as u64;
        Some(run.cw.due().map_or(poll, |d| poll.min(now + ms_until(d))))
    }

    /// CW-3: the tick due at `at` (ms) waits until just after one of the keyer's own times within [`CW_GUARD_MS`].
    pub(super) fn cw_defer(&self, at: u64) -> u64 {
        match self.cw.as_ref().and_then(|r| r.cw.due()) {
            Some(d) if ms_until(d) <= CW_GUARD_MS as u64 => at.max(now_ms() + ms_until(d) + 1),
            _ => at,
        }
    }

    /// CW-3: the paddles read and the keyer stepped, as often as it has something to say, and what it says carried
    /// out. True when the screen's report changed.
    pub(super) async fn cw_step(&mut self) -> bool {
        let Some(mut run) = self.cw else { return false };
        crate::restart::mark_radio(ferrite_core::hangmark::radio::CW);
        let (a, b) = paddles();
        let mut live = self.cw_live();
        let was = live;
        let now = now_ms() as u32;
        #[cfg(feature = "tx")]
        let keyed = self.tx.keyer;
        #[cfg(not(feature = "tx"))]
        let keyed = false;
        let mut practise = false;
        while let Some(act) = run.cw.step(now, a, b, keyed, &mut live) {
            match act {
                Act::Side(on) => self.sidetone_key(on),
                Act::Practice => practise = true,
                #[cfg(feature = "tx")]
                Act::KeyUp => {
                    let ok = match run.air {
                        Some((slot, plan)) => self.cw_key_up(slot, plan).await,
                        None => false,
                    };
                    practise |= run.cw.key_up(now_ms() as u32, ok, &mut live);
                }
                #[cfg(feature = "tx")]
                Act::Tone(on) => self.cw_tone(on, run.pitch),
                #[cfg(feature = "tx")]
                Act::Unkey => {
                    if let Some((slot, _)) = run.air {
                        self.cw_unkey(slot).await;
                    }
                    run.cw.unkeyed();
                }
                #[cfg(not(feature = "tx"))]
                Act::KeyUp | Act::Tone(_) | Act::Unkey => {}
            }
        }
        if practise {
            // CW-6: the air ended without the keyer, or its key-up was refused: practice, and the radio says why
            #[cfg(feature = "tx")]
            {
                run.air = None;
            }
            self.cw = Some(run);
            self.live.mode = ModeLive::Cw(live);
            self.sidetone_up(run.pitch).await;
            return true;
        }
        self.cw = Some(run);
        if live != was {
            self.live.mode = ModeLive::Cw(live);
            return true;
        }
        false
    }
}

/// CW-6: on air (the `tx` build's).
#[cfg(feature = "tx")]
impl Radio {
    /// The keyer's key-up: PTT's own ([`Radio::transmit`]) on the armed plan, then the generator to tone transmit
    /// with its sidetone heard. False when it was refused or faulted (the reason is in the report).
    async fn cw_key_up(&mut self, slot: u8, plan: (Freq10, Region, bool, bool)) -> bool {
        self.tx.plan = Some(plan);
        self.tx.keyer = true;
        self.transmit(slot, true, None).await;
        let Some(n) = self.tx.chip.filter(|&n| self.live.tx.keyed && self.has(n)) else {
            self.tx.keyer = false;
            return false;
        };
        radio_chip::tones_begin(&mut self.chip(n));
        self.chip(n).sidetone(true);
        speaker(true);
        true
    }

    /// The tone on the carrier (and the sidetone with it): one write of the tone register.
    fn cw_tone(&mut self, on: bool, hz: u16) {
        if let Some(n) = self.tx.chip.filter(|&n| self.tx.keyer && self.has(n)) {
            self.chip(n).tone_tx(if on { hz as u32 } else { 0 });
        }
    }

    /// The hang's unkey: the release, as PTT up's.
    async fn cw_unkey(&mut self, slot: u8) {
        if !self.tx.keyer {
            return;
        }
        if let Some(n) = self.tx.chip.filter(|&n| self.has(n)) {
            radio_chip::tones_end(&mut self.chip(n));
        }
        self.transmit(slot, false, None).await;
    }
}

impl Radio {
    /// The keyer's carrier dropped at once (leaving the screen, disarming): a cut, as the timeout's.
    async fn cw_cut(&mut self) {
        #[cfg(feature = "tx")]
        if self.tx.keyer {
            if let Some(n) = self.tx.chip.filter(|&n| self.has(n)) {
                radio_chip::tones_end(&mut self.chip(n));
            }
            self.transmit_cut().await;
        }
    }
}

/// How long until `at` (wrapping ms), 0 when past.
fn ms_until(at: u32) -> u64 {
    let left = at.wrapping_sub(now_ms() as u32);
    if left > u32::MAX / 2 { 0 } else { left as u64 }
}
