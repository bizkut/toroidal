//! D-STAR's voice tape (DSTAR-5): where in the SPI flash each voice frame of a transmission goes as it is received,
//! and from where it is played ([`crate::layout::DSTAR_TAPE`]: 96 KB, 3.6 minutes of 9-byte frames).
//!
//! - **A ring:** frame n is at byte 9 n of the region ([`addr`]); after the last comes the first. Each transmission
//!   is recorded where the one before ended, so every sector is written equally often: one erase per 9 s of voice
//!   heard, 100,000 erases a sector being a quarter of a year of voice without a pause.
//! - **Erased as the writing comes to it:** a sector is erased just before the first byte goes into it
//!   ([`Deck::put`]), whatever it held (nothing in the region is trusted to be blank, and nothing is read back
//!   after a power-off). A power-on starts at a place of its own ([`Recorder::seed`]).
//! - **Longer than the ring:** a transmission that comes round to its own start loses it, a sector at a time: its
//!   last 3.4 minutes at the least stay.
//! - **Who does what:** the DSP task's receiver hands the frames over in chunks ([`Heard::Voice`]); the UI task's
//!   [`Recorder`] queues them in the store ([`TapeStore`]: the Storage task writes), and says when a recording is
//!   whole on the chip and due to be played; the DSP task then reads it back ([`addr`]) and plays it.

use crate::dstar::{Heard, CHUNK, FRAME, PLAY_AFTER_MS, PLAY_MIN_FRAMES};
use crate::layout::DSTAR_TAPE;

/// The flash's erase unit.
pub const SECTOR: u32 = 4096;
/// The region's bytes.
const BYTES: u32 = DSTAR_TAPE.end - DSTAR_TAPE.start;
/// Voice frames the tape holds: 10,922 (218 s). The region's last 6 bytes stay unused.
pub const FRAMES: u32 = BYTES / FRAME as u32;
/// Places in the store's queue a chunk may need (an erase and a write; at the ring's end, two of each), and what is
/// left for everyone else's writes when it takes them.
const ROOM: usize = 4 + 2;
/// How long a chunk waits for the store before the recording is given up (a sector's erase is 0.4 s at the most).
const HOLD_MS: u32 = 3_000;

/// Where frame `n` of the ring is in the SPI flash.
pub const fn addr(n: u32) -> u32 {
    DSTAR_TAPE.start + n % FRAMES * FRAME as u32
}

/// The store as the tape uses it (the firmware's is ferrite-store's `FlashStore`; writes are queued there and
/// carried out in order).
pub trait TapeStore {
    /// Places free in the write queue; 0 on a store that can't be written at all right now (see `usable`).
    fn room(&self) -> usize;
    /// The store takes tape writes (mounted, and no update of its data running).
    fn usable(&self) -> bool;
    /// Queues the erase of the tape's sector at `addr`.
    fn erase(&self, addr: u32) -> bool;
    /// Queues `data` to be written at `addr`, into erased bytes of the tape.
    fn write(&self, addr: u32, data: &[u8]) -> bool;
    /// Everything queued is on the chip.
    fn idle(&self) -> bool;
    /// A tape erase or write has failed on the chip since this was last asked (it says so once).
    fn failed(&self) -> bool;
}

/// The ring's writing place and the recording being made (or last made).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Deck {
    /// The next frame to write.
    pos: u32,
    /// The region's bytes from the writing place to here are erased.
    clean: u32,
    /// The recording's frames: the `len` before `pos`, the last `cut` of them not voice.
    len: u32,
    cut: u32,
}

impl Deck {
    /// Writing starts at frame `at`.
    pub const fn new(at: u32) -> Self {
        let pos = at % FRAMES;
        Deck { pos, clean: pos * FRAME as u32 / SECTOR * SECTOR, len: 0, cut: 0 }
    }

    /// A new recording starts where the last one ended.
    pub fn begin(&mut self) {
        (self.len, self.cut) = (0, 0);
    }

    /// DSTAR-5: the recording's last `frames` are noise after a lost transmission: written, but not its voice.
    pub fn cut(&mut self, frames: u32) {
        self.cut = frames;
    }

    /// The recording: its first frame and how many.
    pub fn recording(&self) -> (u32, u32) {
        ((self.pos + FRAMES - self.len) % FRAMES, self.len.saturating_sub(self.cut))
    }

    /// `frames` (whole frames) are the recording's next: queued in `store`, behind the erase of each sector they
    /// are the first to go into. False if the store refused any of it.
    pub fn put(&mut self, mut frames: &[u8], store: &impl TapeStore) -> bool {
        let dist = |from: u32, to: u32| (to + FRAMES - from) % FRAMES;
        let mut ok = true;
        while frames.len() >= FRAME {
            // up to the ring's end
            let n = ((frames.len() / FRAME) as u32).min(FRAMES - self.pos);
            let (from, to) = (self.pos * FRAME as u32, (self.pos + n) * FRAME as u32);
            while to > self.clean {
                ok &= store.erase(DSTAR_TAPE.start + self.clean);
                self.clean += SECTOR;
                // the recording's own start, if it was in that sector (it has come all the way round): the frames
                // from here to the first one whole past the sector are gone
                let kept = self.clean.div_ceil(FRAME as u32);
                let gone = dist(self.pos, if kept >= FRAMES { 0 } else { kept });
                if self.len > FRAMES - gone {
                    self.len = FRAMES - gone;
                }
            }
            let bytes = n as usize * FRAME;
            ok &= store.write(DSTAR_TAPE.start + from, &frames[..bytes]);
            frames = &frames[bytes..];
            self.pos = (self.pos + n) % FRAMES;
            self.len += n;
            if self.pos == 0 {
                self.clean = 0;
            }
        }
        ok
    }
}

/// The UI task's side of the tape (DSTAR-5): the chunks to the store, and when to play.
pub struct Recorder {
    deck: Option<Deck>,
    /// A chunk the store had no room for yet, and since when.
    held: Option<(Heard, u32)>,
    /// Chunks are coming for a recording (false between its last chunk and the next one's first).
    recording: bool,
    /// The store refused part of this recording: it isn't played.
    bad: bool,
    /// A transmission is on the air, by the news as it came.
    on_air: bool,
    /// A recording is whole in the store's hands since then, and waits to be played.
    ended_ms: Option<u32>,
}

impl Default for Recorder {
    fn default() -> Self {
        Self::new()
    }
}

impl Recorder {
    pub const fn new() -> Self {
        Recorder { deck: None, held: None, recording: false, bad: false, on_air: false, ended_ms: None }
    }

    /// The screen closed: what waited is dropped. The writing place stays (the next recording goes on from it).
    pub fn close(&mut self) {
        (self.held, self.recording, self.bad, self.on_air, self.ended_ms) = (None, false, false, false, None);
    }

    /// Whether the next piece of news can be taken ([`Recorder::heard`]): not while a chunk waits for the store.
    pub fn ready(&self) -> bool {
        self.held.is_none()
    }

    /// Something still to do at the next turn ([`Recorder::poll`]).
    pub fn busy(&self) -> bool {
        self.held.is_some() || self.ended_ms.is_some()
    }

    /// The decoder's news, in the order it came (only while [`Recorder::ready`]).
    pub fn heard(&mut self, h: &Heard, now_ms: u32) {
        match h {
            Heard::Header { again: false, .. } | Heard::Sync => self.on_air = true,
            Heard::End(_) | Heard::Play { .. } | Heard::Played => self.on_air = false,
            Heard::Voice { .. } => self.held = Some((*h, now_ms)),
            Heard::Header { .. } | Heard::Message(_) | Heard::Data { .. } => {}
        }
    }

    /// One turn: the chunk that waits goes to `store` once it has room. Some when a recording should play now: its
    /// first frame ([`addr`]) and how many, once.
    pub fn poll(&mut self, store: &impl TapeStore, now_ms: u32) -> Option<(u16, u16)> {
        if let Some((Heard::Voice { n, last, cut, frames }, since)) = self.held {
            let gone = !store.usable() || now_ms.wrapping_sub(since) > HOLD_MS;
            if gone || store.room() >= ROOM {
                self.held = None;
                // the power-on's first frame: a place of its own on the ring
                let deck = self.deck.get_or_insert(Deck::new(now_ms.wrapping_mul(0x9E37_79B9) >> 12));
                if !self.recording {
                    // a new transmission's voice: the one before is no longer waiting to be played, and a write
                    // of its that failed is not this one's
                    (self.recording, self.bad, self.ended_ms) = (true, false, None);
                    let _ = store.failed();
                    deck.begin();
                }
                self.bad |= gone || !deck.put(&frames[..(n as usize).min(CHUNK) * FRAME], store);
                if last {
                    self.recording = false;
                    deck.cut(cut as u32);
                    let whole = !self.bad && deck.recording().1 >= PLAY_MIN_FRAMES as u32;
                    self.ended_ms = whole.then_some(now_ms);
                }
            }
        }
        let due = self.ended_ms.is_some_and(|t| now_ms.wrapping_sub(t) >= PLAY_AFTER_MS);
        if due && !self.on_air && self.held.is_none() && store.idle() {
            self.ended_ms = None;
            // (a write that didn't take, found when the chip read it back: nothing whole to play)
            if store.failed() {
                return None;
            }
            let (from, frames) = self.deck?.recording();
            return Some((from as u16, frames as u16));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::dstar::tests::{audio, frame, play, want};
    use crate::dstar::{Frame, Rx};
    use core::cell::{Cell, RefCell};
    use std::vec::Vec;

    /// A store that writes at once, on a chip that behaves as NOR flash does: an erase sets a sector's bits, a
    /// write can only clear them. It panics on a write into bytes that weren't erased, and counts the erases.
    struct Chip {
        mem: RefCell<Vec<u8>>,
        erases: RefCell<[u32; (BYTES / SECTOR) as usize]>,
        room: Cell<usize>,
        usable: Cell<bool>,
        idle: Cell<bool>,
        failed: Cell<bool>,
    }

    impl Chip {
        /// Not blank: whatever was there before the tape.
        fn new() -> Self {
            Chip {
                mem: RefCell::new(std::vec![0x5A; BYTES as usize]),
                erases: RefCell::new([0; 24]),
                room: Cell::new(8),
                usable: Cell::new(true),
                idle: Cell::new(true),
                failed: Cell::new(false),
            }
        }

        fn frame(&self, n: u32) -> Frame {
            let at = (addr(n) - DSTAR_TAPE.start) as usize;
            self.mem.borrow()[at..at + FRAME].try_into().unwrap()
        }

        fn frames(&self, from: u32, n: u32) -> Vec<Frame> {
            (0..n).map(|k| self.frame(from + k)).collect()
        }
    }

    impl TapeStore for Chip {
        fn room(&self) -> usize {
            self.room.get()
        }
        fn usable(&self) -> bool {
            self.usable.get()
        }
        fn erase(&self, addr: u32) -> bool {
            assert!(DSTAR_TAPE.contains(&addr) && addr.is_multiple_of(SECTOR), "erase at {addr:#x}");
            let at = (addr - DSTAR_TAPE.start) as usize;
            self.mem.borrow_mut()[at..at + SECTOR as usize].fill(0xFF);
            self.erases.borrow_mut()[at / SECTOR as usize] += 1;
            true
        }
        fn write(&self, addr: u32, data: &[u8]) -> bool {
            assert!(addr >= DSTAR_TAPE.start && addr + data.len() as u32 <= DSTAR_TAPE.end, "write at {addr:#x}");
            let at = (addr - DSTAR_TAPE.start) as usize;
            let mut mem = self.mem.borrow_mut();
            assert!(mem[at..at + data.len()].iter().all(|&b| b == 0xFF), "write at {addr:#x} into bytes not erased");
            mem[at..at + data.len()].copy_from_slice(data);
            true
        }
        fn idle(&self) -> bool {
            self.idle.get()
        }
        fn failed(&self) -> bool {
            self.failed.replace(false)
        }
    }

    fn bytes(from: usize, to: usize) -> Vec<u8> {
        (from..to).flat_map(frame).collect()
    }

    /// Frames `from..to` put as the recorder puts them, four at a time.
    fn put(deck: &mut Deck, chip: &Chip, from: usize, to: usize) {
        for c in bytes(from, to).chunks(CHUNK * FRAME) {
            assert!(deck.put(c, chip));
        }
    }

    /// DSTAR-5: frames are 9 bytes apart from the region's start, and the ring's last one ends inside it.
    #[test]
    fn frames_fill_the_region() {
        assert_eq!((FRAMES, addr(0), addr(1), addr(FRAMES)), (10_922, DSTAR_TAPE.start, DSTAR_TAPE.start + 9, DSTAR_TAPE.start));
        assert!(addr(FRAMES - 1) + 9 <= DSTAR_TAPE.end);
    }

    /// DSTAR-5: a recording reads back frame for frame from where it says it is; the next goes on behind it, and
    /// both are still there. No sector is erased twice for it, and none that the writing never came to.
    #[test]
    fn dstar_5_recordings_follow_each_other() {
        let chip = Chip::new();
        let mut deck = Deck::new(1000);
        deck.begin();
        put(&mut deck, &chip, 0, 700);
        let (a, n) = deck.recording();
        assert_eq!((a, n), (1000, 700));
        assert_eq!(chip.frames(a, n), (0..700).map(frame).collect::<Vec<_>>());
        deck.begin();
        put(&mut deck, &chip, 700, 1001);
        let (b, m) = deck.recording();
        assert_eq!((b, m), (1700, 301));
        assert_eq!(chip.frames(b, m), (700..1001).map(frame).collect::<Vec<_>>());
        assert_eq!(chip.frames(a, n), (0..700).map(frame).collect::<Vec<_>>(), "the first is still there");
        // frames 1000 to 2000 are bytes 9000 to 18009: sectors 2, 3 and 4
        assert_eq!(chip.erases.borrow()[..6], [0, 0, 1, 1, 1, 0]);
    }

    /// DSTAR-5: the ring's end: a recording goes on from the last frame to the first, whole.
    #[test]
    fn dstar_5_round_the_end() {
        let chip = Chip::new();
        let mut deck = Deck::new(FRAMES - 150);
        deck.begin();
        put(&mut deck, &chip, 0, 402);
        let (a, n) = deck.recording();
        assert_eq!((a, n), (FRAMES - 150, 402));
        assert_eq!(chip.frames(a, n), (0..402).map(frame).collect::<Vec<_>>());
        assert_eq!((chip.erases.borrow()[23], chip.erases.borrow()[0], chip.erases.borrow()[1]), (1, 1, 0));
    }

    /// DSTAR-5: a transmission longer than the ring keeps its end: what the recording says it holds reads back
    /// right, and it is 3.4 minutes at the least. Every sector has been erased once more for the second time round.
    #[test]
    fn dstar_5_longer_than_the_ring() {
        let chip = Chip::new();
        let mut deck = Deck::new(5000);
        deck.begin();
        let total = FRAMES as usize + 3000;
        for at in (0..total).step_by(4) {
            assert!(deck.put(&bytes(at, (at + 4).min(total)), &chip));
            let (a, n) = deck.recording();
            if at % 400 == 0 || at + 4 >= total {
                let got = chip.frames(a, n);
                let end = (at + 4).min(total);
                assert_eq!(got, (end - n as usize..end).map(frame).collect::<Vec<_>>(), "after {end} frames");
            }
            assert!(n as usize == (at + 4).min(total) || n >= FRAMES - SECTOR / 9 - 8, "{n} frames kept");
        }
        assert!(deck.recording().1 >= 204 * 50);
        assert!(chip.erases.borrow().iter().all(|&e| (1..=2).contains(&e)), "{:?}", chip.erases.borrow());
    }

    /// DSTAR-5: wear: a day of transmissions of every length, one behind the other, erases each sector as often
    /// as the next (within one), and one sector's worth of frames costs one erase.
    #[test]
    fn dstar_5_sectors_wear_alike() {
        let chip = Chip::new();
        let mut deck = Deck::new(77);
        let mut frames = 0;
        for k in 0..2000usize {
            let n = 3 + k * 7919 % 400;
            deck.begin();
            put(&mut deck, &chip, k, k + n);
            frames += n;
        }
        let e = *chip.erases.borrow();
        let (lo, hi) = (*e.iter().min().unwrap(), *e.iter().max().unwrap());
        assert!(hi - lo <= 1, "{e:?}");
        let sectors = (frames * FRAME) as u32 / SECTOR;
        assert!((sectors..=sectors + 2).contains(&e.iter().sum::<u32>()), "{} erases for {sectors} sectors of frames", e.iter().sum::<u32>());
    }

    fn voice(from: usize, n: usize, last: bool) -> Heard {
        let mut frames = [0; CHUNK * FRAME];
        frames[..n * FRAME].copy_from_slice(&bytes(from, from + n));
        Heard::Voice { n: n as u8, last, cut: 0, frames }
    }

    /// A transmission of `n` frames given to the recorder a chunk a turn, 80 ms apart; the time after it.
    fn record(rec: &mut Recorder, chip: &Chip, from: usize, n: usize, mut now: u32) -> u32 {
        rec.heard(&Heard::Sync, now);
        for at in (0..n).step_by(CHUNK) {
            let k = CHUNK.min(n - at);
            rec.heard(&voice(from + at, k, at + k == n), now);
            assert_eq!(rec.poll(chip, now), None);
            assert!(rec.ready());
            now += 80;
        }
        rec.heard(&Heard::End(udstar::End::Normal), now);
        now
    }

    /// DSTAR-5: a recording is due 0.3 s after its last chunk, once, and reads back whole; a transmission under
    /// half a second never is.
    #[test]
    fn dstar_5_due_after_the_end() {
        let chip = Chip::new();
        let mut rec = Recorder::new();
        let now = record(&mut rec, &chip, 0, 130, 5000);
        assert_eq!(rec.poll(&chip, now + PLAY_AFTER_MS - 100), None, "not yet 0.3 s");
        assert!(rec.busy());
        let (from, n) = rec.poll(&chip, now + PLAY_AFTER_MS).expect("due");
        assert_eq!(n, 130);
        assert_eq!(chip.frames(from as u32, n as u32), (0..130).map(frame).collect::<Vec<_>>());
        assert_eq!(rec.poll(&chip, now + 10_000), None, "once");
        assert!(!rec.busy());

        let now = record(&mut rec, &chip, 0, PLAY_MIN_FRAMES as usize - 1, 50_000);
        assert_eq!(rec.poll(&chip, now + 5000), None, "under half a second");
    }

    /// DSTAR-5: a lost transmission's noise at its end is not part of what plays; the next recording still goes
    /// on behind it. One that is all noise doesn't play.
    #[test]
    fn dstar_5_noise_at_the_end_is_cut() {
        let chip = Chip::new();
        let mut rec = Recorder::new();
        let lost = |rec: &mut Recorder, from: usize, n: usize, cut: u16, mut now: u32| {
            rec.heard(&Heard::Sync, now);
            for at in (0..n).step_by(CHUNK) {
                let Heard::Voice { n: k, last, frames, .. } = voice(from + at, CHUNK.min(n - at), at + CHUNK >= n) else { unreachable!() };
                rec.heard(&Heard::Voice { n: k, last, cut: if last { cut } else { 0 }, frames }, now);
                assert_eq!(rec.poll(&chip, now), None);
                now += 80;
            }
            rec.heard(&Heard::End(udstar::End::Lost), now);
            now
        };
        let now = lost(&mut rec, 0, 100, 30, 1000);
        let (a, n) = rec.poll(&chip, now + PLAY_AFTER_MS).expect("due");
        assert_eq!(n, 70);
        assert_eq!(chip.frames(a as u32, 70), (0..70).map(frame).collect::<Vec<_>>());
        let now = record(&mut rec, &chip, 200, 40, now + 1000);
        let (b, m) = rec.poll(&chip, now + PLAY_AFTER_MS).expect("the next one");
        assert_eq!((b as u32, m), ((a as u32 + 100) % FRAMES, 40));
        assert_eq!(chip.frames(b as u32, 40), (200..240).map(frame).collect::<Vec<_>>());
        let now = lost(&mut rec, 0, 60, 60, now + 1000);
        assert_eq!(rec.poll(&chip, now + 5000), None, "all noise");
    }

    /// DSTAR-5: nothing plays while the store still has the recording's writes to do, nor while the next
    /// transmission is on the air; that one's voice takes the first one's turn.
    #[test]
    fn dstar_5_waits_for_the_store_and_the_air() {
        let chip = Chip::new();
        let mut rec = Recorder::new();
        let now = record(&mut rec, &chip, 0, 100, 0);
        chip.idle.set(false);
        assert_eq!(rec.poll(&chip, now + 1000), None, "writes waiting");
        chip.idle.set(true);
        rec.heard(&Heard::Sync, now + 1000);
        assert_eq!(rec.poll(&chip, now + 1100), None, "on the air");
        let now = record(&mut rec, &chip, 500, 60, now + 1100);
        let (from, n) = rec.poll(&chip, now + PLAY_AFTER_MS).expect("the second one");
        assert_eq!(chip.frames(from as u32, n as u32), (500..560).map(frame).collect::<Vec<_>>());
    }

    /// DSTAR-5: a chunk waits while the store's queue is short of room (an erase running), and no other news is
    /// taken meanwhile; with the store not writable, or after 3 s of waiting, the chunk is dropped, the news flows
    /// again and that transmission isn't played. The next one is.
    #[test]
    fn dstar_5_a_store_without_room() {
        let chip = Chip::new();
        let mut rec = Recorder::new();
        rec.heard(&Heard::Sync, 0);
        chip.room.set(ROOM - 1);
        rec.heard(&voice(0, 4, false), 0);
        assert_eq!(rec.poll(&chip, 100), None);
        assert!(!rec.ready() && chip.erases.borrow().iter().all(|&e| e == 0), "it waits");
        chip.room.set(8);
        rec.poll(&chip, 200);
        assert!(rec.ready());

        chip.room.set(0);
        rec.heard(&voice(4, 4, false), 300);
        rec.poll(&chip, 300 + HOLD_MS);
        assert!(!rec.ready());
        rec.poll(&chip, 301 + HOLD_MS);
        assert!(rec.ready(), "given up");
        chip.room.set(8);
        rec.heard(&voice(8, 4, false), 4000);
        rec.poll(&chip, 4000);
        for at in (12..60).step_by(4) {
            rec.heard(&voice(at, 4, at == 56), 4000);
            rec.poll(&chip, 4000);
        }
        assert_eq!(rec.poll(&chip, 9000), None, "a recording with a hole isn't played");

        chip.usable.set(false);
        let now = record(&mut rec, &chip, 0, 100, 10_000);
        assert_eq!(rec.poll(&chip, now + 5000), None, "no flash, no voice");
        chip.usable.set(true);
        let now = record(&mut rec, &chip, 0, 100, 30_000);
        assert!(rec.poll(&chip, now + PLAY_AFTER_MS).is_some());

        // a write the chip didn't take (found when it read it back, after the recorder had handed it over): not
        // played; and that failure isn't held against the next transmission
        let now = record(&mut rec, &chip, 0, 100, 60_000);
        chip.failed.set(true);
        assert_eq!(rec.poll(&chip, now + PLAY_AFTER_MS), None, "a failed write");
        assert!(!rec.busy());
        chip.failed.set(true);
        let now = record(&mut rec, &chip, 0, 100, 90_000);
        assert!(rec.poll(&chip, now + PLAY_AFTER_MS).is_some());
    }

    /// DSTAR-5, end to end: audio into the slot's receiver, its chunks through the recorder onto the chip, read
    /// back from where the recorder says and played: the DAC gets every frame's voice, in order.
    #[test]
    fn dstar_5_from_the_air_to_the_speaker() {
        let chip = Chip::new();
        let (mut rx, mut rec) = (Rx::new(crate::decoders::RATE_HZ), Recorder::new());
        let (mut now, mut due) = (0u32, None);
        let sound = audio(0, 470, 600);
        for block in sound.chunks(64) {
            block.iter().for_each(|&x| rx.push(x, |h| rec.heard(&h, now)));
            loop {
                due = due.or(rec.poll(&chip, now));
                if !rec.ready() {
                    break;
                }
                let Some(c) = rx.chunk() else { break };
                rec.heard(&c, now);
            }
            now += 64 * 1000 / crate::decoders::RATE_HZ;
        }
        let (from, n) = due.expect("due within 0.6 s of the end");
        assert_eq!(n, 470);
        let taped = chip.frames(from as u32, n as u32);
        assert_eq!(taped, (0..470).map(frame).collect::<Vec<_>>());
        let (played, want) = (play(&mut rx, &taped), want(&taped));
        assert_eq!(played[..want.len()], want[..]);
    }
}
