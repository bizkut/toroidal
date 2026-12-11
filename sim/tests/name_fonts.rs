//! UPD-31 (ferrite#463): the channel-name fonts' pixels from their SPI part. With the part they draw exactly as
//! built in, band by band as home draws them; without it (erased, another build's) names draw in UI_15B, never
//! blank. Also counts what a name's drawing reads from the chip. One test: the parts reader is the process's.

use ferrite_core::part;
use ferrite_ui::assets::{NAME_22, NAME_26, UI_15B};
use ferrite_ui::canvas::banded;
use ferrite_ui::fb::FrameBuffer;
use ferrite_ui::font4::Font4;
use ferrite_ui::gfx::{text4_ink, Gfx, BG, TEXT};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::Mutex;

/// The chip: each part's file at its address.
static CHIP: Mutex<Vec<(u32, Vec<u8>)>> = Mutex::new(Vec::new());
static READS: AtomicU32 = AtomicU32::new(0);
static BYTES: AtomicU32 = AtomicU32::new(0);

fn read(addr: u32, buf: &mut [u8]) -> bool {
    READS.fetch_add(1, Relaxed);
    BYTES.fetch_add(buf.len() as u32, Relaxed);
    buf.fill(0xFF);
    for (at, f) in CHIP.lock().unwrap().iter() {
        for (i, b) in buf.iter_mut().enumerate() {
            if let Some(&v) = (addr + i as u32).checked_sub(*at).and_then(|o| f.get(o as usize)) {
                *b = v;
            }
        }
    }
    true
}

/// The chip with every part for `build`, the name fonts' left out when `names` is false.
fn chip(build: &str, names: bool) {
    *CHIP.lock().unwrap() = ferrite_sim::parts::bodies()
        .iter()
        .filter(|(k, _)| names || *k != part::NAMES)
        .map(|(k, b)| (k.slot.start, ferrite_sim::parts::file(k, build, b)))
        .collect();
    part::mount();
}

const NAME: &[u8] = b"Ch 012-gy Rpt";

/// The frame buffer, noting what had been read when the host's last pass (the text hints, which the radio doesn't
/// run) began: the bands' reads alone.
struct Panel(FrameBuffer, Option<(u32, u32)>);

impl ferrite_ui::panel::Panel for Panel {
    fn window(&mut self, x0: i32, y0: i32, x1: i32, y1: i32) {
        self.0.window(x0, y0, x1, y1);
    }
    fn push(&mut self, color: u16, count: u32) {
        self.0.push(color, count);
    }
    fn push_buf(&mut self, px: &[u16]) {
        self.0.push_buf(px);
    }
    fn text_hint(&mut self, _x0: i32, _y0: i32, _x1: i32, _y1: i32, _s: &[u8]) {
        self.1.get_or_insert((READS.load(Relaxed), BYTES.load(Relaxed)));
    }
}

/// Home's large card's name, as home draws it: in a banded region, its glyph rows continued band to band. Also
/// the reads and bytes the bands took.
fn draw_counted(f: &'static Font4) -> (FrameBuffer, (u32, u32)) {
    let (r0, n0) = (READS.load(Relaxed), BYTES.load(Relaxed));
    let mut p = Panel(FrameBuffer::new(), None);
    banded(&mut p, 0, 40, 240, 60, BG, |lcd| {
        lcd.text4(10, 80, NAME, f, TEXT, BG);
    });
    let (r1, n1) = p.1.unwrap_or((READS.load(Relaxed), BYTES.load(Relaxed)));
    (p.0, (r1 - r0, n1 - n0))
}

fn draw(f: &'static Font4) -> FrameBuffer {
    draw_counted(f).0
}

fn same(a: &FrameBuffer, b: &FrameBuffer) -> bool {
    (0..320).all(|y| (0..240).all(|x| a.at(x, y) == b.at(x, y)))
}

fn inked(a: &FrameBuffer) -> bool {
    (40..100).any(|y| (0..240).any(|x| a.at(x, y) != a.at(0, 40)))
}

#[test]
fn name_fonts_from_their_part() {
    // Built in (no reader: the host's own pixels).
    let (b26, b22, ink) = (draw(&NAME_26), draw(&NAME_22), text4_ink(NAME, &NAME_26));
    let ui15 = draw(&UI_15B);
    assert!(inked(&b26) && inked(&b22) && !same(&b26, &ui15));

    // UPD-31: from the part, the same pixels; text4_ink (centring) the same.
    part::set_reader(read);
    chip(ferrite_core::BUILD, true);
    assert!(part::ok(&part::NAMES) && ferrite_ui::names::from_part(&NAME_26));
    let (p26, (reads, bytes)) = draw_counted(&NAME_26);
    let p22 = draw(&NAME_22);
    assert!(same(&b26, &p26), "NAME_26 from the part");
    assert!(same(&b22, &p22), "NAME_22 from the part");
    assert_eq!(text4_ink(NAME, &NAME_26), ink);
    // What one name costs: about one read per character per band, each glyph's bytes about once (ferrite#463's
    // estimate: 0.5-0.7 us a byte plus about 3 us a read on the radio).
    let glyphs: usize = NAME
        .iter()
        .map(|&c| {
            let i = NAME_26.codes.iter().position(|&k| k == c as u16).unwrap();
            let end = NAME_26.glyphs.get(i + 1).map_or(NAME_26.bits.len(), |g| g.off as usize);
            end - NAME_26.glyphs[i].off as usize
        })
        .sum();
    eprintln!("NAME_26 {:?}: {reads} reads, {bytes} bytes (glyphs {glyphs} bytes)", std::str::from_utf8(NAME).unwrap());
    assert!(bytes as usize <= glyphs * 3 / 2, "{bytes} bytes read for {glyphs} of glyphs");
    assert!(reads as usize <= NAME.len() * 5, "{reads} reads");

    // Without the part (an older .ffw, a failed write): UI_15B, not blank.
    chip(ferrite_core::BUILD, false);
    assert!(!part::ok(&part::NAMES));
    let (f26, f22) = (draw(&NAME_26), draw(&NAME_22));
    assert!(same(&f26, &ui15) && same(&f22, &ui15), "UI_15B in their place");
    // Another build's part: the same.
    chip("zzzzzzz", true);
    assert!(!part::ok(&part::NAMES) && same(&draw(&NAME_26), &ui15));
    // And back with the right one.
    chip(ferrite_core::BUILD, true);
    assert!(same(&draw(&NAME_26), &b26));
}
