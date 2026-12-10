//! The channel frame: D-STAR's 72 voice bits to the 49 parameter bits and the count of bits corrected.
//!
//! The de-interleave is DSD's (`processDSTAR` in `dstar.c`, its tables `dW` and `dX` in `tables::per_frame`),
//! Copyright (C) 2010 DSD Author, under the ISC licence in `LICENSE-dsd.txt`. The
//! Golay decoder, the C1 scrambler and the bit order of the parameters are mbelib 1.3's (`mbe_golay2312` and
//! `mbe_checkGolayBlock` in `ecc.c`, and `mbe_eccAmbe3600x2400C0`, `mbe_demodulateAmbe3600x2400Data` and
//! `mbe_eccAmbe3600x2400Data` in `ambe3600x2400.c`), Copyright (C) 2010 mbelib Author, under the ISC licence in
//! `LICENSE-mbelib.txt`.
//!
//! The 72 bits are four words, as mbelib's `ambe_fr[4][24]` holds them: C0 (24 bits, Golay(24,12): 12 parameter
//! bits), C1 (23 bits, Golay(23,12), scrambled by a sequence seeded from C0's 12 bits), C2 (11 bits) and C3 (14
//! bits), the last two unprotected. mbelib corrects only the 12 data bits of each Golay word and counts those
//! corrections; errors in the parity bits are neither fixed nor counted, and C0's 24th bit is not checked.

use crate::tables::per_frame::{golay_parity as parity, DW, DX, GOLAY_FIX};

/// Golay(23,12) as mbelib decodes it: the 12 data bits corrected, and how many of them were wrong.
fn golay(word: u32) -> (u32, u32) {
    let fix = GOLAY_FIX[(parity(word >> 11) ^ (word & 0x7ff)) as usize] as u32;
    ((word >> 11) ^ fix, fix.count_ones())
}

/// One frame's 49 parameter bits (mbelib's `ambe_d`: bit i is `ambe_d[i]`) and the data bits corrected in C0 and
/// in all.
pub fn decode(frame: &[u8; 9]) -> (u64, u32, u32) {
    // ambe_fr as four words, bit x of word w is ambe_fr[w][x]
    let mut fr = [0u32; 4];
    for k in 0..72 {
        let bit = (frame[k / 8] >> (k % 8)) as u32 & 1;
        fr[DW[k] as usize] |= bit << DX[k];
    }
    // C0: bits 1 to 23 are the Golay(23,12) word
    let (u0, c0) = golay(fr[0] >> 1 & 0x7f_ffff);
    // C1 is scrambled by a linear congruential sequence seeded from C0's data: its top bits, C1's bit 22 first
    let mut pr = 16 * u0;
    let mut mask = 0;
    for x in (0..23).rev() {
        pr = (173 * pr + 13849) & 0xffff;
        mask |= (pr >> 15) << x;
    }
    let (u1, c1) = golay((fr[1] ^ mask) & 0x7f_ffff);
    // ambe_d: C0's data, C1's data, C2 and C3, each most significant bit first
    let mut d = 0u64;
    let mut n = 0;
    let mut put = |v: u32, bits: u32| {
        for i in (0..bits).rev() {
            d |= ((v >> i) as u64 & 1) << n;
            n += 1;
        }
    };
    put(u0, 12);
    put(u1, 12);
    put(fr[2], 11);
    put(fr[3], 14);
    (d, c0, c0 + c1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interleave_fills_each_cell_once() {
        let mut seen = [0u32; 4];
        for k in 0..72 {
            let (w, x) = (DW[k] as usize, DX[k] as u32);
            assert_eq!(seen[w] >> x & 1, 0, "bit {k}");
            seen[w] |= 1 << x;
        }
        assert_eq!(seen, [0xff_ffff, 0x7f_ffff, 0x7ff, 0x3fff]);
    }

    #[test]
    fn golay_corrects_three() {
        // every pattern of three wrong bits or fewer, in data and parity bits alike
        let mut words = 0;
        for data in [0u32, 0xabc, 0xfff, 0x5a5] {
            let word = data << 11 | parity(data);
            for e in 0..(1u32 << 23) {
                if e.count_ones() > 3 {
                    continue;
                }
                words += 1;
                let (got, n) = golay(word ^ e);
                assert_eq!(got, data, "data {data:x} error {e:x}");
                assert_eq!(n, (e >> 11).count_ones());
            }
        }
        assert_eq!(words, 4 * 2048);
    }

    #[test]
    fn silence_frame() {
        // D-STAR's silence frame: no bit corrected
        let (_, c0, all) = decode(&[0x9e, 0x8d, 0x32, 0x88, 0x26, 0x1a, 0x3f, 0x61, 0xe8]);
        assert_eq!((c0, all), (0, 0));
    }
}
