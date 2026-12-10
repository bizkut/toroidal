# umbe

**D-STAR voice frames to speech for microcontrollers: mbelib's decoder in single precision, in 2 KB of RAM.**

umbe turns D-STAR's 72-bit voice frames into speech: 160 samples (20 ms at 8000 samples/s) a frame. It takes each
frame as [udstar](../udstar/README.md) gives it (`udstar::Event::Voice`) and reports what the frame was: speech, a
repeat after errors, a mute, a tone. It is `no_std`, allocates nothing, and computes in `f32` only (the radio's FPU
has no doubles).

It is a port of [mbelib](https://github.com/szechyjs/mbelib) 1.3's AMBE 3600x2400 decoder, fed as
[DSD](https://github.com/szechyjs/dsd)'s D-STAR receiver feeds it, and does what mbelib does, frame for frame.
Three things to know first:

- **The bit layout and the tables are mbelib's reverse-engineered ones.** D-STAR's vocoder is DVSI's AMBE, and it
  has no public specification.
- **The sound is mbelib's**, which is known to be well below a DVSI chip's on D-STAR. Nothing here improves on it.
- **It has not run on the radio.** It is built into the firmware (a D-STAR transmission's voice is recorded and
  played after it ends: `ferrite_core::dstar`), but its time and its sound there are not measured.

Part of [udigimodes](../../README.md), digital-mode libraries for microcontrollers. Written for
[Toroidal](../../README.md), free firmware for the Radtel RT-950 Pro handheld built from Ferrite.

Status: **prototype, 0.1**. Checked against mbelib itself on 35,711 frames; in the firmware, untried on a radio.

## At a glance

| | umbe `Decoder` |
| --- | --- |
| RAM | **2,072 B**, all of it in the `Decoder` |
| Stack (Cortex-M4F) | about 2.4 KB in `decode_f32`, 3.0 KB in `decode` (its `f32` frame) |
| Flash (Cortex-M4F, size-optimised, without LTO) | about 12 KB of code (the Golay decoder is worked out in it, no syndrome table); 11.5 KB of tables, all but 392 B of them read once a frame (`tables::per_frame`: mbelib's codebooks 5.2 KB, PRBA24 stored as i8 sixteenths, DCT cosines 3.2 KB, the rest 2.6 KB) and the window's ramps per sample (`tables::per_sample`) |
| Output | 160 samples a frame at 8000 samples/s, `f32` as mbelib computes them or `i16` with mbelib's gain |
| Arithmetic | `f32` only; square roots by the FPU's `vsqrt` |
| Worst frame | 35,112 oscillator steps (one multiply-subtract each, two below 380 Hz) and 17,658 random numbers (all 56 harmonics unvoiced in both frames) |
| CPU, Cortex-M4 (emulated, instructions a frame, the firmware's opt-level z with LTO) | worst case 378,000 (D-STAR's silence frame, all unvoiced) to 398,000 (all-unvoiced frames at the pitch with the most harmonics above 2700 Hz); the recording: median 235,000, mean 241,000, 90 % under 384,000, at most 401,000. With the firmware's other code-generation flags (no machine outliner) 10 % fewer. At 120 MHz and about 1.5 cycles an instruction: 3 ms for the recording's mean frame, 5 ms for the worst, of the 20 ms a frame lasts |
| CPU, PC (Apple M-series, a busy machine) | 24 to 32 µs a frame of the recording, 41 to 44 µs a worst-case frame (opt-level 3); 30 and 48 to 55 µs at opt-level z |
| CPU, radio | not measured |

## Against mbelib

An oracle outside the tree runs mbelib 1.3's own C (`mbe_processAmbe3600x2400Framef`, uvquality 3) on the same
frames, with `rand()` replaced by umbe's generator so that the random phases are the same, and dumps every frame:
the parameter bits, the error counts, mbelib's error string, the model, the output. On every frame of every corpus
the parameter bits, both error counts, the error string, the fundamental (to the bit), the number of harmonics and
the voicing are mbelib's; the magnitudes are within 1.0 × 10⁻⁶ of mbelib's (relative to the frame's largest).

The output differs a little, for one reason: mbelib computes each cosine as `cosf(w × n + φ)` in `float`, with φ
growing by up to 2800 radians a frame for as long as the transmission lasts, so the sum loses the fraction (by
10⁵ radians a step of the float is 0.01 radians). umbe carries the same φ from frame to frame but starts each
cosine's oscillator at its exact phase. The second oracle is mbelib with only those sums done in `double`: against
it umbe is within one unit everywhere, and the rest is `f32` and the oscillators' drift over a frame (below 2 × 10⁻⁵
of a harmonic's amplitude up to 3.7 kHz, 6 × 10⁻⁵ above).

| Corpus | Frames | Against mbelib: SDR, worst, RMS | Against mbelib with exact phases: SDR (`f32`), worst |
| --- | --- | --- | --- |
| The recording ([sigidwiki](https://www.sigidwiki.com/wiki/D-STAR), via udstar) | 444 | 66.0 dB, 84, 5.8 | 98.0 dB (110.2 dB), 1 |
| A DVSI AMBE-3000R's frames of clean speech, 87 files | 30,935 | 58.6 dB, 210, 3.6 | 93.9 dB (111.1 dB), 1 |
| Random bits | 3,000 | 75.5 dB, 22, 0.4 | 94.5 dB (111.8 dB), 1 |
| The recording three times, up to 8 bits wrong a frame | 1,332 | 54.9 dB, 593, 20.8 | 98.2 dB (110.2 dB), 1 |

SDR: signal to difference, of the `i16` output. Worst and RMS: the `i16` difference in units; mbelib truncates, so
a hair's difference can be one unit. Against mbelib as it is the difference grows with the length of the stream:
75 dB in the recording's first 1.5 s, 61 dB in its last (66 dB in all), 52 dB 22 to 27 s into the last corpus.

Decoded through mbelib's output gain (×7, clipped at ±32760) the recording is at -9.0 dBFS RMS in both, with 3.7 %
of its samples clipped: the radio will want `decode_f32` and its own gain.

The AMBE-3000R's frames settled the bit order: with bit k of a frame as bit k % 8 of byte k / 8 (as udstar gives
them, and as D-STAR sends a byte, lowest bit first) and DSD's interleave, all 30,935 decode with no bit corrected;
with the bytes' bits the other way round, the frame reversed or inverted (and their combinations) they average 1.5 to
3 corrections a frame, the level of random bits. The recording's frames agree (one frame of 444 needs a correction).

### Where it differs from mbelib

- The synthesis cosines, as above: oscillators started at exact phases, in place of `cosf` of a float sum. Where
  the window is zero (56 samples of this frame's half, 55 of the last's) nothing is computed at all; the random
  numbers mbelib draws there are, so the sequence is mbelib's. Each harmonic's gain is folded into its oscillators,
  and the three random levels of a sample are summed in integers (half each, so the sum fits 32 bits) before being
  scaled once: the same numbers, rounded a little differently (2⁻³⁰).
- `exp`, `pow(x, ¼)` and the enhancement's cosines are `f32` here and partly `double` in mbelib: a unit or two in
  the last place of a magnitude, never in the parameters. Values that depend only on a small index (the fundamental,
  the DCT cosines, ½ log2 L) are tables of exactly what mbelib computes; `gamma - ½ log2 L - mean` is summed in
  `f32` with its rounding errors kept, which gives mbelib's `double` result.
- `rand()` is umbe's own generator (Marsaglia's xorshift, 31 bits), so a stock mbelib build, with the C library's
  `rand()`, makes different noise in unvoiced harmonics.
- uvquality is 3, fixed. That is mbelib's default; DSD's own default is in DSD files outside what was ported and was
  not checked.
- mbelib prints tone frames to stderr; umbe reports them. For a tone with an invalid index mbelib also writes a
  silence model that its caller then resets; umbe skips the write.
- mbelib reads one past the end of the last frame's log magnitudes when that frame had 56 harmonics; the value it
  finds there is always 0, and umbe uses 0.
- No frame was found where the parameters, the counts or the kind of frame differ.

## Using it

```rust
use umbe::{Decoder, Kind};

let mut dec = Decoder::new(); // const: can be a static
let mut speech = [0f32; 160];
// for each udstar::Event::Voice(frame), every 20 ms:
let report = dec.decode_f32(frame, &mut speech); // or dec.decode(frame, &mut [0i16; 160]) with mbelib's ×7
match report.kind {
    Kind::Voice => {}
    Kind::Repeat(n) => { /* more than 3 bits corrected: the last good frame again (n = 1 to 3) */ }
    Kind::Mute => { /* a fourth repeat: silence */ }
    Kind::Tone { index, volume } | Kind::Silence { index, volume } => { /* silence, as mbelib */ }
}
// report.errors: bits corrected (0 to 6); report displays as mbelib's error string ("==R")
```

`Decoder::harmonics` gives the model of the frame just decoded: the fundamental and each harmonic's magnitude and
voicing. `Decoder::reset` starts the model over, as a mute does. mbelib does not reset between transmissions, and
neither does umbe unless asked.

## How it works

1. **Frame** ([`frame`](src/frame.rs)): DSD's de-interleave puts the 72 bits into four words; the first is a
   Golay(24,12) codeword, whose 12 data bits seed the scrambler over the second, a Golay(23,12) codeword; the
   other 25 bits are unprotected. mbelib corrects only data bits and counts those; errors in parity bits are neither
   corrected nor counted. Out come 49 parameter bits (bit 24 is the second word's overall parity, unread).
2. **Parameters** ([`params`](src/params.rs)): the fundamental and the number of harmonics (9 to 56) from 7 bits;
   voicing in eight bands; the gain, predicted from the last frame's; a PRBA vector and four blocks of higher-order
   coefficients, inverse DCTs, then each harmonic's log magnitude predicted from the last frame's, resampled to this
   frame's harmonics. Then mbelib's spectral enhancement. More than 3 bits corrected repeats the last good frame;
   the fourth repeat in a row mutes and starts over, and so does a tone frame.
3. **Speech** ([`synth`](src/synth.rs)): each harmonic voiced in both frames is the last frame's cosine windowed
   out plus this frame's windowed in, its phase carried from frame to frame; an unvoiced one is three cosines a
   third of a harmonic apart at random phases, with random noise added above 2700 Hz.

Each cosine is an oscillator: its first sample's phase is reduced from radians exactly (Payne and Hanek, the 64 bits
of 1/2π the exponent needs) and the recurrence y(n + 1) = 2 cos(w) y(n) - y(n - 1) runs it, two samples at a time
so its two registers take turns: one multiply-subtract a sample. Below 380 Hz, where 2 cos(w) rounded to a float
moves the frequency too much, Reinsch's form (d ← d - 4 sin²(w/2) y, y ← y + d) takes two operations instead.
A harmonic's amplitude is folded into its oscillators; each side of the window runs over its own non-zero samples,
the flat part without a multiply; the random levels of a band are drawn first, in mbelib's order, into a buffer
for each side. A frame with every harmonic voiced in both frames takes 11,704 oscillator steps, one with all 56
unvoiced in both 35,112 (mbelib: 53,760 `cosf` calls) and up to 17,658 random numbers: about 140,000 instructions
for the oscillators, 90,000 for the random numbers, the rest setting the oscillators up and decoding.

## Testing

```sh
cargo test -p umbe   # tables, maths, Golay, 55 frames against mbelib's own output, fuzzing
# against mbelib on the recording and the AMBE-3000R's frames: oracle dumps under the test data's dstar/umbe/
TESTDATA=/path/to/testdata cargo test -p umbe --test oracle -- --nocapture
```

In the tree: [`tests/vectors.rs`](tests/vectors.rs) has 55 frames made here (D-STAR's silence frame, frames coded
from random parameter bits, the same with bits wrong up to a repeat and a mute, a tone, random bits) with mbelib's
parameter bits, counts, error string, model and a window of its output for each, from a fresh decoder. The fuzz
tests: 200,000 frames of random and damaged bits never give a NaN; after up to 60 frames of garbage, a good frame's
report, fundamental and voicing are a fresh decoder's at once, and its magnitudes within 10⁻³ after 24 frames (the
gain's prediction halves what garbage left each frame, the log magnitudes' keeps 0.65 of it; measured: 8 × 10⁻⁵).

Outside the tree, [`tests/oracle.rs`](tests/oracle.rs) reads dumps the oracle wrote (skipped without them):
`dstar/umbe/` (mbelib as it is) and `dstar/umbe/exact/` (with exact phases), each with `sigid_sound.mbelib`, the
`golden/` folder, `random.mbelib` and `errors.mbelib`. The oracle is a C program that compiles mbelib's
`ambe3600x2400.c`, `mbelib.c` and `ecc.c` unchanged (with `-Drand=oracle_rand -ffp-contract=off`) and DSD's
`dstar_const.h`; the tables in [`tables/per_frame.rs`](src/tables/per_frame.rs) were printed by a second one from
mbelib's headers and expressions, and the tests check the computed ones against f64.

## Licence

[PolyForm Noncommercial 1.0.0](../../LICENSE.md) for this crate, except what is ported: mbelib's decoder and tables,
Copyright (C) 2010 mbelib Author, under the ISC licence in [LICENSE-mbelib.txt](LICENSE-mbelib.txt), and DSD's
D-STAR de-interleave, Copyright (C) 2010 DSD Author, under the ISC licence in [LICENSE-dsd.txt](LICENSE-dsd.txt).
Each ported file says which it holds.
