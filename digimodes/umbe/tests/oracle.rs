//! umbe against mbelib itself: dumps an oracle wrote by running mbelib 1.3's `mbe_processAmbe3600x2400Framef` (built
//! with `rand` replaced by umbe's generator, uvquality 3) over frames, each frame's input, parameter bits, error
//! counts, error string, model and output. Each dump is decoded here from a fresh decoder and compared:
//!
//! - bits, error counts, error string, fundamental, number of harmonics and voicing: equal, every frame;
//! - magnitudes (after enhancement): within 2 × 10⁻⁶ of each other, relative to the frame's largest;
//! - output: per corpus the worst difference, the RMS difference and the signal-to-difference ratio, against
//!   bounds below.
//!
//! Two oracles: mbelib as it is, and mbelib with only its synthesis cosines' arguments summed in double
//! (`cos((double) w × n + (double) φ)`). As it is, mbelib's own float sum of a growing phase and w × n loses the
//! fraction as a transmission goes on (φ reaches 10⁵ to 10⁶ radians, 0.01 to 0.06 of a radian a step), so its
//! output drifts from umbe's, whose phases are exact, the longer the stream: 75 dB in the first 1.5 s, 52 dB 22 to
//! 27 s in. With that sum in double the two agree within a unit: what remains is f32 and umbe's recurrences (their
//! drift over a frame is below 2 × 10⁻⁵ of a harmonic's amplitude up to 3.7 kHz, 6 × 10⁻⁵ above).
//!
//! The dumps are not in the tree (two of the inputs are third-party): `dstar/umbe/` (as it is) and
//! `dstar/umbe/exact/` under the test data (`TESTDATA`); skipped without them.
//!
//! - `sigid_sound`: the 444 voice frames of the Signal Identification Wiki's recording, as udstar gives them
//!   (checked here against `dstar/sigid_sound.24000.wav`).
//! - `golden/*`: 87 files (30935 frames) a DVSI AMBE-3000R encoded from clean speech.
//! - `random`: 3000 frames of random bits.
//! - `errors`: the recording's frames three times over with up to 8 bits flipped and 2 % replaced by random bits.

use std::time::{Duration, Instant};

use ferrite_fuzzkit::{read_wav, testdata_file};
use umbe::Decoder;

const RECORD: usize = 9 + 49 + 2 + 16 + 4 + 4 + 4 + 57 + 57 * 4 + 57 * 4 + 160 * 4 + 160 * 2;

struct Frame<'a>(&'a [u8]);

impl Frame<'_> {
    fn f32(&self, at: usize) -> f32 {
        f32::from_le_bytes(self.0[at..at + 4].try_into().unwrap())
    }
    fn frame(&self) -> [u8; 9] {
        self.0[..9].try_into().unwrap()
    }
    fn bits(&self) -> u64 {
        self.0[9..58].iter().enumerate().fold(0, |d, (i, &b)| d | (b as u64) << i)
    }
    fn errors(&self) -> (u8, u8) {
        (self.0[58], self.0[59])
    }
    fn err_str(&self) -> String {
        String::from_utf8_lossy(&self.0[60..76]).trim_end_matches('\0').to_string()
    }
    fn w0(&self) -> f32 {
        self.f32(76)
    }
    fn l(&self) -> usize {
        i32::from_le_bytes(self.0[80..84].try_into().unwrap()) as usize
    }
    fn voiced(&self, l: usize) -> bool {
        self.0[88 + l] != 0
    }
    fn ml(&self, l: usize) -> f32 {
        self.f32(145 + 4 * l)
    }
    fn out_f32(&self, n: usize) -> f32 {
        self.f32(601 + 4 * n)
    }
    fn out_i16(&self, n: usize) -> i16 {
        i16::from_le_bytes(self.0[1241 + 2 * n..1243 + 2 * n].try_into().unwrap())
    }
}

#[derive(Default)]
struct Stats {
    frames: usize,
    ml_worst: f64,
    /// i16 output: worst difference, and sums for RMS and the signal-to-difference ratio
    worst: i32,
    worst_at: (String, usize),
    diff2: f64,
    sig2: f64,
    /// f32 output, same
    fdiff2: f64,
    fsig2: f64,
    time: Duration,
    /// frames whose bits, counts, string or model differ: listed
    mismatches: Vec<String>,
}

impl Stats {
    fn sdr(&self) -> f64 {
        10.0 * (self.sig2 / self.diff2.max(1e-30)).log10()
    }
    fn rms(&self) -> f64 {
        (self.diff2 / (self.frames * 160) as f64).sqrt()
    }
}

fn compare(name: &str, dump: &[u8], st: &mut Stats) {
    assert_eq!(&dump[..8], b"UMBEORC1", "{name}");
    let mut dec = Decoder::new();
    let (mut f, mut s) = ([0f32; 160], [0i16; 160]);
    for (i, rec) in dump[8..].chunks(RECORD).enumerate() {
        let o = Frame(rec);
        let t = Instant::now();
        let r = dec.decode_f32(&o.frame(), &mut f);
        st.time += t.elapsed();
        umbe::to_i16(&f, &mut s);
        st.frames += 1;
        let h = dec.harmonics();
        let mut why = Vec::new();
        if r.bits != o.bits() {
            why.push(format!("bits {:013x} mbelib {:013x}", r.bits, o.bits()));
        }
        if (r.c0_errors, r.errors) != o.errors() {
            why.push(format!("errors {:?} mbelib {:?}", (r.c0_errors, r.errors), o.errors()));
        }
        if r.to_string() != o.err_str() {
            why.push(format!("string {r} mbelib {}", o.err_str()));
        }
        if h.w0.to_bits() != o.w0().to_bits() || h.magnitude.len() != o.l() {
            why.push(format!("w0 {} L {} mbelib {} {}", h.w0, h.magnitude.len(), o.w0(), o.l()));
        } else {
            if (1..=o.l()).any(|l| h.voiced[l - 1] != o.voiced(l)) {
                why.push("voicing".into());
            }
            let top = (1..=o.l()).map(|l| o.ml(l).abs()).fold(0f32, f32::max) as f64;
            for l in 1..=o.l() {
                let d = (h.magnitude[l - 1] as f64 - o.ml(l) as f64).abs() / top.max(1e-30);
                st.ml_worst = st.ml_worst.max(d);
            }
        }
        if !why.is_empty() {
            st.mismatches.push(format!("{name} frame {i}: {}", why.join(", ")));
        }
        for n in 0..160 {
            let (a, b) = (s[n] as i32, o.out_i16(n) as i32);
            if (a - b).abs() > st.worst {
                st.worst = (a - b).abs();
                st.worst_at = (name.into(), i);
            }
            st.diff2 += ((a - b) as f64).powi(2);
            st.sig2 += (b as f64).powi(2);
            st.fdiff2 += (f[n] as f64 - o.out_f32(n) as f64).powi(2);
            st.fsig2 += (o.out_f32(n) as f64).powi(2);
        }
    }
}

/// Signal-to-difference ratios a corpus must reach (dB; i16 output, which mbelib truncates so a hair's difference
/// can be a unit, and f32 output) and the worst i16 difference allowed.
fn check(corpus: &str, st: &Stats, min_sdr: f64, min_fsdr: f64, max_worst: i32) {
    let fsdr = 10.0 * (st.fsig2 / st.fdiff2.max(1e-30)).log10();
    println!(
        "{corpus}: {} frames, magnitudes within {:.1e}, i16 worst {} ({} frame {}), RMS {:.3}, SDR {:.1} dB (f32 {:.1} dB), {:.1} µs a frame",
        st.frames,
        st.ml_worst,
        st.worst,
        st.worst_at.0,
        st.worst_at.1,
        st.rms(),
        st.sdr(),
        fsdr,
        st.time.as_secs_f64() * 1e6 / st.frames as f64
    );
    assert!(st.mismatches.is_empty(), "{corpus}: frames that differ from mbelib:\n{}", st.mismatches.join("\n"));
    assert!(st.ml_worst < 2e-6, "{corpus}: magnitudes off by {:e}", st.ml_worst);
    assert!(st.sdr() >= min_sdr && fsdr >= min_fsdr, "{corpus}: SDR {:.1} dB, f32 {fsdr:.1} dB", st.sdr());
    assert!(st.worst <= max_worst, "{corpus}: worst sample off by {}", st.worst);
}

/// The dump, or every dump in the folder, at `rel` under `dstar/umbe/` (`oracle` "" or "exact/").
fn dumps(oracle: &str, rel: &str) -> Option<Vec<(String, Vec<u8>)>> {
    let p = testdata_file(&format!("dstar/umbe/{oracle}{rel}"))?;
    let mut files: Vec<_> = if p.is_dir() { std::fs::read_dir(&p).unwrap().map(|e| e.unwrap().path()).collect() } else { vec![p] };
    files.sort();
    Some(files.into_iter().map(|f| (f.file_stem().unwrap().to_string_lossy().into_owned(), std::fs::read(&f).unwrap())).collect())
}

/// A corpus against both oracles: mbelib as it is (its SDR and worst difference given), and with exact phases (90 dB
/// i16, 105 dB f32, one unit: measured 93.9 to 98.2 dB and 110.2 to 111.8 dB, so a recurrence that drifts more
/// fails here).
fn corpus(label: &str, rel: &str, frames: usize, sdr: f64, worst: i32) -> Option<Vec<u8>> {
    let mut first = None;
    for (oracle, sdr, fsdr, worst) in [("", sdr, sdr, worst), ("exact/", 90.0, 105.0, 1)] {
        let Some(ds) = dumps(oracle, rel) else { continue };
        let mut st = Stats::default();
        for (name, d) in &ds {
            compare(name, d, &mut st);
        }
        assert_eq!(st.frames, frames, "{label}");
        check(&format!("{label}, mbelib {}", if oracle.is_empty() { "as it is" } else { "with exact phases" }), &st, sdr, fsdr, worst);
        first.get_or_insert_with(|| ds.into_iter().next().unwrap().1);
    }
    first
}

#[test]
fn recording() {
    let Some(d) = corpus("recording", "sigid_sound.mbelib", 444, 64.0, 100) else { return };
    // the dump's frames are the ones udstar gives
    if let Some(wav) = testdata_file("dstar/sigid_sound.24000.wav") {
        let (audio, rate) = read_wav(&wav).expect("a wav");
        let mut rx = udstar::Receiver::new(rate);
        let mut frames = Vec::new();
        let mut ev = |e: udstar::Event| {
            if let udstar::Event::Voice(f) = e {
                frames.push(*f);
            }
        };
        audio.iter().for_each(|&x| rx.push(x, &mut ev));
        rx.flush(&mut ev);
        let dumped: Vec<[u8; 9]> = d[8..].chunks(RECORD).map(|r| Frame(r).frame()).collect();
        assert_eq!(frames, dumped);
    }
}

#[test]
fn golden() {
    corpus("AMBE-3000R frames", "golden", 30935, 56.0, 256);
}

#[test]
fn random_bits() {
    corpus("random bits", "random.mbelib", 3000, 72.0, 32);
}

#[test]
fn bit_errors() {
    corpus("recording with errors", "errors.mbelib", 1332, 53.0, 700);
}
