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

/// The frame's four words, and for C0 and C1 each: the 12 data bits corrected, how many of them were wrong, and
/// how many of the word's 23 bits differ from the codeword of those data bits (the parity bits counted too).
fn words(frame: &[u8; 9]) -> ([u32; 4], [(u32, u32, u32); 2]) {
    // ambe_fr as four words, bit x of word w is ambe_fr[w][x]
    let mut fr = [0u32; 4];
    for k in 0..72 {
        let bit = (frame[k / 8] >> (k % 8)) as u32 & 1;
        fr[DW[k] as usize] |= bit << DX[k];
    }
    let full = |word: u32| {
        let (data, wrong) = golay(word);
        (data, wrong, wrong + (parity(data) ^ (word & 0x7ff)).count_ones())
    };
    // C0: bits 1 to 23 are the Golay(23,12) word
    let c0 = full(fr[0] >> 1 & 0x7f_ffff);
    // C1 is scrambled by a linear congruential sequence seeded from C0's data: its top bits, C1's bit 22 first
    let mut pr = 16 * c0.0;
    let mut mask = 0;
    for x in (0..23).rev() {
        pr = (173 * pr + 13849) & 0xffff;
        mask |= (pr >> 15) << x;
    }
    (fr, [c0, full((fr[1] ^ mask) & 0x7f_ffff)])
}

/// How far the frame's two Golay words are from the codewords they decode to, in bits, the parity bits counted
/// too (mbelib counts only the data bits, [`decode`]): 0 to 6. A frame received well is 0 or 1 away. Noise is 5 or
/// 6 away nineteen times in twenty and 2 or less three times in ten thousand: any 23 bits are within 3 of a
/// codeword, and seven words in eight are exactly 3 away.
pub fn distance(frame: &[u8; 9]) -> u32 {
    let (_, [c0, c1]) = words(frame);
    c0.2 + c1.2
}

/// One frame's 49 parameter bits (mbelib's `ambe_d`: bit i is `ambe_d[i]`) and the data bits corrected in C0 and
/// in all.
pub fn decode(frame: &[u8; 9]) -> (u64, u32, u32) {
    let (fr, [(u0, c0, _), (u1, c1, _)]) = words(frame);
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

    #[test]
    fn distance_tells_noise() {
        // the silence frame is on its codewords; each wrong bit in a Golay word is one further, data or parity
        let silence = [0x9e, 0x8d, 0x32, 0x88, 0x26, 0x1a, 0x3f, 0x61, 0xe8];
        assert_eq!(distance(&silence), 0);
        for k in 0..72 {
            let mut f = silence;
            f[k / 8] ^= 1 << (k % 8);
            // (C0's 24th bit is not checked, nor are C2 and C3)
            let protected = DW[k] == 1 || DW[k] == 0 && DX[k] != 0;
            assert_eq!(distance(&f), protected as u32, "bit {k}");
        }
        // any bits: 3 away from a codeword in each word nearly always
        let (mut x, mut far, mut near) = (0x2545_f491u32, 0, 0);
        for _ in 0..20_000 {
            let f: [u8; 9] = core::array::from_fn(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (x >> 11) as u8
            });
            let d = distance(&f);
            assert!(d <= 6);
            far += (d >= 5) as u32;
            near += (d <= 2) as u32;
        }
        assert!(far > 18_600 && near < 20, "{far} far, {near} near");
    }
}
