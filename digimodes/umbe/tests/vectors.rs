//! Vectors from mbelib itself, in the tree: frames made here (not recordings), each run through mbelib 1.3's
//! `mbe_processAmbe3600x2400Framef` by the oracle harness (rand replaced by umbe's generator, uvquality 3), from a
//! fresh decoder, in this order. For each frame: the parameter bits, the error counts, mbelib's error string, the
//! fundamental (to the bit), the number of harmonics and their voicing, the sum of the magnitudes, and the i16
//! output's RMS and eight of its samples.
//!
//! The frames: D-STAR's silence frame; frames coded here (Golay, scrambler, DSD's interleave) from random parameter
//! bits; those with one to three data bits wrong in a Golay word (corrected), two in each (a repeat), three in each
//! five times running (repeats, then a mute); a tone frame and a tone frame with an invalid index; random bits.

use ferrite_fuzzkit::{scale, Rng};
use umbe::{Decoder, Kind};

struct V {
    frame: [u8; 9],
    bits: u64,
    c0: u8,
    errors: u8,
    err: &'static str,
    w0: u32,
    l: usize,
    voiced: u64,
    ml_sum: u32,
    rms: f32,
    /// the i16 output at samples 10, 30, ..., 150
    window: [i16; 8],
}

#[test]
fn mbelib_vectors() {
    let mut dec = Decoder::new();
    let (mut f, mut s) = ([0f32; 160], [0i16; 160]);
    for (i, v) in VECTORS.iter().enumerate() {
        let r = dec.decode_f32(&v.frame, &mut f);
        umbe::to_i16(&f, &mut s);
        assert_eq!((r.bits, r.c0_errors, r.errors), (v.bits, v.c0, v.errors), "frame {i}");
        assert_eq!(r.to_string(), v.err, "frame {i}");
        let h = dec.harmonics();
        assert_eq!((h.w0.to_bits(), h.magnitude.len()), (v.w0, v.l), "frame {i}");
        let voiced = h.voiced.iter().enumerate().fold(0u64, |m, (l, &b)| m | (b as u64) << l);
        assert_eq!(voiced, v.voiced, "frame {i}");
        let sum: f32 = h.magnitude.iter().sum();
        let want = f32::from_bits(v.ml_sum);
        assert!((sum - want).abs() <= 2e-6 * want.abs(), "frame {i}: magnitudes {sum} mbelib {want}");
        // mbelib's float phases lose a little as they grow; over these 55 frames its output is within a unit of ours
        let rms = (s.iter().map(|&x| (x as f32).powi(2)).sum::<f32>() / 160.0).sqrt();
        assert!((rms - v.rms).abs() <= 0.5 + 1e-3 * v.rms, "frame {i}: RMS {rms} mbelib {}", v.rms);
        for (k, &w) in v.window.iter().enumerate() {
            assert!((s[10 + 20 * k] - w).abs() <= 2, "frame {i} sample {}: {} mbelib {w}", 10 + 20 * k, s[10 + 20 * k]);
        }
    }
}

#[test]
fn kinds() {
    let mut dec = Decoder::new();
    let mut out = [0i16; 160];
    let kinds: Vec<Kind> = VECTORS.iter().map(|v| dec.decode(&v.frame, &mut out).kind).collect();
    assert_eq!(kinds[22], Kind::Repeat(1));
    assert_eq!(&kinds[24..29], &[Kind::Repeat(1), Kind::Repeat(2), Kind::Repeat(3), Kind::Mute, Kind::Repeat(1)]);
    assert_eq!(kinds[35], Kind::Tone { index: 32, volume: 200 });
    assert_eq!(kinds[36], Kind::Silence { index: 2, volume: 100 });
    // tones and mutes are silent, and start the model over
    dec.reset();
    for (i, v) in VECTORS.iter().enumerate().take(37) {
        let r = dec.decode(&v.frame, &mut out);
        if matches!(r.kind, Kind::Mute | Kind::Tone { .. } | Kind::Silence { .. }) {
            assert!(out.iter().all(|&x| x == 0), "frame {i}");
            assert_eq!(dec.harmonics().magnitude.len(), 30);
        }
    }
}

#[test]
fn output_gain_and_clipping() {
    // mbe_floattoshort: ×7, ±32760, toward zero
    let mut x = [0f32; 160];
    x[..6].copy_from_slice(&[1.0, -1.0, 0.99, 5000.0, -5000.0, f32::NAN]);
    let mut s = [1i16; 160];
    umbe::to_i16(&x, &mut s);
    assert_eq!(&s[..7], &[7, -7, 6, 32760, -32760, 0, 0]);
}

/// Any 9 bytes in any order: no panic, every sample finite (and the i16 output, clipped, in range by its type).
#[test]
fn fuzz_finite() {
    let mut r = Rng::new(950);
    let mut dec = Decoder::new();
    let mut f = [0f32; 160];
    let mut peak = 0f32;
    for i in 0..200_000 * scale() {
        let frame: [u8; 9] = match r.below(3) {
            0 => core::array::from_fn(|_| r.byte()),
            1 => flipped(&VECTORS[r.below(VECTORS.len())].frame, &mut r, 12),
            _ => VECTORS[r.below(VECTORS.len())].frame,
        };
        dec.decode_f32(&frame, &mut f);
        assert!(f.iter().all(|x| x.is_finite()), "frame {i}: {frame:02x?}");
        peak = f.iter().fold(peak, |p, x| p.max(x.abs()));
    }
    println!("peak {peak} (i16 output {})", peak * 7.0);
}

fn flipped(frame: &[u8; 9], r: &mut Rng, max: usize) -> [u8; 9] {
    let mut f = *frame;
    for _ in 0..r.range(1, max) {
        let b = r.below(72);
        f[b / 8] ^= 1 << (b % 8);
    }
    f
}

/// Good frames after garbage. The fundamental, harmonics, voicing and the report are a fresh decoder's from the first
/// good frame: they come from that frame's bits alone. The magnitudes are predicted from the last frame's (the gain
/// carries half its value on, the log magnitudes 0.65 of theirs, less their mean), so what garbage left fades by at
/// least 0.65 a frame: log2 magnitudes stay within ±13 (as mbelib's on random bits do), so a difference of 26 in
/// log2 is 6 × 10⁻⁴ (relative) after 24 frames. The output is not compared sample for sample: the phases carried
/// from frame to frame never forget, and the random sequence has moved on.
#[test]
fn fuzz_recovers() {
    const FRAMES: usize = 24;
    let good: Vec<[u8; 9]> = VECTORS.iter().filter(|v| v.err.is_empty()).map(|v| v.frame).collect();
    let mut r = Rng::new(73);
    let (mut f, mut g) = ([0f32; 160], [0f32; 160]);
    let mut worst = 0f32;
    for case in 0..300 * scale() {
        let mut dec = Decoder::new();
        for _ in 0..r.range(1, 60) {
            let frame: [u8; 9] = match r.below(3) {
                0 => core::array::from_fn(|_| r.byte()),
                1 => flipped(&VECTORS[r.below(VECTORS.len())].frame, &mut r, 12),
                _ => VECTORS[r.below(VECTORS.len())].frame,
            };
            dec.decode_f32(&frame, &mut f);
        }
        let mut fresh = Decoder::new();
        let start = r.below(good.len());
        for k in 0..FRAMES + 8 {
            let frame = &good[(start + k) % good.len()];
            let (a, b) = (dec.decode_f32(frame, &mut f), fresh.decode_f32(frame, &mut g));
            assert_eq!(a, b, "case {case} frame {k}");
            let (ha, hb) = (dec.harmonics(), fresh.harmonics());
            assert_eq!((ha.w0, ha.voiced), (hb.w0, hb.voiced), "case {case} frame {k}");
            let top = hb.magnitude.iter().fold(0f32, |m, &x| m.max(x));
            let d = ha.magnitude.iter().zip(hb.magnitude).fold(0f32, |m, (&x, &y)| m.max((x - y).abs())) / top;
            if k >= FRAMES {
                worst = worst.max(d);
                assert!(d < 1e-3, "case {case} frame {k}: magnitudes off by {d}");
            }
        }
    }
    println!("after {FRAMES} good frames, magnitudes within {worst:e} of a fresh decoder's");
}

static VECTORS: &[V] = &[
    // 0: silence frame
    V { frame: [0x9e, 0x8d, 0x32, 0x88, 0x26, 0x1a, 0x3f, 0x61, 0xe8], bits: 0x0a02f72552a1f, c0: 0, errors: 0, err: "", w0: 0x3d4d8ea9, l: 56, voiced: 0x0, ml_sum: 0x4124586e, rms: 21.00, window: [0, 0, 0, 12, 27, 9, 37, 8] },
    // 1: silence frame
    V { frame: [0x9e, 0x8d, 0x32, 0x88, 0x26, 0x1a, 0x3f, 0x61, 0xe8], bits: 0x0a02f72552a1f, c0: 0, errors: 0, err: "", w0: 0x3d4d8ea9, l: 56, voiced: 0x0, ml_sum: 0x4149fecb, rms: 30.80, window: [22, 4, 37, 32, 24, 18, -11, 24] },
    // 2: silence frame
    V { frame: [0x9e, 0x8d, 0x32, 0x88, 0x26, 0x1a, 0x3f, 0x61, 0xe8], bits: 0x0a02f72552a1f, c0: 0, errors: 0, err: "", w0: 0x3d4d8ea9, l: 56, voiced: 0x0, ml_sum: 0x41610dd2, rms: 36.18, window: [27, -6, 43, 43, 47, 36, 20, 45] },
    // 3: voice
    V { frame: [0x62, 0xd4, 0xc8, 0xb5, 0xf2, 0x92, 0xf2, 0x16, 0x3d], bits: 0x146c1c96c3b12, c0: 0, errors: 0, err: "", w0: 0x3e3a0f83, l: 16, voiced: 0xf0ff, ml_sum: 0x4189822a, rms: 35.30, window: [45, -23, 62, 43, -10, 6, 14, -7] },
    // 4: voice
    V { frame: [0x5f, 0x37, 0x87, 0x89, 0x25, 0xe4, 0x61, 0x71, 0xbb], bits: 0x1497cfe02b892, c0: 0, errors: 0, err: "", w0: 0x3e3a0f83, l: 16, voiced: 0xf0f, ml_sum: 0x41b118f1, rms: 53.11, window: [11, 14, 11, -1, 87, 63, -56, 41] },
    // 5: voice
    V { frame: [0x0f, 0x61, 0x06, 0x73, 0xe2, 0x7a, 0xa1, 0xac, 0x64], bits: 0x08825573d6da2, c0: 0, errors: 0, err: "", w0: 0x3e42805a, l: 15, voiced: 0x0, ml_sum: 0x41edbf51, rms: 120.43, window: [59, 78, 36, 58, 127, 150, -20, -4] },
    // 6: voice
    V { frame: [0x1b, 0xc5, 0x57, 0x32, 0xac, 0x73, 0x1d, 0x4f, 0x80], bits: 0x0398b529064e2, c0: 0, errors: 0, err: "", w0: 0x3e42805a, l: 15, voiced: 0xff0, ml_sum: 0x4361f2b3, rms: 823.01, window: [92, -86, -58, 278, -233, -329, -1447, -1391] },
    // 7: voice
    V { frame: [0x5a, 0x87, 0x85, 0xc3, 0x53, 0x6a, 0x48, 0xdc, 0xee], bits: 0x0cd1b0b868cb2, c0: 0, errors: 0, err: "", w0: 0x3e375445, l: 16, voiced: 0x1f00, ml_sum: 0x42c61a20, rms: 815.57, window: [-657, 966, 418, 2180, -60, -144, 107, 265] },
    // 8: voice
    V { frame: [0x62, 0x70, 0x9a, 0x91, 0x7c, 0xfc, 0x11, 0x7b, 0xd7], bits: 0x1cc5cdd7364d2, c0: 0, errors: 0, err: "", w0: 0x3e3a0f83, l: 16, voiced: 0xf, ml_sum: 0x440830b4, rms: 1052.38, window: [387, 1012, 359, -117, 1437, 919, 1965, 464] },
    // 9: voice
    V { frame: [0x32, 0x17, 0x1a, 0x64, 0xab, 0xf0, 0x04, 0xe2, 0x9c], bits: 0x02a4cd10d30c2, c0: 0, errors: 0, err: "", w0: 0x3e48571c, l: 15, voiced: 0x700f, ml_sum: 0x441bc299, rms: 1620.24, window: [-1520, 610, 879, 2726, 1234, -2461, -566, 1715] },
    // 10: voice
    V { frame: [0x40, 0x39, 0xfb, 0x63, 0x69, 0x73, 0x34, 0x2a, 0x1a], bits: 0x039d55c25c4ec, c0: 0, errors: 0, err: "", w0: 0x3e5aee08, l: 13, voiced: 0x7ff, ml_sum: 0x44732cd5, rms: 2034.90, window: [1601, -1425, -532, 1588, 1429, -3483, 2168, 233] },
    // 11: voice
    V { frame: [0x6d, 0x2c, 0x56, 0x9b, 0x83, 0x89, 0xbf, 0x78, 0x0c], bits: 0x070a6b770c734, c0: 0, errors: 0, err: "", w0: 0x3e684582, l: 12, voiced: 0x38, ml_sum: 0x42ba2627, rms: 1701.90, window: [-2431, 4065, -1678, -5, 1049, 175, -772, 416] },
    // 12: voice
    V { frame: [0x78, 0xbd, 0xf1, 0x00, 0x9f, 0x94, 0xfd, 0x20, 0xe9], bits: 0x1a5ce8e5d394c, c0: 0, errors: 0, err: "", w0: 0x3e5e310f, l: 13, voiced: 0x3ff, ml_sum: 0x43891849, rms: 429.67, window: [655, -190, -7, -103, -23, 340, -449, 258] },
    // 13: voice
    V { frame: [0x31, 0x4d, 0xf4, 0x8e, 0x29, 0xca, 0x8e, 0x25, 0x18], bits: 0x02a87e880637c, c0: 0, errors: 0, err: "", w0: 0x3e4e5abd, l: 14, voiced: 0x3878, ml_sum: 0x43fa587b, rms: 966.48, window: [68, -601, 619, 547, -769, 834, 829, -1039] },
    // 14: voice
    V { frame: [0x68, 0x58, 0x72, 0x87, 0x0e, 0x49, 0x75, 0x48, 0xc0], bits: 0x0bac8128ff47c, c0: 0, errors: 0, err: "", w0: 0x3e4e5abd, l: 14, voiced: 0x387f, ml_sum: 0x43a54ac8, rms: 1052.99, window: [1549, -400, -1616, 32, 277, 1180, 163, -149] },
    // 15: voice
    V { frame: [0x1a, 0x97, 0x52, 0x0b, 0x42, 0x8d, 0x64, 0x30, 0x33], bits: 0x170d4b2dc0822, c0: 0, errors: 0, err: "", w0: 0x3e3fa563, l: 15, voiced: 0xff, ml_sum: 0x41ecaf81, rms: 477.24, window: [1228, 228, -1024, 305, -35, -14, -18, 36] },
    // 16: voice
    V { frame: [0x34, 0x3d, 0xb0, 0xa3, 0x76, 0x36, 0xdb, 0x3a, 0xe2], bits: 0x0c47f4cbfffbc, c0: 0, errors: 0, err: "", w0: 0x3e4e5abd, l: 14, voiced: 0x7, ml_sum: 0x42eb749a, rms: 242.07, window: [47, 7, 28, 15, -261, 627, 37, -624] },
    // 17: voice
    V { frame: [0x0d, 0x4b, 0x36, 0xc2, 0x1e, 0x31, 0xa6, 0xd9, 0x7c], bits: 0x0f420135aeffc, c0: 0, errors: 0, err: "", w0: 0x3e4e5abd, l: 14, voiced: 0x0, ml_sum: 0x4462f731, rms: 4586.30, window: [535, 41, -417, 1088, -2813, -10724, 6145, -7613] },
    // 18: voice
    V { frame: [0x15, 0x4c, 0x7b, 0x8c, 0x22, 0x13, 0xa5, 0x7b, 0xb0], bits: 0x073ad70eddd1c, c0: 0, errors: 0, err: "", w0: 0x3e548c93, l: 14, voiced: 0x3ff8, ml_sum: 0x4382741c, rms: 4815.39, window: [2562, -13271, 14823, 2585, 2962, 3854, -1728, -399] },
    // 19: voice, one C0 bit wrong
    V { frame: [0x7f, 0x82, 0x8b, 0x44, 0x35, 0x86, 0x6b, 0x5b, 0xc1], bits: 0x1c72bda38a202, c0: 1, errors: 1, err: "=", w0: 0x3e456634, l: 15, voiced: 0x7f00, ml_sum: 0x41df929d, rms: 1127.03, window: [2366, 43, -3358, 1010, -1028, 6, 160, 29] },
    // 20: voice, two C1 bits wrong
    V { frame: [0x3a, 0xc6, 0xcb, 0x51, 0xd2, 0xc0, 0xac, 0xff, 0x9e], bits: 0x06d9e9b136502, c0: 0, errors: 2, err: "==", w0: 0x3e48571c, l: 15, voiced: 0xff0, ml_sum: 0x41b9787c, rms: 85.47, window: [62, -63, 24, 66, -40, 88, 100, -152] },
    // 21: voice, three C0 bits wrong
    V { frame: [0x3f, 0x0a, 0x51, 0x8a, 0x03, 0xec, 0xb0, 0xf4, 0x3c], bits: 0x049a4a35791a2, c0: 3, errors: 3, err: "===", w0: 0x3e42805a, l: 15, voiced: 0xff0, ml_sum: 0x422e9474, rms: 105.23, window: [64, -83, 4, -56, 14, 171, 203, 100] },
    // 22: voice, two bits wrong in each Golay word: repeat
    V { frame: [0x75, 0x2c, 0xd1, 0x81, 0x97, 0xb2, 0x40, 0x5a, 0xfd], bits: 0x1c5a98db75cdc, c0: 2, errors: 4, err: "====R", w0: 0x3e42805a, l: 15, voiced: 0xff0, ml_sum: 0x422e9474, rms: 110.94, window: [-74, 153, 135, 146, 101, 135, -8, 206] },
    // 23: voice
    V { frame: [0x68, 0xef, 0x69, 0xbc, 0x90, 0x32, 0x6b, 0x72, 0x70], bits: 0x0c78726622a9c, c0: 0, errors: 0, err: "", w0: 0x3e548c93, l: 14, voiced: 0x3ff8, ml_sum: 0x4268c647, rms: 108.33, window: [-26, 130, 150, 39, -80, -55, 37, -165] },
    // 24: voice, three bits wrong in each Golay word
    V { frame: [0x20, 0xa2, 0x2c, 0x20, 0x14, 0xbd, 0x09, 0x1c, 0x3b], bits: 0x154128405480c, c0: 3, errors: 6, err: "======R", w0: 0x3e548c93, l: 14, voiced: 0x3ff8, ml_sum: 0x4268c647, rms: 117.90, window: [262, -121, -47, 253, -145, 105, 102, -84] },
    // 25: voice, three bits wrong in each Golay word
    V { frame: [0x88, 0x4e, 0xc7, 0x86, 0xe4, 0xf4, 0xfb, 0xbf, 0x5d], bits: 0x1cb86db7436a4, c0: 3, errors: 6, err: "======R", w0: 0x3e548c93, l: 14, voiced: 0x3ff8, ml_sum: 0x4268c647, rms: 120.36, window: [44, -90, 64, -51, 25, 2, -40, 60] },
    // 26: voice, three bits wrong in each Golay word
    V { frame: [0xd1, 0x9f, 0x4b, 0x76, 0x87, 0x49, 0xd2, 0xd4, 0x13], bits: 0x15bd010ee5264, c0: 3, errors: 6, err: "======R", w0: 0x3e548c93, l: 14, voiced: 0x3ff8, ml_sum: 0x4268c647, rms: 116.85, window: [-102, 108, -155, 47, 113, -170, 136, -83] },
    // 27: voice, three bits wrong in each Golay word
    V { frame: [0xf0, 0x95, 0x6e, 0xcd, 0xdb, 0x85, 0xe9, 0x57, 0x99], bits: 0x156cab0cc5198, c0: 3, errors: 6, err: "======RM", w0: 0x3dc00fbb, l: 30, voiced: 0x0, ml_sum: 0x00000000, rms: 0.00, window: [0, 0, 0, 0, 0, 0, 0, 0] },
    // 28: voice, three bits wrong in each Golay word
    V { frame: [0x04, 0xb3, 0xcd, 0x18, 0x9e, 0xa4, 0xcc, 0x4e, 0xf9], bits: 0x1a5eaac467588, c0: 3, errors: 6, err: "======R", w0: 0x3dc00fbb, l: 30, voiced: 0x0, ml_sum: 0x00000000, rms: 0.00, window: [0, 0, 0, 0, 0, 0, 0, 0] },
    // 29: voice
    V { frame: [0x4d, 0x13, 0x49, 0xc0, 0x95, 0x22, 0xe1, 0xae, 0x6a], bits: 0x085f5025bdd90, c0: 0, errors: 0, err: "", w0: 0x3e978e96, l: 9, voiced: 0x7f, ml_sum: 0x41a2f236, rms: 31.68, window: [0, 0, 0, -13, -54, 10, 83, 39] },
    // 30: voice
    V { frame: [0x6d, 0x42, 0x8b, 0x52, 0x03, 0xe1, 0x3a, 0x54, 0x29], bits: 0x159229aeceaa0, c0: 0, errors: 0, err: "", w0: 0x3e99d0a4, l: 9, voiced: 0x60, ml_sum: 0x4189f4d5, rms: 56.89, window: [70, 64, 37, 28, -20, -133, 130, 19] },
    // 31: voice
    V { frame: [0x28, 0xe7, 0x1b, 0x2c, 0x5f, 0x24, 0xe3, 0x6c, 0xe0], bits: 0x0870c36706fc0, c0: 0, errors: 0, err: "", w0: 0x3ea0cb02, l: 9, voiced: 0x1e0, ml_sum: 0x438c1b7b, rms: 881.72, window: [19, 182, -3, 465, 545, -887, 1409, 723] },
    // 32: voice
    V { frame: [0x75, 0xe6, 0x95, 0x02, 0xb6, 0xab, 0x6c, 0xdf, 0x3b], bits: 0x17533cce8aca0, c0: 0, errors: 0, err: "", w0: 0x3e99d0a4, l: 9, voiced: 0x60, ml_sum: 0x42c8f933, rms: 904.04, window: [-140, -2057, 168, 10, -465, -598, -40, 397] },
    // 33: voice
    V { frame: [0x54, 0xf6, 0x5c, 0xf1, 0x87, 0xf7, 0x5b, 0x2f, 0x3f], bits: 0x118f78513fe90, c0: 0, errors: 0, err: "", w0: 0x3e955503, l: 9, voiced: 0x1f, ml_sum: 0x442b2e7e, rms: 1929.65, window: [-174, -590, -789, 604, 2340, 4162, 3889, 2890] },
    // 34: voice
    V { frame: [0x55, 0xf6, 0x05, 0x12, 0x45, 0x1c, 0x3a, 0x69, 0x8f], bits: 0x1017e057ea620, c0: 0, errors: 0, err: "", w0: 0x3e99d0a4, l: 9, voiced: 0x63, ml_sum: 0x42c3b324, rms: 2003.46, window: [1662, 421, -828, -1555, -1319, -576, -628, -600] },
    // 35: tone 32 (1 kHz)
    V { frame: [0xf3, 0xce, 0x3c, 0xd2, 0x87, 0x38, 0x01, 0x44, 0x08], bits: 0x00000000130bf, c0: 0, errors: 0, err: "T", w0: 0x3dc00fbb, l: 30, voiced: 0x0, ml_sum: 0x00000000, rms: 0.00, window: [0, 0, 0, 0, 0, 0, 0, 0] },
    // 36: tone frame, index 2: mbelib's silence
    V { frame: [0xe2, 0x8a, 0x20, 0x92, 0x46, 0x05, 0xe0, 0x08, 0x18], bits: 0x010000000653f, c0: 0, errors: 0, err: "T", w0: 0x3dc00fbb, l: 30, voiced: 0x0, ml_sum: 0x00000000, rms: 0.00, window: [0, 0, 0, 0, 0, 0, 0, 0] },
    // 37: voice
    V { frame: [0x60, 0xd1, 0xc8, 0x23, 0x46, 0xb5, 0xd2, 0x8f, 0x2e], bits: 0x010d089445fa0, c0: 0, errors: 0, err: "", w0: 0x3e9c1b50, l: 9, voiced: 0x1f, ml_sum: 0x41baa53b, rms: 43.05, window: [0, 0, 0, 0, -17, -54, -76, -71] },
    // 38: voice
    V { frame: [0x58, 0x14, 0x49, 0x65, 0x58, 0x97, 0xd1, 0xdf, 0xe2], bits: 0x0d7d9820f2d40, c0: 0, errors: 0, err: "", w0: 0x3ea0cb02, l: 9, voiced: 0x1ff, ml_sum: 0x4313b4d0, rms: 266.92, window: [-52, -19, 22, 129, 238, 312, 314, 316] },
    // 39: voice
    V { frame: [0x54, 0x31, 0x45, 0x10, 0x36, 0xa3, 0x27, 0x5b, 0xb8], bits: 0x075e9c4f2ae80, c0: 0, errors: 0, err: "", w0: 0x3ea0cb02, l: 9, voiced: 0x7f, ml_sum: 0x430d5c5c, rms: 392.59, window: [318, 320, 322, 292, 263, 216, 226, 237] },
    // 40: voice
    V { frame: [0x04, 0x54, 0x17, 0x2c, 0x0f, 0xa5, 0xeb, 0x2f, 0xaa], bits: 0x0137eb0b09fc0, c0: 0, errors: 0, err: "", w0: 0x3ea0cb02, l: 9, voiced: 0x1e3, ml_sum: 0x44a33b80, rms: 3369.31, window: [226, 219, 231, 1258, 1968, 2682, 3717, 2780] },
    // 41: random bits
    V { frame: [0xc1, 0x84, 0x3b, 0x94, 0x02, 0x08, 0x42, 0xa9, 0xe6], bits: 0x0831c110cce18, c0: 1, errors: 3, err: "===", w0: 0x3e86a567, l: 11, voiced: 0x7e0, ml_sum: 0x4287fff8, rms: 3319.35, window: [3376, 2432, 3760, 2309, 724, -594, -304, -414] },
    // 42: random bits
    V { frame: [0x8b, 0xce, 0x8c, 0x14, 0x82, 0x59, 0xfa, 0x7d, 0x41], bits: 0x1da060ab2c701, c0: 2, errors: 2, err: "==", w0: 0x3df5f329, l: 24, voiced: 0xf80000, ml_sum: 0x42763aeb, rms: 262.13, window: [-212, 714, -9, 50, 44, -50, 127, -252] },
    // 43: random bits
    V { frame: [0xbb, 0x28, 0x35, 0xf8, 0x8e, 0xe0, 0x19, 0xde, 0x8b], bits: 0x1491aa6134cdf, c0: 1, errors: 3, err: "===", w0: 0x3d4a8a25, l: 56, voiced: 0x7fff80000000, ml_sum: 0x443f46ca, rms: 1207.34, window: [86, -8, 158, -8, 1289, 497, -4231, -3076] },
    // 44: random bits
    V { frame: [0x92, 0x0d, 0x4f, 0xd0, 0xb8, 0xb7, 0x84, 0xf1, 0x2b], bits: 0x17595d03b01d7, c0: 1, errors: 2, err: "==", w0: 0x3d63fa48, l: 55, voiced: 0x3ffffffc000, ml_sum: 0x450a38a6, rms: 2252.59, window: [-257, -538, 936, -317, 255, 3343, 4983, 2099] },
    // 45: random bits
    V { frame: [0x00, 0x0f, 0x7f, 0x15, 0x42, 0xc3, 0x83, 0xa7, 0x99], bits: 0x11b8d90cbdb0c, c0: 1, errors: 3, err: "===", w0: 0x3e5e310f, l: 13, voiced: 0x1ff8, ml_sum: 0x43155a72, rms: 1975.70, window: [2160, 2940, 4744, 2286, -966, 277, 277, -173] },
    // 46: random bits
    V { frame: [0x3e, 0xd6, 0x95, 0x98, 0x80, 0x7e, 0xee, 0x10, 0x94], bits: 0x0696b2bd313d2, c0: 1, errors: 3, err: "===", w0: 0x3e3cd52c, l: 16, voiced: 0xf0f, ml_sum: 0x44503f2f, rms: 1343.58, window: [11, 362, 133, -17, -263, -1257, -1344, 686] },
    // 47: voice
    V { frame: [0x4d, 0xf7, 0x9b, 0x8a, 0x39, 0x33, 0xa4, 0xe9, 0x1c], bits: 0x035657fe875f0, c0: 0, errors: 0, err: "", w0: 0x3e9323d1, l: 10, voiced: 0xe3, ml_sum: 0x449ade6d, rms: 2745.74, window: [675, -2840, 3152, -1537, -807, 6680, 457, 4895] },
    // 48: voice
    V { frame: [0x11, 0x92, 0xb5, 0x19, 0x89, 0x6f, 0xeb, 0x74, 0x5e], bits: 0x0d95729f853c8, c0: 0, errors: 0, err: "", w0: 0x3e8ed9fd, l: 10, voiced: 0xe3, ml_sum: 0x44f21fb1, rms: 5534.63, window: [-3241, -4524, 1898, 2726, 1360, 9360, 847, -11456] },
    // 49: voice
    V { frame: [0x38, 0x62, 0x04, 0xde, 0x6f, 0x22, 0x52, 0x0f, 0x7b], bits: 0x1821166c52ef0, c0: 0, errors: 0, err: "", w0: 0x3e90fad8, l: 10, voiced: 0x300, ml_sum: 0x44832b28, rms: 6164.71, window: [15404, 719, 7031, 5641, -2379, 1884, 3514, 2886] },
    // 50: voice
    V { frame: [0x6c, 0x31, 0xa7, 0x85, 0x84, 0x9b, 0xfd, 0xa8, 0x7d], bits: 0x1b3679f062d18, c0: 0, errors: 0, err: "", w0: 0x3e84ab63, l: 11, voiced: 0x7c7, ml_sum: 0x43725250, rms: 3681.61, window: [-2976, 9179, -293, -4823, -2884, -51, 591, -1341] },
    // 51: voice
    V { frame: [0x09, 0x04, 0xe6, 0x52, 0x4f, 0xbc, 0x54, 0x9a, 0xd1], bits: 0x1e0889a0d14e8, c0: 0, errors: 0, err: "", w0: 0x3e88a6f3, l: 10, voiced: 0x1c, ml_sum: 0x43bed70a, rms: 866.95, window: [776, 148, -273, -108, 910, -1518, 1427, -1726] },
    // 52: voice
    V { frame: [0x55, 0x20, 0xe3, 0x48, 0x2c, 0xdc, 0xd5, 0xc6, 0xd1], bits: 0x1a9a8fc5b3148, c0: 0, errors: 0, err: "", w0: 0x3e8cc123, l: 10, voiced: 0xfc, ml_sum: 0x43a5749e, rms: 958.97, window: [-769, 2289, -859, 971, -784, 2089, -914, 978] },
    // 53: voice
    V { frame: [0x55, 0x26, 0x70, 0x10, 0x79, 0x1b, 0xa3, 0x8c, 0x42], bits: 0x094b1449d9748, c0: 0, errors: 0, err: "", w0: 0x3e8ed9fd, l: 10, voiced: 0x1c, ml_sum: 0x43cf757e, rms: 987.79, window: [-100, 282, -33, 1038, -381, -964, 2357, -1166] },
    // 54: voice
    V { frame: [0x59, 0x52, 0x4a, 0xaa, 0x94, 0x15, 0x73, 0x35, 0xf3], bits: 0x1d4dc32fc5a30, c0: 0, errors: 0, err: "", w0: 0x3e90fad8, l: 10, voiced: 0x1f, ml_sum: 0x428ef804, rms: 794.46, window: [1248, 476, -1431, -339, 39, -73, 161, 133] },
];
