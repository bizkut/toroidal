//! Whole transmissions through the receiver: as bits, and as synthetic discriminator audio (GMSK is the bits
//! through a Gaussian filter, BT 0.5) at every rate, in both polarities, off frequency, after open-squelch noise,
//! weak, joined part-way, cut off, back to back.

use udstar::{encode, slow, End, Event, Header, Receiver};

const TEXT: &[u8; 20] = b"Ferrite on RT-950Pro";

fn header() -> Header {
    Header { flags: [udstar::header::FLAG_REPEATER, 0, 0], rpt2: *b"VE7RAG G", rpt1: *b"VE7RAG B", ur: *b"CQCQCQ  ", my: *b"VA7XYZ  ", suffix: *b"FERR" }
}

/// An event, kept.
#[derive(Clone, Debug, PartialEq)]
enum Ev {
    Header(Header, u16, bool),
    Sync,
    Voice([u8; 9]),
    Message(String),
    Data(Vec<u8>),
    End(End),
}

impl From<Event<'_>> for Ev {
    fn from(e: Event) -> Ev {
        match e {
            Event::Header { header, wrong, again } => Ev::Header(header, wrong, again),
            Event::Sync => Ev::Sync,
            Event::Voice(v) => Ev::Voice(*v),
            Event::Message(m) => Ev::Message(String::from_utf8_lossy(m).into()),
            Event::Data(d) => Ev::Data(d.to_vec()),
            Event::End(e) => Ev::End(e),
        }
    }
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) as u32
    }
    /// About Gaussian, standard deviation 1.
    fn gauss(&mut self) -> f64 {
        (0..12).map(|_| self.next() as f64 / (1u64 << 31) as f64).sum::<f64>() - 6.0
    }
}

/// Voice frame `n`: bits that look like anything, as AMBE's do.
fn voice(n: usize) -> [u8; 9] {
    let mut r = Rng(n as u64 + 1);
    core::array::from_fn(|_| (r.next() >> 8) as u8)
}

/// A transmission's bits: the start, `frames` frames, the end pattern if asked. The data frames carry the message
/// in the first 21 frames, the header again in the next 21, and so on in turn.
fn transmission(frames: usize, end: bool) -> Vec<bool> {
    let mut out = Vec::new();
    let h = header();
    encode::start(&h, |b| out.push(b));
    let blocks: Vec<[u8; 6]> = slow::message_blocks(TEXT).into_iter().chain([slow::NO_DATA; 6]).chain(slow::header_blocks(&h.to_bytes())).chain([slow::NO_DATA]).collect();
    let (mut data, mut at) = (encode::DataFrames::new(), 0);
    for n in 0..frames {
        let d = data.next(|| {
            at += 1;
            blocks[(at - 1) % blocks.len()]
        });
        encode::frame(&voice(n), d, |b| out.push(b));
    }
    if end {
        // the last voice frame, then the pattern where its data would be
        out.truncate(out.len() - 24);
        encode::end(|b| out.push(b));
    }
    out
}

/// The events a transmission of `frames` frames from its start gives: the header, each voice frame, the message
/// and the header again where they complete, the end.
fn expected(frames: usize, end: Option<End>) -> Vec<Ev> {
    let mut want = vec![Ev::Header(header(), 0, false)];
    for n in 0..frames {
        want.push(Ev::Voice(voice(n)));
        // the message's fourth block ends with frame 8's data (the sync is frame 0's); the header's ninth, 21
        // frames on, with frame 39's
        match n {
            8 if frames > 9 || end.is_none() => want.push(Ev::Message(String::from_utf8_lossy(TEXT).into())),
            39 if frames > 40 || end.is_none() => want.push(Ev::Header(header(), 0, true)),
            _ => {}
        }
    }
    want.extend(end.map(Ev::End));
    want
}

fn run_bits(rx: &mut Receiver, bits: &[bool]) -> Vec<Ev> {
    let mut got = Vec::new();
    bits.iter().for_each(|&b| rx.bit(b, |e| got.push(e.into())));
    got
}

/// Bits as discriminator audio at `rate`: `amp` at full deviation, `dc` added (a receiver off frequency).
fn modulate(bits: &[bool], rate: u32, amp: f64, dc: f64) -> Vec<i16> {
    const OVER: usize = 16;
    let sigma = (2f64.ln().sqrt() / (2.0 * core::f64::consts::PI * 0.5)) * OVER as f64;
    let kernel: Vec<f64> = (-(2 * OVER as i32)..=2 * OVER as i32).map(|t| (-(t as f64).powi(2) / (2.0 * sigma * sigma)).exp()).collect();
    let sum: f64 = kernel.iter().sum();
    let nrz = |i: isize| if i < 0 || i as usize >= bits.len() * OVER { 0.0 } else if bits[i as usize / OVER] { 1.0 } else { -1.0 };
    let shaped: Vec<f64> = (0..bits.len() * OVER).map(|i| kernel.iter().enumerate().map(|(k, g)| g * nrz(i as isize + k as isize - 2 * OVER as isize)).sum::<f64>() / sum).collect();
    let step = (udstar::BAUD as usize * OVER) as f64 / rate as f64;
    (0..)
        .map(|j| j as f64 * step)
        .take_while(|&t| t + 1.0 < shaped.len() as f64)
        .map(|t| {
            let (i, f) = (t as usize, t.fract());
            ((shaped[i] * (1.0 - f) + shaped[i + 1] * f) * amp + dc) as i16
        })
        .collect()
}

fn noise(n: usize, level: f64, seed: u64) -> Vec<i16> {
    let mut r = Rng(seed);
    (0..n).map(|_| (r.gauss() * level) as i16).collect()
}

/// 20 ms of nothing: the slicer gives a bit about a bit after its audio, so the last bits need something after.
fn quiet(rate: u32) -> Vec<i16> {
    vec![0; rate as usize / 50]
}

fn add(audio: &mut [i16], level: f64, seed: u64) {
    let mut r = Rng(seed);
    audio.iter_mut().for_each(|x| *x = (*x as f64 + r.gauss() * level) as i16);
}

fn run_audio(rate: u32, audio: &[i16]) -> Vec<Ev> {
    let mut rx = Receiver::new(rate);
    let mut got = Vec::new();
    audio.iter().for_each(|&x| rx.push(x, |e| got.push(e.into())));
    got
}

/// Bits in, everything out, in order: 50 frames (1 s) and the end.
#[test]
fn bits_round_trip() {
    let mut rx = Receiver::new(24000);
    let got = run_bits(&mut rx, &transmission(50, true));
    assert_eq!(got, expected(50, Some(End::Normal)));
    assert!(!rx.busy());
    // inverted, the same
    let inverted: Vec<bool> = transmission(50, true).iter().map(|b| !b).collect();
    assert_eq!(run_bits(&mut Receiver::new(24000), &inverted), expected(50, Some(End::Normal)));
}

/// Audio at every rate, both polarities, 40 % of the deviation off frequency: the same events, no bit wrong.
#[test]
fn audio_every_rate() {
    let bits = transmission(50, true);
    for rate in [19200, 24000, 32000, 44100, 48000] {
        for amp in [3000.0, -3000.0] {
            let mut audio = quiet(rate);
            audio.extend(modulate(&bits, rate, amp, 1200.0));
            audio.extend(quiet(rate));
            assert_eq!(run_audio(rate, &audio), expected(50, Some(End::Normal)), "{rate} Hz, amplitude {amp}");
        }
    }
}

/// As the squelch opens it: half a second of noise three times the signal's level, then the transmission, off
/// frequency, a little noise on it. The threshold has the bit sync to come down in.
#[test]
fn after_noise() {
    let mut audio = noise(12000, 9000.0, 7);
    let at = audio.len();
    audio.extend(modulate(&transmission(50, true), 24000, 3000.0, -1200.0));
    add(&mut audio[at..], 300.0, 8);
    audio.extend(quiet(24000));
    let got = run_audio(24000, &audio);
    assert_eq!(got, expected(50, Some(End::Normal)));
}

/// A weak signal (white noise on the audio, at 0.5 and 0.67 of the signal's level): the header whole, at the
/// second level with bits corrected (the event says how many); fewer and fewer voice frames with every bit right;
/// the end still heard.
#[test]
fn weak() {
    for (level, corrected, exact_from) in [(1500.0, 0..1, 30), (2000.0, 1..20, 10)] {
        let mut audio = modulate(&transmission(50, true), 24000, 3000.0, 0.0);
        audio.extend(quiet(24000));
        add(&mut audio, level, 3);
        let got = run_audio(24000, &audio);
        let Some(Ev::Header(h, wrong, false)) = got.first() else { panic!("{:?}", got.first()) };
        assert_eq!(*h, header());
        assert!(corrected.contains(wrong), "level {level}: {wrong} bits corrected");
        let voices: Vec<_> = got.iter().filter_map(|e| if let Ev::Voice(v) = e { Some(*v) } else { None }).collect();
        assert_eq!(voices.len(), 50);
        let exact = voices.iter().zip((0..50).map(voice)).filter(|(a, b)| **a == *b).count();
        assert!(exact >= exact_from, "level {level}: {exact} voice frames exact");
        assert_eq!(got.last(), Some(&Ev::End(End::Normal)));
    }
}

/// Tuned in a second after it started: two data syncs, then the frames; the header comes from the data frames.
#[test]
fn joined_part_way() {
    let bits = transmission(120, true);
    let mut audio = modulate(&bits[739 + 96 * 50 + 31..], 24000, 3000.0, 600.0);
    audio.extend(quiet(24000));
    let got = run_audio(24000, &audio);
    assert_eq!(got[0], Ev::Sync);
    // frame 63's data is the first sync after the cut, frame 84's the second: frames 85 on are given
    let voices: Vec<_> = got.iter().filter_map(|e| if let Ev::Voice(v) = e { Some(*v) } else { None }).collect();
    assert_eq!(voices, (85..120).map(voice).collect::<Vec<_>>());
    // frames 85 to 104 carry the message again, 106 to 125 the header (cut off by the end at 120)
    let rest: Vec<_> = got.iter().filter(|e| !matches!(e, Ev::Voice(_))).cloned().collect();
    assert_eq!(rest, [Ev::Sync, Ev::Message(String::from_utf8_lossy(TEXT).into()), Ev::End(End::Normal)]);
    // a longer one: the header too, marked as the copy
    let mut audio = modulate(&transmission(150, true)[739 + 96 * 50 + 31..], 24000, -3000.0, 0.0);
    audio.extend(quiet(24000));
    let got = run_audio(24000, &audio);
    assert!(got.contains(&Ev::Header(header(), 0, true)));
    assert!(!got.iter().any(|e| matches!(e, Ev::Header(_, _, false))));
}

/// The header too damaged to read (every third bit of it wrong): the data sync after the first voice frame says a
/// transmission is there all the same, and the header's copy in the data frames says whose.
#[test]
fn header_lost() {
    let mut bits = transmission(50, true);
    (79..739).step_by(3).for_each(|i| bits[i] = !bits[i]);
    let got = run_bits(&mut Receiver::new(24000), &bits);
    let mut want = expected(50, Some(End::Normal));
    // no header, and not the frame before the sync
    want.splice(..2, [Ev::Sync]);
    assert_eq!(got, want);
}

/// No end pattern: the carrier drops (silence), and the second data sync that doesn't come ends it; or the caller
/// says the squelch closed.
#[test]
fn lost() {
    let mut audio = modulate(&transmission(30, false), 24000, 3000.0, 0.0);
    audio.extend(vec![0; 24000]);
    let got = run_audio(24000, &audio);
    assert_eq!(got.last(), Some(&Ev::End(End::Lost)));
    assert_eq!(got.iter().filter(|e| matches!(e, Ev::End(_))).count(), 1);
    // the frames received before it gave up: the 30 sent, and under two sync periods of nothing
    let voices = got.iter().filter(|e| matches!(e, Ev::Voice(_))).count();
    assert!((30..30 + 42).contains(&voices), "{voices}");

    let mut rx = Receiver::new(24000);
    let mut got = run_bits(&mut rx, &transmission(30, false));
    assert!(rx.busy());
    rx.flush(|e| got.push(e.into()));
    assert_eq!(got, expected(30, Some(End::Lost)));
    assert!(!rx.busy());
    rx.flush(|e| panic!("{e:?}"));
}

/// One transmission cut short by the next (a repeater's own after a user's): the first is ended as lost, after one
/// voice frame that is the second's bit sync and the start of its frame sync.
#[test]
fn back_to_back() {
    let mut bits = transmission(30, false);
    bits.extend(transmission(50, true));
    let got = run_bits(&mut Receiver::new(24000), &bits);
    let mut want = expected(30, None);
    want.extend([Ev::Voice([0x55, 0x55, 0x55, 0x55, 0x55, 0x55, 0x55, 0x55, 0x37]), Ev::End(End::Lost)]);
    want.extend(expected(50, Some(End::Normal)));
    assert_eq!(got, want);
}

/// A bit dropped (the clock slipped): frames are wrong until the next data sync, found one bit early, puts the
/// boundary back.
#[test]
fn bit_slip() {
    let mut bits = transmission(60, true);
    bits.remove(739 + 96 * 25 + 40);
    let got = run_bits(&mut Receiver::new(24000), &bits);
    let voices: Vec<_> = got.iter().filter_map(|e| if let Ev::Voice(v) = e { Some(*v) } else { None }).collect();
    assert_eq!(voices[..25], (0..25).map(voice).collect::<Vec<_>>());
    // the sync after frame 42's voice: frames 43 on are right again
    assert_eq!(voices[voices.len() - 17..], (43..60).map(voice).collect::<Vec<_>>());
    assert_eq!(got.last(), Some(&Ev::End(End::Normal)));
    assert_eq!(got.iter().filter(|e| matches!(e, Ev::End(_))).count(), 1);
}

/// A minute of noise, and of a 1200 Hz tone: nothing.
#[test]
fn nothing_from_noise() {
    assert_eq!(run_audio(24000, &noise(24000 * 60, 6000.0, 11)), []);
    let tone: Vec<i16> = (0..24000 * 60).map(|i| ((i as f64 * 1200.0 / 24000.0 * core::f64::consts::TAU).sin() * 6000.0) as i16).collect();
    assert_eq!(run_audio(24000, &tone), []);
    // and bits of anything, three hours of them at 4800 a second
    let mut r = Rng(5);
    let mut rx = Receiver::new(24000);
    let mut events = 0;
    (0..4800 * 3600 * 3).for_each(|_| rx.bit(r.next() & 1 != 0, |_| events += 1));
    assert_eq!(events, 0);
}

/// Whatever comes in, no panic, and the next clean transmission is received whole (ferrite#73's rule for the
/// receive paths): transmissions with bits flipped, dropped and added, cut anywhere and run together.
#[test]
fn fuzz_recovers() {
    let clean = transmission(45, true);
    let mut r = Rng(99);
    let mut rx = Receiver::new(24000);
    for case in 0..300 {
        let mut bits = clean.clone();
        for _ in 0..r.next() % 40 {
            let at = r.next() as usize % bits.len();
            match r.next() % 4 {
                0 if bits.len() > 2 => drop(bits.remove(at)),
                1 => bits.insert(at, r.next() & 1 != 0),
                2 => bits.truncate(at.max(2)),
                _ => (at..(at + r.next() as usize % 200).min(bits.len())).for_each(|i| bits[i] = r.next() & 1 != 0),
            }
        }
        bits.iter().for_each(|&b| rx.bit(b, |_| {}));
        // whatever that left it in: the transmission it believed in, if any, comes to its end, then the clean one
        let got = run_bits(&mut rx, &clean);
        let want = expected(45, Some(End::Normal));
        assert!(got.ends_with(&want), "case {case}: {:?}", &got[..got.len().min(4)]);
        let before = &got[..got.len() - want.len()];
        assert!(before.is_empty() || matches!(before.last(), Some(Ev::End(_))), "case {case}: {before:?}");
    }
}
