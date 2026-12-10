# Changelog

## 0.1.0 (unreleased)

First prototype.

- `Receiver`: discriminator audio (19200 to 48000 samples/s) or bits to a transmission's header, message, data and
  voice frames, either polarity; integer only, 228 B.
- `header`: the radio header's scrambler, interleave, rate 1/2 code with a Viterbi decoder, and CRC, both ways.
- `slow`: data frames to the 20-character message, the header sent again and data bytes; and their blocks for
  sending.
- `encode`: a transmission's bits.
- Decodes both transmissions of the Signal Identification Wiki's D-STAR recording with no header bit wrong.
- `examples/bench.rs`: a transmission as GMSK-shaped audio for an FM generator, and a recording checked against it.
