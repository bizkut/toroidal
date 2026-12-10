//! Reports from a recording of discriminator audio (a mono 16-bit WAV, 19200 to 48000 samples/s):
//!
//! ```sh
//! cargo run -p usonde --example decode -- recording.wav
//! ```

use usonde::{Receiver, Report, Sonde};

fn line(t: f64, r: &Report) -> String {
    let who = match r.sonde {
        Sonde::Rs41 { serial } => format!("RS41 {}", String::from_utf8_lossy(&serial)),
        Sonde::Dfm { model, serial } => format!("DFM {model:?} {}", serial.map_or("?".into(), |s| s.to_string())),
    };
    let mut s = format!("t={t:7.2}s {who} #{} fix {}", r.frame, r.corrected);
    if let Some(time) = r.time {
        s += &format!(" | unix {}.{:03}", time.unix, time.ms);
    }
    s += &format!(" | {:?}", r.gps);
    if let Some(p) = r.pos {
        s += &format!(
            " {:.7} {:.7} {:.2}m {:.2}m/s {:.2}deg climb {:+.2}m/s {}sv",
            p.lat as f64 * 1e-7,
            p.lon as f64 * 1e-7,
            p.alt as f64 / 100.0,
            p.speed as f64 / 100.0,
            p.course as f64 / 100.0,
            p.climb as f64 / 100.0,
            p.sats.map_or(0, |n| n.get())
        );
    }
    let w = r.weather;
    if let Some(t) = w.temp {
        s += &format!(" | {:.2}C", t as f64 / 100.0);
    }
    if let Some(h) = w.humidity {
        s += &format!(" {:.2}%", h as f64 / 100.0);
    }
    if let Some(p) = w.pressure {
        s += &format!(" {:.2}hPa", p.get() as f64 / 100.0);
    }
    s
}

fn main() {
    let path = std::env::args().nth(1).expect("usage: decode RECORDING.wav");
    let (audio, rate) = ferrite_fuzzkit::read_wav(std::path::Path::new(&path)).expect("a mono 16-bit wav");
    let mut rx = Receiver::new(rate);
    for (i, &x) in audio.iter().enumerate() {
        rx.push(x, |r| println!("{}", line(i as f64 / rate as f64, &r)));
    }
    println!("# {path}: {:?}", rx.counts());
}
