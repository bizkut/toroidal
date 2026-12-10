//! Real transmissions: the Signal Identification Wiki's D-STAR recording (`DStar_Sound.mp3`, 10.7 s). A repeater's
//! short reply to a station, whole, then that station's transmission through the repeater from its start, cut off
//! by the recording's end. The audio is inverted, and the first transmission is nearly three times the second's
//! level. Needs the test data's `dstar/sigid_sound.44100.wav` (the MP3 as it is) and `.24000.wav` (resampled to
//! the radio's rate), found by `ferrite_fuzzkit::testdata_file`'s rule; skipped without them.

use ferrite_fuzzkit::{read_wav, testdata_file};
use udstar::{Event, Receiver};

#[test]
fn sigid_sound() {
    for rate in [44100, 24000] {
        let Some(path) = testdata_file(&format!("dstar/sigid_sound.{rate}.wav")) else { continue };
        let (audio, r) = read_wav(&path).expect("a wav");
        assert_eq!(r, rate);
        let mut rx = Receiver::new(rate);
        let (mut log, mut voices) = (Vec::new(), 0);
        let mut event = |e: Event| match e {
            Event::Voice(_) => voices += 1,
            Event::Header { header: h, wrong, again } => {
                let s = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
                log.push(format!("header {:02x?} {}>{} via {},{} /{} wrong {wrong} again {again}", h.flags, s(&h.my), s(&h.ur), s(&h.rpt1), s(&h.rpt2), s(&h.suffix)));
            }
            Event::End(end) => log.push(format!("{end:?} after {} voice frames", core::mem::take(&mut voices))),
            e => log.push(format!("{e:?}")),
        };
        audio.iter().for_each(|&x| rx.push(x, &mut event));
        rx.flush(&mut event);
        println!("{rate} Hz: {log:#?}");
        assert_eq!(
            log,
            [
                // the repeater's reply (flag 1: no response), 0.79 to 1.1 s
                "header [02, 00, 00] WB7DZG B>KB7WUK H via WB7DZG B,WB7DZG B /     wrong 0 again false",
                "Normal after 7 voice frames",
                // the station, as the repeater sent it on, and as the station sent it to the repeater (flag 1: by a
                // repeater), from 1.85 s to the recording's end: a frame every 20 ms from 2.0 s
                "header [00, 00, 00] KB7WUK H>CQCQCQ   via WB7DZG B,WB7DZG B /WORC wrong 0 again false",
                "header [40, 00, 00] KB7WUK H>CQCQCQ   via WB7DZG B,WB7DZG B /WORC wrong 0 again true",
                "Lost after 437 voice frames",
            ],
            "{rate} Hz"
        );
    }
}
