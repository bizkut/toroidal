//! D-STAR (DSTAR-2; its rules are in `ferrite_core::dstar` until the manual has the chapter): while the D-STAR screen
//! is open the chip for the chosen frequency receives it in narrow FM with the data set-up (the receive high-pass
//! and de-emphasis off, APRS-55's), and its audio goes to the decoder (EARO, PA2: the DSP task's D-STAR receiver,
//! `udstar`); the speaker stays off unless the monitor is latched; the other chip sleeps; watch, scans, Battery
//! Save's sleeps and the other decoders wait, as in ACARS. The relay never moves (`Cause::Auto`): the frequency is
//! the active slot's, whose path is already selected.

use super::*;

/// D-STAR's own index in [`Radio::tuned`] (after ACARS's). Past a `u8` mask's bits, so every mask by slot is taken
/// only from an index below `SLOTS` (the pager's and the APRS arming's too, since this index: `1 << 8` in a `u8`
/// wraps to slot A's bit in a release build).
pub(super) const DSTAR_TUNED: u8 = 8;

impl Radio {
    /// DSTAR-2: on (or retuned) at `f`, or off with 0: everything back as before (the next tick retunes the slots
    /// and the active slot's receive path).
    pub(super) async fn dstar_rx(&mut self, f: Freq10) {
        if f == 0 {
            if self.dstar.take().is_some() {
                self.dstar_voice_stop().await;
                self.tuned = [None; 2];
                self.live.mode = ModeLive::Off;
                speaker(false);
                let a = self.slots[self.active as usize].freq;
                self.select_rx(a, Cause::Auto).await;
                log(b"dstar off", 0);
            }
            return;
        }
        if self.dstar.replace(f).is_none() {
            // Battery Save's receivers awake (the tick steps it as busy); watch and scans don't run
            let a = self.save.activity(now_ms());
            self.apply(a).await;
            self.tuned = [None; 2];
            speaker(false);
            log(b"dstar on, khz ", f / 100);
        }
        if self.path.keyed().is_none() {
            self.dstar_tune(f).await;
        }
    }

    /// DSTAR-5: the voice stops (a key-up, the screen left): DAC1 is free when this returns. The DSP task sees the
    /// request at its next DAC half (8 ms; a frame's decoding more).
    pub(super) async fn dstar_voice_stop(&mut self) {
        use crate::tasks::dsp::{DSTAR_PLAY, DSTAR_STOP, VOICE_IDLE};
        use core::sync::atomic::Ordering::Relaxed;
        if DSTAR_PLAY.load(Relaxed) == VOICE_IDLE {
            return;
        }
        DSTAR_STOP.store(true, Relaxed);
        for _ in 0..100 {
            if DSTAR_PLAY.load(Relaxed) == VOICE_IDLE {
                break;
            }
            Timer::after_millis(1).await;
        }
    }

    /// The chip for `f` on it, the other asleep; the receive path to it.
    async fn dstar_tune(&mut self, f: Freq10) {
        let n = Sel::rx(f).chip();
        self.tune_chip(n, Some((DSTAR_TUNED, f))).await;
        self.tune_chip(n ^ 1, None).await;
        self.select_rx(f, Cause::Auto).await;
    }

    /// The tick while D-STAR listens (instead of watch and scans): keyed (PTT is still a key-up), the sequencer's
    /// checks; else the chip kept tuned, its audio always to the decoder (a transmission's bit sync must not wait
    /// for the squelch), the speaker only with the monitor latched.
    pub(super) async fn dstar_tick(&mut self) {
        let Some(f) = self.dstar else { return };
        let a = self.save.tick(now_ms(), true);
        self.apply(a).await;
        #[cfg(feature = "tx")]
        if self.path.keyed().is_some() {
            return self.tx_tick(now_ms() as u32).await;
        }
        self.dstar_tune(f).await; // only what changed (back after an unkey, which cleared `tuned`)
        let n = Sel::rx(f).chip();
        if !self.has(n) || self.tuned[n as usize] != Some((DSTAR_TUNED, f)) {
            self.live.mode = ModeLive::Dstar { freq: 0, rssi: -127, open: false };
            return;
        }
        let mut bk = self.chip(n);
        let (rssi, st) = (bk.rssi_dbm(), bk.status());
        // DSTAR-5: while the transmission's voice plays from DAC1 the chip's audio is off the line they share, and
        // the speaker is on whatever the monitor says
        let voice = crate::tasks::dsp::DSTAR_PLAY.load(core::sync::atomic::Ordering::Relaxed) == crate::tasks::dsp::VOICE_ON;
        bk.af_out(if voice { AfOut::Mute } else { AfOut::Normal });
        let heard = !(self.user_mute | self.user_off) & 1 << self.active != 0;
        let monitored = self.monitor & 1 << self.active != 0;
        speaker(heard && (voice || monitored) && !self.muted);
        self.live.mode = ModeLive::Dstar { freq: f, rssi, open: st.squelch_open };
    }
}
