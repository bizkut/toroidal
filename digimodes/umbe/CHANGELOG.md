# Changelog

## 0.1.0 (unreleased)

First prototype.

- `Decoder`: D-STAR's 72-bit voice frames (as udstar gives them) to 160 samples at 8000 samples/s, `f32` or `i16`;
  a port of mbelib 1.3's AMBE 3600x2400 decoder with DSD's de-interleave, uvquality 3; `f32` only, 2,072 B.
- `Report`: the 49 parameter bits, the bits corrected, and the frame's kind (voice, repeat, mute, tone), displayed
  as mbelib's error string.
- Against mbelib's own C on 35,711 frames (a recording, a DVSI AMBE-3000R's frames, random bits, bit errors): the
  same parameter bits, counts, error strings, fundamentals, harmonics and voicing on every frame; magnitudes within
  10⁻⁶; output within one unit of mbelib with its synthesis phases summed exactly (mbelib's float sum drifts with a
  stream's length: 52 to 75 dB).
- Synthesis cosines as oscillators started at exact phases and run by a second-order recurrence (one
  multiply-subtract a sample; Reinsch's form below 380 Hz), the random levels drawn per band into buffers: on an
  emulated Cortex-M4, 378,000 to 401,000 instructions for the worst frames and 241,000 for the recording's mean,
  where a table of cosines took 1,787,000 and 1,015,000.
- Tables split by how often they are read: `tables::per_frame` (slow flash will do) and `tables::per_sample` (the
  window's ramps, 392 B).
- `frame::distance`: how many bits a frame's two Golay words are from their codewords, parity bits counted (0 to
  6): tells noise (5 or 6, nearly always) from a frame received well, which mbelib's count of corrected data bits
  doesn't.
- Flash: no Golay syndrome table (4 KB) and PRBA24 as i8 sixteenths (4.5 KB saved), bit-identical values:
  `golay_fix` works the correction out from the generator columns (at most 299 subset tests a word; a whole
  frame decode with both words at that worst measured 26,405 instructions on an emulated Cortex-M4), checked
  against mbelib's table on all 2048 syndromes in the tests; every PRBA24 value is an exact sixteenth.
