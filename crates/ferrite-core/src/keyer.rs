//! The CW keyer: practice with a sidetone, and on the air as a tone on the FM carrier (MCW). The state machines
//! here are the contract: the Radio task steps them on its wait (as the DTMF dialler) and carries out what they
//! say; the simulators' fake radio steps the same ones.
//!
//! The manual has no chapter for it. These are the rules the code follows and the tests name:
//!
//! - **CW-1:** MENU 0 4 7 is the CW keyer's list (the Decoders group's seventh: Tools is full and the Transmit
//!   group's last row is its Advanced, MENU-32; the screen's content is the Morse read back): the keyer (straight
//!   key, iambic A, iambic B; iambic B first), its speed (5 to 40 wpm, 20 first), the sidetone's pitch (400 to
//!   1000 Hz in 50 Hz steps, 700 first), the paddles (normal or swapped), and Open CW keyer (0 4 7 5). They are
//!   saved as the other settings are.
//! - **CW-2:** The screen opens in practice, every time: the keyer sounds the sidetone on the radio's own speaker
//!   (DAC1, at the beep volume) and nothing else. Practice has no way to transmit: its state machine
//!   ([`Practice`]) can only say "sidetone on" or "off". The receivers carry on as before.
//! - **CW-3:** While the screen is up the Radio task reads the keys itself every millisecond ([`POLL_MS`]): PTT A
//!   (PE3) or the side connector's PTT line (PE6, for an external key) is the straight key and the dit paddle, SIDE1
//!   (PE5) the dah paddle; Paddles Swapped exchanges dit and dah. On the screen PTT and SIDE1 do nothing else, and
//!   PTT B does nothing; everywhere else every key keeps its own job.
//! - **CW-4:** Timing is PARIS: a dit is one unit of 1200 / wpm ms, a dah three, the space inside a character one.
//!   The straight key's tone follows the key, a change taken once it has held [`DEBOUNCE_MS`]. Iambic: an element
//!   once started always runs its whole length (a tap shorter than an element gives a whole one), then its space;
//!   both paddles held alternate dit and dah; a paddle pressed during an element or its space (the other one let
//!   go) is remembered and sent next. A squeeze released during an element sends one more element, the other kind,
//!   in mode B, and none in mode A. Each element starts at the end its predecessor was scheduled for, not when the
//!   step ran, so the timing never drifts.
//! - **CW-5:** What is keyed is read back as text ([`crate::morse`]: ITU-R M.1677-1's letters, figures,
//!   punctuation, and its signs without a character by name, `<SK>`): a key-down of two units or more is a dah, a
//!   key-up of two units or more ends the character, of five or more the word. The unit starts at the set speed
//!   and follows the sender's. The screen shows the last [`CW_TEXT`] characters.
//! - **CW-6:** On air (the transmit build only): # arms it, after the checks PTT makes (their words when refused);
//!   the screen says ON AIR with the frequency and power it will use, in the transmit colour. It is never kept:
//!   opening the screen, power-on and every refusal leave it in practice. The tone is the pitch on the active slot's
//!   FM carrier at its power, the microphone off. The first element keys up through PTT's own key-up (every check,
//!   the timeout, the duty limit; the talk permit's tones, which are for a voice over, are not played) and sounds
//!   once the tone generator has settled ([`crate::tonegen::TONE_LEAD_MS`]; presses meanwhile are kept). The
//!   carrier drops after [`hang_ms`] with no element (no end tone or CW ID: the sender sends their own), at once on
//!   leaving the screen; the timeout (0 8 1), a refusal, the battery, the duty limit or a fault drops it and
//!   leaves practice, saying why.
//! - **CW-7:** The receive-only build has no on-air choice (# gives the refusal's words, "receive-only build"); the
//!   bench build has no keyer at all ([`BUILT`]): its screen says so.

use crate::morse::Decoder;

/// CW-7: whether this image has the keyer ([`crate::EXTRAS`]: all but the bench radio's).
pub const BUILT: bool = crate::EXTRAS;

/// CW-1: the speeds (wpm).
pub const WPM_MIN: u8 = 5;
pub const WPM_MAX: u8 = 40;
/// CW-1: the sidetone's pitches: [`PITCH_LO`] + 50 Hz × index, up to [`PITCHES`] - 1.
pub const PITCH_LO: u16 = 400;
pub const PITCH_STEP: u16 = 50;
pub const PITCHES: u8 = 13;
/// CW-3: the keys are read this often while the screen is up (ms).
pub const POLL_MS: u32 = 1;
/// CW-4: a straight key's change counts once it has held this long (ms).
pub const DEBOUNCE_MS: u32 = 3;
/// CW-6: the hang times: the shortest that is eight units or more at the speed (a word gap is seven).
pub const HANG_MS: [u16; 4] = [350, 700, 1400, 2800];
/// CW-5: the decoded characters the screen gets.
pub const CW_TEXT: usize = 48;

/// CW-1: the keyer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Kind {
    Straight,
    IambicA,
    #[default]
    IambicB,
}

impl Kind {
    pub const fn from_u8(v: u8) -> Self {
        match v {
            0 => Kind::Straight,
            1 => Kind::IambicA,
            _ => Kind::IambicB,
        }
    }
}

/// CW-1: what the keyer runs with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cfg {
    pub kind: Kind,
    pub wpm: u8,
    pub swap: bool,
}

/// [`crate::msg::RadioCmd::Keyer`]'s flags: on air (CW-6), for the slot in bits 4-5.
pub const AIR: u8 = 8;

impl Cfg {
    /// As [`crate::msg::RadioCmd::Keyer`] carries it: the kind in bits 0-1, the swap in bit 2 ([`AIR`] and the slot
    /// above them).
    pub const fn flags(self) -> u8 {
        self.kind as u8 | (self.swap as u8) << 2
    }

    pub const fn from_flags(wpm: u8, flags: u8) -> Self {
        Cfg { kind: Kind::from_u8(flags & 3), wpm, swap: flags & 4 != 0 }
    }
}

/// CW-6: [`crate::msg::RadioCmd::Keyer`]'s flags on air for `slot`.
pub const fn air_flags(slot: u8) -> u8 {
    AIR | (slot & 3) << 4
}

/// CW-6: the slot in on-air flags.
pub const fn air_slot(flags: u8) -> u8 {
    flags >> 4 & 3
}

/// CW-6: the sequencer's settings for a keyer's over: no end tone or CW ID after it (the sender sends their own),
/// and the transmit timeout 0 8 1's own (`timeout_s`): no UI times a keyer's over, so no backstop after it.
pub const fn over_cfg(c: crate::txseq::Cfg, timeout_s: u16) -> crate::txseq::Cfg {
    crate::txseq::Cfg { end_tone: false, cw_id: false, timeout_s, ..c }
}

/// CW-4: one unit at `wpm` (PARIS), the speed kept to 5-40 wpm.
pub const fn unit_ms(wpm: u8) -> u32 {
    let w = if wpm < WPM_MIN {
        WPM_MIN
    } else if wpm > WPM_MAX {
        WPM_MAX
    } else {
        wpm
    };
    1200 / w as u32
}

/// CW-6: the hang time at `wpm`.
pub fn hang_ms(wpm: u8) -> u32 {
    let u = unit_ms(wpm);
    HANG_MS.iter().map(|&h| h as u32).find(|&h| h >= 8 * u).unwrap_or(HANG_MS[HANG_MS.len() - 1] as u32)
}

/// CW-1: the sidetone's pitch for its index (Hz).
pub const fn pitch_hz(i: u8) -> u16 {
    PITCH_LO + PITCH_STEP * if i < PITCHES { i as u16 } else { PITCHES as u16 - 1 }
}

/// `now` has reached `at` (wrapping ms).
fn reached(now: u32, at: u32) -> bool {
    now.wrapping_sub(at) < u32::MAX / 2
}

/// A change of the tone: on or off, and when it happened (a scheduled time for the iambic keyer, the first reading
/// of the new state for a straight key: the debounce delays both edges alike).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edge {
    pub on: bool,
    pub at: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Idle,
    /// An element sounding, until `at`.
    On,
    /// Its space, until `at`.
    Space,
    /// CW-6: a straight key's press kept while the transmitter came up and let go meanwhile: one dit, until `at`.
    Timed,
}

const DIT: u8 = 1;
const DAH: u8 = 2;
/// A squeeze (both paddles) seen during this element.
const SQUEEZE: u8 = 4;
/// A straight key's press kept while held back (CW-6).
const HELD: u8 = 8;

/// CW-4: the element machine.
#[derive(Clone, Copy, Debug)]
pub struct Keyer {
    cfg: Cfg,
    unit: u32,
    phase: Phase,
    /// The element sounding or last sent was a dah.
    dah: bool,
    /// When the phase now ends.
    at: u32,
    /// Paddle memory ([`DIT`], [`DAH`]), [`SQUEEZE`], [`HELD`].
    mem: u8,
    /// The straight key: its last reading and when that began, and the state taken.
    raw: bool,
    since: u32,
    key: bool,
}

impl Keyer {
    pub const fn new(cfg: Cfg) -> Self {
        Keyer { cfg, unit: unit_ms(cfg.wpm), phase: Phase::Idle, dah: false, at: 0, mem: 0, raw: false, since: 0, key: false }
    }

    /// New settings: the speed from the next element; another kind starts from rest (the tone off).
    pub fn set(&mut self, cfg: Cfg) {
        if cfg.kind != self.cfg.kind {
            *self = Keyer::new(cfg);
        }
        (self.cfg, self.unit) = (cfg, unit_ms(cfg.wpm));
    }

    pub fn cfg(&self) -> Cfg {
        self.cfg
    }

    /// The tone is on.
    pub fn tone(&self) -> bool {
        match self.cfg.kind {
            Kind::Straight => self.key,
            _ => self.phase == Phase::On,
        }
    }

    /// When it must be stepped next at the latest (an element's or space's end, a debounce), beyond the poll.
    pub fn due(&self) -> Option<u32> {
        match (self.cfg.kind, self.phase) {
            (_, Phase::On | Phase::Space | Phase::Timed) => Some(self.at),
            (Kind::Straight, _) if self.raw != self.key => Some(self.since.wrapping_add(DEBOUNCE_MS)),
            _ => None,
        }
    }

    /// Something is kept for when it may start (CW-6: a press while held back).
    pub fn pending(&self) -> bool {
        self.mem & (DIT | DAH | HELD) != 0
    }

    /// Sounding, timing, or holding something to send.
    pub fn busy(&self) -> bool {
        self.tone() || self.due().is_some() || self.pending()
    }

    /// One step at `now` with the keys as read (`a`: PTT A or the connector's line, `b`: SIDE1, true pressed); `go`
    /// false holds any start back (kept for later). At most one edge; step again at once while one comes.
    pub fn step(&mut self, now: u32, a: bool, b: bool, go: bool) -> Option<Edge> {
        if self.cfg.kind == Kind::Straight {
            return self.straight(now, a, go);
        }
        let (dit, dah) = if self.cfg.swap { (b, a) } else { (a, b) };
        match self.phase {
            Phase::Idle | Phase::Timed => {
                self.mem |= if dit { DIT } else { 0 } | if dah { DAH } else { 0 };
                if !go || self.mem & (DIT | DAH) == 0 {
                    return None;
                }
                Some(self.start(self.mem & DIT == 0, now)) // a squeeze from rest: the dit first
            }
            Phase::On | Phase::Space => {
                // CW-4: the other paddle's press is remembered; both at once is a squeeze
                let other = if self.dah { dit } else { dah };
                if other {
                    self.mem |= if self.dah { DIT } else { DAH };
                }
                if dit && dah {
                    self.mem |= SQUEEZE;
                }
                if !reached(now, self.at) {
                    return None;
                }
                let t = self.at;
                if self.phase == Phase::On {
                    (self.phase, self.at) = (Phase::Space, t.wrapping_add(self.unit));
                    return Some(Edge { on: false, at: t });
                }
                // the space's end: what comes next, from its scheduled time
                let same = if self.dah { dah } else { dit };
                let kept = self.mem & if self.dah { DIT } else { DAH } != 0;
                let squeezed = self.mem & SQUEEZE != 0;
                let next = if other || kept && (self.cfg.kind == Kind::IambicB || !squeezed) {
                    Some(!self.dah)
                } else if same {
                    Some(self.dah)
                } else {
                    None
                };
                match next {
                    Some(d) if go => Some(self.start(d, t)),
                    _ => {
                        (self.phase, self.mem) = (Phase::Idle, 0);
                        None
                    }
                }
            }
        }
    }

    fn start(&mut self, dah: bool, t: u32) -> Edge {
        let len = if dah { 3 * self.unit } else { self.unit };
        (self.dah, self.phase, self.at, self.mem) = (dah, Phase::On, t.wrapping_add(len), 0);
        Edge { on: true, at: t }
    }

    fn straight(&mut self, now: u32, k: bool, go: bool) -> Option<Edge> {
        if k != self.raw {
            (self.raw, self.since) = (k, now);
        }
        if self.phase == Phase::Timed {
            if !reached(now, self.at) {
                return None;
            }
            (self.phase, self.key) = (Phase::Idle, false);
            return Some(Edge { on: false, at: self.at });
        }
        let stable = now.wrapping_sub(self.since) >= DEBOUNCE_MS;
        if !go {
            if self.raw && stable {
                self.mem |= HELD;
            }
            return None;
        }
        if self.mem & HELD != 0 {
            // CW-6: the press kept while the transmitter came up: on now, for as long as it is still held, else a dit
            self.mem = 0;
            self.key = true;
            if !self.raw {
                (self.phase, self.at) = (Phase::Timed, now.wrapping_add(self.unit));
            }
            return Some(Edge { on: true, at: now });
        }
        if stable && self.raw != self.key {
            self.key = self.raw;
            return Some(Edge { on: self.key, at: self.since });
        }
        None
    }
}

/// CW-5: the screen's part of the mode report: armed on air (CW-6), the sender's speed as read, and the last
/// characters decoded (`len` of `text`, oldest first).
#[derive(Clone, Copy, Debug, Eq)]
pub struct CwLive {
    pub air: bool,
    pub wpm: u8,
    pub len: u8,
    pub text: [u8; CW_TEXT],
}

impl Default for CwLive {
    fn default() -> Self {
        CwLive { air: false, wpm: 0, len: 0, text: [0; CW_TEXT] }
    }
}

/// CW-7: compared only where the keyer is built (the bench build has no room for it, and never this report).
impl PartialEq for CwLive {
    fn eq(&self, o: &Self) -> bool {
        !BUILT || (self.air, self.wpm, self.len, self.text) == (o.air, o.wpm, o.len, o.text)
    }
}

impl CwLive {
    pub fn text(&self) -> &[u8] {
        &self.text[..(self.len as usize).min(CW_TEXT)]
    }

    /// More text: the oldest goes, a quarter at a time, to make room.
    pub fn push(&mut self, s: &[u8]) {
        let mut n = (self.len as usize).min(CW_TEXT);
        if n + s.len() > CW_TEXT {
            let drop = (n + s.len() - CW_TEXT).max(CW_TEXT / 4).min(n);
            self.text.copy_within(drop..n, 0);
            n -= drop;
        }
        let k = s.len().min(CW_TEXT - n);
        self.text[n..n + k].copy_from_slice(&s[..k]);
        self.len = (n + k) as u8;
    }
}

/// What practice and on air share: the keyer, the decode of what it keys, and the last edges' times.
#[derive(Clone, Copy, Debug)]
struct Session {
    keyer: Keyer,
    dec: Decoder,
    on_at: u32,
    off_at: Option<u32>,
}

impl Session {
    const fn new(cfg: Cfg) -> Self {
        Session { keyer: Keyer::new(cfg), dec: Decoder::new(cfg.wpm), on_at: 0, off_at: None }
    }

    fn set(&mut self, cfg: Cfg) {
        if cfg.wpm != self.keyer.cfg().wpm {
            self.dec.set_wpm(cfg.wpm);
        }
        self.keyer.set(cfg);
    }

    /// One step: the keyer's edge (the tone now), each edge and the silence read into `live`'s text.
    fn run(&mut self, now: u32, a: bool, b: bool, go: bool, live: &mut CwLive) -> Option<bool> {
        let mut put = |s: &[u8]| live.push(s);
        let e = self.keyer.step(now, a, b, go);
        match e {
            Some(Edge { on: true, at }) => {
                if let Some(off) = self.off_at {
                    self.dec.idle(at.wrapping_sub(off), &mut put);
                }
                self.on_at = at;
            }
            Some(Edge { on: false, at }) => {
                self.dec.element(at.wrapping_sub(self.on_at));
                self.off_at = Some(at);
            }
            None => {
                if let Some(off) = self.off_at.filter(|_| !self.keyer.tone()) {
                    self.dec.idle(now.wrapping_sub(off), &mut put);
                }
            }
        }
        live.wpm = self.dec.wpm();
        e.map(|e| e.on)
    }
}

/// CW-2: practice. Its step says the sidetone and nothing else: there is no transmit here to ask for.
#[derive(Clone, Copy, Debug)]
pub struct Practice(Session);

impl Practice {
    pub const fn new(cfg: Cfg) -> Self {
        Practice(Session::new(cfg))
    }

    pub fn set(&mut self, cfg: Cfg) {
        self.0.set(cfg);
    }

    /// One step at `now` (every [`POLL_MS`], and at [`Practice::due`]): the sidetone's change, if any. Step again at
    /// once while one comes.
    pub fn step(&mut self, now: u32, a: bool, b: bool, live: &mut CwLive) -> Option<bool> {
        self.0.run(now, a, b, true, live)
    }

    pub fn due(&self) -> Option<u32> {
        self.0.keyer.due()
    }

    pub fn tone(&self) -> bool {
        self.0.keyer.tone()
    }

    /// CW-6: armed, the keyer and what it read kept; the tone must be off (the caller's sidetone too).
    pub fn arm(self) -> Air {
        let wpm = self.0.keyer.cfg().wpm;
        let mut s = self.0;
        s.keyer = Keyer::new(s.keyer.cfg());
        Air { s, st: AirSt::Down, hang: hang_ms(wpm), quiet: 0 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AirSt {
    /// Unkeyed: the first element waits for a key-up.
    Down,
    /// Keyed: the tone generator settling until then (TONE-10).
    Lead(u32),
    Up,
}

/// CW-6: what on air asks the transmitter for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AirAct {
    /// Key up (the caller says [`Air::keyed`], or disarms on a refusal).
    KeyUp,
    /// The tone on the carrier on or off.
    Tone(bool),
    /// The hang time passed with no element: unkey (the caller says [`Air::unkeyed`]).
    Unkey,
}

/// CW-6: on air.
#[derive(Clone, Copy, Debug)]
pub struct Air {
    s: Session,
    st: AirSt,
    hang: u32,
    /// Since when nothing has sounded while keyed.
    quiet: u32,
}

impl Air {
    pub fn set(&mut self, cfg: Cfg) {
        self.s.set(cfg);
        self.hang = hang_ms(cfg.wpm);
    }

    /// One step at `now`: what the transmitter must do, if anything. Step again at once while one comes.
    pub fn step(&mut self, now: u32, a: bool, b: bool, live: &mut CwLive) -> Option<AirAct> {
        match self.st {
            AirSt::Down => {
                self.s.run(now, a, b, false, live);
                self.s.keyer.pending().then_some(AirAct::KeyUp)
            }
            AirSt::Lead(t) if !reached(now, t) => {
                self.s.run(now, a, b, false, live);
                None
            }
            AirSt::Lead(_) | AirSt::Up => {
                if self.st != AirSt::Up {
                    (self.st, self.quiet) = (AirSt::Up, now);
                }
                if let Some(on) = self.s.run(now, a, b, true, live) {
                    if !on {
                        self.quiet = now;
                    }
                    return Some(AirAct::Tone(on));
                }
                (!self.s.keyer.busy() && now.wrapping_sub(self.quiet) >= self.hang).then_some(AirAct::Unkey)
            }
        }
    }

    /// When it must be stepped next at the latest: the keyer's time, the lead's end, the hang's end.
    pub fn due(&self) -> Option<u32> {
        match self.st {
            AirSt::Down => None,
            AirSt::Lead(t) => Some(t),
            AirSt::Up => self.s.keyer.due().or(Some(self.quiet.wrapping_add(self.hang))),
        }
    }

    /// The key-up asked for is made: the generator's lead from `now`.
    pub fn keyed(&mut self, now: u32) {
        self.st = AirSt::Lead(now.wrapping_add(crate::tonegen::TONE_LEAD_MS as u32));
    }

    /// Unkeyed at the hang: the next element keys up again.
    pub fn unkeyed(&mut self) {
        self.st = AirSt::Down;
    }

    /// Keyed now (or settling), as far as on air knows.
    pub fn up(&self) -> bool {
        self.st != AirSt::Down
    }

    pub fn tone(&self) -> bool {
        self.st == AirSt::Up && self.s.keyer.tone()
    }

    /// Back to practice, the keyer at rest and what it read kept.
    pub fn disarm(self) -> Practice {
        let mut s = self.s;
        s.keyer = Keyer::new(s.keyer.cfg());
        Practice(s)
    }
}

/// CW-2, CW-6: the keyer while its screen is up, as the Radio task (and the simulators' fake radio) carries it out:
/// practice, or on air. Practice's steps can only say the sidetone ([`Practice::step`]): no key-up comes from there.
#[derive(Clone, Copy, Debug)]
pub enum Cw {
    Practice(Practice),
    Air(Air),
}

/// What the radio must do for the keyer (CW-2, CW-6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// Practice's sidetone on or off.
    Side(bool),
    /// Key up (PTT's own), then [`Cw::key_up`] with how it went.
    KeyUp,
    /// The tone on the carrier on or off.
    Tone(bool),
    /// The hang time passed: unkey (the release), then [`Cw::unkeyed`].
    Unkey,
    /// CW-6: the keyer's transmission ended without it (the timeout, the battery, the duty limit, a fault): back in
    /// practice, the sidetone to bring back.
    Practice,
}

/// What a command did (CW-6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Change {
    /// A carrier the keyer has up drops now (a cut).
    pub cut: bool,
    /// Practice left (Some(false): the sidetone off) or come back to (Some(true): the sidetone back).
    pub practice: Option<bool>,
}

impl Cw {
    /// CW-2: the screen opens in practice.
    pub const fn new(cfg: Cfg) -> Self {
        Cw::Practice(Practice::new(cfg))
    }

    /// The screen's command: its settings, and on air (CW-6: `air`, which the caller gives only with a plan to key
    /// up on) or practice.
    pub fn set(&mut self, cfg: Cfg, air: bool, live: &mut CwLive) -> Change {
        let none = Change { cut: false, practice: None };
        let c = match (*self, air) {
            (Cw::Practice(mut p), true) => {
                p.set(cfg);
                *self = Cw::Air(p.arm());
                Change { cut: false, practice: Some(false) }
            }
            (Cw::Air(mut a), false) => {
                a.set(cfg);
                *self = Cw::Practice(a.disarm());
                Change { cut: a.up(), practice: Some(true) }
            }
            (Cw::Practice(mut p), false) => {
                p.set(cfg);
                *self = Cw::Practice(p);
                none
            }
            (Cw::Air(mut a), true) => {
                a.set(cfg);
                *self = Cw::Air(a);
                none
            }
        };
        live.air = air;
        c
    }

    /// CW-6: the screen left, or its lease ran out: true when a carrier the keyer has up must drop at once (a cut).
    pub fn end(&self) -> bool {
        matches!(self, Cw::Air(a) if a.up())
    }

    /// One step at `now` with the keys as read; `keyed`: the keyer's transmission is still up as the radio knows it.
    /// Step again at once while something comes.
    pub fn step(&mut self, now: u32, a: bool, b: bool, keyed: bool, live: &mut CwLive) -> Option<Act> {
        match self {
            Cw::Practice(p) => p.step(now, a, b, live).map(Act::Side),
            Cw::Air(air) if air.up() && !keyed => {
                *self = Cw::Practice(air.disarm());
                live.air = false;
                Some(Act::Practice)
            }
            Cw::Air(air) => air.step(now, a, b, live).map(|x| match x {
                AirAct::KeyUp => Act::KeyUp,
                AirAct::Tone(on) => Act::Tone(on),
                AirAct::Unkey => Act::Unkey,
            }),
        }
    }

    /// How the key-up asked for went: made at `now`, or refused (a check, a fault): practice then. True when it put
    /// the keyer back in practice (the sidetone to bring back).
    pub fn key_up(&mut self, now: u32, ok: bool, live: &mut CwLive) -> bool {
        let Cw::Air(a) = self else { return false };
        if ok {
            a.keyed(now);
            return false;
        }
        *self = Cw::Practice(a.disarm());
        live.air = false;
        true
    }

    /// The hang's unkey is made.
    pub fn unkeyed(&mut self) {
        if let Cw::Air(a) = self {
            a.unkeyed();
        }
    }

    /// When it must be stepped next at the latest, beyond the poll.
    pub fn due(&self) -> Option<u32> {
        match self {
            Cw::Practice(p) => p.due(),
            Cw::Air(a) => a.due(),
        }
    }

    /// On air (armed).
    pub fn air(&self) -> bool {
        matches!(self, Cw::Air(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    fn cfg(kind: Kind, wpm: u8) -> Cfg {
        Cfg { kind, wpm, swap: false }
    }

    /// Steps a keyer every ms from `t0` to `t1` with the paddles as `keys(t)` says; every edge.
    fn run(k: &mut Keyer, t0: u32, t1: u32, keys: impl Fn(u32) -> (bool, bool)) -> Vec<Edge> {
        let mut out = Vec::new();
        for t in t0..t1 {
            let (a, b) = keys(t);
            while let Some(e) = k.step(t, a, b, true) {
                out.push(e);
            }
        }
        out
    }

    /// The elements as (dah, on ms) and the spaces between, from edges.
    fn marks(e: &[Edge]) -> Vec<(bool, u32)> {
        e.windows(2).map(|w| (w[0].on, w[1].at - w[0].at)).collect()
    }

    /// CW-4: a held dit paddle gives dits of one unit with one-unit spaces, a held dah dahs of three; at 5, 20, 30
    /// and 40 wpm (240, 60, 40, 30 ms units), exactly.
    #[test]
    fn cw_4_element_and_space_lengths() {
        for (wpm, u) in [(5, 240), (20, 60), (30, 40), (40, 30)] {
            assert_eq!(unit_ms(wpm), u);
            for kind in [Kind::IambicA, Kind::IambicB] {
                let mut k = Keyer::new(cfg(kind, wpm));
                let e = run(&mut k, 100, 100 + 20 * u, |_| (true, false));
                assert_eq!(e[0], Edge { on: true, at: 100 }, "starts at the press");
                assert!(marks(&e).iter().all(|&(_, ms)| ms == u), "{wpm} wpm dits: {:?}", marks(&e));
                let mut k = Keyer::new(cfg(kind, wpm));
                let e = run(&mut k, 0, 40 * u, |_| (false, true));
                assert!(marks(&e).iter().all(|&(on, ms)| ms == if on { 3 * u } else { u }), "{wpm} wpm dahs");
            }
        }
        assert_eq!((unit_ms(1), unit_ms(99)), (240, 30), "kept to 5-40 wpm");
    }

    /// CW-4: a squeeze from rest starts with the dit and alternates while both are held.
    #[test]
    fn cw_4_squeeze_alternates() {
        let mut k = Keyer::new(cfg(Kind::IambicB, 20));
        let e = run(&mut k, 0, 1000, |_| (true, true));
        let on: Vec<u32> = marks(&e).iter().filter(|m| m.0).map(|m| m.1).collect();
        assert_eq!(&on[..4], [60, 180, 60, 180]);
    }

    /// CW-4, the classic check: C squeezed dah first, both let go during the second dah. Mode B completes the C
    /// (one more dit after the release); mode A stops there and sends K.
    #[test]
    fn cw_4_squeeze_c_mode_a_and_b() {
        let u = 60;
        // dah pressed at 0, dit added at 10 (both held), both let go 20 ms into the second dah (which starts at 360)
        let keys = |t: u32| if t < 380 { (t >= 10, true) } else { (false, false) };
        let elements = |kind| {
            let mut k = Keyer::new(cfg(kind, 20));
            marks(&run(&mut k, 0, 2000, keys)).iter().filter(|m| m.0).map(|m| if m.1 == 3 * u { '-' } else { '.' }).collect::<std::string::String>()
        };
        assert_eq!(elements(Kind::IambicB), "-.-.", "mode B: C");
        assert_eq!(elements(Kind::IambicA), "-.-", "mode A: K");
    }

    /// CW-4: dit memory: a dit tapped (the dah already let go) during a dah is sent next, in both modes.
    #[test]
    fn cw_4_memory_in_both_modes() {
        for kind in [Kind::IambicA, Kind::IambicB] {
            let mut k = Keyer::new(cfg(kind, 20));
            // dah tapped at 0 for 20 ms; dit tapped 100-110 ms (inside the dah): N's reverse, A
            let e = run(&mut k, 0, 1000, |t| ((100..110).contains(&t), t < 20));
            let on: Vec<u32> = marks(&e).iter().filter(|m| m.0).map(|m| m.1).collect();
            assert_eq!(on, [180, 60], "{kind:?}");
            assert_eq!(e[2].at, 240, "the dit right after the dah's space");
        }
    }

    /// CW-4: a tap far shorter than an element still gives the whole element, and its space.
    #[test]
    fn cw_4_short_tap_whole_element() {
        let mut k = Keyer::new(cfg(Kind::IambicA, 20));
        let e = run(&mut k, 0, 500, |t| (t == 5, false));
        assert_eq!(e, [Edge { on: true, at: 5 }, Edge { on: false, at: 65 }]);
        let mut k = Keyer::new(cfg(Kind::IambicB, 20));
        let e = run(&mut k, 0, 500, |t| (false, t == 5));
        assert_eq!(e, [Edge { on: true, at: 5 }, Edge { on: false, at: 185 }]);
    }

    /// CW-3: Paddles Swapped: the SIDE1 paddle sends dits, PTT dahs.
    #[test]
    fn cw_3_paddle_swap() {
        let mut k = Keyer::new(Cfg { kind: Kind::IambicB, wpm: 20, swap: true });
        let e = run(&mut k, 0, 300, |_| (false, true));
        assert_eq!(marks(&e)[0], (true, 60), "SIDE1: dits");
        let mut k = Keyer::new(Cfg { kind: Kind::IambicB, wpm: 20, swap: true });
        let e = run(&mut k, 0, 300, |_| (true, false));
        assert_eq!(marks(&e)[0], (true, 180), "PTT: dahs");
        assert_eq!(Cfg::from_flags(20, Cfg { kind: Kind::IambicA, wpm: 20, swap: true }.flags()), Cfg { kind: Kind::IambicA, wpm: 20, swap: true });
    }

    /// CW-4: no drift: a minute of held dits at 30 wpm stepped at jittered times (0-3 ms late, as a busy Radio task
    /// would) starts every element on the 40 ms grid from the first; never two edges in one step's place.
    #[test]
    fn cw_4_no_drift_with_jitter() {
        let mut k = Keyer::new(cfg(Kind::IambicB, 30));
        let mut seed = 12345u32;
        let (mut t, mut edges) = (1000u32, Vec::new());
        while t < 61_000 {
            while let Some(e) = k.step(t, true, false, true) {
                edges.push(e);
            }
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            t += 1 + (seed >> 16) % 4;
        }
        assert!(edges.len() > 1400);
        for (i, e) in edges.iter().enumerate() {
            assert_eq!(e.at, 1000 + i as u32 * 40, "edge {i}");
            assert_eq!(e.on, i % 2 == 0);
        }
    }

    /// CW-4: a straight key: its tone follows the key; a bounce shorter than the debounce is ignored; the edges carry
    /// the first reading's time, so an element keeps its length.
    #[test]
    fn cw_4_straight_key_debounce() {
        let mut k = Keyer::new(cfg(Kind::Straight, 20));
        // down at 100 (a bounce up at 102 for 1 ms), up at 300
        let e = run(&mut k, 0, 400, |t| ((100..300).contains(&t) && t != 102, false));
        assert_eq!(e, [Edge { on: true, at: 103 }, Edge { on: false, at: 300 }]);
        assert!(!k.tone());
        let e = run(&mut k, 400, 500, |t| (t == 450, false));
        assert!(e.is_empty(), "a 1 ms blip is no element");
    }

    /// CW-6: the hang covers a word gap at the speed: 350 ms at 30 and 40 wpm, more below.
    #[test]
    fn cw_6_hang_times() {
        assert_eq!([5, 10, 15, 20, 25, 30, 40].map(hang_ms), [2800, 1400, 700, 700, 700, 350, 350]);
        for w in WPM_MIN..=WPM_MAX {
            assert!(hang_ms(w) > 7 * unit_ms(w), "{w} wpm");
        }
    }

    /// The ideal keying of `text` from `t0`: (start, ms, dah) per element.
    fn ideal(text: &[u8], u: u32, t0: u32) -> Vec<(u32, u32, bool)> {
        let mut t = t0;
        let mut out = Vec::new();
        for (i, &c) in text.iter().enumerate() {
            if c == b' ' {
                t += 6 * u; // with the unit after the last element: seven
                continue;
            }
            if i > 0 && text[i - 1] != b' ' {
                t += 2 * u; // the character gap (one unit already after the last element)
            }
            for dah in crate::morse::elements(crate::morse::encode(c).unwrap()) {
                let len = if dah { 3 * u } else { u };
                out.push((t, len, dah));
                t += len + u;
            }
        }
        out
    }

    /// An operator on paddles: each element's paddle pressed from half a unit before its start (in the space before,
    /// where the keyer remembers it) to half a unit after; at a character's start, from its start exactly.
    fn paddles(plan: &[(u32, u32, bool)], u: u32, t: u32) -> (bool, bool) {
        let mut keys = (false, false);
        for (i, &(s, _, dah)) in plan.iter().enumerate() {
            let inside = i > 0 && plan[i - 1].0 + plan[i - 1].1 + u == s;
            let from = if inside { s - u / 2 } else { s };
            if (from..s + u / 2).contains(&t) {
                if dah {
                    keys.1 = true;
                } else {
                    keys.0 = true;
                }
            }
        }
        keys
    }

    /// Practice from `t0` to `t1`, a step every ms with `keys(t)`: the text read.
    fn practise(c: Cfg, t1: u32, keys: impl Fn(u32) -> (bool, bool)) -> (std::string::String, Vec<Edge>, CwLive) {
        let mut p = Practice::new(c);
        let mut live = CwLive::default();
        let mut edges = Vec::new();
        for t in 0..t1 {
            let (a, b) = keys(t);
            while let Some(on) = p.step(t, a, b, &mut live) {
                edges.push(Edge { on, at: t });
            }
        }
        (std::string::String::from_utf8(live.text().to_vec()).unwrap(), edges, live)
    }

    /// CW-4, CW-5: text sent through the iambic keyer on paddles comes out with PARIS timing, exactly, and reads
    /// back, at 13, 20 and 40 wpm; prosigns too.
    #[test]
    fn cw_5_iambic_text_reads_back() {
        let text = b"CQ CQ DE VE3XYZ/P = QTH OTTAWA? 73";
        for wpm in [13, 20, 40] {
            let u = unit_ms(wpm);
            let plan = ideal(text, u, 100);
            let end = plan.last().map_or(0, |e| e.0 + e.1) + 10 * u;
            let (read, edges, live) = practise(cfg(Kind::IambicB, wpm), end, |t| paddles(&plan, u, t));
            assert_eq!(read, "CQ CQ DE VE3XYZ/P = QTH OTTAWA? 73 ", "{wpm} wpm");
            let got: Vec<(u32, u32)> = edges.chunks(2).map(|p| (p[0].at, p[1].at - p[0].at)).collect();
            let want: Vec<(u32, u32)> = plan.iter().map(|e| (e.0, e.1)).collect();
            assert_eq!(got, want, "{wpm} wpm: element times");
            assert_eq!(live.wpm, wpm);
        }
        let sk = crate::morse::prosign(b"SK").unwrap();
        let mut plan = Vec::new();
        let mut t = 100;
        for dah in crate::morse::elements(sk) {
            let len = if dah { 180 } else { 60 };
            plan.push((t, len, dah));
            t += len + 60;
        }
        let (read, ..) = practise(cfg(Kind::IambicA, 20), t + 600, |t| paddles(&plan, 60, t));
        assert_eq!(read, "<SK> ");
    }

    /// A straight key's keying of `text`: each element and gap scaled by `scale(i)` (per mille) at its place.
    fn hand(text: &[u8], u0: u32, scale: impl Fn(usize) -> u32) -> Vec<(u32, u32)> {
        let mut out = Vec::new();
        let mut t = 200u32;
        let mut i = 0;
        let gap = |t: &mut u32, units: u32, i: &mut usize| {
            *t += units * u0 * scale(*i) / 1000;
            *i += 1;
        };
        for (k, &c) in text.iter().enumerate() {
            if c == b' ' {
                gap(&mut t, 6, &mut i);
                continue;
            }
            if k > 0 && text[k - 1] != b' ' {
                gap(&mut t, 2, &mut i);
            }
            for dah in crate::morse::elements(crate::morse::encode(c).unwrap()) {
                let len = (if dah { 3 } else { 1 }) * u0 * scale(i) / 1000;
                i += 1;
                out.push((t, len));
                t += len;
                gap(&mut t, 1, &mut i);
            }
        }
        out
    }

    fn straight_read(c: Cfg, keying: &[(u32, u32)]) -> std::string::String {
        let end = keying.last().map_or(0, |k| k.0 + k.1) + 3000;
        practise(c, end, |t| (keying.iter().any(|&(s, l)| (s..s + l).contains(&t)), false)).0
    }

    /// CW-5: a straight key with every element and gap 20 % off at random reads back at 15 and 25 wpm.
    #[test]
    fn cw_5_jittered_hand_keying_reads_back() {
        let text = b"THE QUICK BROWN FOX JUMPS OVER 1234567890";
        for wpm in [15, 25] {
            let mut seed = 7u32 + wpm as u32;
            let jit: Vec<u32> = (0..2000)
                .map(|_| {
                    seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                    800 + (seed >> 16) % 401 // 0.8-1.2
                })
                .collect();
            let keying = hand(text, unit_ms(wpm), |i| jit[i]);
            let read = straight_read(cfg(Kind::Straight, wpm), &keying);
            assert_eq!(read.trim_end(), "THE QUICK BROWN FOX JUMPS OVER 1234567890", "{wpm} wpm");
        }
    }

    /// CW-5: a hand sender speeding up from 12 to 28 wpm over the first half, then holding it, the keyer set to 20:
    /// the decode follows the speed (and shows it), and reads it all.
    #[test]
    fn cw_5_decoder_tracks_the_senders_speed() {
        let text = b"PARIS PARIS PARIS PARIS PARIS PARIS PARIS PARIS";
        let n = 120; // the ramp's elements and gaps (the text has about 260)
        let keying = hand(text, unit_ms(12), |i| 1000 - (i.min(n) as u32 * 571 / n as u32)); // 12 to 28 wpm
        let end = keying.last().map_or(0, |k| k.0 + k.1) + 3000;
        let (read, _, live) = practise(cfg(Kind::Straight, 20), end, |t| (keying.iter().any(|&(s, l)| (s..s + l).contains(&t)), false));
        assert_eq!(read.trim_end(), std::str::from_utf8(text).unwrap());
        assert!((25..=31).contains(&live.wpm), "read at {} wpm", live.wpm);
    }

    /// CW-2, CW-6: practice under a storm of random paddle presses only ever sounds the sidetone (its step has
    /// nothing else to say), while on air the same storm asks for a key-up at the first press and holds every
    /// element back until the transmitter is up and the generator has settled.
    #[test]
    fn cw_6_air_waits_for_the_key_up() {
        let mut seed = 99u32;
        let storm: Vec<(bool, bool)> = (0..20_000)
            .map(|_| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                ((seed >> 20) & 1 != 0, (seed >> 21) & 3 == 0)
            })
            .collect();
        let c = cfg(Kind::IambicB, 25);
        let mut p = Practice::new(c);
        let mut live = CwLive::default();
        let mut tones = 0;
        for (t, &(a, b)) in storm.iter().enumerate() {
            while let Some(on) = p.step(t as u32, a, b, &mut live) {
                tones += on as u32;
            }
        }
        assert!(tones > 100, "the sidetone keyed");
        let mut air = Practice::new(c).arm();
        let mut live = CwLive::default();
        assert_eq!(air.step(0, false, false, &mut live), None, "nothing pressed: nothing asked");
        assert_eq!(air.step(1, true, false, &mut live), Some(AirAct::KeyUp));
        // the key-up takes 30 ms; the dit was let go meanwhile: still kept
        assert_eq!(air.step(20, false, false, &mut live), Some(AirAct::KeyUp));
        air.keyed(31);
        for t in 32..231 {
            assert_eq!(air.step(t, false, false, &mut live), None, "{t}: the generator's lead");
        }
        assert_eq!(air.step(231, false, false, &mut live), Some(AirAct::Tone(true)), "the kept dit, after the lead");
        assert_eq!(air.step(279, false, false, &mut live), Some(AirAct::Tone(false)), "one unit at 25 wpm");
        let hang = hang_ms(25);
        assert_eq!(hang, 700);
        for t in 280..279 + hang {
            assert_eq!(air.step(t, false, false, &mut live), None, "{t}: hanging");
        }
        assert_eq!(air.step(279 + hang, false, false, &mut live), Some(AirAct::Unkey));
        air.unkeyed();
        assert!(!air.up());
        let p = air.disarm();
        assert!(!p.tone());
    }

    /// CW-6: on air, an element within the hang keeps the carrier up (no unkey between words at the speed), and a
    /// straight key pressed while the transmitter comes up and let go before sends one dit.
    #[test]
    fn cw_6_hang_holds_through_word_gaps() {
        let wpm = 20;
        let u = unit_ms(wpm);
        let plan = ideal(b"TEST DE VE3XYZ", u, 1000);
        let end = plan.last().map_or(0, |e| e.0 + e.1);
        let mut air = Practice::new(cfg(Kind::IambicB, wpm)).arm();
        let mut live = CwLive::default();
        let mut unkeys = Vec::new();
        for t in 0..end + 2000 {
            let (a, b) = paddles(&plan, u, t);
            while let Some(act) = air.step(t, a, b, &mut live) {
                match act {
                    AirAct::KeyUp => air.keyed(t),
                    AirAct::Unkey => {
                        unkeys.push(t);
                        air.unkeyed();
                    }
                    AirAct::Tone(_) => {}
                }
            }
        }
        assert_eq!(unkeys.len(), 1, "{unkeys:?}");
        assert!(unkeys[0] >= end + hang_ms(wpm));
        let mut air = Practice::new(cfg(Kind::Straight, wpm)).arm();
        let mut live = CwLive::default();
        let mut acts = Vec::new();
        for t in 0..1000 {
            let key = (10..20).contains(&t);
            while let Some(act) = air.step(t, key, false, &mut live) {
                acts.push((t, act));
                if act == AirAct::KeyUp {
                    air.keyed(t + 40); // the key-up's own time
                }
            }
        }
        assert_eq!(acts[0], (13, AirAct::KeyUp));
        assert_eq!(acts[1], (253, AirAct::Tone(true)));
        assert_eq!(acts[2], (253 + u, AirAct::Tone(false)), "one dit");
    }

    /// CW-5: the screen's text keeps the newest characters, dropping the oldest a quarter at a time.
    #[test]
    fn cw_5_text_keeps_the_newest() {
        let mut l = CwLive::default();
        for i in 0..100u8 {
            l.push(&[b'A' + i % 26]);
        }
        assert!(l.text().len() <= CW_TEXT && l.text().len() > CW_TEXT / 2);
        assert_eq!(*l.text().last().unwrap(), b'A' + 99 % 26);
        l.push(b"<SK>");
        assert!(l.text().ends_with(b"<SK>"));
    }

    /// A radio for the keyer: the sequencer and the path as the Radio task keys them, stepped every ms; `keys(t)` the
    /// paddles; `batt(t)` the battery under load; `keyable` whether a key-up passes the radio's own checks (false: a
    /// refusal or a fault at the key-up). Ticks the sequencer every 10 ms with `over_cfg`. What happened, in order.
    struct Rig {
        cw: Cw,
        live: CwLive,
        seq: crate::txseq::TxSeq,
        path: crate::path::Path,
        cfg: crate::txseq::Cfg,
        keyups: u32,
        events: Vec<(u32, &'static str)>,
    }

    impl Rig {
        fn new(c: Cfg, timeout_s: u16) -> Self {
            use crate::path::{Cause, Path, Rx, Sel, Steps};
            let mut path = Path::new();
            path.rx(Rx::Bk(Sel::rx(crate::freq::mhz(146))), Cause::ActiveSlot, 0, &mut Steps::default()).unwrap();
            let cfg = over_cfg(crate::txseq::Cfg { end_tone: true, cw_id: true, ..Default::default() }, timeout_s);
            Rig { cw: Cw::new(c), live: CwLive::default(), seq: crate::txseq::TxSeq::new(), path, cfg, keyups: 0, events: Vec::new() }
        }

        fn req() -> crate::txseq::Req {
            let f = crate::freq::mhz(146) + 52_000;
            crate::txseq::Req {
                tx: f,
                rx: f,
                kind: crate::txseq::Kind::Voice,
                person: true,
                confirmed: false,
                am: false,
                rx_only: false,
                busy: false,
                hf_si: false,
                si_on: false,
                region: crate::txplan::Region::Us,
                extend: false,
                cal_ok: true,
                cal_window: true,
                batt_ok: true,
                power: 2,
            }
        }

        fn run(&mut self, t0: u32, t1: u32, keys: impl Fn(u32) -> (bool, bool), batt: impl Fn(u32) -> bool, keyable: bool) {
            use crate::path::Steps;
            for t in t0..t1 {
                let (a, b) = keys(t);
                while let Some(act) = self.cw.step(t, a, b, self.seq.keyed(), &mut self.live) {
                    match act {
                        Act::KeyUp => {
                            self.keyups += 1;
                            let ok = keyable && self.seq.key(&Self::req(), &mut self.path, t, &mut Steps::default()).is_ok();
                            self.events.push((t, if ok { "key up" } else { "refused" }));
                            self.cw.key_up(t, ok, &mut self.live);
                        }
                        Act::Unkey => {
                            let mut s = Steps::default();
                            self.seq.release(&self.cfg, &mut self.path, t, &mut s);
                            assert!(!s.as_slice().iter().any(|x| matches!(x, crate::path::Act::EndTone | crate::path::Act::CwId)), "CW-6: no end tone or CW ID");
                            self.events.push((t, "hang"));
                            self.cw.unkeyed();
                        }
                        Act::Practice => self.events.push((t, "practice")),
                        Act::Tone(_) | Act::Side(_) => {}
                    }
                }
                if t % 10 == 0 {
                    if let Some(e) = self.seq.tick(&self.cfg, batt(t), &mut self.path, t, &mut Steps::default()).filter(|e| *e != crate::txseq::Event::PreAlert) {
                        self.events.push((t, ["", "timeout", "hot", "battery"][e as usize]));
                    }
                }
            }
        }
    }

    fn armed(c: Cfg, timeout_s: u16) -> Rig {
        let mut r = Rig::new(c, timeout_s);
        assert_eq!(r.cw.set(c, true, &mut r.live), Change { cut: false, practice: Some(false) });
        r
    }

    /// CW-6: leaving the screen (or the lease running out, whose stop is the leaving command) cuts a carrier the keyer
    /// has up at once; in practice, or armed and down, there is nothing to cut.
    #[test]
    fn cw_6_leaving_cuts_at_once() {
        let c = cfg(Kind::Straight, 20);
        assert!(!Cw::new(c).end(), "practice: nothing to cut");
        let mut r = armed(c, 120);
        assert!(!r.cw.end(), "armed, not keyed");
        r.run(0, 1000, |t| (t >= 10, false), |_| true, true);
        assert!(r.seq.keyed() && r.cw.end(), "keyed by the keyer: leaving cuts");
        let mut l = crate::lease::Lease::new();
        l.note(&crate::msg::RadioCmd::Keyer { wpm: 20, flags: air_flags(1), pitch: 700 }, 0);
        assert_eq!(l.expired(crate::lease::WINDOW_MS), Some(crate::lease::Held::Cw), "the lease runs out");
        assert_eq!(crate::lease::Held::Cw.stop_cmd(), crate::msg::RadioCmd::Keyer { wpm: 0, flags: 0, pitch: 0 }, "its stop is leaving");
    }

    /// CW-6: # back to practice cuts a carrier the keyer has up at once and brings the sidetone back; armed and down,
    /// nothing is cut.
    #[test]
    fn cw_6_disarm_cuts_and_practises() {
        let c = cfg(Kind::IambicB, 20);
        let mut r = armed(c, 120);
        assert_eq!(r.cw.set(c, false, &mut r.live), Change { cut: false, practice: Some(true) });
        assert!(!r.live.air);
        let mut r = armed(c, 120);
        r.run(0, 400, |t| (t < 20, false), |_| true, true);
        assert!(r.seq.keyed());
        assert_eq!(r.cw.set(c, false, &mut r.live), Change { cut: true, practice: Some(true) });
        assert!(matches!(r.cw, Cw::Practice(_)) && !r.live.air);
    }

    /// CW-6: a straight key held down (stuck) is cut by the transmit timeout, 0 8 1's own (no backstop after it), and
    /// the keyer is back in practice: the key still held keys nothing more.
    #[test]
    fn cw_6_transmit_timeout_ends_the_air() {
        let mut r = armed(cfg(Kind::Straight, 20), 30);
        r.run(0, 40_000, |t| (t >= 10, false), |_| true, true);
        assert_eq!(r.events.iter().map(|e| e.1).collect::<Vec<_>>(), ["key up", "timeout", "practice"]);
        let at = r.events[1].0;
        assert!((30_013..=30_023).contains(&at), "at 0 8 1's 30 s from the key-up at 13 ms, on a 10 ms tick: {at}");
        assert_eq!(r.keyups, 1, "no key-up after it");
        assert!(!r.live.air && !r.seq.keyed());
    }

    /// CW-6: the battery under load (TX-32) and the duty limit (TX-31) end the air the same way.
    #[test]
    fn cw_6_battery_and_duty_limit_end_the_air() {
        let mut r = armed(cfg(Kind::Straight, 20), 600);
        r.run(0, 5_000, |t| (t >= 10, false), |t| t < 2_000, true);
        assert_eq!(r.events.iter().map(|e| e.1).collect::<Vec<_>>(), ["key up", "battery", "practice"]);
        let mut r = armed(cfg(Kind::Straight, 20), 600);
        r.run(0, 300_000, |t| (t >= 10, false), |_| true, true);
        assert_eq!(r.events.iter().map(|e| e.1).collect::<Vec<_>>(), ["key up", "hot", "practice"]);
        assert_eq!(r.keyups, 1);
    }

    /// CW-6: a key-up the radio refuses (a check) or that faults (the read-back) puts the keyer in practice at once:
    /// no key-up is asked for again.
    #[test]
    fn cw_6_refused_or_faulted_key_up_practises() {
        let mut r = armed(cfg(Kind::IambicB, 20), 120);
        r.run(0, 3_000, |t| (t % 200 < 50, false), |_| true, false);
        assert_eq!(r.events.iter().map(|e| e.1).collect::<Vec<_>>(), ["refused"]);
        assert_eq!(r.keyups, 1);
        assert!(matches!(r.cw, Cw::Practice(_)) && !r.live.air);
    }

    /// CW-2: practice under a storm of random paddle presses never asks for a key-up: its acts are the sidetone's.
    #[test]
    fn cw_2_practice_storm_never_keys() {
        let mut r = Rig::new(cfg(Kind::IambicA, 30), 120);
        let mut seed = 5u32;
        let storm: Vec<(bool, bool)> = (0..30_000)
            .map(|_| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                ((seed >> 18) & 1 != 0, (seed >> 22) & 1 != 0)
            })
            .collect();
        r.run(0, 30_000, |t| storm[t as usize], |_| true, true);
        assert_eq!((r.keyups, r.seq.keyed(), r.events.len()), (0, false, 0));
    }
}
