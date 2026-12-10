//! RS41's Reed-Solomon code: RS(255, 231) over GF(2^8), field polynomial 0x11D, α = 2, generator roots α^0 to
//! α^23 (first consecutive root 0), 24 check bytes, up to 12 wrong bytes corrected in each word.
//!
//! A frame carries two words, interleaved. Word `w` (0 or 1): the coefficient of x^i for i below 24 is frame byte
//! `0x08 + 24w + i` (the check bytes), and that of x^(24 + j) is frame byte `0x38 + 2j + w`. A standard frame
//! (320 bytes) gives each word 132 data bytes, a shortened code whose higher coefficients are zero; an extended
//! frame (518 bytes) gives 231, the whole word.
//!
//! Everything works on the frame in place, by index: no copy of a word. The decoder is Berlekamp-Massey, Chien
//! search over the positions that exist, and Forney; it needs about 120 bytes of stack.
//!
//! The field's tables are `ufx25::gf`'s (FX.25 uses the same field): 768 bytes of flash shared, read only here,
//! once a frame.

use ufx25::gf::{self, EXP, LOG};

/// Check bytes in a word.
pub const PARITY: usize = 24;
/// Most bytes corrected in a word.
pub const T: usize = PARITY / 2;

pub use crate::tables::per_frame::GENERATOR;

/// The generator polynomial g(x) = (x − α^0)(x − α^1)…(x − α^23), coefficient of x^i at index i.
pub(crate) const fn generator() -> [u8; PARITY + 1] {
    let mut g = [0u8; PARITY + 1];
    g[0] = 1;
    let mut root = 1u8; // α^0, then α^1 ...
    let mut i = 0;
    while i < PARITY {
        // g = g · (x + root)
        let mut j = i + 1;
        while j > 0 {
            g[j] = g[j - 1] ^ const_mul(g[j], root);
            j -= 1;
        }
        g[0] = const_mul(g[0], root);
        root = const_mul(root, 2);
        i += 1;
    }
    g
}

const fn const_mul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0u8;
    while b != 0 {
        if b & 1 != 0 {
            p ^= a;
        }
        let carry = a & 0x80 != 0;
        a <<= 1;
        if carry {
            a ^= (gf::POLY & 0xFF) as u8;
        }
        b >>= 1;
    }
    p
}

/// Coefficients in each word of a frame of `len` bytes (24 + data bytes).
pub const fn word_len(len: usize) -> usize {
    PARITY + (len - 0x38) / 2
}

/// The frame byte holding coefficient `i` of word `w`.
#[inline]
pub const fn index(w: usize, i: usize) -> usize {
    if i < PARITY {
        0x08 + PARITY * w + i
    } else {
        0x38 + 2 * (i - PARITY) + w
    }
}

/// A word had more errors than the code corrects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Uncorrectable;

/// Corrections for one word: frame byte and the value to XOR into it.
#[derive(Clone, Copy)]
pub struct Fixes {
    n: u8,
    at: [u16; T],
    e: [u8; T],
}

impl Fixes {
    pub fn len(&self) -> usize {
        self.n as usize
    }

    pub fn is_empty(&self) -> bool {
        self.n == 0
    }

    /// XOR the corrections in (twice takes them out again).
    pub fn apply(&self, frame: &mut [u8]) {
        for k in 0..self.len() {
            frame[self.at[k] as usize] ^= self.e[k];
        }
    }
}

/// Both words of a frame (`frame.len()` 320 or 518) corrected in place, or neither. Returns the bytes corrected.
pub fn correct(frame: &mut [u8]) -> Result<usize, Uncorrectable> {
    let a = word(frame, 0)?;
    let b = word(frame, 1)?;
    a.apply(frame);
    b.apply(frame);
    Ok(a.len() + b.len())
}

/// What word `w` of `frame` needs to be a codeword (nothing changed yet).
pub fn word(frame: &[u8], w: usize) -> Result<Fixes, Uncorrectable> {
    let n = word_len(frame.len());
    let mut fixes = Fixes { n: 0, at: [0; T], e: [0; T] };

    // Syndromes S_k = c(α^k), a coefficient at a time: c_i α^(k·i) is α^(log c_i + k·i).
    let mut s = [0u8; PARITY];
    for i in 0..n {
        let c = frame[index(w, i)];
        if c == 0 {
            continue;
        }
        let mut e = LOG[c as usize] as usize;
        for sk in s.iter_mut() {
            *sk ^= EXP[e & 0x1FF];
            e += i;
            if e >= 255 {
                e -= 255;
            }
        }
    }
    if s.iter().all(|&v| v == 0) {
        return Ok(fixes);
    }

    // Berlekamp-Massey: the error locator Λ, degree l.
    let mut lambda = [0u8; PARITY + 1];
    let mut prev = [0u8; PARITY + 1];
    lambda[0] = 1;
    prev[0] = 1;
    let (mut l, mut m, mut b) = (0usize, 1usize, 1u8);
    for i in 0..PARITY {
        let mut d = s[i];
        for j in 1..=l {
            d ^= gf::mul(lambda[j], s[i - j]);
        }
        if d == 0 {
            m += 1;
            continue;
        }
        let coef = gf::div(d, b);
        let saved = lambda;
        for j in m..=PARITY {
            lambda[j] ^= gf::mul(coef, prev[j - m]);
        }
        if 2 * l <= i {
            l = i + 1 - l;
            prev = saved;
            b = d;
            m = 1;
        } else {
            m += 1;
        }
    }
    if l == 0 || l > T {
        return Err(Uncorrectable);
    }

    // Ω(x) = S(x)·Λ(x) mod x^24; degrees below l are all there are.
    let mut omega = [0u8; T];
    for i in 0..l {
        let mut acc = 0u8;
        for j in 0..=i {
            acc ^= gf::mul(s[i - j], lambda[j]);
        }
        omega[i] = acc;
    }

    // Chien search: position j is wrong when Λ(α^-j) = 0. Term i is Λ_i α^(-ij), its log stepped by -i each j.
    let mut lg = [0u16; PARITY + 1];
    for i in 1..=l {
        lg[i] = LOG[lambda[i] as usize] as u16;
    }
    for j in 0..n {
        let mut v = 1u8; // Λ_0
        for i in 1..=l {
            if lambda[i] != 0 {
                v ^= EXP[lg[i] as usize];
                lg[i] += 255 - i as u16;
                if lg[i] >= 255 {
                    lg[i] -= 255;
                }
            }
        }
        if v != 0 {
            continue;
        }
        if fixes.len() == l {
            return Err(Uncorrectable);
        }
        // Forney, first root α^0: e = X · Ω(X^-1) / Λ'(X^-1), X = α^j.
        let xinv = (255 - j % 255) % 255;
        let mut num = 0u8;
        for (i, &o) in omega[..l].iter().enumerate() {
            num ^= gf::mul(o, gf::pow(xinv * i));
        }
        let mut den = 0u8;
        for i in (1..=l).step_by(2) {
            den ^= gf::mul(lambda[i], gf::pow(xinv * (i - 1)));
        }
        if den == 0 || num == 0 {
            return Err(Uncorrectable);
        }
        let k = fixes.len();
        fixes.at[k] = index(w, j) as u16;
        fixes.e[k] = gf::mul(gf::pow(j), gf::div(num, den));
        fixes.n += 1;
    }
    if fixes.len() != l {
        return Err(Uncorrectable);
    }
    Ok(fixes)
}

/// Fill both words' check bytes for the frame's data (bytes 0x38 on); for building frames.
pub fn encode(frame: &mut [u8]) {
    let n = word_len(frame.len());
    for w in 0..2 {
        // remainder of x^24 · d(x) by g(x); rem[i]: coefficient of x^i
        let mut rem = [0u8; PARITY];
        for i in (PARITY..n).rev() {
            let fb = frame[index(w, i)] ^ rem[PARITY - 1];
            for k in (1..PARITY).rev() {
                rem[k] = rem[k - 1] ^ gf::mul(fb, GENERATOR[k]);
            }
            rem[0] = gf::mul(fb, GENERATOR[0]);
        }
        for (i, &r) in rem.iter().enumerate() {
            frame[index(w, i)] = r;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::vec::Vec;

    struct Rng(u32);
    impl Rng {
        fn next(&mut self) -> u32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            self.0
        }
    }

    /// The generator as formats.md prints it (from rs1729's rs41.txt), x^24 down to x^0.
    #[test]
    fn generator_as_published() {
        let published = [
            0x01, 0x7A, 0x76, 0xA9, 0x46, 0xB2, 0xED, 0xD8, 0x66, 0x73, 0x96, 0xE5, 0x49, 0x82, 0x48, 0x3D, 0x2B, 0xCE, 0x01, 0xED, 0xF7, 0x7F, 0xD9, 0x90,
            0x75,
        ];
        let mut g = GENERATOR;
        g.reverse();
        assert_eq!(g, published);
    }

    fn frame(len: usize, seed: u32) -> Vec<u8> {
        let mut r = Rng(seed);
        let mut f: Vec<u8> = (0..len).map(|_| r.next() as u8).collect();
        encode(&mut f);
        f
    }

    #[test]
    fn up_to_twelve_corrected_thirteen_refused() {
        let mut r = Rng(7);
        for len in [320, 518] {
            for trial in 0..200 {
                let clean = frame(len, trial + 1);
                assert_eq!(correct(&mut clean.clone()), Ok(0));
                let mut f = clean.clone();
                let errors = 1 + trial as usize % T;
                for w in 0..2 {
                    let n = word_len(len);
                    let mut hit = Vec::new();
                    while hit.len() < errors {
                        let i = r.next() as usize % n;
                        if !hit.contains(&i) {
                            hit.push(i);
                            f[index(w, i)] ^= 1 + (r.next() % 255) as u8;
                        }
                    }
                }
                assert_eq!(correct(&mut f), Ok(2 * errors), "{len} bytes, {errors} errors a word");
                assert_eq!(f, clean);
            }
            // 13 in word 0: refused, the frame untouched (word 1's corrections are not applied either)
            for trial in 0..50 {
                let mut f = frame(len, 1000 + trial);
                f[index(1, 30)] ^= 0x40;
                for k in 0..13 {
                    f[index(0, 3 + 7 * k)] ^= 0x55 + k as u8;
                }
                let before = f.clone();
                assert_eq!(correct(&mut f), Err(Uncorrectable), "{len} bytes, trial {trial}");
                assert_eq!(f, before);
            }
        }
    }

    /// Interleave as formats.md gives it: word 0's data at even offsets from 0x38, its check bytes 0x08 to 0x1F.
    #[test]
    fn layout() {
        assert_eq!(word_len(320), 156);
        assert_eq!(word_len(518), 255);
        assert_eq!((index(0, 0), index(0, 23), index(1, 0), index(1, 23)), (0x08, 0x1F, 0x20, 0x37));
        assert_eq!((index(0, 24), index(1, 24), index(0, 25), index(1, 254)), (0x38, 0x39, 0x3A, 517));
    }
}
