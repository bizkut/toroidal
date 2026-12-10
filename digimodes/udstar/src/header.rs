//! The radio header: 41 bytes ahead of the voice, sent as 660 bits (STD 7.0, 4.1.1 and appendices 1 and 2).
//!
//! Sending: the bytes go, lowest bit first, with two 0 bits after them, through a rate 1/2 convolutional code
//! (constraint length 3: each bit gives `u ^ d1 ^ d2`, then `u ^ d2`); the 660 bits are interleaved (24 apart: sent
//! bit 0 is coded bit 0, sent bit 1 coded bit 24, ...) and scrambled (x^7 + x^4 + 1 from all ones). Receiving is
//! the same backwards, with a Viterbi decoder for the code.
//!
//! Bits are packed as they are sent: bit `k` of a block is bit `k % 8` of byte `k / 8`.

pub const HEADER_BYTES: usize = 41;
/// Bits on the air, and the bytes that hold them.
pub const CODED_BITS: usize = 660;
pub const CODED_BYTES: usize = CODED_BITS.div_ceil(8);

/// Flag 1: data (not voice), by way of a repeater, break-in, a control signal, an emergency signal.
pub const FLAG_DATA: u8 = 0x80;
pub const FLAG_REPEATER: u8 = 0x40;
pub const FLAG_BREAK: u8 = 0x20;
pub const FLAG_CONTROL: u8 = 0x10;
pub const FLAG_EMERGENCY: u8 = 0x08;

/// A radio header. Callsigns are ASCII, padded with spaces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub flags: [u8; 3],
    /// The repeater it leaves by (RPT2), or `DIRECT  `.
    pub rpt2: [u8; 8],
    /// The repeater it enters by (RPT1), or `DIRECT  `.
    pub rpt1: [u8; 8],
    /// Who it is for (UR): a callsign, or `CQCQCQ  `.
    pub ur: [u8; 8],
    /// Who sends it (MY), and the four characters after the slash.
    pub my: [u8; 8],
    pub suffix: [u8; 4],
}

impl Header {
    /// The header in 41 bytes whose CRC is good.
    pub fn from_bytes(b: &[u8; HEADER_BYTES]) -> Option<Header> {
        if crc(&b[..39]).to_le_bytes() != [b[39], b[40]] {
            return None;
        }
        let field = |at: usize| -> [u8; 8] { core::array::from_fn(|i| b[at + i]) };
        Some(Header { flags: [b[0], b[1], b[2]], rpt2: field(3), rpt1: field(11), ur: field(19), my: field(27), suffix: [b[35], b[36], b[37], b[38]] })
    }

    /// The 41 bytes, CRC included.
    pub fn to_bytes(&self) -> [u8; HEADER_BYTES] {
        let mut b = [0; HEADER_BYTES];
        b[..3].copy_from_slice(&self.flags);
        b[3..11].copy_from_slice(&self.rpt2);
        b[11..19].copy_from_slice(&self.rpt1);
        b[19..27].copy_from_slice(&self.ur);
        b[27..35].copy_from_slice(&self.my);
        b[35..39].copy_from_slice(&self.suffix);
        let c = crc(&b[..39]);
        b[39..].copy_from_slice(&c.to_le_bytes());
        b
    }
}

/// CRC-CCITT as the header carries it (and D-PRS): bits lowest first (0x8408), from all ones, inverted; sent low
/// byte first.
pub fn crc(data: &[u8]) -> u16 {
    let mut c = 0xFFFFu16;
    for &b in data {
        c ^= b as u16;
        for _ in 0..8 {
            c = if c & 1 != 0 { c >> 1 ^ 0x8408 } else { c >> 1 };
        }
    }
    !c
}

/// The scrambler's bits for a whole header, packed as sent. Its first three bytes scramble each data frame
/// ([`crate::slow::SCRAMBLE`]). A `static`: the receiver reads it from the audio interrupt.
pub static PN: [u8; CODED_BYTES] = {
    let mut out = [0u8; CODED_BYTES];
    let (mut sr, mut i) = (0x7Fu8, 0);
    while i < CODED_BITS {
        let o = (sr >> 3 ^ sr >> 6) & 1;
        sr = (sr << 1 | o) & 0x7F;
        out[i / 8] |= o << (i % 8);
        i += 1;
    }
    out
};

/// The coded bit after `n` in sending order: 24 on, and at the end of a row the next row's first.
const fn interleave_next(n: usize) -> usize {
    match n + 24 {
        n @ 672.. => n - 671,
        n @ CODED_BITS.. => n - 647,
        n => n,
    }
}

/// A header's bytes as the 660 bits that go on the air.
pub fn encode(bytes: &[u8; HEADER_BYTES]) -> [u8; CODED_BYTES] {
    let mut coded = [0u8; CODED_BYTES];
    let (mut d1, mut d2) = (0u8, 0u8);
    for k in 0..CODED_BITS / 2 {
        let u = if k < HEADER_BYTES * 8 { bytes[k / 8] >> (k % 8) & 1 } else { 0 };
        let pair = (u ^ d1 ^ d2) | (u ^ d2) << 1;
        coded[k / 4] |= pair << (k % 4 * 2);
        (d1, d2) = (u, d1);
    }
    let mut air = PN;
    let mut n = 0;
    for i in 0..CODED_BITS {
        air[i / 8] ^= (coded[n / 8] >> (n % 8) & 1) << (i % 8);
        n = interleave_next(n);
    }
    air[CODED_BYTES - 1] &= 0x0F; // 660 bits: the last byte holds four
    air
}

/// The 660 bits as received to the most likely 41 bytes, and how many of the bits it took for wrong (the Viterbi
/// decoder's distance). The CRC is the caller's to check ([`Header::from_bytes`]).
pub fn decode(air: &[u8; CODED_BYTES]) -> ([u8; HEADER_BYTES], u16) {
    let mut coded = [0u8; CODED_BYTES];
    let mut n = 0;
    for i in 0..CODED_BITS {
        coded[n / 8] |= ((air[i / 8] ^ PN[i / 8]) >> (i % 8) & 1) << (n % 8);
        n = interleave_next(n);
    }
    // Four states: the last two bits in, `d1 << 1 | d2`. Each step keeps, for every state it can end in, the
    // cheaper of the two ways there, and which it was (the bit that fell out, `d2`).
    const FAR: u16 = 0x4000;
    let mut cost = [0, FAR, FAR, FAR];
    let mut from = [0u8; CODED_BITS / 2];
    for (k, from) in from.iter_mut().enumerate() {
        let got = coded[k / 4] >> (k % 4 * 2) & 3;
        let mut next = [0u16; 4];
        for (s, next) in next.iter_mut().enumerate() {
            let (u, d1) = (s as u8 >> 1, s as u8 & 1);
            // with d2 = 0 the pair sent is (u ^ d1, u); with d2 = 1 both bits the other way
            let sent = (u ^ d1) | u << 1;
            let a = cost[(d1 << 1) as usize] + (sent ^ got).count_ones() as u16;
            let b = cost[(d1 << 1 | 1) as usize] + (sent ^ got ^ 3).count_ones() as u16;
            *next = a.min(b);
            *from |= ((b < a) as u8) << s;
        }
        cost = next;
    }
    // The two 0 bits at the end leave the coder in state 0: back from there.
    let mut bytes = [0u8; HEADER_BYTES];
    let mut s = 0u8;
    for k in (0..CODED_BITS / 2).rev() {
        if k < HEADER_BYTES * 8 {
            bytes[k / 8] |= (s >> 1) << (k % 8);
        }
        s = (s & 1) << 1 | (from[k] >> s & 1);
    }
    (bytes, cost[0])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The scrambler: D-STAR's fixed bytes for a data frame are its first 24 bits.
    #[test]
    fn scrambler() {
        assert_eq!(PN[..6], [0x70, 0x4F, 0x93, 0x40, 0x64, 0x74]);
    }

    /// A header as a repeater sent it (the Signal Identification Wiki's D-STAR recording, sliced by hand): no bit
    /// wrong, the CRC good.
    #[test]
    fn real_header() {
        let air: [u8; CODED_BYTES] = [
            0x34, 0xc2, 0x47, 0x02, 0xb2, 0x3c, 0x48, 0x30, 0xbe, 0x44, 0x6b, 0x26, 0x3a, 0x13, 0x81, 0x42, 0x23, 0x26, 0xe0, 0xf6, 0xba, 0x02,
            0xcd, 0x32, 0xde, 0xc3, 0x33, 0x6b, 0x3f, 0xcd, 0x8b, 0x3b, 0x1d, 0xc3, 0x34, 0x54, 0x39, 0x08, 0x9a, 0x82, 0x02, 0x07, 0xf3, 0xa6,
            0x5b, 0xe7, 0x5f, 0x38, 0xd7, 0xbc, 0x67, 0x5d, 0x5d, 0xaf, 0x9c, 0x2b, 0xc6, 0xee, 0xd7, 0xf0, 0xda, 0x33, 0xb3, 0xac, 0x2e, 0xb2,
            0xa2, 0x87, 0x63, 0xa3, 0xc9, 0x95, 0x31, 0x4f, 0x04, 0xc4, 0x1e, 0x76, 0x0e, 0x1f, 0x41, 0x06, 0x0e,
        ];
        let (bytes, wrong) = decode(&air);
        assert_eq!(wrong, 0);
        let h = Header::from_bytes(&bytes).expect("the CRC");
        assert_eq!((h.flags, &h.rpt2, &h.rpt1, &h.ur, &h.my, &h.suffix), ([0; 3], b"WB7DZG B", b"WB7DZG B", b"CQCQCQ  ", b"KB7WUK H", b"WORC"));
        assert_eq!(encode(&bytes), air, "and the coder makes the same bits of it");
        // the same header as the radio sent it to the repeater (flag 1: by way of a repeater), from the recording's
        // data frames: CRC bytes 2F 1C
        assert_eq!(Header { flags: [FLAG_REPEATER, 0, 0], ..h }.to_bytes()[39..], [0x2F, 0x1C]);
    }

    fn sample() -> [u8; HEADER_BYTES] {
        Header { flags: [FLAG_REPEATER, 0, 0], rpt2: *b"VE7RAG G", rpt1: *b"VE7RAG B", ur: *b"CQCQCQ  ", my: *b"VA7XYZ  ", suffix: *b"FERR" }.to_bytes()
    }

    /// Interleaving spreads a burst: 12 bits in a row wrong and the header is whole. Any two wrong anywhere are
    /// corrected (the code's distance is 5). The code is a short one, though: with 12 wrong at random (2 %) about
    /// one header in thirty is lost, three of the errors having met.
    #[test]
    fn corrects() {
        let bytes = sample();
        let clean = encode(&bytes);
        for at in [0, 100, 333, 640] {
            let mut air = clean;
            (at..at + 12).for_each(|i| air[i / 8] ^= 1 << (i % 8));
            assert_eq!(decode(&air), (bytes, 12), "a burst at {at}");
        }
        for i in 0..CODED_BITS {
            for j in i + 1..CODED_BITS {
                let mut air = clean;
                air[i / 8] ^= 1 << (i % 8);
                air[j / 8] ^= 1 << (j % 8);
                assert_eq!(decode(&air), (bytes, 2), "bits {i} and {j}");
            }
        }
        let (mut seed, mut whole) = (1u32, 0);
        for _ in 0..1000 {
            let mut air = clean;
            let mut wrong = 0;
            while wrong < 12 {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let i = (seed >> 8) as usize % CODED_BITS;
                if (air[i / 8] ^ clean[i / 8]) >> (i % 8) & 1 == 0 {
                    air[i / 8] ^= 1 << (i % 8);
                    wrong += 1;
                }
            }
            whole += (decode(&air).0 == bytes) as u32;
        }
        assert!((950..985).contains(&whole), "{whole} of 1000 whole");
    }

    /// Too many wrong: some other bytes come out, and the CRC says so.
    #[test]
    fn crc_catches() {
        let mut air = encode(&sample());
        (0..CODED_BITS).step_by(3).for_each(|i| air[i / 8] ^= 1 << (i % 8));
        assert!(Header::from_bytes(&decode(&air).0).is_none());
        let mut bytes = sample();
        bytes[30] ^= 4;
        assert!(Header::from_bytes(&bytes).is_none());
    }
}
