//! A transmission's bits in sending order, for tests and for a transmitter: [`start`], then a [`frame`] every 20
//! ms with [`DataFrames`] saying what its data is, then [`end`].

use crate::header::{self, Header, CODED_BITS};
use crate::{slow, DATA_SYNC_BYTES, END_BYTES, SYNC_FRAMES, VOICE_BITS};

/// The first `n` bits of `bytes`, each byte's lowest first.
pub fn bits(bytes: &[u8], n: usize, mut put: impl FnMut(bool)) {
    (0..n).for_each(|k| put(bytes[k / 8] >> (k % 8) & 1 != 0));
}

/// The bit sync (64 bits of 1010), the frame sync and the header: 739 bits.
pub fn start(header: &Header, mut put: impl FnMut(bool)) {
    (0..64).for_each(|k| put(k % 2 == 0));
    b"111011001010000".iter().for_each(|&c| put(c == b'1'));
    bits(&header::encode(&header.to_bytes()), CODED_BITS, put);
}

/// A voice frame and its data frame (from [`DataFrames::next`]): 96 bits.
pub fn frame(voice: &[u8; VOICE_BITS / 8], data: [u8; 3], mut put: impl FnMut(bool)) {
    bits(voice, VOICE_BITS, &mut put);
    bits(&data, 24, put);
}

/// The end pattern, after the last voice frame in its data frame's place: 48 bits.
pub fn end(put: impl FnMut(bool)) {
    bits(&END_BYTES, 48, put);
}

/// What each frame's data is: the data sync, then ten blocks in twenty frames, and again.
#[derive(Clone)]
pub struct DataFrames {
    n: u8,
    block: [u8; 6],
}

impl DataFrames {
    pub const fn new() -> Self {
        DataFrames { n: 0, block: slow::NO_DATA }
    }

    /// The next frame's data as it goes on the air. `block` is asked for a block when one starts
    /// ([`slow::message_blocks`], [`slow::header_blocks`], [`slow::NO_DATA`]).
    pub fn next(&mut self, block: impl FnOnce() -> [u8; 6]) -> [u8; 3] {
        let n = self.n;
        self.n = (n + 1) % SYNC_FRAMES as u8;
        if n == 0 {
            return DATA_SYNC_BYTES;
        }
        if n % 2 == 1 {
            self.block = block();
        }
        let b = &self.block;
        slow::scramble(if n % 2 == 1 { [b[0], b[1], b[2]] } else { [b[3], b[4], b[5]] })
    }
}
