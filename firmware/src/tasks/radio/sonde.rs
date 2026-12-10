//! Radiosondes (SONDE-2; the rules are in `ferrite_core::sonde`): while the Radiosondes screen is open the chip for
//! its frequency receives in narrow FM with the data set-up (the receive high-pass and de-emphasis off, APRS-55's),
//! and its audio goes to the decoder (EARO, PA2: the DSP task's sonde receiver, `usonde`); the speaker stays off
//! unless the monitor is latched; the other chip sleeps; watch, scans, Battery Save's sleeps and the other decoders
//! wait, as in D-STAR. The receive path follows the frequency (`Cause::Auto`): the screen tunes inside 400 to
//! 406 MHz whatever the active slot's band is.

use super::*;

/// The sondes' own index in [`Radio::tuned`] (after D-STAR's). Past a `u8` mask's bits, like D-STAR's.
pub(super) const SONDE_TUNED: u8 = 9;

impl Radio {
    /// SONDE-2: on (or retuned) at `f`, or off with 0: everything back as before (the next tick retunes the slots
    /// and the active slot's receive path).
    pub(super) async fn sonde_rx(&mut self, f: Freq10) {
        if f == 0 {
            if self.sonde.take().is_some() {
                self.tuned = [None; 2];
                self.live.mode = ModeLive::Off;
                speaker(false);
                let a = self.slots[self.active as usize].freq;
                self.select_rx(a, Cause::Auto).await;
                log(b"sonde off", 0);
            }
            return;
        }
        if self.sonde.replace(f).is_none() {
            // Battery Save's receivers awake (the tick steps it as busy); watch and scans don't run
            let a = self.save.activity(now_ms());
            self.apply(a).await;
            self.tuned = [None; 2];
            speaker(false);
            log(b"sonde on, khz ", f / 100);
        }
        if self.path.keyed().is_none() {
            self.sonde_tune(f).await;
        }
    }

    /// The chip for `f` on it, the other asleep; the receive path to it.
    async fn sonde_tune(&mut self, f: Freq10) {
        let n = Sel::rx(f).chip();
        self.tune_chip(n, Some((SONDE_TUNED, f))).await;
        self.tune_chip(n ^ 1, None).await;
        self.select_rx(f, Cause::Auto).await;
    }

    /// The tick while the sondes' screen listens (instead of watch and scans): keyed (PTT is still a key-up), the
    /// sequencer's checks; else the chip kept tuned, its audio always to the decoder (an RS41's burst must not wait
    /// for the squelch), the speaker only with the monitor latched.
    pub(super) async fn sonde_tick(&mut self) {
        let Some(f) = self.sonde else { return };
        let a = self.save.tick(now_ms(), true);
        self.apply(a).await;
        #[cfg(feature = "tx")]
        if self.path.keyed().is_some() {
            return self.tx_tick(now_ms() as u32).await;
        }
        self.sonde_tune(f).await; // only what changed (back after an unkey, which cleared `tuned`)
        let n = Sel::rx(f).chip();
        if !self.has(n) || self.tuned[n as usize] != Some((SONDE_TUNED, f)) {
            self.live.mode = ModeLive::Sonde { freq: 0, rssi: -127, open: false };
            return;
        }
        let mut bk = self.chip(n);
        let (rssi, st) = (bk.rssi_dbm(), bk.status());
        bk.af_out(AfOut::Normal);
        let heard = !(self.user_mute | self.user_off) & 1 << self.active != 0;
        let monitored = self.monitor & 1 << self.active != 0;
        speaker(heard && monitored && !self.muted);
        self.live.mode = ModeLive::Sonde { freq: f, rssi, open: st.squelch_open };
    }
}
