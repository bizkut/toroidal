//! Real sondes. Each recording as it is, resampled to the radio's 24000 samples/s (`sonde/<name>.24000.wav`), and
//! again through a stand-in for the radio's audio path (a 3.1 kHz low-pass and a 12-bit converter:
//! `sonde/<name>-radio.24000.wav`). Found by `ferrite_fuzzkit::testdata_file`'s rule; skipped without them.
//!
//! The numbers to meet are the study prototype's (its own decoders, in Python with `f64`): the frames it
//! decoded, the serial numbers, and its positions, against which every RS41 position here is checked.

use ferrite_fuzzkit::{read_wav, testdata_file};
use usonde::demod::{Ring, Slicer};
use usonde::{rs41, DfmModel, Gps, Receiver, Report, Sonde};

fn audio(name: &str) -> Option<Vec<i16>> {
    let path = testdata_file(&format!("sonde/{name}.24000.wav"))?;
    let (audio, rate) = read_wav(&path).expect("a wav");
    assert_eq!(rate, 24000);
    Some(audio)
}

/// The textbook ECEF to latitude/longitude/height iteration in f64 (the prototype's).
fn reference(x: f64, y: f64, z: f64) -> (f64, f64, f64) {
    let (a, f) = (6378137.0, 1.0 / 298.257223563);
    let e2 = f * (2.0 - f);
    let p = x.hypot(y);
    let mut lat = z.atan2(p * (1.0 - e2));
    let mut h = 0.0;
    for _ in 0..10 {
        let n = a / (1.0 - e2 * lat.sin().powi(2)).sqrt();
        h = p / lat.cos() - n;
        lat = z.atan2(p * (1.0 - e2 * n / (n + h)));
    }
    (lat.to_degrees(), y.atan2(x).to_degrees(), h)
}

/// Metres between two positions (degrees), horizontally.
fn apart(lat: f64, lon: f64, rlat: f64, rlon: f64) -> f64 {
    let dn = (lat - rlat).to_radians() * 6.371e6;
    let de = (lon - rlon).to_radians() * 6.371e6 * rlat.to_radians().cos();
    dn.hypot(de)
}

struct Rs41Rec {
    name: &'static str,
    serial: &'static [u8; 8],
    /// Frames the prototype decoded at 24000 samples/s, as is and through the radio path.
    frames: [usize; 2],
    /// Its first frame: number, latitude, longitude, height (as it printed them).
    first: Option<(u16, f64, f64, f64)>,
}

const RS41: [Rs41Rec; 6] = [
    // rs1729/RS sample, 2014, no preamble
    Rs41Rec { name: "rs41-2014", serial: b"K1930308", frames: [113, 116], first: Some((5047, 45.66939, 15.87963, 28527.2)) },
    // rs1729/RS sample, 2015, with preamble
    Rs41Rec { name: "rs41-2015", serial: b"L1830070", frames: [60, 60], first: Some((3172, 46.01891, 16.34725, 14035.8)) },
    // Signal Identification Wiki, I/Q demodulated, on the ground in Bratislava
    Rs41Rec { name: "rs41-sigid-iq", serial: b"U4345245", frames: [31, 31], first: Some((165, 48.14371, 17.11557, 197.3)) },
    // the same sonde, the wiki's MP3
    Rs41Rec { name: "rs41-sigid-mp3", serial: b"U4345245", frames: [8, 8], first: Some((188, 48.14387, 17.11558, 190.5)) },
    // an ozone sonde: extended frames, lossy MP3
    Rs41Rec { name: "rs41-oif411", serial: b"R3551568", frames: [110, 110], first: Some((11485, -37.81486, 145.01717, 7820.8)) },
    // RS41-SGM, encrypted
    Rs41Rec { name: "rs41-sgm", serial: b"N5140102", frames: [41, 41], first: None },
];

/// Every frame the prototype decoded, or more; the sonde's serial on each; every position within 5 m of f64 (10 m
/// in height) of the ECEF it came from, and the first as the prototype printed it.
#[test]
fn rs41_recordings() {
    for rec in &RS41 {
        for (k, suffix) in ["", "-radio"].iter().enumerate() {
            let name = format!("{}{suffix}", rec.name);
            let Some(audio) = audio(&name) else { continue };
            // the receiver's own pieces, to see each frame's bytes as well as its report
            let (mut ring, mut slicer, mut rx) = (Ring::new(), Slicer::new(24000, rs41::BAUD), rs41::Rx::new());
            let mut reports: Vec<Report> = Vec::new();
            let (mut worst, mut worst_alt) = (0f64, 0f64);
            for &x in &audio {
                let out = ring.ago(slicer.window() - 1);
                ring.push(x);
                let r = slicer.push(x, out).and_then(|v| rx.bit(v > 0));
                slicer.hold(rx.busy());
                let Some(r) = r else { continue };
                assert_eq!(r.sonde, Sonde::Rs41 { serial: *rec.serial }, "{name}");
                if let Some(p) = r.pos {
                    let b = rs41::blocks(rx.frame()).find(|b| b.id == rs41::id::GPSPOS).unwrap();
                    let g = rs41::GpsPos::parse(b.data).unwrap();
                    let [x, y, z] = g.ecef.map(|v| v as f64 / 100.0);
                    let (rlat, rlon, ralt) = reference(x, y, z);
                    worst = worst.max(apart(p.lat as f64 * 1e-7, p.lon as f64 * 1e-7, rlat, rlon));
                    worst_alt = worst_alt.max((p.alt as f64 / 100.0 - ralt).abs());
                }
                reports.push(r);
            }
            println!("{name}: {} frames, positions within {worst:.3} m, heights {worst_alt:.3} m", reports.len());
            assert!(reports.len() >= rec.frames[k], "{name}: {} frames", reports.len());
            assert!(worst < 5.0 && worst_alt < 10.0, "{name}: {worst} m, {worst_alt} m");
            // frame numbers go up, a second apart
            assert!(reports.windows(2).all(|w| w[1].frame > w[0].frame), "{name}");
            match rec.first {
                Some((frame, lat, lon, alt)) => {
                    let r = reports.iter().find(|r| r.frame == frame).expect("the prototype's first frame");
                    let p = r.pos.unwrap();
                    assert!(apart(p.lat as f64 * 1e-7, p.lon as f64 * 1e-7, lat, lon) < 1.0, "{name}");
                    assert!((p.alt as f64 / 100.0 - alt).abs() < 0.1, "{name}");
                    assert!(reports.iter().all(|r| r.gps == Gps::Fix && r.time.is_some()), "{name}");
                }
                None => assert!(reports.iter().all(|r| r.gps == Gps::Encrypted && r.pos.is_none() && r.time.is_none()), "{name}"),
            }
            // the whole receiver: the same reports
            let mut whole = Vec::new();
            let mut receiver = Receiver::new(24000);
            audio.iter().for_each(|&x| receiver.push(x, |r| whole.push(r)));
            assert_eq!(whole, reports, "{name}");
        }
    }
}

/// The 2014 frame at its time: GPS week 1801, 390733.999 s, 16 leap seconds = 2014-07-17 12:31:57.999 UTC.
#[test]
fn rs41_time() {
    let Some(audio) = audio("rs41-2014") else { return };
    let mut rx = Receiver::new(24000);
    let mut first = None;
    audio.iter().for_each(|&x| rx.push(x, |r| _ = first.get_or_insert(r)));
    let t = first.unwrap().time.unwrap();
    assert_eq!((t.unix.get(), t.ms), (1_405_600_317, 999));
}

struct DfmRec {
    name: &'static str,
    model: DfmModel,
    serial: Option<u32>,
    /// The prototype: frames with every codeword good (as is and through the radio path), and position reports.
    clean: [u32; 2],
    reports: [usize; 2],
    /// Its first position (latitude, longitude, height).
    first: Option<(f64, f64, f64)>,
}

const DFM: [DfmRec; 5] = [
    // radiosonde_auto_rx's sample (I/Q, demodulated), near Adelaide on the ground; auto_rx gives it as 637797
    DfmRec { name: "dfm09-autorx", model: DfmModel::Dfm09, serial: Some(637797), clean: [535, 535], reports: [119, 119], first: Some((-34.72071, 138.69277, 102.9)) },
    // the Signal Identification Wiki's, Vienna, a poor recording
    DfmRec { name: "dfm09-sigid", model: DfmModel::Dfm09, serial: Some(523135), clean: [141, 139], reports: [34, 35], first: Some((48.21306, 16.26411, 413.6)) },
    // the wiki's MP3, Colorado at 18 km
    DfmRec { name: "dfm09-mp3", model: DfmModel::Dfm09, serial: Some(0x0113_5FB4), clean: [88, 88], reports: [19, 19], first: Some((39.59401, -103.86259, 18394.6)) },
    // DFM-17s: the wiki's I/Q (on the ground; its serial as this decoder reads it, not checked against another),
    // and its audio (no fix yet; more.md 2.5 gives the serial, a test unit's by the look of it)
    DfmRec { name: "dfm17-iq", model: DfmModel::Dfm17, serial: Some(23061974), clean: [88, 88], reports: [20, 20], first: Some((48.14362, 17.11545, 233.6)) },
    DfmRec { name: "dfm17-sample", model: DfmModel::Dfm17, serial: Some(20001234), clean: [487, 487], reports: [108, 108], first: None },
];

/// As many frames with every codeword good as the prototype decoded, or more, and as many positions; the model
/// and serial number once known (never another), the first position as the prototype printed it.
#[test]
fn dfm_recordings() {
    for rec in &DFM {
        for (k, suffix) in ["", "-radio"].iter().enumerate() {
            let name = format!("{}{suffix}", rec.name);
            let Some(audio) = audio(&name) else { continue };
            let mut rx = Receiver::new(24000);
            let mut reports = Vec::new();
            audio.iter().for_each(|&x| rx.push(x, |r| reports.push(r)));
            let counts = rx.counts();
            println!("{name}: {counts:?}, {} reports", reports.len());
            assert!(counts.dfm_clean >= rec.clean[k], "{name}: {counts:?}");
            assert!(reports.len() >= rec.reports[k], "{name}: {} reports", reports.len());
            let mut known = false;
            for r in &reports {
                let Sonde::Dfm { model, serial } = r.sonde else { panic!("{name}: {r:?}") };
                assert!(model == DfmModel::Unknown || model == rec.model, "{name}: {model:?}");
                assert!(serial.is_none() || serial.map(|s| s.get()) == rec.serial, "{name}: {serial:?}");
                // once known, it stays known
                assert!(!known || serial.map(|s| s.get()) == rec.serial && model == rec.model, "{name}");
                known |= model == rec.model && serial.map(|s| s.get()) == rec.serial;
            }
            assert!(known, "{name}: never identified");
            match rec.first {
                Some((lat, lon, alt)) => {
                    // (among the first few: this decoder may have one before the prototype's first)
                    let near = |p: &usonde::Pos| apart(p.lat as f64 * 1e-7, p.lon as f64 * 1e-7, lat, lon) < 1.0 && (p.alt as f64 / 100.0 - alt).abs() < 0.1;
                    assert!(reports[..3].iter().any(|r| r.pos.as_ref().is_some_and(near)), "{name}: {:?}", reports[0]);
                }
                None => assert!(reports.iter().all(|r| r.gps == Gps::NoFix && r.pos.is_none()), "{name}"),
            }
        }
    }
}

/// Temperature, humidity and pressure against radiosonde_auto_rx's own output on the same recordings
/// (`sonde/ptu-reference.txt`: frame, °C, %RH, hPa, `nan` where it gave none; RS41 frames by number, DFM by GPS
/// seconds). Every value it gave, given here too, within its printed precision and this crate's rounding: 0.06 °C,
/// 0.06 %RH, 0.011 hPa.
#[test]
fn ptu_reference() {
    let Some(path) = testdata_file("sonde/ptu-reference.txt") else { return };
    let text = std::fs::read_to_string(path).unwrap();
    // (recording, [(frame, [T, RH, P])])
    type Section<'a> = (&'a str, Vec<(u64, [f64; 3])>);
    let mut sections: Vec<Section> = Vec::new();
    for line in text.lines() {
        let name = [("# RS41-SGP", "rs41-oif411"), ("# RS41-SG ", "rs41-2014"), ("# DFM-09 523135", "dfm09-sigid"), ("# DFM-09 18046900", "dfm09-mp3")]
            .iter()
            .find(|(p, _)| line.starts_with(p));
        if let Some((_, name)) = name {
            sections.push((name, Vec::new()));
        } else if !line.starts_with('#') {
            let v: Vec<&str> = line.split_whitespace().collect();
            let f = |s: &str| s.parse::<f64>().unwrap();
            sections.last_mut().unwrap().1.push((v[0].parse().unwrap(), [f(v[1]), f(v[2]), f(v[3])]));
        }
    }
    assert_eq!(sections.len(), 4);
    for (name, want) in &sections {
        for suffix in ["", "-radio"] {
            let name = format!("{name}{suffix}");
            let Some(audio) = audio(&name) else { continue };
            let mut rx = Receiver::new(24000);
            let mut got = std::collections::HashMap::new();
            audio.iter().for_each(|&x| {
                rx.push(x, |r| {
                    let key = match r.sonde {
                        Sonde::Rs41 { .. } => r.frame as u64,
                        Sonde::Dfm { .. } => r.time.map_or(0, |t| t.unix.get() as u64 - 315_964_800),
                    };
                    let w = r.weather;
                    let v = [w.temp.map(|t| t as f64 / 100.0), w.humidity.map(|h| h as f64 / 100.0), w.pressure.map(|p| p.get() as f64 / 100.0)];
                    got.insert(key, v);
                })
            });
            let (mut worst, mut both) = ([0f64; 3], [0; 3]);
            for (key, values) in want {
                for (i, &v) in values.iter().enumerate() {
                    if v.is_nan() {
                        continue;
                    }
                    let ours = got.get(key).and_then(|g| g[i]);
                    let ours = ours.unwrap_or_else(|| panic!("{name}: frame {key}: quantity {i} missing"));
                    worst[i] = worst[i].max((ours - v).abs());
                    both[i] += 1;
                }
            }
            println!("{name}: {both:?} values (T, RH, P) compared; worst {worst:?}");
            assert!(worst[0] <= 0.06 + 1e-9 && worst[1] <= 0.06 + 1e-9 && worst[2] <= 0.011 + 1e-9, "{name}: {worst:?}");
        }
    }
}

/// What the calibration table says about the sonde once it has come.
#[test]
fn rs41_calibration_details() {
    for name in ["rs41-oif411", "rs41-2014", "rs41-2015", "rs41-sgm"] {
        let Some(audio) = audio(name) else { continue };
        let mut rx = Receiver::new(24000);
        audio.iter().for_each(|&x| rx.push(x, |_| {}));
        let c = rx.rs41_calibration();
        let text = |t: Option<([u8; 9], usize)>| t.map(|(b, n)| String::from_utf8_lossy(&b[..n]).into_owned());
        println!(
            "{name}: {:?} kind {:?} board {:?} {:?} kHz firmware {:x?} timers {:?} countdown {:?}",
            c.ready(),
            text(c.kind()),
            text(c.mainboard()),
            c.frequency_khz(),
            c.firmware(),
            c.timers(),
            c.countdown()
        );
        let all = c.ready().parts == 51;
        match name {
            "rs41-oif411" => {
                assert_eq!((text(c.kind()).as_deref(), text(c.mainboard()).as_deref()), (Some("RS41-SGP"), Some("RSM421")));
                assert_eq!((c.frequency_khz(), c.firmware(), c.timers()), (Some(402_500), Some(0x4EF7), Some((false, None, Some(30600)))));
                assert!(all && c.ready().temperature && c.ready().humidity && c.ready().pressure);
            }
            "rs41-2014" => {
                // recorded on 402 MHz, the file says
                assert_eq!((text(c.kind()).as_deref(), c.frequency_khz()), (Some("RS41-SG"), Some(402_000)));
                assert!(all && c.ready().temperature && c.ready().humidity && !c.ready().pressure);
            }
            _ => {}
        }
    }
}
