//! 4-bit fonts and masks (`tools/mkassets.py` generates them into `assets.rs`).
//!
//! A font holds only the characters it is generated with (English: printable ASCII plus the few symbols the UI
//! draws), as a sorted list of code points beside the glyphs. Lookup is direct for the dense run at the start
//! (ASCII) and a binary search after it; a character the font lacks draws as '?'.

pub struct Glyph4 {
    /// Offset of the glyph's pixels in `bits` (two pixels per byte).
    pub off: u16,
    pub w: u8,
    pub h: u8,
    pub x: i8,
    pub y: i8,
    pub adv: u8,
}

pub struct Font4 {
    pub line_h: u8,
    pub ascent: u8,
    /// Each glyph's pixels run-length encoded as a [`Mask4`]'s (the big fonts), not two pixels per byte.
    pub rle: bool,
    /// The characters, sorted; `glyphs[i]` draws `codes[i]`.
    pub codes: &'static [u16],
    pub glyphs: &'static [Glyph4],
    /// The pixels, when built in: empty on the radio for a font whose pixels are on the SPI flash (`spi`).
    pub bits: &'static [u8],
    /// Where the pixels are in the name fonts' SPI part (ferrite#463, [`crate::names`]): the channel-name fonts.
    pub spi: Option<SpiBits>,
}

/// A font's pixels in the name fonts' SPI part's body: from byte `at`, `len` bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpiBits {
    pub at: u32,
    pub len: u32,
}

impl Font4 {
    /// The glyph for a code point, if the font has it.
    pub fn glyph(&self, c: u32) -> Option<&Glyph4> {
        let first = *self.codes.first()? as u32;
        // the dense run: index = c - first
        if let Some(&code) = self.codes.get(c.wrapping_sub(first) as usize) {
            if code as u32 == c {
                return self.glyphs.get((c - first) as usize);
            }
        }
        let c = u16::try_from(c).ok()?;
        self.codes.binary_search(&c).ok().and_then(|i| self.glyphs.get(i))
    }

    pub fn has(&self, c: char) -> bool {
        self.glyph(c as u32).is_some()
    }
}

/// Glyph windows for drawing a font from the SPI part ([`crate::names`], ferrite#463): per character of a line (the
/// last slot shared by any after [`Win::SLOTS`]), the bytes of its glyph's run-length rows that this band decodes,
/// read in one go. Lives on the stack of one text's band (about 1.1 KB), nothing in RAM for good.
pub struct Win {
    buf: [[u8; Win::BYTES]; Win::SLOTS],
    /// Each slot's first byte, as an offset in the part's body, and how many bytes it holds.
    base: [u32; Win::SLOTS],
    n: [u8; Win::SLOTS],
    /// The band's rows left, this one included (the drawing loop sets it): how much of a glyph to read.
    pub rows: u16,
}

impl Default for Win {
    fn default() -> Self {
        Win { buf: [[0; Win::BYTES]; Win::SLOTS], base: [0; Win::SLOTS], n: [0; Win::SLOTS], rows: 0 }
    }
}

impl Win {
    pub const SLOTS: usize = 16;
    pub const BYTES: usize = 64;
    /// The most bytes one glyph row takes in a font on the part (a test checks it): a window this long always
    /// holds a whole row.
    pub const ROW_MAX: usize = 16;

    /// Decodes the row at byte `pos` of character `k`'s glyph `g` of `f` (a font on the part) into out[..w], with
    /// `rows` of the glyph's `left` rows to decode in this band: `pos` moved to the next row. Reads that band's share of
    /// the glyph's bytes (estimated from the average of its rows left) when the window doesn't hold the row; a row
    /// that runs to the window's end is read again from its start, [`Win::ROW_MAX`] at least. A failed read decodes as empty pixels.
    #[allow(clippy::too_many_arguments)]
    pub fn decode(&mut self, f: &Font4, k: usize, g: &Glyph4, pos: &mut usize, (rows, left): (usize, usize), w: usize, out: &mut [u8], read: fn(u32, &mut [u8]) -> bool) {
        let Some(sb) = f.spi else { return out[..w].fill(0) };
        let k = k.min(Self::SLOTS - 1);
        let end = sb.at + sb.len;
        let at = sb.at + g.off as u32 + *pos as u32;
        // the glyph's bytes: to the next glyph's start (the glyphs are in order)
        let i = (g as *const Glyph4 as usize).wrapping_sub(f.glyphs.as_ptr() as usize) / core::mem::size_of::<Glyph4>();
        let next = f.glyphs.get(i + 1).map_or(sb.len, |n| n.off as u32);
        let glen = next.saturating_sub(g.off as u32);
        for again in [false, true] {
            let (base, n) = (self.base[k], self.n[k] as u32);
            if again || at < base || at >= base + n {
                // the band's rows at the average of the glyph's rows left, and half a row's worth more
                let want = if again { Self::ROW_MAX as u32 } else { 0 }.max((rows as u32 * glen.saturating_sub(*pos as u32)).div_ceil(left.max(1) as u32) + Self::ROW_MAX as u32 / 2);
                let n = end.saturating_sub(at).min(want).min(Self::BYTES as u32) as usize;
                let ok = read(at, &mut self.buf[k][..n]);
                (self.base[k], self.n[k]) = (at, if ok { n as u8 } else { 0 });
            }
            let (base, n) = (self.base[k], self.n[k] as usize);
            let mut q = (at - base) as usize;
            rle_row(&self.buf[k][..n], &mut q, w, out);
            // a row that ends inside the window, or at the font's end, is whole
            if again || q < n || base + n as u32 >= end || n == 0 {
                *pos += q - (at - base) as usize;
                return;
            }
        }
    }
}

/// A 4-bit mask: rows top to bottom, either two pixels per byte or run-length encoded (`rle`, the format
/// `tools/mkassets.py` documents: per row, runs of 0, runs of 15 and literal pixels).
pub struct Mask4 {
    pub w: u8,
    pub h: u8,
    pub rle: bool,
    pub bits: &'static [u8],
}

/// A mask's rows, one at a time, top to bottom: no frame buffer, nothing on the heap. Damaged data reads as
/// empty pixels rather than panicking.
pub struct MaskRows<'a> {
    m: &'a Mask4,
    /// Byte position (RLE) or pixel index (plain).
    pos: usize,
}

impl<'a> MaskRows<'a> {
    pub fn new(m: &'a Mask4) -> Self {
        MaskRows { m, pos: 0 }
    }

    /// The next row's pixels (0-15) into out[..w].
    pub fn next_row(&mut self, out: &mut [u8]) {
        let w = (self.m.w as usize).min(out.len());
        let bits = self.m.bits;
        let nib = |k: usize| bits.get(k >> 1).map_or(0, |&b| if k & 1 == 0 { b >> 4 } else { b & 15 });
        if !self.m.rle {
            for (i, px) in out[..w].iter_mut().enumerate() {
                *px = nib(self.pos + i);
            }
            self.pos += self.m.w as usize;
            return;
        }
        rle_row(bits, &mut self.pos, w, out);
    }
}

/// One run-length encoded row (the format [`Mask4`] names) from `bits` at byte `pos` into out[..w], `pos` moved
/// to the next row. Damaged data reads as empty pixels.
pub fn rle_row(bits: &[u8], pos: &mut usize, w: usize, out: &mut [u8]) {
    let nib = |k: usize| bits.get(k >> 1).map_or(0, |&b| if k & 1 == 0 { b >> 4 } else { b & 15 });
    let mut x = 0;
    while x < w {
        let Some(&t) = bits.get(*pos) else {
            out[x..w].fill(0);
            return;
        };
        *pos += 1;
        match t >> 6 {
            0 | 1 => {
                let n = ((t & 63) as usize + 1).min(w - x);
                out[x..x + n].fill(if t & 0x40 != 0 { 15 } else { 0 });
                x += n;
            }
            _ => {
                let n = (t & 127) as usize + 1;
                for i in 0..n.min(w - x) {
                    out[x + i] = nib(*pos * 2 + i);
                }
                *pos += n.div_ceil(2);
                x += n.min(w - x);
            }
        }
    }
}
