//! D-STAR for bench tests: a transmission as the audio an FM transmitter takes, and what a receiver's audio held.
//!
//! ```text
//! bench gen OUT.wav [--call CALL] [--seconds S] [--repeat N] [--gap S] [--voice FRAMES.bin] [--level PEAK]
//! bench check IN.wav [--voice FRAMES.bin]
//! ```
//!
//! `gen` writes 16-bit mono WAV at 48000 samples/s: the bits as GMSK's Gaussian-filtered levels (BT 0.5), a 1 at
//! `+PEAK` (32000 unless `--level` says: a few units make the weak signal of a turned-down receiver), so an FM
//! generator set to 1200 Hz at full level sends D-STAR (`DEV=1200 fmgen.py OUT.sc16 wav OUT.wav`). Each
//! transmission is the header from CALL (N0CALL), the message `udstar bench`, and S seconds (3) of voice frames:
//! FRAMES.bin's 9-byte frames over and over, or a fixed pseudo-random pattern (not speech). `--repeat` sends it N
//! times, `--gap` seconds (1) of carrier between.
//!
//! `check` reads a recording of a receiver's audio (16-bit mono WAV at 12000, 16000, 24000 or 48000 samples/s),
//! and prints its level about its mean, and for each transmission the receiver found: the header's corrected bits
//! (of 660), the voice frames, and their bits that differ from what `gen` sent with the same `--voice` (frames
//! counted from the header, so only for transmissions received from their start).
use std::io::Write;
use udstar::encode::{self, DataFrames};
use udstar::{slow, End, Event, Header, Receiver};

const RATE: u32 = 48_000;
/// Samples a bit at 4800 bit/s.
const SPB: usize = 10;

/// Voice frame `n` of the test pattern: FRAMES.bin's in turn, or pseudo-random bits.
fn voice(n: usize, file: &[u8]) -> [u8; 9] {
    if file.len() >= 9 {
        let at = n % (file.len() / 9) * 9;
        return file[at..at + 9].try_into().unwrap();
    }
    let mut x = (n as u32).wrapping_mul(0x9E37_79B9) | 1;
    core::array::from_fn(|_| {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        (x >> 8) as u8
    })
}

/// GMSK's Gaussian filter for BT 0.5 at [`SPB`] samples a bit, over four bits; the taps add to 1.
fn gauss() -> Vec<f64> {
    let b = 0.5 / SPB as f64; // bandwidth x sample time
    let k = 2.0 * std::f64::consts::PI * std::f64::consts::PI * b * b / std::f64::consts::LN_2;
    let h: Vec<f64> = (-2 * SPB as i32..=2 * SPB as i32).map(|n| (-k * (n * n) as f64).exp()).collect();
    let sum: f64 = h.iter().sum();
    h.iter().map(|x| x / sum).collect()
}

fn arg<'a>(a: &'a [String], name: &str) -> Option<&'a str> {
    a.iter().position(|x| x == name).and_then(|i| a.get(i + 1)).map(String::as_str)
}

fn wav_write(path: &str, pcm: &[i16]) {
    let mut f = std::fs::File::create(path).expect("create the WAV");
    let n = pcm.len() as u32 * 2;
    f.write_all(b"RIFF").unwrap();
    f.write_all(&(36 + n).to_le_bytes()).unwrap();
    f.write_all(b"WAVEfmt ").unwrap();
    f.write_all(&[16, 0, 0, 0, 1, 0, 1, 0]).unwrap();
    f.write_all(&RATE.to_le_bytes()).unwrap();
    f.write_all(&(RATE * 2).to_le_bytes()).unwrap();
    f.write_all(&[2, 0, 16, 0]).unwrap();
    f.write_all(b"data").unwrap();
    f.write_all(&n.to_le_bytes()).unwrap();
    f.write_all(&pcm.iter().flat_map(|s| s.to_le_bytes()).collect::<Vec<u8>>()).unwrap();
}

/// A 16-bit mono WAV's rate and samples.
fn wav_read(path: &str) -> (u32, Vec<i16>) {
    let b = std::fs::read(path).expect("read the WAV");
    assert!(b.len() > 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WAVE", "{path}: not a WAV");
    let (mut at, mut rate) = (12, 0);
    while at + 8 <= b.len() {
        let len = u32::from_le_bytes(b[at + 4..at + 8].try_into().unwrap()) as usize;
        let body = &b[at + 8..(at + 8 + len).min(b.len())];
        match &b[at..at + 4] {
            b"fmt " => {
                assert!(body[..2] == [1, 0] && body[2..4] == [1, 0] && body[14..16] == [16, 0], "{path}: 16-bit mono PCM only");
                rate = u32::from_le_bytes(body[4..8].try_into().unwrap());
            }
            b"data" => return (rate, body.as_chunks::<2>().0.iter().map(|&c| i16::from_le_bytes(c)).collect()),
            _ => {}
        }
        at += 8 + len + len % 2;
    }
    panic!("{path}: no samples");
}

fn generate(a: &[String]) {
    let call = arg(a, "--call").unwrap_or("N0CALL");
    assert!(call.len() <= 8 && call.is_ascii(), "CALL: 8 characters at the most");
    let secs: f64 = arg(a, "--seconds").map_or(3.0, |s| s.parse().expect("--seconds S"));
    let repeat: usize = arg(a, "--repeat").map_or(1, |s| s.parse().expect("--repeat N"));
    let gap: f64 = arg(a, "--gap").map_or(1.0, |s| s.parse().expect("--gap S"));
    let peak: f64 = arg(a, "--level").map_or(32_000.0, |s| s.parse().expect("--level PEAK"));
    let file = arg(a, "--voice").map(|p| std::fs::read(p).expect("read FRAMES.bin")).unwrap_or_default();
    let mut my = *b"        ";
    my[..call.len()].copy_from_slice(call.to_ascii_uppercase().as_bytes());
    let header = Header { flags: [0; 3], rpt2: *b"DIRECT  ", rpt1: *b"DIRECT  ", ur: *b"CQCQCQ  ", my, suffix: *b"TEST" };
    let frames = (secs * 50.0).round().max(1.0) as usize;

    let mut bits = Vec::new();
    encode::start(&header, |b| bits.push(b));
    let blocks = slow::message_blocks(b"udstar bench        ");
    let (mut data, mut n) = (DataFrames::new(), 0);
    for f in 0..frames {
        let d = data.next(|| {
            n += 1;
            blocks.get(n - 1).copied().unwrap_or(slow::NO_DATA)
        });
        encode::frame(&voice(f, &file), d, |b| bits.push(b));
    }
    bits.truncate(bits.len() - 24); // the end pattern takes the last data frame's place
    encode::end(|b| bits.push(b));

    // one transmission: the levels held a bit each, through the Gaussian filter
    let h = gauss();
    let nrz: Vec<f64> = bits.iter().flat_map(|&b| [if b { 1.0 } else { -1.0 }; SPB]).collect();
    let quiet = h.len() / 2;
    let one: Vec<i16> = (0..nrz.len() + 2 * quiet)
        .map(|i| {
            let y: f64 = h.iter().enumerate().map(|(k, c)| (i + k).checked_sub(2 * quiet).and_then(|j| nrz.get(j)).map_or(0.0, |x| x * c)).sum();
            (y * peak).round() as i16
        })
        .collect();
    let mut pcm = Vec::new();
    for _ in 0..repeat {
        pcm.extend(&one);
        pcm.extend(std::iter::repeat_n(0i16, (gap * RATE as f64) as usize));
    }
    wav_write(&a[0], &pcm);
    eprintln!("{}: {repeat} x {frames} frames from {call}, {:.1} s", a[0], pcm.len() as f64 / RATE as f64);
}

/// `x` at 48000 samples/s from `rate` (a whole fraction of it): windowed-sinc (Lanczos, three samples each side).
fn to_48k(rate: u32, x: &[i16]) -> Vec<i16> {
    assert!(matches!(rate, 12_000 | 16_000 | 24_000 | 48_000), "the WAV is at {rate} samples/s: 12000, 16000, 24000 or 48000");
    let up = (RATE / rate) as usize;
    if up == 1 {
        return x.to_vec();
    }
    let sinc = |t: f64| if t.abs() < 1e-9 { 1.0 } else { (std::f64::consts::PI * t).sin() / (std::f64::consts::PI * t) };
    (0..x.len() * up)
        .map(|i| {
            let (at, frac) = ((i / up) as i64, (i % up) as f64 / up as f64);
            let y: f64 = (-2..=3)
                .map(|k| {
                    let t = k as f64 - frac;
                    let s = x.get((at + k).clamp(0, x.len() as i64 - 1) as usize).copied().unwrap_or(0) as f64;
                    s * sinc(t) * sinc(t / 3.0)
                })
                .sum();
            y.round().clamp(-32768.0, 32767.0) as i16
        })
        .collect()
}

fn check(a: &[String]) {
    let file = arg(a, "--voice").map(|p| std::fs::read(p).expect("read FRAMES.bin")).unwrap_or_default();
    let (rate, x) = wav_read(&a[0]);
    let mean = x.iter().map(|&s| s as f64).sum::<f64>() / x.len().max(1) as f64;
    let rms = (x.iter().map(|&s| (s as f64 - mean).powi(2)).sum::<f64>() / x.len().max(1) as f64).sqrt();
    let peak = x.iter().map(|&s| (s as f64 - mean).abs()).fold(0.0, f64::max);
    println!("{}: {:.1} s at {rate}, mean {mean:.1}, rms {rms:.1}, peak {peak:.0}", a[0], x.len() as f64 / rate as f64);

    // (transmissions, with their header; header bits corrected; ends by the end pattern; voice frames; of them
    // compared; bits wrong)
    let (mut heard, mut headers, mut fixed, mut ended, mut frames, mut compared, mut wrong) = (0u32, 0u32, 0u32, 0u32, 0u32, 0u32, 0u32);
    let mut at: Option<usize> = None; // the next voice frame's number, in a transmission received from its start
    let mut rx = Receiver::new(RATE);
    for s in to_48k(rate, &x) {
        rx.push(s, |e| match e {
            Event::Header { header, wrong: w, again: false } => {
                (heard, headers, fixed, at) = (heard + 1, headers + 1, fixed + w as u32, Some(0));
                println!("  header from {}/{}, {w} bits corrected", String::from_utf8_lossy(&header.my).trim_end(), String::from_utf8_lossy(&header.suffix));
            }
            Event::Sync => (heard, at) = (heard + 1, None),
            Event::Voice(f) => {
                frames += 1;
                if let Some(n) = &mut at {
                    let sent = voice(*n, &file);
                    wrong += f.iter().zip(sent).map(|(a, b)| (a ^ b).count_ones()).sum::<u32>();
                    compared += 1;
                    *n += 1;
                }
            }
            Event::End(end) => {
                ended += (end == End::Normal) as u32;
                at = None;
            }
            _ => {}
        });
    }
    println!("  {heard} transmissions, {headers} with the header ({fixed} bits corrected), {ended} ended by the end pattern");
    let ber = if compared == 0 { String::from("-") } else { format!("{:.2e}", wrong as f64 / (compared as f64 * 72.0)) };
    println!("  {frames} voice frames; {compared} compared with what was sent: {wrong} bits wrong (bit error rate {ber})");
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    match a.first().map(String::as_str) {
        Some("gen") if a.len() >= 2 => generate(&a[1..]),
        Some("check") if a.len() >= 2 => check(&a[1..]),
        _ => {
            eprintln!("bench gen OUT.wav [--call CALL] [--seconds S] [--repeat N] [--gap S] [--voice FRAMES.bin] [--level PEAK]");
            eprintln!("bench check IN.wav [--voice FRAMES.bin]");
            std::process::exit(2);
        }
    }
}
