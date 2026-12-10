//! Frames built by `encode`, through the receivers: as bits, and as synthetic discriminator audio (the bits
//! through a Gaussian filter, BT 0.5) at 19200 to 48000 samples/s, both polarities, a frequency offset that comes
//! with each burst, noise between bursts, damaged, cut off, back to back, and noise alone.

use std::num::NonZeroU32;
use usonde::encode::{self, DfmGps};
use usonde::ptu::Rs41Cal;
use usonde::{dfm, rs, rs41, time, DfmModel, Gps, Kind, Receiver, Report, Sonde, Weather};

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

/// WGS-84 latitude, longitude, height to ECEF, cm.
fn ecef(lat: f64, lon: f64, h: f64) -> [i32; 3] {
    let (a, f) = (6378137.0, 1.0 / 298.257223563);
    let e2 = f * (2.0 - f);
    let (la, lo) = (lat.to_radians(), lon.to_radians());
    let n = a / (1.0 - e2 * la.sin().powi(2)).sqrt();
    [(n + h) * la.cos() * lo.cos(), (n + h) * la.cos() * lo.sin(), (n * (1.0 - e2) + h) * la.sin()].map(|v| (v * 100.0).round() as i32)
}

/// RS41 frame `n` of a flight: a second apart, climbing.
fn fields(n: u16) -> encode::Rs41 {
    encode::Rs41 {
        serial: *b"T4520193",
        frame: 2000 + n,
        week: 2345,
        tow_ms: 300_000_000 + n as u32 * 1000,
        ecef: ecef(52.1 + n as f64 * 1e-4, -1.3, 20000.0 + 5.0 * n as f64),
        vel: [300, -200, 500],
        sats: 9,
        extended: false,
        encrypted: false,
        gnss: None,
    }
}

fn frame_bits(f: &encode::Rs41, preamble: bool) -> Vec<bool> {
    let mut bytes = [0; rs41::EXT_LEN];
    let len = encode::rs41(f, &mut bytes);
    let mut bits = Vec::new();
    if preamble {
        encode::rs41_preamble(|b| bits.push(b));
    }
    encode::rs41_bits(&bytes[..len], |b| bits.push(b));
    bits
}

/// The report a frame gives (its calibration table empty and its counts zero: no readings).
fn expected(f: &encode::Rs41) -> Report {
    let (gps, pos) = if f.encrypted {
        (Gps::Encrypted, None)
    } else {
        (Gps::Fix, rs41::GpsPos { ecef: f.ecef, vel: f.vel, sats: f.sats }.pos())
    };
    let time = if f.encrypted { None } else { time::from_gps(f.week, f.tow_ms) };
    Report { sonde: Sonde::Rs41 { serial: f.serial }, frame: f.frame, time, gps, pos, weather: Weather::default(), corrected: 0 }
}

fn run_bits(bits: &[bool]) -> Vec<Report> {
    let mut rx = rs41::Rx::new();
    bits.iter().filter_map(|&b| rx.bit(b)).collect()
}

/// Symbols as discriminator audio at `rate`: `amp` at full deviation.
fn modulate(bits: &[bool], baud: u32, rate: u32, amp: f64) -> Vec<f64> {
    const OVER: usize = 16;
    let sigma = (2f64.ln().sqrt() / (2.0 * std::f64::consts::PI * 0.5)) * OVER as f64;
    let kernel: Vec<f64> = (-(2 * OVER as i32)..=2 * OVER as i32).map(|t| (-(t as f64).powi(2) / (2.0 * sigma * sigma)).exp()).collect();
    let sum: f64 = kernel.iter().sum();
    let nrz = |i: isize| if i < 0 || i as usize >= bits.len() * OVER { 0.0 } else if bits[i as usize / OVER] { 1.0 } else { -1.0 };
    let shaped: Vec<f64> = (0..bits.len() * OVER).map(|i| kernel.iter().enumerate().map(|(k, g)| g * nrz(i as isize + k as isize - 2 * OVER as isize)).sum::<f64>() / sum).collect();
    let step = (baud as usize * OVER) as f64 / rate as f64;
    (0..)
        .map(|j| j as f64 * step)
        .take_while(|&t| t + 1.0 < shaped.len() as f64)
        .map(|t| {
            let (i, f) = (t as usize, t.fract());
            (shaped[i] * (1.0 - f) + shaped[i + 1] * f) * amp
        })
        .collect()
}

/// RS41 bursts as a receiver hears them: before each, `gap` seconds of open-squelch noise (`noise`, no offset);
/// each burst `amp` at full deviation, `dc` off frequency, a little noise on it. 0.1 s of noise at the end.
fn bursts(frames: &[Vec<bool>], rate: u32, amp: f64, dc: f64, gap: f64, noise: f64, seed: u64) -> Vec<i16> {
    let mut r = Rng(seed);
    let mut out = Vec::new();
    let mut hiss = |n: usize, out: &mut Vec<i16>| (0..n).for_each(|_| out.push((r.gauss() * noise) as i16));
    for bits in frames {
        hiss((gap * rate as f64) as usize, &mut out);
        let mut s = Rng(seed ^ 0x5555);
        out.extend(modulate(bits, rs41::BAUD, rate, amp).iter().map(|v| (v + dc + s.gauss() * amp * 0.05) as i16));
    }
    hiss(rate as usize / 10, &mut out);
    out
}

fn run_audio(rate: u32, audio: &[i16]) -> Vec<Report> {
    let mut rx = Receiver::new(rate);
    let mut got = Vec::new();
    audio.iter().for_each(|&x| rx.push(x, |r| got.push(r)));
    got
}

/// The reports wanted, Reed-Solomon allowed to have repaired a few bytes (noise on the audio).
fn same_repaired(got: &[Report], want: &[Report], what: &str) {
    let bare: Vec<Report> = got.iter().map(|r| Report { corrected: 0, ..*r }).collect();
    assert_eq!(bare, want, "{what}");
    assert!(got.iter().all(|r| r.corrected <= 2), "{what}: {:?}", got.iter().map(|r| r.corrected).collect::<Vec<_>>());
}

/// Bits in, reports out: standard, extended (an ozone sonde), encrypted (RS41-SGM), either polarity.
#[test]
fn rs41_bits_round_trip() {
    let mut frames = vec![fields(0), fields(1), encode::Rs41 { extended: true, ..fields(2) }, encode::Rs41 { encrypted: true, ..fields(3) }];
    frames.push(fields(4));
    let mut bits: Vec<bool> = frames.iter().flat_map(|f| frame_bits(f, true)).collect();
    let want: Vec<Report> = frames.iter().map(expected).collect();
    assert_eq!(run_bits(&bits), want);
    bits.iter_mut().for_each(|b| *b = !*b);
    assert_eq!(run_bits(&bits), want);
    // the fields as given
    let r = want[0];
    let p = r.pos.unwrap();
    assert_eq!(r.time.unwrap().unix.get(), 315_964_800 + 2345 * 604_800 + 300_000 - 18);
    assert!((p.lat - 521_000_000).abs() <= 5 && (p.lon + 13_000_000).abs() <= 5 && (p.alt - 2_000_000).abs() <= 2, "{p:?}");
    assert_eq!(p.sats.map(|s| s.get()), Some(9));
}

/// A frame's bytes with the mask off.
fn plain(f: &encode::Rs41) -> Vec<u8> {
    let mut bytes = [0; rs41::EXT_LEN];
    let len = encode::rs41(f, &mut bytes);
    bytes[..len].iter().enumerate().map(|(i, v)| v ^ rs41::MASK[i % 64]).collect()
}

fn report(frame: &[u8]) -> Report {
    rs41::report(frame, Some(0), &mut Rs41Cal::new()).unwrap()
}

/// No fix (zeros), no satellites, a damaged position block: each its own outcome.
#[test]
fn rs41_position_outcomes() {
    assert_eq!(report(&plain(&encode::Rs41 { ecef: [0; 3], ..fields(0) })).gps, Gps::NoFix);
    assert_eq!(report(&plain(&encode::Rs41 { sats: 0, ..fields(0) })).gps, Gps::NoFix);
    // a byte of the position block wrong, Reed-Solomon not run
    let mut f = plain(&fields(0));
    f[0x118] ^= 0xFF;
    let r = report(&f);
    assert_eq!((r.gps, r.pos, r.time.is_some()), (Gps::Failed, None, true));
}

/// The newer layout (multi-GNSS mainboard): position and velocity as before, UTC time in the same block,
/// satellites from the next. Through the receiver as bits.
#[test]
fn rs41_newer_layout() {
    let utc = encode::Utc { year: 2026, month: 12, day: 10, hour: 12, minute: 34, second: 56, hundredths: 78 };
    let f = encode::Rs41 { gnss: Some(utc), ..fields(3) };
    let want = Report {
        time: Some(time::Time { unix: time::unix(2026, 12, 10, 12, 34, 56).unwrap(), ms: 780 }),
        ..expected(&fields(3))
    };
    assert_eq!(run_bits(&frame_bits(&f, true)), [want]);
    // no satellite block: the position all the same, its satellites not known
    let mut frame = plain(&f);
    let at = rs41::blocks(&frame).position(|b| b.id == rs41::id::GNSSSATS).unwrap();
    let p = 0x39 + rs41::blocks(&frame).take(at).map(|b| 4 + b.data.len()).sum::<usize>();
    frame[p] = 0x55;
    let r = report(&frame);
    assert_eq!((r.gps, r.pos.unwrap().sats), (Gps::Fix, None));
}

/// more.md 1.6's made-up 0x82 block (48.2°, 16.3°, 1234.56 m; north 3, east 4, up 5 m/s; 2026-12-10 12:34:56.78)
/// decoded; and in a frame that also has the old block, the old one wins.
#[test]
fn rs41_gnss_block_example() {
    let block: Vec<u8> = "82 26 a0 f3 5e 18 ab 65 20 07 b6 72 35 1c f9 ff 9f 01 3d 02 ea 07 0c 0a 0c 22 38 4e \
                          00 00 00 00 00 00 00 00 00 00 00 00 8f f7"
        .split_whitespace()
        .map(|h| u8::from_str_radix(h, 16).unwrap())
        .collect();
    let data = &block[2..40];
    assert_eq!(rs41::crc16(data), u16::from_le_bytes([block[40], block[41]]));
    let g = rs41::GpsPos::parse(data).unwrap();
    assert_eq!((g.ecef, g.vel), ([408875936, 119563691, 473264822], [-7, 415, 573]));
    let p = rs41::GpsPos { sats: 1, ..g }.pos().unwrap();
    // (the ECEF in whole centimetres: a centimetre or two off)
    assert!((p.lat - 482_000_000).abs() <= 3 && (p.lon - 163_000_000).abs() <= 3 && (p.alt - 123_456).abs() <= 2, "{p:?}");
    // speed 5.0029 m/s, heading 53.140°, up 5.0032 m/s
    assert_eq!((p.speed, p.course, p.climb), (500, 5314, 500));
    assert_eq!(rs41::gnss_time(data), Some(time::Time { unix: time::unix(2026, 12, 10, 12, 34, 56).unwrap(), ms: 780 }));

    // an extended frame's instrument block and padding replaced by the 0x82 block and padding
    let f = encode::Rs41 { extended: true, ..fields(1) };
    let mut frame = plain(&f);
    frame[0x12B..0x12B + 42].copy_from_slice(&block);
    let (p, len) = (0x12B + 42, rs41::EXT_LEN - 0x12B - 42 - 4);
    frame[p] = rs41::id::EMPTY;
    frame[p + 1] = len as u8;
    frame[p + 2..p + 2 + len].fill(0);
    let crc = rs41::crc16(&frame[p + 2..p + 2 + len]).to_le_bytes();
    frame[p + 2 + len..].copy_from_slice(&crc);
    assert!(rs41::blocks(&frame).all(|b| b.ok));
    assert_eq!(report(&frame), expected(&f));
}

/// Audio at every rate, both polarities, off frequency by 0.35 of the swing (a sonde 2 kHz off its channel) from
/// each burst's start, open-squelch noise twice the signal between bursts; with the preamble and without (older
/// sondes): every frame, exactly.
#[test]
fn rs41_audio_every_rate() {
    let frames: Vec<encode::Rs41> = (0..4).map(fields).collect();
    let want: Vec<Report> = frames.iter().map(expected).collect();
    for preamble in [true, false] {
        let bits: Vec<Vec<bool>> = frames.iter().map(|f| frame_bits(f, preamble)).collect();
        for rate in [19200, 24000, 32000, 44100, 48000] {
            for amp in [3000.0, -3000.0] {
                let audio = bursts(&bits, rate, amp, 0.7 * amp.abs(), 0.4, 6000.0, rate as u64);
                same_repaired(&run_audio(rate, &audio), &want, &format!("{rate} Hz, amplitude {amp}, preamble {preamble}"));
                let audio = bursts(&bits, rate, amp, -0.7 * amp.abs(), 0.4, 6000.0, 3);
                same_repaired(&run_audio(rate, &audio), &want, &format!("{rate} Hz, amplitude {amp}, preamble {preamble}, offset down"));
            }
        }
    }
}

/// When a scanner sees a burst: from the end of its header (80 ms after the preamble's start, 13 ms after the
/// header's without one) until its last byte.
#[test]
fn rs41_sync_window() {
    for (preamble, from) in [(true, 0.080), (false, 0.0133)] {
        let audio = bursts(&[frame_bits(&fields(0), preamble)], 24000, 3000.0, 0.0, 0.5, 6000.0, 1);
        let mut rx = Receiver::new(24000);
        let mut on = Vec::new();
        audio.iter().enumerate().for_each(|(i, &x)| {
            rx.push(x, |_| {});
            if rx.sync() == Some(Kind::Rs41) {
                on.push(i);
            }
        });
        let (first, last) = (on[0] as f64 / 24000.0 - 0.5, *on.last().unwrap() as f64 / 24000.0 - 0.5);
        assert!(first > from - 0.001 && first < from + 0.002, "preamble {preamble}: on {first} s after the burst starts");
        let end = from + 312.0 * 8.0 / 4800.0;
        assert!((last - end).abs() < 0.002, "off at {last} s");
        assert_eq!(on.len(), on.last().unwrap() - on[0] + 1, "on all the time between");
    }
}

/// Reed-Solomon at the receiver: 12 bytes wrong in each word, repaired; 13 in a word, refused, and the frame then
/// read block by block where the CRCs pass (13 in the raw-GPS block: the report still comes, nothing repaired; 13
/// in the status block: no report).
#[test]
fn rs41_errors() {
    let f = fields(0);
    let mut bytes = [0; rs41::EXT_LEN];
    let len = encode::rs41(&f, &mut bytes);
    let send = |damage: &dyn Fn(&mut [u8])| {
        let mut b = bytes[..len].to_vec();
        damage(&mut b);
        let mut bits = Vec::new();
        encode::rs41_bits(&b, |x| bits.push(x));
        bits.extend([false; 1600]); // the gap
        run_bits(&bits)
    };
    let twelve = |b: &mut [u8]| {
        for w in 0..2 {
            for k in 0..12 {
                b[rs::index(w, 5 + 11 * k)] ^= 0x81 + k as u8;
            }
        }
    };
    assert_eq!(send(&twelve), [Report { corrected: 24, ..expected(&f) }]);
    // 13 in word 0, all inside GPSRAW (0x0B5 to 0x111): its CRC fails; the rest is good
    let in_raw = |b: &mut [u8]| (0..13).for_each(|k| b[0xB8 + 2 * k] ^= 0x3C);
    assert_eq!(send(&in_raw), [expected(&f)]);
    let in_status = |b: &mut [u8]| (0..13).for_each(|k| b[0x3C + 2 * k] ^= 0x3C);
    assert_eq!(send(&in_status), []);
    // the frame type damaged: both lengths tried
    let type_byte = |b: &mut [u8]| b[0x38] ^= 0x3C;
    assert_eq!(send(&type_byte), [Report { corrected: 1, ..expected(&f) }]);
}

/// A burst cut off part-way (the signal faded): inside its status block, nothing; after its time block, the
/// report with what came (the position block failed). The next ones whole. Frames back to back with no gap between
/// them, and one cut off by the next's preamble, the same.
#[test]
fn rs41_cut_off_and_back_to_back() {
    let cut = |n: u16, bytes: usize| {
        let mut b = frame_bits(&fields(n), true);
        b.truncate(320 + 8 * bytes);
        b
    };
    let bits = vec![cut(0, 70), frame_bits(&fields(1), true), cut(2, 200), frame_bits(&fields(3), false), frame_bits(&fields(4), true)];
    let audio = bursts(&bits, 24000, 3000.0, 1000.0, 0.4, 6000.0, 9);
    let failed = Report { gps: Gps::Failed, pos: None, ..expected(&fields(2)) };
    assert_eq!(run_audio(24000, &audio), [expected(&fields(1)), failed, expected(&fields(3)), expected(&fields(4))]);
    let mut all: Vec<bool> = (0..3).flat_map(|n| frame_bits(&fields(n), n == 0)).collect();
    all.splice(320 + 8 * 200..320 + 8 * 200, frame_bits(&fields(7), true));
    let mut audio = modulate(&all, rs41::BAUD, 24000, 3000.0).iter().map(|&v| v as i16).collect::<Vec<_>>();
    audio.extend([0; 2400]);
    assert_eq!(run_audio(24000, &audio), [7, 1, 2].map(|n| expected(&fields(n))));
}

/// A DFM-09 (`top` 0xA) or DFM-17 (0xB) for `seconds`: the configuration channels in turn (the serial number on
/// `top`, a DFM-17's null channel 0xA before it; the temperature sensor's values of ptu.md 4.5 on channels 0, 3,
/// 4), a second's GPS packets every 4.5 frames. Half-symbols.
fn dfm_signal(seconds: usize, serial: u32, top: u8) -> (Vec<bool>, Vec<DfmGps>) {
    let gps: Vec<DfmGps> = (0..seconds)
        .map(|s| DfmGps {
            counter: s as u8,
            sat_map: 0x0F0F_0300,
            ms: ((50 + s) % 60) as u16 * 1000,
            lat: 482_130_500 + 10 * s as i32,
            lon: -1_038_600_000 - 20 * s as i32,
            alt: 1_844_750 + 400 * s as i32,
            speed: 1949,
            course: 13357,
            climb: 419,
            date: if 50 + s < 60 { (2025, 12, 31, 23, 59) } else { (2026, 1, 1, 0, 0) },
        })
        .collect();
    let packets: Vec<[u8; 13]> = gps.iter().flat_map(|g| g.packets()).collect();
    let slow = top as usize - 2;
    let value = |ch: usize| match ch {
        0 => 0xC8_40F3,
        3 => 0xC6_72CF,
        4 => 0x98_CB42,
        0xA => 0,
        _ => 0x51_2345,
    };
    let mut out = Vec::new();
    for (i, pair) in packets.chunks(2).enumerate() {
        let ch = if i % 4 < 3 { i % 4 } else { 3 + (i / 4) % slow };
        let conf = if ch == top as usize { encode::dfm_serial(top, serial)[(i / 4 / slow) % 2] } else { encode::dfm_conf(ch as u8, value(ch)) };
        let second = if pair.len() == 2 { pair[1] } else { encode::dfm_packet(0xF, 0) };
        encode::dfm(&conf, &pair[0], &second, |h| out.push(h));
    }
    (out, gps)
}

/// The position a DFM second gives (its date comes after its position: the minute is the second before's, moved
/// on when the seconds go round).
fn dfm_pos(g: &DfmGps) -> usonde::Pos {
    usonde::Pos { lat: g.lat, lon: g.lon, alt: g.alt, speed: g.speed, course: g.course, climb: g.climb, sats: 10.try_into().ok() }
}

fn run_halves(halves: &[bool]) -> Vec<Report> {
    let mut rx = dfm::Rx::new();
    halves.iter().filter_map(|&h| rx.half(if h { 100 } else { -100 })).collect()
}

/// DFM as half-symbols: a report a second with its position, the time from the second on (the date comes after
/// the first position); the model from the first serial half, the serial once both halves are in, the
/// temperature once the model is known and channels 0 to 8 have all come.
#[test]
fn dfm_round_trip() {
    for (top, serial, model, temp) in [(0xA, 637_797, DfmModel::Dfm09, 2185), (0xB, 20_001_234, DfmModel::Dfm17, 1157)] {
        let (halves, gps) = dfm_signal(20, serial, top);
        for inverted in [false, true] {
            let h: Vec<bool> = halves.iter().map(|&b| b ^ inverted).collect();
            let got = run_halves(&h);
            assert_eq!(got.len(), 20);
            for (s, (r, g)) in got.iter().zip(&gps).enumerate() {
                assert_eq!((r.frame, r.gps, r.pos, r.corrected), (s as u16, Gps::Fix, Some(dfm_pos(g)), 0));
                // 2025-12-31 23:59:50 + s, into 2026 at s = 10
                let t = (s > 0).then(|| time::Time { unix: NonZeroU32::new(1_767_225_590 + s as u32).unwrap(), ms: 0 });
                assert_eq!(r.time, t, "second {s}");
                let Sonde::Dfm { model: m, serial: n } = r.sonde else { panic!() };
                assert!(m == DfmModel::Unknown || m == model, "{m:?}");
                assert!(n.is_none() || n == NonZeroU32::new(serial));
                // the temperature: only with the model, once channels 0 to 8 have come since (a cycle)
                assert!(r.weather.temp.is_none() || m == model && r.weather.temp == Some(temp), "second {s}: {:?}", r.weather);
                assert_eq!((r.weather.humidity, r.weather.pressure), (None, None));
            }
            let temps: Vec<bool> = got.iter().map(|r| r.weather.temp.is_some()).collect();
            let from = temps.iter().position(|&t| t).expect("a temperature");
            assert!(temps[from..].iter().all(|&t| t), "{temps:?}");
            assert!(from <= 15, "temperature from second {from}");
            // the serial channel in frame 4·(top − 2) − 1 (high half) and a cycle later (low): known from the
            // report after it on (second 14 for a DFM-09, 16 for a DFM-17)
            let ids: Vec<_> = got.iter().map(|r| r.sonde).collect();
            let known = Sonde::Dfm { model, serial: NonZeroU32::new(serial) };
            let first = ids.iter().position(|s| *s == known).unwrap();
            assert!(ids[first..].iter().all(|s| *s == known));
            assert!(first <= if top == 0xA { 14 } else { 16 }, "serial known from second {first}");
            assert!(ids[1..first].contains(&Sonde::Dfm { model, serial: None }), "the model before the serial");
        }
    }
}

/// One bit wrong in several codewords of every field: all repaired, and counted. Two in a codeword: that field is
/// dropped (a second without its position).
#[test]
fn dfm_hamming() {
    let (halves, gps) = dfm_signal(6, 1, 0xA);
    let mut one = halves.clone();
    // bit 16 + k of each frame is codeword k % L's; flip one bit per codeword in every field (its first row)
    for f in 0..one.len() / 560 {
        for k in [16, 16 + 56 + 8, 16 + 56 + 104 + 3] {
            for j in 0..7 {
                let bit = f * 280 + k + j;
                one[2 * bit] = !one[2 * bit];
                one[2 * bit + 1] = !one[2 * bit + 1];
            }
        }
    }
    let got = run_halves(&one);
    assert_eq!(got.iter().map(|r| r.pos).collect::<Vec<_>>(), gps.iter().map(|g| Some(dfm_pos(g))).collect::<Vec<_>>());
    assert!(got.iter().all(|r| r.corrected > 0));
    // two wrong in the codeword of the third frame's data 1 (second 0's packet 4)
    let mut two = halves.clone();
    for bit in [2 * 280 + 72, 2 * 280 + 72 + 13] {
        two[2 * bit] = !two[2 * bit];
        two[2 * bit + 1] = !two[2 * bit + 1];
    }
    let got = run_halves(&two);
    assert_eq!(got.len(), 5);
    assert_eq!(got[0].frame, 1);
}

/// DFM as audio: every rate, both polarities, off frequency by 0.35 of the swing, after a second of noise.
#[test]
fn dfm_audio_every_rate() {
    let (halves, gps) = dfm_signal(16, 523_135, 0xA);
    for rate in [19200, 24000, 32000, 44100, 48000] {
        for amp in [3000.0, -3000.0] {
            let mut r = Rng(rate as u64);
            let mut audio: Vec<i16> = (0..rate).map(|_| (r.gauss() * 6000.0) as i16).collect();
            audio.extend(modulate(&halves, dfm::BAUD, rate, amp).iter().map(|v| (v + 0.7 * amp.abs() + r.gauss() * 150.0) as i16));
            audio.extend(vec![0; rate as usize / 10]);
            let got = run_audio(rate, &audio);
            // every second's position; the first second's satellite map is in the first frame, which may go to
            // settling after the noise (its count then not known)
            let pos: Vec<_> = got.iter().map(|r| r.pos).collect();
            let want: Vec<_> = gps.iter().map(|g| Some(dfm_pos(g))).collect();
            assert_eq!(pos.len(), want.len(), "{rate} Hz, {amp}");
            assert!(pos[0].is_some_and(|p| p == usonde::Pos { sats: p.sats, ..want[0].unwrap() }), "{rate} Hz, {amp}: {:?}", pos[0]);
            assert_eq!(pos[1..], want[1..], "{rate} Hz, {amp}");
            assert!(got.iter().all(|r| r.kind() == Kind::Dfm));
        }
    }
}

/// A minute of noise, and of a 2400 Hz tone (an RS41 preamble that never ends): nothing. Then random bits and
/// half-symbols, ten hours of each: how often a header is taken from noise (counted), and never a report.
#[test]
fn nothing_from_noise() {
    let mut r = Rng(11);
    let noise: Vec<i16> = (0..24000 * 60).map(|_| (r.gauss() * 6000.0) as i16).collect();
    let mut rx = Receiver::new(24000);
    let (mut reports, mut syncs, mut was) = (0, 0, None);
    noise.iter().for_each(|&x| {
        rx.push(x, |_| reports += 1);
        syncs += (rx.sync() == Some(Kind::Rs41) && was != Some(Kind::Rs41)) as u32;
        was = rx.sync();
    });
    println!("a minute of noise: {syncs} RS41 headers, {} DFM frames, {reports} reports", rx.counts().dfm);
    assert_eq!(reports, 0);
    let tone: Vec<i16> = (0..24000 * 60).map(|i| ((i as f64 * 2400.0 / 24000.0 * std::f64::consts::TAU).sin() * 6000.0) as i16).collect();
    assert_eq!(run_audio(24000, &tone), []);

    let hours = 10;
    let (mut rx, mut syncs, mut busy) = (rs41::Rx::new(), 0, false);
    for _ in 0..4800 * 3600 * hours {
        assert_eq!(rx.bit(r.next() & 1 != 0), None);
        syncs += (rx.busy() && !busy) as u32;
        busy = rx.busy();
    }
    let mut dx = dfm::Rx::new();
    for _ in 0..2500 * 3600 * hours {
        assert_eq!(dx.half(r.next() as i32 - (1 << 30)), None);
    }
    let frames = dx.counts().0;
    println!("{hours} h of random bits: {syncs} RS41 headers, {frames} DFM frames, no report");
    assert!(syncs <= 2, "{syncs}");
}

/// Whatever comes in, no panic, and the next clean frame is received whole (ferrite#73's rule for the receive
/// paths): RS41 frames with bits flipped, dropped and added, cut anywhere and run together; DFM the same.
#[test]
fn fuzz_recovers() {
    let mut r = Rng(99);
    let mut rx = rs41::Rx::new();
    let clean = frame_bits(&fields(5), true);
    for case in 0..300 {
        let mut bits = frame_bits(&fields(case % 7), case % 2 == 0);
        for _ in 0..r.next() % 40 {
            let at = r.next() as usize % bits.len();
            match r.next() % 4 {
                0 if bits.len() > 2 => drop(bits.remove(at)),
                1 => bits.insert(at, r.next() & 1 != 0),
                2 => bits.truncate(at.max(2)),
                _ => (at..(at + r.next() as usize % 200).min(bits.len())).for_each(|i| bits[i] = r.next() & 1 != 0),
            }
        }
        bits.iter().for_each(|&b| _ = rx.bit(b));
        let got: Vec<Report> = clean.iter().filter_map(|&b| rx.bit(b)).collect();
        assert_eq!(got.last(), Some(&expected(&fields(5))), "case {case}");
    }
    let (clean, gps) = dfm_signal(8, 523_135, 0xA);
    let mut dx = dfm::Rx::new();
    for case in 0..200 {
        let mut halves = clean[..r.next() as usize % clean.len()].to_vec();
        for _ in 0..r.next() % 40 {
            let at = r.next() as usize % halves.len().max(1);
            match r.next() % 3 {
                0 if halves.len() > 2 => drop(halves.remove(at)),
                1 => halves.insert(at, r.next() & 1 != 0),
                _ => (at..(at + r.next() as usize % 200).min(halves.len())).for_each(|i| halves[i] = r.next() & 1 != 0),
            }
        }
        halves.iter().for_each(|&h| _ = dx.half(if h { 100 } else { -100 }));
        let got: Vec<Report> = clean.iter().filter_map(|&h| dx.half(if h { 100 } else { -100 })).collect();
        // the first second may go to finding the frames again (or to a frame of what came before); the rest whole
        let pos: Vec<_> = got.iter().map(|r| r.pos).collect();
        let want: Vec<_> = gps[1..].iter().map(|g| Some(dfm_pos(g))).collect();
        assert!(pos.ends_with(&want), "case {case}: {pos:?}");
    }
}

/// What the firmware's decoder slot holds.
#[test]
fn ram() {
    let size = std::mem::size_of::<Receiver>();
    println!("Receiver: {size} bytes; Report: {} bytes", std::mem::size_of::<Report>());
    assert!(size <= 2400, "{size}");
    assert!(std::mem::size_of::<Report>() <= 64);
}
