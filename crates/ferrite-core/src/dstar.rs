//! D-STAR digital voice, received (the decoder: `udstar`; the vocoder: `umbe`): the decoder slot's D-STAR state,
//! which hands a transmission's voice frames on to be recorded and plays them back from the tape
//! ([`crate::dstartape`]), and what crosses from the DSP task to the UI task.
//!
//! The manual's chapter for it isn't written yet. Until it is, these are the rules the code follows and the tests
//! name:
//!
//! - **DSTAR-1:** MENU 3 9 opens the D-STAR screen.
//! - **DSTAR-2:** While the screen is open the radio listens for D-STAR on the active slot's frequency: narrow FM,
//!   the receive high-pass and de-emphasis off, the audio to the decoder whatever the squelch says. The speaker
//!   stays off unless the monitor is latched (the signal is a hiss). The other chip sleeps; watch, scans, Battery
//!   Save's sleeps and the other decoders wait, as for ACARS. BACK leaves, and everything resumes. Not in Low Power
//!   Mode.
//! - **DSTAR-3:** The decoder runs once the radio says it listens there. A transmission's header gives who sends it
//!   (callsign and the four characters after the slash), who it is for and the repeaters it goes by; the data beside
//!   the voice gives the 20-character message, and the header again for a transmission joined part-way.
//! - **DSTAR-4:** The screen lists the stations heard since power-on, the newest first, eight kept (RAM only), each
//!   with what its last transmission said and how long ago; and says whether a transmission is being received now.
//! - **DSTAR-5:** A transmission's voice is recorded as it is received, on a tape in the SPI flash
//!   ([`crate::layout::DSTAR_TAPE`]: 3.6 minutes; of a longer one, its end), and played through the speaker 0.3 s
//!   after it ends ([`PLAY_AFTER_MS`]); one under half a second ([`PLAY_MIN_FRAMES`]: a repeater's reply) is not.
//!   The radio's own audio is muted and nothing is received while it plays (the signal and the speaker share a
//!   line); a key-up or leaving the screen stops it, and a transmission that has started by then is received
//!   instead. The speaker stays off on a slot that is muted or turned off. Nothing plays on a radio whose SPI flash
//!   can't be written. Of a transmission that was lost (it never sent its end), the frames after its last good one
//!   are noise and are not played. The tape is not kept: the next transmissions go over it, and nothing reads it
//!   after a power-off.
//! - **DSTAR-6:** A position sent beside the voice is kept with its station: a D-PRS sentence (an APRS position
//!   behind `$$CRC` and a CRC that must match) or GPS sentences (`$GPRMC`, `$GPGGA`, their checksums right and a
//!   fix in them). The screen shows it as it shows an APRS station's.

pub use udstar;
use udstar::{End, Event, Header, Receiver};

/// Data bytes a [`Heard::Data`] carries at the most.
pub const DATA: usize = 40;

/// The message's length.
pub const MESSAGE: usize = udstar::slow::MESSAGE;

/// A voice frame's bytes as sent: 72 bits.
pub const FRAME: usize = udstar::VOICE_BITS / 8;
/// A voice frame as sent.
pub type Frame = [u8; FRAME];

/// Voice frames a [`Heard::Voice`] carries at the most.
pub const CHUNK: usize = 4;
/// The voice frames that wait in the decoder slot: on their way to the tape as they are received (the UI task
/// takes them when it has a turn, the SPI flash when it has finished an erase), and read ahead from the tape as
/// they are played: 7.2 s. As many as fit the slot beside the receiver and the vocoder without the slot growing
/// past its largest decoder, SSTV's (`decoders`' check): the radio has no RAM to give it (`tools/stackcheck.py
/// --nested`).
pub const FIFO_FRAMES: usize = 360;
/// DSTAR-5: a transmission shorter than this is not played (frames: half a second).
pub const PLAY_MIN_FRAMES: u16 = 25;
/// DSTAR-5: how long after a transmission's end its voice plays.
pub const PLAY_AFTER_MS: u32 = 300;
/// The DAC's rate while the voice plays: twice the vocoder's 8000 samples/s, each sample and the one half-way to
/// the next.
pub const PLAY_HZ: u32 = 2 * umbe::RATE_HZ;
/// The vocoder's samples to the DAC's 16 bits: mbelib's own 7 clips one sample in thirty of real speech; this
/// leaves it room. The volume knob, after the amplifier's input, sets how loud.
const PLAY_GAIN: f32 = 4.0;

/// What the decoder heard, for the UI task (DSTAR-3, DSTAR-5, DSTAR-6): 42 bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Heard {
    /// A transmission starts with this header (`again` false; `wrong`: the bits corrected, of 660), or this is its
    /// copy from the data frames (`again` true: the transmission may have been joined part-way).
    Header { header: Header, wrong: u16, again: bool },
    /// A transmission is there whose header was not received.
    Sync,
    /// The transmission's 20-character message.
    Message([u8; MESSAGE]),
    /// The transmission ended.
    End(End),
    /// DSTAR-5: its next `n` voice frames, for the tape (the first `n` of `frames`); `last`: its last ones (with
    /// none, if the others had all gone), and then `cut`: how many frames at its end are noise, not voice (a
    /// transmission that was lost: the frames after its last good one). These come in order and none is dropped;
    /// the transmission's other news may pass them.
    Voice { n: u8, last: bool, cut: u16, frames: [u8; CHUNK * FRAME] },
    /// DSTAR-6: the next `n` bytes of the data sent beside the voice (GPS sentences, D-PRS: text lines), in order.
    /// Some may be missing (a busy UI task): whoever reads them checks each line's own checksum.
    Data { n: u8, bytes: [u8; DATA] },
    /// DSTAR-5: its voice starts playing: this many frames of 20 ms. Nothing is received until [`Heard::Played`].
    Play { frames: u16 },
    /// DSTAR-5: the voice has played (or was stopped): the radio listens again.
    Played,
}

impl Heard {
    /// A decoder's event as the UI task takes it; None for the ones it doesn't (voice frames, which go by
    /// [`Rx::chunk`]; data bytes).
    pub fn of(e: &Event) -> Option<Heard> {
        Some(match *e {
            Event::Header { header, wrong, again } => Heard::Header { header, wrong, again },
            Event::Sync => Heard::Sync,
            Event::Message(m) => Heard::Message(*m),
            Event::End(end) => Heard::End(end),
            Event::Voice(_) | Event::Data(_) => return None,
        })
    }
}

/// Voice frames in order, [`FIFO_FRAMES`] at the most: one more then pushes the oldest out.
struct Fifo {
    frames: [Frame; FIFO_FRAMES],
    /// Where the next frame goes, and how many wait.
    next: u16,
    len: u16,
}

impl Fifo {
    const fn new() -> Self {
        Fifo { frames: [[0; FRAME]; FIFO_FRAMES], next: 0, len: 0 }
    }

    fn clear(&mut self) {
        (self.next, self.len) = (0, 0);
    }

    fn push(&mut self, f: &Frame) {
        self.frames[self.next as usize] = *f;
        self.next = (self.next + 1) % FIFO_FRAMES as u16;
        self.len = (self.len + 1).min(FIFO_FRAMES as u16);
    }

    /// The oldest frame, taken off.
    fn take(&mut self) -> Option<Frame> {
        if self.len == 0 {
            return None;
        }
        let at = (self.next as usize + FIFO_FRAMES - self.len as usize) % FIFO_FRAMES;
        self.len -= 1;
        Some(self.frames[at])
    }
}

/// Decoded samples kept ahead of the DAC: what one DAC half takes (64 at the most asked of [`Rx::play_ahead`]),
/// and a frame on top.
const AHEAD: usize = 64 + umbe::SAMPLES;

/// The decoder slot's D-STAR state (DSTAR-3, DSTAR-5): the receiver, the voice frames in waiting, and the vocoder
/// that plays them.
pub struct Rx {
    rx: Receiver,
    fifo: Fifo,
    /// The frames in waiting that are the end of a transmission that has ended (they go out before any others,
    /// the last of them marked); None once they have, and while one is received.
    tail: Option<u16>,
    /// The frames in a row, up to the last one received, that look like noise (more than 2 bits from their Golay
    /// codewords, `umbe::frame::distance`: noise nearly always is, a frame received well never); and of the
    /// transmission that ended, how many at its end are noise.
    bad: u16,
    cut: u16,
    /// DSTAR-6: data bytes waiting to go as a [`Heard::Data`].
    data: [u8; DATA],
    data_len: u8,
    voice: umbe::Decoder,
    /// Decoded samples not yet played: `have` of them from `pcm[0]`, and the last one played.
    pcm: [i16; AHEAD],
    have: u8,
    last: i16,
}

impl Rx {
    /// `rate_hz`: the decoder's audio rate (19200 to 48000 samples/s).
    pub const fn new(rate_hz: u32) -> Self {
        Rx {
            rx: Receiver::new(rate_hz),
            fifo: Fifo::new(),
            tail: None,
            bad: 0,
            cut: 0,
            data: [0; DATA],
            data_len: 0,
            voice: umbe::Decoder::new(),
            pcm: [0; AHEAD],
            have: 0,
            last: 0,
        }
    }

    /// One sample of discriminator audio: the receiver's news to `found`, the voice frames into waiting for
    /// [`Rx::chunk`], the data bytes for [`Rx::data`].
    pub fn push(&mut self, x: i16, mut found: impl FnMut(Heard)) {
        let Rx { rx, fifo, tail, bad, cut, data, data_len, .. } = self;
        rx.push(x, |e| {
            match e {
                Event::Voice(f) => {
                    fifo.push(f);
                    *bad = if umbe::frame::distance(f) > 2 { bad.saturating_add(1) } else { 0 };
                }
                Event::Data(d) => {
                    // (bytes past what waits are dropped: the line they belong to fails its checksum)
                    let at = *data_len as usize;
                    let n = d.len().min(DATA - at);
                    data[at..at + n].copy_from_slice(&d[..n]);
                    *data_len += n as u8;
                }
                // DSTAR-5: lost, the frames since the last good one are noise; ended, they are all its voice
                Event::End(end) => (*tail, *cut, *bad) = (Some(fifo.len), if end == End::Lost { *bad } else { 0 }, 0),
                Event::Header { again: false, .. } | Event::Sync => *bad = 0,
                _ => {}
            }
            if let Some(h) = Heard::of(&e) {
                found(h);
            }
        });
    }

    /// DSTAR-6: the data bytes that wait, once there are nearly [`DATA`] of them or the transmission is over. The
    /// caller sends them if it has room to, and drops them if not.
    pub fn data(&mut self) -> Option<Heard> {
        let n = self.data_len;
        if n == 0 || (n as usize) + 5 <= DATA && self.rx.busy() {
            return None;
        }
        self.data_len = 0;
        Some(Heard::Data { n, bytes: self.data })
    }

    /// A transmission is being received.
    pub fn busy(&self) -> bool {
        self.rx.busy()
    }

    /// DSTAR-5: the next voice frames for the tape, when there are [`CHUNK`] of them or the transmission has
    /// ended: the caller sends each as it has room to (none may be dropped: the frames wait here meanwhile, the
    /// oldest lost only past [`FIFO_FRAMES`]).
    pub fn chunk(&mut self) -> Option<Heard> {
        // an ended transmission's frames first, never mixed with the next one's
        let tail = self.tail.map(|t| t.min(self.fifo.len));
        let n = match tail {
            Some(t) => t.min(CHUNK as u16),
            None if self.fifo.len as usize >= CHUNK => CHUNK as u16,
            None => return None,
        };
        let mut frames = [0; CHUNK * FRAME];
        for k in 0..n as usize {
            if let Some(f) = self.fifo.take() {
                frames[k * FRAME..(k + 1) * FRAME].copy_from_slice(&f);
            }
        }
        let last = tail.is_some_and(|t| t == n);
        self.tail = tail.map(|t| t - n).filter(|_| !last);
        Some(Heard::Voice { n: n as u8, last, cut: if last { self.cut } else { 0 }, frames })
    }

    /// The tape starts playing: the vocoder fresh, as at a transmission's start, and nothing in waiting. (The
    /// receiver starts over too: nothing is heard meanwhile.)
    pub fn play_start(&mut self) {
        self.fifo.clear();
        (self.tail, self.bad, self.cut, self.data_len) = (None, 0, 0, 0);
        self.voice.reset();
        (self.have, self.last) = (0, 0);
        self.rx.flush(|_| {});
    }

    /// How many more frames read from the tape can wait to be played.
    pub fn play_room(&self) -> usize {
        FIFO_FRAMES - self.fifo.len as usize
    }

    /// The tape's next frame, read ahead of its turn.
    pub fn play_feed(&mut self, f: &Frame) {
        self.fifo.push(f);
    }

    /// Every frame fed has been played.
    pub fn play_done(&self) -> bool {
        self.have == 0 && self.fifo.len == 0
    }

    /// One more frame decoded ahead when fewer samples wait than the next [`Rx::play_fill`] of `need` DAC samples
    /// takes: called after a fill, so the decoding (a few ms) is done before the DAC asks again.
    pub fn play_ahead(&mut self, need: usize) {
        if (self.have as usize) < need.div_ceil(2) && self.have as usize + umbe::SAMPLES <= AHEAD {
            self.decode();
        }
    }

    /// The next frame in waiting decoded behind the samples that wait; false when none waits.
    #[inline(never)]
    fn decode(&mut self) -> bool {
        let Some(frame) = self.fifo.take() else { return false };
        let mut out = [0f32; umbe::SAMPLES];
        self.voice.decode_f32(&frame, &mut out);
        let at = self.have as usize;
        for (p, x) in self.pcm[at..at + umbe::SAMPLES].iter_mut().zip(out) {
            *p = (x * PLAY_GAIN).clamp(-32_760.0, 32_760.0) as i16;
        }
        self.have += umbe::SAMPLES as u8;
        true
    }

    /// The next DAC samples at [`PLAY_HZ`] (12-bit codes, an even number of them): each of the vocoder's samples
    /// behind the one half-way to it; mid-scale where no frame waits (the tape's end, or its next frames not read
    /// yet).
    pub fn play_fill(&mut self, out: &mut [u16]) {
        let mut more = true;
        let mut used = 0;
        for pair in out.as_chunks_mut::<2>().0 {
            if more && used == self.have as usize {
                // (only when the caller didn't decode ahead: the first fills)
                (self.have, used) = (0, 0);
                more = self.decode();
            }
            let s = if more { self.pcm[used] } else { 0 };
            used += more as usize;
            pair[0] = crate::audio::to_dac(((self.last as i32 + s as i32) / 2) as i16);
            pair[1] = crate::audio::to_dac(s);
            self.last = s;
        }
        self.pcm.copy_within(used..self.have as usize, 0);
        self.have -= used as u8;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    extern crate std;
    use super::*;
    use crate::decoders::RATE_HZ;
    use std::vec::Vec;

    pub(crate) fn header() -> Header {
        Header { flags: [0; 3], rpt2: *b"DIRECT  ", rpt1: *b"DIRECT  ", ur: *b"CQCQCQ  ", my: *b"VA7XYZ  ", suffix: *b"FERR" }
    }

    /// Voice frame `n` of the test transmissions: any bits (the vocoder takes them as frames with errors).
    pub(crate) fn frame(n: usize) -> Frame {
        core::array::from_fn(|i| (n as u8).wrapping_mul(37).wrapping_add(i as u8 * 11) ^ 0x5A ^ (n >> 8) as u8)
    }

    /// A transmission of voice frames `from..to` as the slot hears it (square bits, five samples each), with its
    /// end pattern, then `quiet_ms` of nothing.
    pub(crate) fn audio(from: usize, to: usize, quiet_ms: u32) -> Vec<i16> {
        let mut bits = Vec::new();
        udstar::encode::start(&header(), |b| bits.push(b));
        let mut data = udstar::encode::DataFrames::new();
        for n in from..to {
            let d = data.next(|| udstar::slow::NO_DATA);
            udstar::encode::frame(&frame(n), d, |b| bits.push(b));
        }
        bits.truncate(bits.len() - 24);
        udstar::encode::end(|b| bits.push(b));
        bits.iter().flat_map(|&b| [if b { 3000 } else { -3000 }; 5]).chain((0..quiet_ms * RATE_HZ / 1000).map(|_| 0)).collect()
    }

    /// The audio heard: the news, and the chunks taken as the DSP task takes them (after every block of 64).
    fn hear(rx: &mut Rx, audio: &[i16]) -> (Vec<Heard>, Vec<Heard>) {
        let (mut news, mut chunks) = (Vec::new(), Vec::new());
        for block in audio.chunks(64) {
            block.iter().for_each(|&x| rx.push(x, |h| news.push(h)));
            while let Some(c) = rx.chunk() {
                chunks.push(c);
            }
        }
        (news, chunks)
    }

    /// The frames in `chunks`, in order.
    pub(crate) fn frames_of(chunks: &[Heard]) -> Vec<Frame> {
        let mut out = Vec::new();
        for c in chunks {
            let Heard::Voice { n, frames, .. } = c else { panic!("{c:?}") };
            out.extend(frames.as_chunks::<FRAME>().0[..*n as usize].iter().copied());
        }
        out
    }

    /// Frames played as the DSP task plays them: fed as there is room, DAC halves of 128, a frame decoded ahead
    /// after each.
    pub(crate) fn play(rx: &mut Rx, frames: &[Frame]) -> Vec<u16> {
        rx.play_start();
        let (mut out, mut fed) = (Vec::new(), 0);
        let mut half = [0u16; 128];
        loop {
            while fed < frames.len() && rx.play_room() > 0 {
                rx.play_feed(&frames[fed]);
                fed += 1;
            }
            if fed == frames.len() && rx.play_done() {
                return out;
            }
            rx.play_fill(&mut half);
            out.extend(half);
            rx.play_ahead(half.len());
        }
    }

    /// What `frames` should sound like: a fresh vocoder, the gain, each sample behind the one half-way to it.
    pub(crate) fn want(frames: &[Frame]) -> Vec<u16> {
        let mut v = umbe::Decoder::new();
        let (mut out, mut last) = (Vec::new(), 0i16);
        for f in frames {
            let mut x = [0f32; umbe::SAMPLES];
            v.decode_f32(f, &mut x);
            for x in x {
                let s = (x * PLAY_GAIN).clamp(-32_760.0, 32_760.0) as i16;
                out.extend([crate::audio::to_dac(((last as i32 + s as i32) / 2) as i16), crate::audio::to_dac(s)]);
                last = s;
            }
        }
        out
    }

    /// The frames in waiting keep their order; past [`FIFO_FRAMES`] the oldest goes.
    #[test]
    fn fifo_keeps_the_last() {
        let mut t = Fifo::new();
        assert_eq!(t.take(), None);
        (0..5).for_each(|n| t.push(&frame(n)));
        assert_eq!((t.take(), t.take(), t.len), (Some(frame(0)), Some(frame(1)), 3));
        (5..FIFO_FRAMES + 40).for_each(|n| t.push(&frame(n)));
        assert_eq!(t.len as usize, FIFO_FRAMES);
        for n in 40..FIFO_FRAMES + 40 {
            assert_eq!(t.take(), Some(frame(n)), "frame {n}");
        }
        assert_eq!(t.take(), None);
    }

    /// DSTAR-5: a transmission's voice frames come out in chunks of four, every one in order, the last chunk
    /// marked (here with the two left over).
    #[test]
    fn dstar_5_voice_in_chunks() {
        let mut rx = Rx::new(RATE_HZ);
        let (news, chunks) = hear(&mut rx, &audio(0, 62, 100));
        assert_eq!(news, [Heard::Header { header: header(), wrong: 0, again: false }, Heard::End(End::Normal)]);
        assert_eq!(frames_of(&chunks), (0..62).map(frame).collect::<Vec<_>>());
        let marks: Vec<(u8, bool)> = chunks.iter().map(|c| if let Heard::Voice { n, last, .. } = c { (*n, *last) } else { (9, false) }).collect();
        assert_eq!(marks.len(), 16);
        assert!(marks[..15].iter().all(|&m| m == (4, false)) && marks[15] == (2, true), "{marks:?}");
        assert_eq!(rx.chunk(), None, "nothing after the last");
    }

    /// DSTAR-5: a transmission whose frames had all gone when it ended still says so: a last chunk with none.
    #[test]
    fn dstar_5_an_empty_last_chunk() {
        let mut rx = Rx::new(RATE_HZ);
        let (_, chunks) = hear(&mut rx, &audio(0, 60, 100));
        assert_eq!(frames_of(&chunks).len(), 60);
        assert_eq!(chunks.last(), Some(&Heard::Voice { n: 0, last: true, cut: 0, frames: [0; CHUNK * FRAME] }));
    }

    /// DSTAR-5: with nobody taking the chunks (the UI task away), two transmissions wait one behind the other and
    /// come out apart: the first one's last chunk marked before any frame of the second.
    #[test]
    fn dstar_5_two_in_waiting_stay_apart() {
        let mut rx = Rx::new(RATE_HZ);
        audio(0, 30, 400).iter().for_each(|&x| rx.push(x, |_| {}));
        audio(30, 52, 100).iter().for_each(|&x| rx.push(x, |_| {}));
        // (the second one's end is the only one remembered: the first's frames go out with its)
        let mut chunks = Vec::new();
        while let Some(c) = rx.chunk() {
            chunks.push(c);
        }
        assert_eq!(frames_of(&chunks), (0..52).map(frame).collect::<Vec<_>>());
        assert!(matches!(chunks.last(), Some(Heard::Voice { last: true, .. })));
        assert_eq!(chunks.iter().filter(|c| matches!(c, Heard::Voice { last: true, .. })).count(), 1);

        // taken in time, each ends with its own mark
        let mut rx = Rx::new(RATE_HZ);
        let (_, a) = hear(&mut rx, &audio(0, 30, 400));
        let (_, b) = hear(&mut rx, &audio(30, 52, 100));
        assert!(matches!(a.last(), Some(Heard::Voice { last: true, .. })) && matches!(b.last(), Some(Heard::Voice { last: true, .. })));
        assert_eq!((frames_of(&a).len(), frames_of(&b).len()), (30, 22));
    }

    /// D-STAR's own silence frame: one the vocoder takes with no bit to correct.
    const CLEAN: Frame = [0x9E, 0x8D, 0x32, 0x88, 0x26, 0x1A, 0x3F, 0x61, 0xE8];

    /// DSTAR-5: a transmission that is lost (its signal gone with no end pattern, and noise decoded until the
    /// receiver gives up) says with its last chunk how many frames at its end are noise: those after its last
    /// good one. No other chunk cuts anything.
    #[test]
    fn dstar_5_a_lost_one_cuts_its_noise() {
        assert_eq!(umbe::frame::distance(&CLEAN), 0);
        let mut bits = Vec::new();
        udstar::encode::start(&header(), |b| bits.push(b));
        let mut data = udstar::encode::DataFrames::new();
        for _ in 0..60 {
            let d = data.next(|| udstar::slow::NO_DATA);
            udstar::encode::frame(&CLEAN, d, |b| bits.push(b));
        }
        // where the signal was: 80 frames' worth of any bits
        let mut x = 0x1234_5678u32;
        for _ in 0..80 * 96 {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            bits.push(x & 1 != 0);
        }
        let sound: Vec<i16> = bits.iter().flat_map(|&b| [if b { 3000 } else { -3000 }; 5]).collect();
        let mut rx = Rx::new(RATE_HZ);
        let (news, chunks) = hear(&mut rx, &sound);
        assert_eq!(news.last(), Some(&Heard::End(End::Lost)));
        let total = frames_of(&chunks).len();
        let Some(Heard::Voice { last: true, cut, .. }) = chunks.last() else { panic!("{:?}", chunks.last()) };
        assert!(total >= 80, "{total} frames before the receiver gave up");
        assert_eq!(total - *cut as usize, 60, "{total} frames, {cut} of them cut");
        assert!(chunks[..chunks.len() - 1].iter().all(|c| matches!(c, Heard::Voice { last: false, cut: 0, .. })));
    }

    /// DSTAR-6: the data bytes sent beside the voice come out in order, in pieces of up to 40, what is left when
    /// the transmission ends; and what crosses to the UI task is still 42 bytes.
    #[test]
    fn dstar_6_data_in_pieces() {
        assert_eq!(core::mem::size_of::<Heard>(), 42);
        let text = b"$$CRCCE3E,AE5PL-T>API282,DSTAR*:!3302.39N/09644.66W>/\r";
        let mut blocks = text.chunks(5).map(|c| {
            let mut b = [0x66; 6];
            b[0] = 0x30 | c.len() as u8;
            b[1..1 + c.len()].copy_from_slice(c);
            b
        });
        let mut bits = Vec::new();
        udstar::encode::start(&header(), |b| bits.push(b));
        let mut data = udstar::encode::DataFrames::new();
        for n in 0..63 {
            let d = data.next(|| blocks.next().unwrap_or(udstar::slow::NO_DATA));
            udstar::encode::frame(&frame(n), d, |b| bits.push(b));
        }
        bits.truncate(bits.len() - 24);
        udstar::encode::end(|b| bits.push(b));
        let sound: Vec<i16> = bits.iter().flat_map(|&b| [if b { 3000 } else { -3000 }; 5]).chain([0; 2400]).collect();
        let mut rx = Rx::new(RATE_HZ);
        let mut pieces: Vec<Vec<u8>> = Vec::new();
        for block in sound.chunks(64) {
            block.iter().for_each(|&x| rx.push(x, |_| {}));
            while let Some(Heard::Data { n, bytes }) = rx.data() {
                pieces.push(bytes[..n as usize].to_vec());
            }
        }
        assert_eq!(pieces.concat(), text);
        assert_eq!(pieces.iter().map(Vec::len).collect::<Vec<_>>(), [40, 14]);
    }

    /// DSTAR-5: frames played are every one through the vocoder in order, sample for sample, then mid-scale.
    #[test]
    fn dstar_5_plays_the_frames() {
        let mut rx = Rx::new(RATE_HZ);
        let frames: Vec<Frame> = (0..FIFO_FRAMES + 80).map(frame).collect();
        let (played, want) = (play(&mut rx, &frames), want(&frames));
        assert!(want.iter().filter(|&&c| c.abs_diff(2048) > 20).count() > want.len() / 4, "the test frames make sound");
        assert_eq!(played[..want.len()], want[..]);
        // (the first sample after the voice is half-way from its last one to nothing)
        let after = played.get(want.len() + 1..).unwrap_or(&[]);
        assert!(after.iter().all(|&c| c == 2048) && played.len() - want.len() <= 2 * 128, "{} after {}", played.len(), want.len());
    }

    /// DSTAR-5: frames that come late (the tape's next ones not read yet) leave a gap of mid-scale and nothing
    /// else: the voice goes on where it was.
    #[test]
    fn dstar_5_a_late_frame_is_a_gap() {
        let mut rx = Rx::new(RATE_HZ);
        let frames: Vec<Frame> = (0..6).map(frame).collect();
        rx.play_start();
        let mut out = Vec::new();
        let mut half = [0u16; 128];
        for round in 0..40 {
            if let Some(f) = frames.get(round / 3).filter(|_| round % 3 == 0) {
                rx.play_feed(f); // a frame every third half: 160 samples where 192 are asked
            }
            rx.play_fill(&mut half);
            out.extend(half);
            rx.play_ahead(half.len());
        }
        assert!(rx.play_done());
        // the vocoder's samples, the gaps taken out, are the frames' own (the sample after a gap is half-way from nothing)
        let want = want(&frames);
        let voiced: Vec<u16> = out.as_chunks::<2>().0.iter().filter(|p| p[1] != 2048).map(|p| p[1]).collect();
        let wanted: Vec<u16> = want.as_chunks::<2>().0.iter().filter(|p| p[1] != 2048).map(|p| p[1]).collect();
        assert_eq!(voiced, wanted);
        assert!(out.iter().filter(|&&c| c == 2048).count() > 256, "gaps");
    }

    /// After playing, the receiver takes the next transmission from its start.
    #[test]
    fn receives_again_after_playing() {
        let mut rx = Rx::new(RATE_HZ);
        hear(&mut rx, &audio(0, 40, 300));
        play(&mut rx, &(0..40).map(frame).collect::<Vec<_>>());
        let (news, chunks) = hear(&mut rx, &audio(40, 80, 300));
        assert_eq!(news, [Heard::Header { header: header(), wrong: 0, again: false }, Heard::End(End::Normal)]);
        assert_eq!(frames_of(&chunks), (40..80).map(frame).collect::<Vec<_>>());
    }
}
