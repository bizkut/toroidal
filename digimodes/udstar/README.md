# udstar

**D-STAR callsigns, messages and voice frames for microcontrollers, in 228 bytes of RAM.**

udstar receives D-STAR digital voice (DV mode: 4800 bit/s GMSK) from FM discriminator audio. It gives the radio
header (who is transmitting, to whom, through which repeaters), the 20-character message, the data sent beside the
voice (GPS sentences, D-PRS), and each 72-bit voice frame as it was sent. It also makes a transmission's bits, for
tests and for a transmitter. It is `no_std`, allocates nothing, and uses integers only.

It does not turn voice frames into speech: they are AMBE, and that is a vocoder's work.

Part of [udigimodes](../../README.md), digital-mode libraries for microcontrollers. Written for
[Toroidal](../../README.md), free firmware for the Radtel RT-950 Pro handheld built from Ferrite.

Status: **prototype, 0.1**. Measured on one real recording and synthetic signals. In Toroidal's firmware behind the
D-STAR screen (MENU 0 3 9), built and checked in the simulator; not yet run on a radio.

## At a glance

| | udstar `Receiver` |
| --- | --- |
| RAM | **228 B** |
| Audio | 19200 to 48000 samples/s (the firmware's decoders: 24000, 5 samples a bit) |
| Polarity | both, automatically |
| Header | corrects any two wrong bits of 660, and a burst of 12 |
| Joining part-way | after two data syncs (0.42 to 0.84 s); the header from its copy in the data |
| CPU | not measured yet |

## The real recording

The Signal Identification Wiki's [D-STAR sample](https://www.sigidwiki.com/wiki/D-STAR) (`DStar_Sound.mp3`, 10.7 s,
inverted audio), as it is at 44100 samples/s and resampled to 24000 (`tests/recording.rs`): a repeater's short
reply, then a station through the repeater, cut off by the recording's end.

| | Start | Header | Voice frames | End |
| --- | --- | --- | --- | --- |
| The repeater's reply | 0.79 s | `WB7DZG B` to `KB7WUK H`, no bit wrong | 7 | its end pattern |
| The station | 1.85 s | `KB7WUK H/WORC` to `CQCQCQ`, no bit wrong | 437 | the recording's |

The station's header comes twice: as the repeater sent it on, and from the data frames as the station sent it to
the repeater (flag 1 says "by way of a repeater" only there). Both rates give the same.

Against the second transmission's bits sliced by hand at a fixed phase, a model of the slicer (the same integer
arithmetic, in Python) got 7 of 41,877 different: 0.02 %. No other decoder was run on the recording.

## Using it

```rust
use udstar::{Event, Receiver};

let mut rx = Receiver::new(24000);   // 19200 to 48000 samples/s of discriminator audio
for &x in samples {
    rx.push(x, |e| match e {
        Event::Header { header, wrong, again } => { /* header.my, .suffix, .ur, .rpt1, .rpt2, .flags */ }
        Event::Sync => { /* a transmission without its header: joined part-way, or the header damaged */ }
        Event::Message(text) => { /* 20 characters */ }
        Event::Data(bytes) => { /* 1 to 5 bytes of GPS or D-PRS text */ }
        Event::Voice(frame) => { /* 9 bytes: an AMBE frame, every 20 ms */ }
        Event::End(how) => { /* End::Normal, or End::Lost */ }
    });
}
rx.flush(|e| { /* squelch closed: End(Lost) if a transmission was in progress */ });
```

A transmission's first event is `Header` (with `again` false) or `Sync`, and its last is `End`. `Receiver::bit`
takes bits instead of audio, from a source that has them.

Sending: `encode::start` (bit sync, frame sync, header), then `encode::frame` every 20 ms with
`encode::DataFrames` saying what each frame's data is, then `encode::end`. Each gives bits in sending order; the
GMSK is the caller's.

## How it works

From discriminator audio, in integers:

1. **Average over one bit**, a running sum. With a discriminator's noise a whole bit decoded better than a shorter
   average.
2. **Threshold** half-way between peak and valley trackers, so a frequency offset does not matter.
3. **Recover the clock** with a digital PLL pulled towards each level crossing, the crossing's time interpolated
   between samples.
4. **Two speeds.** Looking for a transmission, the trackers let go in about 26 bits and the clock moves fast: a
   transmission opens after open-squelch noise several times its level, and the 64 bits of bit sync are the time
   there is. Holding one, both are much slower: fast trackers creep between runs of equal bits and cost 0.8 % of
   the recording's bits.
5. **Find the start**: the frame sync behind 17 bits of bit sync, two bits wrong at most, either polarity. Or
   **join part-way**: a data sync, and a second one 21 frames later.
6. **Decode the header** ([`header`](src/header.rs)): descramble, de-interleave, a Viterbi decoder for the rate
   1/2 code, the CRC. A header that fails counts for nothing until the data sync after it is there.
7. **Follow the frames**: 72 voice bits out as they are, 24 data bits to [`slow`](src/slow.rs), the data sync
   checked every 21 frames (two missing end the transmission), the end pattern.

The header's code is a short one: with 2 % of the bits wrong at random, about one header in thirty is lost. Its
copy in the data frames has no error correction at all, only the CRC.

## Not there

- Speech from the voice frames (AMBE): that is `umbe`, which takes them as they come out here.
- Fast data (data in the voice frames' place) and code squelch: their blocks are skipped.
- DD mode (data at 128 kbit/s on 1.2 GHz).
- Soft decisions in the Viterbi decoder (about 2 dB).
- A GMSK modulator in the crate: `encode` stops at bits (the `bench` example shapes them for an FM generator).

## In the radio

Built in, not yet tried on one. What is known and what isn't:

- While the D-STAR screen is open the radio listens on the active slot's frequency in narrow FM with the receive
  high-pass and de-emphasis off (the APRS slot's data set-up), and the DSP task's decoder slot is this receiver's.
  The firmware takes the header, the message and the end, keeps the voice frames to play after the
  transmission, and reads a position out of the data bytes (`ferrite_core::dstar`: D-PRS or GPS sentences).
- The DSP task feeds decoders 24000 samples/s: 5 a bit.
- The BK4829's receive audio falls away near 3.1 kHz; 4800 bit/s GMSK has most of its energy below 2.4 kHz, but
  whether that wall leaves the eye open is not measured.
- The header's Viterbi decoder runs when the 660th bit arrives, in the DSP task (330 steps of four states); its
  time on the radio is not measured.
- Cost in the transmit build: 4.3 KB of fast flash, 0.8 KB of RAM (the receiver sits in the shared decoder slot).

## On the bench

```sh
# a transmission as the audio an FM generator takes (48 kHz WAV; 1200 Hz deviation at full level makes it D-STAR)
cargo run -p udstar --example bench -- gen /tmp/d.wav --call N0CALL --seconds 3 --repeat 4
# what a recording of a receiver's audio held: its level, the headers, and the voice bits against what gen sent
cargo run -p udstar --example bench -- check /tmp/rx.wav
```

`gen --voice FRAMES.bin` sends 9-byte voice frames from a file in place of its pseudo-random ones (which are not
speech), and `--level` writes a weak signal. `tools/bench-blade/dstargain.sh` uses both ends to see how far the
radio chip's audio can be turned down with D-STAR still decoding.

## Testing

```sh
cargo test -p udstar     # the header's code, the data blocks, whole transmissions as bits and as synthetic audio
# the recording: FerriteFW/testdata beside ferrite, with dstar/sigid_sound.44100.wav and .24000.wav
```

The synthetic tests cover 19200 to 48000 samples/s, both polarities, a frequency offset, noise before and on the
signal, joining part-way, a lost header, a dropped bit, transmissions back to back and cut off, a minute of noise,
a minute of a tone, three hours of random bits,
and damaged transmissions followed by a clean one.

The air interface is JARL's [D-STAR standard, version 7.0](https://www.jarl.org/English/7_dstar/STD7_0_E.pdf)
(chapters 4.1 and 6, appendices 1 and 2). Where its text leaves the order of bits open, the recording settled it.

## Licence

[PolyForm Noncommercial 1.0.0](../../LICENSE.md).
