//! # udstar
//!
//! D-STAR digital voice (DV mode) for microcontrollers: who is transmitting, to whom, through which repeater, and
//! the text sent along. Part of udigimodes: `no_std`, no allocation, integer only.
//!
//! - [`Receiver`]: discriminator audio (or bits) in, [`Event`]s out: the radio header, the 20-character message,
//!   data, each 72-bit voice frame as it was sent, the end.
//! - [`header`]: the radio header and its coding: scrambler, interleave, the rate 1/2 convolutional code and its
//!   Viterbi decoder, the CRC.
//! - [`slow`]: the 24 data bits after each voice frame, joined into blocks: message, header again, data.
//! - [`encode`]: a transmission's bits, for testing and transmitting.
//!
//! Voice frames are AMBE (3600 bit/s with its error correction); turning them into speech is a vocoder's work and
//! not this crate's.
//!
//! The air interface is JARL's "Digitalization Technology Standard for Amateur Radio: D-STAR" (STD 7.0), chapters
//! 4.1 and 6 and appendices 1 and 2; what the text leaves open (which of the code's two bits goes first, the CRC's
//! byte order) was settled on a recording of a repeater (`tests/recording.rs`, `header::tests::real_header`).

#![no_std]

pub mod demod;
pub mod encode;
pub mod header;
pub mod rx;
pub mod slow;

pub use header::Header;
pub use rx::{End, Event, Receiver};

/// Bits a second on the air (GMSK, BT 0.5).
pub const BAUD: u32 = 4800;
/// Voice bits and data bits in each 20 ms frame.
pub const VOICE_BITS: usize = 72;
pub const DATA_BITS: usize = 24;
pub const FRAME_BITS: usize = VOICE_BITS + DATA_BITS;
/// Every 21st frame's data is the data sync ([`DATA_SYNC`]): 420 ms.
pub const SYNC_FRAMES: usize = 21;

/// A pattern written as it goes out, first bit on the left, as the shift register holds it (newest bit lowest).
pub(crate) const fn pattern(s: &[u8]) -> u32 {
    let (mut v, mut i) = (0, 0);
    while i < s.len() {
        v = v << 1 | (s[i] - b'0') as u32;
        i += 1;
    }
    v
}

/// The last 17 bits of the bit sync (64 bits of 1010) and the 15-bit frame sync; the radio header follows.
pub const FRAME_SYNC: u32 = pattern(b"01010101010101010111011001010000");
/// The data sync, in place of the data of every 21st frame (24 bits).
pub const DATA_SYNC: u32 = pattern(b"101010101011010001101000");
/// The end of a transmission, after its last voice frame: 32 bits of 1010, 000100110101111 and a 0. These are its
/// last 32 bits.
pub const END: u32 = pattern(b"10101010101010100001001101011110");

/// [`DATA_SYNC`] as a data frame's three bytes (first bit lowest), and the end pattern's six.
pub const DATA_SYNC_BYTES: [u8; 3] = [0x55, 0x2D, 0x16];
pub const END_BYTES: [u8; 6] = [0x55, 0x55, 0x55, 0x55, 0xC8, 0x7A];
