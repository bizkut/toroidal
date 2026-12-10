//! Beeps.

use super::*;

impl Radio {
    /// DAC1 isn't free for a beep while keyed (an SSTV picture plays from it then: SSTV-5.6, a refusal beep during
    /// one stopped the playback's timer and DMA; the refused PTT no longer beeps at all).
    /// Nor while a D-STAR transmission's voice plays from it (DSTAR-5), nor while the CW keyer's screen is up (CW-2:
    /// the sidetone has it).
    pub(super) fn dac_taken(&self) -> bool {
        self.path.keyed().is_some() || crate::tasks::dsp::DSTAR_PLAY.load(core::sync::atomic::Ordering::Relaxed) != crate::tasks::dsp::VOICE_IDLE || self.cw_dac()
    }

    /// SND-11: a local beep from the MCU's DAC1 into the speaker amp, as stock's key beeps. The chips keep
    /// receiving; each tuned one only has its audio muted meanwhile (REG_47, `chip::beep_mute`), put back by the
    /// receive tick: no chip's mode, tone register or modem is touched (SND-11.1), so no decoder needs setting up
    /// again after it. Never while keyed. The task waits through it (at most `tonegen::BEEP_MAX_MS`).
    pub(super) async fn beep(&mut self, hz: u16, ms: u16) {
        let playing = SPEAKER_ON.load(core::sync::atomic::Ordering::Relaxed);
        if !ferrite_core::audioout::beep_plays(self.dac_taken(), playing, hz, ferrite_app::ALERT_HZ) {
            return;
        }
        // As stock (V0.27, Oct 12, 2026 trace): key beeps come from the MCU's DAC1 (PA4) into the speaker amp, not
        // a BK4829's tone generator (taking a receiving chip into tone mode and back squawked like a squelch break
        // on the radio). The chips keep receiving; the one passing audio is only muted for the beep (REG_47), and
        // the audio decision unmutes it on the next tick. Stock's order: DAC on, 30 ms, amp on; amp off, 30 ms,
        // DAC off.
        // SND-13: with audio already playing (a slot heard, the broadcast, HF), key and refusal beeps are skipped:
        // muting the chip and switching the amp off cut the audio and sounded rough on the radio (Oct 13, 2026).
        // The alert tone still sounds: the radio audio (chips and SI4732) is muted under it and put back after,
        // the amp left on.
        for n in 0..2u8 {
            if self.has(n) && self.tuned[n as usize].is_some() {
                radio_chip::beep_mute(&mut self.chip(n));
            }
        }
        // The SI4732 playing: the broadcast heard, or HF mode on the SI4732 (`hf`).
        let si_playing = playing && self.si.mode().is_some() && self.hf.map_or(self.si_heard, |h| h.si);
        if si_playing {
            let _ = self.si.mute(true, &mut BusyDelay);
        }
        crate::hal::tone::start(hz as u32, self.beep_level);
        Timer::after_millis(30).await;
        if !playing {
            speaker(true);
        }
        Timer::after_millis(ms.min(tonegen::BEEP_MAX_MS) as u64).await;
        if !playing {
            speaker(false);
        }
        Timer::after_millis(30).await;
        crate::hal::tone::stop();
        if si_playing {
            let _ = self.si.mute(false, &mut BusyDelay);
        }
        // The receive tick puts each chip's audio back; HF mode on chip 1 has no tick doing it (`hf`).
        if playing && self.hf.is_some_and(|h| !h.si) {
            self.chip(1).af_out(AfOut::Normal);
        }
        log(b"beep hz ", hz as u32);
    }

    /// TONE-21: the talk permit sequence from DAC1 to the speaker amplifier. Keyed (TONE-21.1, a voice key-up with
    /// the BK4829's microphone off): DAC1 through `tone::start`, which leaves channel 2 (the PA drive) as it is
    /// (TX-26.1), with PC12 (DAC1 into the microphone line) never set, so nothing reaches the transmitter; the
    /// speaker off with the sequence's end, then [`ferrite_core::permit::GUARD_MS`] of silence before the caller
    /// opens the microphone. `released` is asked every few ms and true stops it at once (TONE-21.2): the return is
    /// false then. Not keyed (TONE-21.4, the preview): as a chime, the chips' and the SI4732's audio muted under it,
    /// and nothing while keyed (SSTV-5.6: a data key-up may hold DAC1).
    pub(super) async fn permit_play(&mut self, keyed: bool, released: impl Fn() -> bool) -> bool {
        use ferrite_core::permit;
        let raw = self.permit;
        // The preview never while keyed (SSTV-5.6); the key-up's only on the voice key-up just made (the caller's).
        if !permit::any(&raw) || keyed != self.dac_taken() {
            return true;
        }
        // DAC1 on at `hz`, 0 off (a silence); channel 2 (the PA drive) kept as it is either way (TX-26.1).
        let tone = |hz: u16, level: u8| crate::hal::tone::start(hz as u32, level);
        let playing = SPEAKER_ON.load(core::sync::atomic::Ordering::Relaxed);
        let mut si_playing = false;
        if !keyed {
            for n in 0..2u8 {
                if self.has(n) && self.tuned[n as usize].is_some() {
                    radio_chip::beep_mute(&mut self.chip(n));
                }
            }
            si_playing = playing && self.si.mode().is_some() && self.hf.map_or(self.si_heard, |h| h.si);
            if si_playing {
                let _ = self.si.mute(true, &mut BusyDelay);
            }
        }
        // Waits `ms` in steps of 5, false as soon as `released` says so.
        async fn hold(ms: u16, released: &impl Fn() -> bool) -> bool {
            let mut left = ms;
            while left > 0 {
                if released() {
                    return false;
                }
                let d = left.min(5);
                Timer::after_millis(d as u64).await;
                left -= d;
            }
            !released()
        }
        let level = self.beep_level;
        speaker(true);
        let mut held = true;
        for (hz, ms) in permit::steps(&raw) {
            tone(hz, level); // 0 Hz: DAC1 off, a silence
            if !hold(ms, &released).await {
                held = false;
                break;
            }
        }
        tone(0, level);
        if keyed {
            // TONE-21.1: the speaker off with the tone's end, before the guard: DAC1 stopping and PB8 / the amp
            // switching each step the shared audio line, and the guard lets that settle while the mic is still off
            // (with the speaker off after the guard, the mic opened on its tail: a pop on air).
            speaker(false);
        }
        held = held && hold(permit::GUARD_MS, &released).await;
        if !keyed && !playing {
            speaker(false);
        }
        if si_playing {
            let _ = self.si.mute(false, &mut BusyDelay);
        }
        if playing && self.hf.is_some_and(|h| !h.si) {
            self.chip(1).af_out(AfOut::Normal);
        }
        log(b"permit ms ", permit::total_ms(&raw) as u32);
        held
    }

    /// APRS-6.1: a message sound, note by note from DAC1 with the amp on throughout (no amp click between notes).
    /// It sounds over received audio as the alert tone does (SND-13): the chips' and the SI4732's audio are muted
    /// under it and come back after. Never while keyed.
    pub(super) async fn chime(&mut self, i: u8, level: u8) {
        let packet = i == tonegen::CHIME_PACKET;
        let Some(notes) = tonegen::CHIMES.get(i as usize).filter(|n| packet || n[0].1 != 0) else { return };
        if self.dac_taken() {
            return;
        }
        self.dac_notes(notes, level.clamp(1, 11), packet).await; // 0 7 5 6, its own volume
        log(b"chime ", i as u32);
    }

    /// Notes from DAC1 with the amp on throughout (DAC on, 30 ms, amp on; the notes back to back, up to the first of
    /// 0 ms, Hz 0 a silence; amp off, 30 ms, DAC off): the chips' and the SI4732's audio muted under them and put
    /// back after (SND-13). `packet`: APRS-6.1's fake 1200 Bd burst first. The caller checks it isn't keyed.
    #[inline(never)]
    pub(super) async fn dac_notes(&mut self, notes: &[tonegen::Step], level: u8, packet: bool) {
        let playing = SPEAKER_ON.load(core::sync::atomic::Ordering::Relaxed);
        for n in 0..2u8 {
            if self.has(n) && self.tuned[n as usize].is_some() {
                radio_chip::beep_mute(&mut self.chip(n));
            }
        }
        let si_playing = playing && self.si.mode().is_some() && self.hf.map_or(self.si_heard, |h| h.si);
        if si_playing {
            let _ = self.si.mute(true, &mut BusyDelay);
        }
        crate::hal::tone::start(if packet { 1200 } else { notes[0].0.max(1) as u32 }, level);
        Timer::after_millis(30).await;
        if !playing {
            speaker(true);
        }
        if packet {
            // APRS-6.1: Packet, a fake 1200 Bd burst, the bits 1 ms each
            for _ in 0..tonegen::PACKET_REPEAT {
                for &(hz, bits) in tonegen::PACKET.iter() {
                    crate::hal::tone::start(hz as u32, level);
                    Timer::after_micros(bits as u64 * 1000).await;
                }
            }
        }
        for &(hz, ms) in notes.iter().take_while(|n| n.1 != 0) {
            if hz == 0 {
                crate::hal::tone::stop();
            } else {
                crate::hal::tone::start(hz as u32, level);
            }
            Timer::after_millis(ms as u64).await;
        }
        if !playing {
            speaker(false);
        }
        Timer::after_millis(30).await;
        crate::hal::tone::stop();
        if si_playing {
            let _ = self.si.mute(false, &mut BusyDelay);
        }
        if playing && self.hf.is_some_and(|h| !h.si) {
            self.chip(1).af_out(AfOut::Normal);
        }
    }

    /// BOOT-18: the boot sound under the boot animation that started at `at` (ms since power-on), step by step from
    /// DAC1 (`tonegen::BOOT_SOUND`), one tone at a time, each step at its time from `at`: if this task gets the
    /// command late (its own start-up runs first) the steps already past are skipped, so the sound stays with the
    /// picture, and none at all once too little is left. The key beep's order: DAC on, 30 ms, amp on; amp off,
    /// 30 ms, DAC off. Here, not in the UI task, because this task owns the amp (its tick switches it every pass).
    /// Nothing over audio already playing, and never while keyed. The task waits through it (at most about 1.5 s,
    /// once, at power-on): commands queue meanwhile.
    pub(super) async fn boot_sound(&mut self, at: u32) {
        let since = || (now_ms() as u32).wrapping_sub(at);
        let end = tonegen::boot_sound_end();
        let playing = SPEAKER_ON.load(core::sync::atomic::Ordering::Relaxed);
        if self.dac_taken() || playing || since() > end.saturating_sub(100) {
            return;
        }
        for n in 0..2u8 {
            if self.has(n) && self.tuned[n as usize].is_some() {
                radio_chip::beep_mute(&mut self.chip(n));
            }
        }
        // The DAC on 30 ms before the first note is heard (or at once when late), the amp after it.
        let t0 = Instant::from_millis(at as u64);
        let first = tonegen::BOOT_SOUND_AT - 30;
        Timer::at(t0 + embassy_time::Duration::from_millis(first as u64)).await;
        let Some((mut i, _)) = tonegen::boot_sound_step(since().max(tonegen::BOOT_SOUND_AT)) else { return };
        let (hz, level, _) = tonegen::BOOT_SOUND[i];
        crate::hal::tone::start(hz as u32, level);
        Timer::after_millis(30).await;
        speaker(true);
        let mut on = (hz, level);
        while let Some((k, until)) = tonegen::boot_sound_step(since()) {
            i = k;
            let (hz, level, _) = tonegen::BOOT_SOUND[i];
            if (hz, level) != on {
                crate::hal::tone::start(hz as u32, level);
                on = (hz, level);
            }
            Timer::at(t0 + embassy_time::Duration::from_millis(until as u64)).await;
        }
        speaker(false);
        Timer::after_millis(30).await;
        crate::hal::tone::stop();
        log(b"boot sound to step ", i as u32);
    }
}
