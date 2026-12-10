# usonde

**Weather radiosondes for microcontrollers: Vaisala RS41 and Graw DFM from discriminator audio, in 1240 bytes of
RAM.**

usonde receives the sondes that weather services fly twice a day, from FM discriminator audio: who is up there
(the serial number), where (latitude, longitude, height), how it moves (speed, course, climb), when (GPS time),
and what it measures (temperature, humidity, and pressure on an RS41-SGP). One receiver listens for both types at
once, so a band scan learns which sonde is on a channel without being told. It is `no_std` and allocates
nothing; the slicers, framing, error correction and position maths use integers only, and the sensor formulas
use single-precision floats once a frame.

Part of [udigimodes](../../README.md), digital-mode libraries for microcontrollers. Written for
[Toroidal](../../README.md), free firmware for the Radtel RT-950 Pro handheld built from Ferrite.

Status: **prototype, 0.1**. Measured on eleven real recordings and synthetic signals. Not yet in Toroidal's
firmware, and **nothing here has run on a radio**.

## At a glance

| | usonde `Receiver` |
| --- | --- |
| Sondes | RS41 (-SG, -SGP, -SGE; -SGM: serial and frame only, its position is encrypted); DFM-06, -09, -09P, -17, -17P, PS-15 |
| RAM | **1240 B** (`size_of::<Receiver>()`, the same on the host and on thumbv7em; bound 2400 B checked at compile time) |
| Event | `Report`, 60 B, owned and `Copy` |
| Audio | 19200 to 48000 samples/s of discriminator audio (the firmware's decoders: 24000) |
| Polarity, offset | both polarities, automatically; a frequency offset of a third of the signal's swing arriving with each burst |
| RS41 error correction | Reed-Solomon, up to 12 wrong bytes in each of the frame's two words; block CRCs |
| DFM error correction | Hamming [8,4] per nibble: one wrong bit corrected, two detected |
| Positions | within 5 cm (horizontal) and 2 cm (height) of the textbook `f64` conversion, on every frame of the recordings |
| Flash | about 12.8 KB of code (thumbv7em, `opt-level = "z"`, LTO) and 1.1 KB of tables, of which 768 B (GF(256)) are `ufx25`'s, shared |
| CPU | about 153 instructions a sample on average, and 105,000 to 182,000 at the end of an RS41 frame (Unicorn count, not measured on a radio) |

## The real recordings

Each recording resampled to 24000 samples/s as it is, and again through a stand-in for the radio's audio path
(a 3.1 kHz four-pole low-pass and a 12-bit converter): `tests/recording.rs`. The numbers to meet were the study
prototype's (Python, `f64`, written from the same format notes).

| Recording | Sonde | Frames: usonde (as is / radio path) | Prototype | Notes |
| --- | --- | --- | --- | --- |
| rs1729/RS `20140717_402MHz.wav` | RS41-SG K1930308, 2014, 28 km, no preamble | 120 / 120 | 113 / 116 | |
| rs1729/RS `rs41pre_20150802.wav` | RS41-SG L1830070, 2015, 14 km | 60 / 60 | 60 / 60 | 2 / 13 bytes repaired |
| Signal Identification Wiki `RS41.zip` (I/Q) | RS41 U4345245, on the ground | 31 / 31 | 31 / 31 | |
| Signal Identification Wiki `RS41.mp3` | the same sonde | 8 / 8 | 8 / 8 | the first frame starts 20 ms into the file |
| Signal Identification Wiki `OIF411_ozonesonde.mp3` | RS41-SGP R3551568 + ozone, 518-byte frames | 110 / 110 | 110 / 110 | 130 / 221 bytes repaired (prototype 323 / 360) |
| bazjo/RS41_Decoding `RS41-SGM` sample | RS41-SGM N5140102 | 41 / 41 | 41 / 41 | position encrypted |
| radiosonde_auto_rx's `dfm09_96k_float.bin` (I/Q) | DFM-09 637797, Adelaide | 535 / 535 frames, 119 positions | 535, 119 | |
| Signal Identification Wiki `DFM09.wav` | DFM-09 523135, Vienna | 161 / 161 frames, 36 positions | 150 / 148 frames (141 / 139 whole), 34 / 35 positions | |
| Signal Identification Wiki `DFM-09_Audio.mp3` | DFM-09 18046900, 18 km | 89 frames (88 whole), 19 positions | the same | |
| Signal Identification Wiki `DFM17.zip` (I/Q) | DFM-17 23061974 (as decoded here) | 88 frames, 20 positions | the same | |
| Signal Identification Wiki `Dfm17sample.wav` | DFM-17 20001234, no fix | 500 frames (491 whole), 109 reports | 496 (487 whole), 108 | every report "no fix" |

Every RS41 frame number, serial and position agrees with the prototype; the positions are within 4.5 cm
horizontally and 1.9 cm in height of the textbook iteration in `f64` from the same ECEF. The time of each frame is
GPS time made UTC with the leap seconds of its day.

Temperature, humidity and pressure against radiosonde_auto_rx's own output on the same recordings
(`ptu-reference.txt`, test data): every value it printed is given here too, and agrees to its printed precision
(0.1 °C, 0.1 %RH, 0.01 hPa): 62 temperatures, 60 humidities and 77 pressures of the RS41-SGP; 111 temperatures and
71 humidities of the 2014 RS41-SG; 23 and 6 temperatures of the two DFM-09s. The worked examples of the
formulas' specification agree to 2e-4 °C, 2e-3 %RH and 1e-3 hPa.

## Using it

```rust
use usonde::{Gps, Receiver, Sonde};

let mut rx = Receiver::new(24000);   // 19200 to 48000 samples/s of discriminator audio
for &x in samples {
    rx.push(x, |r| {
        match r.sonde {
            Sonde::Rs41 { serial } => { /* eight ASCII characters */ }
            Sonde::Dfm { model, serial } => { /* serial None for the first 14 to 16 s */ }
        }
        if let Some(p) = r.pos { /* p.lat, p.lon (1e-7°), p.alt (cm), p.speed, p.course, p.climb, p.sats */ }
        match r.gps { Gps::Fix | Gps::NoFix | Gps::Absent | Gps::Failed | Gps::Encrypted => {} }
        let w = r.weather; // temp (0.01 °C), humidity (0.01 %), pressure (Pa), each where available
        let t = r.time;    // UTC
    });
}
let scanning = rx.sync();              // Some(Kind::Rs41) or Some(Kind::Dfm) while frames come in
let table = rx.rs41_calibration();     // .ready(), .kind() ("RS41-SGP"), .frequency_khz(), .timers()
```

A report comes once a second: an RS41 frame (with a good status block), or a DFM's position (its frames carry it
in pieces). Positions are in the units the app's positions use (degrees x 1e7), heights above the WGS-84
ellipsoid, not sea level.

**What the caller should check.** A frame that passed every check can still be wrong by luck, and sondes do send
nonsense: a DFM about once a flight sends a frame of invalid GPS data, and its positions can jump. Drop a position
that implies more than 300 m/s from the sonde's last one (the report's time gives the interval), and a report
whose time is more than a few hours from the radio's clock. A sonde without a fix sends zeros: that is
`Gps::NoFix`, never a position.

**For a scanner.** An RS41 transmits in bursts: about 0.6 s on, 0.4 s off (0.93 s on with extended frames).
`sync()` becomes `Some(Kind::Rs41)` at the end of a frame's header, 80 ms after the burst starts with the newer
sondes' preamble (13 ms without one) and stays so to the frame's end, 0.52 s later; a detector should hold it for
at least a second. A DFM's carrier is continuous; `sync()` holds while its frames follow each other.

Make a new `Receiver` when the frequency changes: a DFM's serial halves and sensor values, and an RS41's
calibration table, belong to the sonde they came from.

## Decisions

- **One receiver for both types** (not `Receiver::new(rate, Kind)`): a band scanner has to learn the type
  without being told, and the two need little: one ring of samples feeds two slicers (4800 symbols/s for RS41,
  2500 half-symbols/s for DFM), about 30 more operations a sample than one type alone. The RS41 frame buffer is the
  bulk of the RAM in either case.
- **Reed-Solomon field tables from `ufx25`** (path dependency, as `uafsk` and `udsc` depend on their siblings):
  RS41's code uses the same field (polynomial 0x11D, α = 2) as FX.25, so the 768 bytes of `ufx25::gf` tables are
  shared in a firmware that has both. The decoder itself is usonde's own: RS41's generator starts at α^0 (FX.25's
  at α^1), it has 24 check bytes (FX.25 16, 32 or 64), and its two words are interleaved through the frame, so
  usonde corrects them in place by index instead of copying a word out.

## How it works

1. **Slicers** (`demod`): a running sum over one symbol (`floor(rate / baud)` samples, never longer), a threshold
   half-way between peak and valley trackers, and a digital PLL pulled towards each crossing, **at most half a
   sample a crossing**. The trackers let go in about 8 symbols while looking for a header (a sonde without a
   preamble starts straight after noise) and in about 64 while reading a frame. Each symbol is sampled at its
   middle, interpolated between samples.
2. **RS41** (`rs41`): the last 48 of the header's 64 bits (four wrong at most) in either polarity; bytes lowest
   bit first, the 64-byte mask taken off; the frame type says 320 or 518 bytes (both tried if it is damaged);
   Reed-Solomon corrects both words in place; the blocks are walked by ID and length, each with its CRC; a frame
   beyond repair is still read where its CRCs pass.
3. **Positions** (`geo`): ECEF to latitude, longitude and height by Bowring's method in 64-bit integers: every
   sine and cosine is a ratio of lengths, the angles come from a CORDIC arctangent (a 120-byte table). Velocity
   turned to east, north, up the same way. The newer RS41 layout (blocks 0x82 and 0x83, multi-GNSS mainboards)
   gives the position, UTC time and satellites; where a frame had the old block too, the old block is used.
4. **DFM** (`dfm`): the header's 32 half-symbols (two wrong at most; eight where the next header is due, straight
   after a frame) in either polarity, held while frames follow; each bit is the first half-symbol less the second;
   three fields de-interleaved and Hamming-corrected; the GPS packets gathered into a position each second; the
   serial number's channel found and its two halves joined; the model from that channel.
5. **Readings** (`ptu`, `f32`): an RS41's calibration table arrives 16 bytes a frame over 51 frames; the 409 bytes
   the formulas and the sonde's details use are kept, with a bitmap of the pieces received, and a reading is given
   only once all its pieces have come with good CRCs. Temperature from the resistance between two reference
   resistors and a polynomial; humidity from the capacitance, corrected for pressure (the sensor's, or the
   standard atmosphere's at the GPS height) and turned from the sensor's temperature to the air's; pressure from
   its polynomial in the sensor's frequency and temperature. A DFM's temperature from its thermistor channels.
   `fmath` has the logarithm and exponential (no `libm`).

**Fast and slow memory.** The per-sample and per-bit path (the ring, both slicers, the header hunts, de-whitening
and the byte and bit stores) calls the frame's work only through two `#[inline(never)]` functions:
`<usonde::rs41::Rx>::done` (a whole RS41 frame in: Reed-Solomon, blocks, calibration, position, readings) and
`<usonde::dfm::Rx>::frame` (a DFM frame's codewords in: Hamming, fields, report). Everything else in the crate is
reached only through them, so a firmware can put it in slow flash by name (on a thumbv7em build, `opt-level =
"z"`, LTO: about 1.1 KB of per-sample code, 12.2 KB once a frame). Tables are named statics in `tables`:
`tables::per_byte::MASK` (64 B, read once a byte while an RS41 frame comes in) and `tables::per_frame::*` (CRC
nibbles, Hamming checks, CORDIC angles, the calibration bytes kept, leap seconds, the Reed-Solomon generator), read
once a frame; so are the GF(256) tables of `ufx25::gf` (768 B, shared). Nothing is read once a sample.

CPU, counted in Unicorn on a thumbv7em build (an estimate: about 1.5 cycles an instruction at 120 MHz, not
measured on the radio): about 153 instructions a sample (125 median), about 5.5 million cycles a second at 24000
samples/s; at the end of an RS41 frame 105,000 instructions (standard frame) to 182,000 (extended frame with
bytes to repair and all three readings), about 1.3 to 2.3 ms; a DFM frame about 7,800.

## Not decoded, or not checked

- **M10**: no receiver: its ~9615 half-symbols a second do not pass the radio's 3 kHz audio path, nor 24000 samples a
  second. `m10` parses a frame's bytes (checksum; fields of the 0x9F Trimble and 0xAF GTop variants; serial;
  temperature, humidity, battery) for a receiver on a wider path later; tested on the one real M10+ frame of the
  specification, none for type 0x9F.
- **RS41's newer blocks** 0x82 and 0x83 (multi-GNSS mainboard): decoded as documented, but **not checked against a
  real frame** (none was found; the specification's example is made up). The meaning of 0x83's status nibbles is
  not known; their count is given as satellites.
- **DFM-17 by polarity**: a DFM-17 with a serial number from 23000000 sends it on the DFM-09's channel, and is told
  apart by its inverted Manchester code. That depends on the radio's discriminator polarity and is untested; the
  model from the channel alone (the usual case) is tested.
- **Humidity and pressure of DFM**: no formula is known; DFM-06 and PS-15 temperature, DFM battery: not decoded.
- **RS41**: no radiation (solar) correction of temperature or time-lag correction of humidity (the source applies
  none); RS41-SGM: encrypted modes give serial and frame number only.
- Battery voltage, RS41 launch-site pressure, the 816-byte table's other bytes, M20.

## The radio's audio path

RS41 needs 4800 bit/s through the radio's audio, which falls away near 3.1 kHz. The prototype measured that 3.1 kHz
leaves about 0.7 kHz in hand (2.4 kHz is where Reed-Solomon starts to work). It agrees with long practice: RS41 has
been decoded from FM audio low-passed at 2.6 kHz in a common receive chain. DFM's 2500 half-symbols a second fit
easily. Audio must be flat, from the discriminator: no de-emphasis, no high-pass.

## Testing

```sh
cargo test -p usonde      # layers, synthetic audio, noise, damaged and cut-off frames, the worked examples
TESTDATA=/path/to/testdata cargo test -p usonde   # and the recordings: sonde/<name>.24000.wav, sonde/<name>-radio.24000.wav, sonde/ptu-reference.txt
cargo run -p usonde --example decode -- recording.wav   # the reports of a recording, one a line
```

The synthetic tests cover 19200 to 48000 samples/s, both polarities, a frequency offset of 0.35 of the swing
arriving with each burst, open-squelch noise twice the signal's level between bursts, RS41 with and without the
preamble, 12 wrong bytes in each Reed-Solomon word repaired and 13 refused, frames cut off and back to back, the
newer RS41 layout, DFM-09 and DFM-17 identities, Hamming errors, a minute of noise and of a 2.4 kHz tone (nothing),
and damaged input followed by a clean frame (`fuzz_recovers`). Ten hours of random bits gave one RS41 header and
25 DFM "frames", and no report: the CRCs and Hamming checks stop them.

## Sources

The format facts, each with where it was read, are in the study's notes (`formats.md`, `ptu.md`, `more.md`; not in
this repository). In short:

- RS41: Vaisala's RS41-SG data sheet; bazjo, [RS41 Decoding](https://github.com/bazjo/RS41_Decoding) (header,
  whitening mask, frame layout, blocks, fields); rs1729's
  [`rs41/rs41.txt`](https://github.com/rs1729/RS/blob/master/rs41/rs41.txt) (Reed-Solomon parameters and generator,
  CRC, layout); the Si4032 data sheet (BT 0.5); DF9DQ's ra-firmware headers (block IDs).
- The format constants used here: whitening mask (bazjo, identical in rs41.txt); RS(255,231) over GF(2^8),
  polynomial 0x11D, α = 2, roots α^0 to α^23 (rs41.txt; the generator as printed there is checked in
  `rs::tests`); CRC-16 polynomial 0x1021, initial 0xFFFF (rs41.txt); the low-byte-first CRC order and the
  interleaving were settled on two worked frames and the recordings.
- DFM: J. Frielingsdorf's thesis (TH Köln 2021: frame, Manchester, interleaving, Hamming matrix) and rs1729's
  [`dfm/dfm06.txt`](https://github.com/rs1729/RS/blob/master/dfm/dfm06.txt) (fields, packet IDs).
- Temperature, humidity, pressure, the newer RS41 blocks, DFM serial channels and models, M10 frames: the study's
  specifications state them as mathematics, constants and layouts read from
  [radiosonde_auto_rx](https://github.com/projecthorus/radiosonde_auto_rx)'s decoders (GPL-3). **No code was
  taken**; the formulas were written here from the specifications, and the values they give were checked against
  that project's output on the recordings above.

Documentation from GPL projects was read for facts only; no GPL source was read for the receiver itself.

## Licence

[PolyForm Noncommercial 1.0.0](../../LICENSE.md).
