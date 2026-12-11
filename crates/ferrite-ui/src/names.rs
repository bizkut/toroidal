//! The channel-name fonts' pixels as an SPI part (ferrite#463, UPD-31): NAME_26's and NAME_22's run-length glyph
//! rows (about 17 KB) live on the SPI flash ([`ferrite_core::part::NAMES`]), not in the MCU's; their glyph tables
//! (widths, offsets) stay built in, so measuring and fitting a name reads nothing. Drawing reads each glyph's rows
//! through a window on the stack ([`crate::font4::Win`]).
//!
//! Without the part (missing, another build's, damaged) names draw in UI_15B, never blank. The reader and the
//! restorer images run on radios without Ferrite's parts: they build the pixels in (the `name-fonts` feature).
//!
//! Body: each font's bytes at its [`SpiBits`] place, NAME_26 then NAME_22.

use crate::assets::{NAME_22, NAME_26, UI_15B};
use crate::font4::Font4;
use ferrite_core::part;

/// The fonts on the part, in body order.
pub const FONTS: [&Font4; 2] = [&NAME_26, &NAME_22];

/// Whether `f`'s pixels come from the part: a font on it whose pixels aren't built in (the radio), or a host
/// with a reader set (the simulator's `--parts` or `--no-parts`, tests).
pub fn from_part(f: &Font4) -> bool {
    f.spi.is_some() && (f.bits.is_empty() || part::has_reader())
}

/// The font that draws `f`: itself, or UI_15B for a font on a part that isn't good.
#[inline(never)]
pub fn usable(f: &'static Font4) -> &'static Font4 {
    if from_part(f) && !part::ok(&part::NAMES) {
        return &UI_15B;
    }
    f
}

/// Reads body bytes at `off` (the windows' reader).
pub fn read(off: u32, buf: &mut [u8]) -> bool {
    part::read_body(&part::NAMES, off, buf)
}

/// The part's body (host builds: the packer writes it).
#[cfg(feature = "std")]
pub fn body() -> std::vec::Vec<u8> {
    let mut v = std::vec::Vec::new();
    for f in FONTS {
        let sb: crate::font4::SpiBits = f.spi.expect("a font on the part");
        assert_eq!(sb.at as usize, v.len(), "the fonts' places follow on");
        assert_eq!(sb.len as usize, f.bits.len());
        v.extend_from_slice(f.bits);
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::font4::{rle_row, Win};

    /// UPD-31: the fonts on the part are run-length encoded (the windows decode rows), a row fits a window and a
    /// glyph the ink measure's buffer.
    #[test]
    fn rows_fit_a_window() {
        for f in FONTS {
            assert!(f.rle);
            for g in f.glyphs {
                let (mut pos, mut row) = (g.off as usize, [0u8; 64]);
                for _ in 0..g.h {
                    let p0 = pos;
                    rle_row(f.bits, &mut pos, g.w as usize, &mut row);
                    assert!(pos - p0 <= Win::ROW_MAX, "a row of {} bytes", pos - p0);
                }
                assert!(pos - g.off as usize <= crate::gfx::GLYPH_MAX, "a glyph of {} bytes", pos - g.off as usize);
            }
        }
        const { assert!(Win::ROW_MAX < Win::BYTES) };
    }

    /// UPD-31: only the name fonts are on the part.
    #[test]
    fn only_the_name_fonts() {
        use crate::assets::*;
        for f in [&UI_12, &UI_12B, &UI_14, &UI_15B, &DIG_17, &DIG_26, &DIG_28, &DIG_46, &WORD_40] {
            assert!(f.spi.is_none());
        }
        assert!(FONTS.iter().all(|f| f.spi.is_some()));
    }
}
