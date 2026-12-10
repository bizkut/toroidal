//! Every table the crate reads, by how often: [`per_byte`] while a frame comes in (fast memory), [`per_frame`]
//! once a frame, after it has come (slow memory will do: a firmware's linker script can place
//! `usonde::tables::per_frame` by name). Each is a named `static`. Nothing is read once a sample.

/// Read once a byte while an RS41 frame comes in.
pub mod per_byte {
    /// RS41's whitening mask: frame byte i is XORed with `MASK[i % 64]`.
    pub static MASK: [u8; 64] = [
        0x96, 0x83, 0x3E, 0x51, 0xB1, 0x49, 0x08, 0x98, 0x32, 0x05, 0x59, 0x0E, 0xF9, 0x44, 0xC6, 0x26, 0x21, 0x60, 0xC2, 0xEA, 0x79, 0x5D, 0x6D,
        0xA1, 0x54, 0x69, 0x47, 0x0C, 0xDC, 0xE8, 0x5C, 0xF1, 0xF7, 0x76, 0x82, 0x7F, 0x07, 0x99, 0xA2, 0x2C, 0x93, 0x7C, 0x30, 0x63, 0xF5, 0x10,
        0x2E, 0x61, 0xD0, 0xBC, 0xB4, 0xB6, 0x06, 0xAA, 0xF4, 0x23, 0x78, 0x6E, 0x3B, 0xAE, 0xBF, 0x7B, 0x4C, 0xC1,
    ];
}

/// Read once a frame, after it has come. (The Reed-Solomon field's tables are `ufx25::gf`'s.)
pub mod per_frame {
    /// DFM's extended Hamming [8,4]: the parity-check rows (bit 7: the codeword's first bit) and the syndrome of
    /// a wrong bit 0 (first) to 7.
    pub static CHECK: [u8; 4] = [0b0111_1000, 0b1011_0100, 0b1101_0010, 0b1110_0001];
    pub static SINGLE: [u8; 8] = [0x7, 0xB, 0xD, 0xE, 0x8, 0x4, 0x2, 0x1];

    /// atan(2^-i) in 2^-32 of a turn (the CORDIC arctangent of [`crate::geo`]).
    pub static ATAN: [u32; 30] = [
        536870912, 316933406, 167458907, 85004756, 42667331, 21354465, 10679838, 5340245, 2670163, 1335087, 667544, 333772, 166886, 83443, 41722,
        20861, 10430, 5215, 2608, 1304, 652, 326, 163, 81, 41, 20, 10, 5, 3, 1,
    ];

    /// The RS41 calibration table's bytes kept: (first offset, count). The rest of the 816 is not used. 409
    /// bytes: the formulas' 372 (in five runs, with a few unused bytes inside them) and the sonde's details
    /// (frequency, firmware, burst and kill timers, type, mainboard).
    pub static KEEP: [(u16, u16); 8] = [(0x002, 2), (0x015, 2), (0x027, 5), (0x03D, 40), (0x075, 200), (0x218, 18), (0x25E, 140), (0x316, 2)];

    /// RS41's Reed-Solomon generator polynomial, coefficient of x^i at index i (for building frames).
    pub static GENERATOR: [u8; crate::rs::PARITY + 1] = crate::rs::generator();

    /// The RS41 block CRC of each nibble, four bits at a time.
    pub static CRC_NIBBLE: [u16; 16] = {
        let mut t = [0u16; 16];
        let mut n = 0;
        while n < 16 {
            let mut c = (n as u16) << 12;
            let mut k = 0;
            while k < 4 {
                c = if c & 0x8000 != 0 { c << 1 ^ 0x1021 } else { c << 1 };
                k += 1;
            }
            t[n] = c;
            n += 1;
        }
        t
    };

    /// GPS time minus UTC (leap seconds since 1980), with the Unix time it took effect (IERS Bulletin C history:
    /// 16 s from 2012-07-01, 17 s from 2015-07-01, 18 s from 2017-01-01). Before the first: 15 s (from 2009). A
    /// leap second announced after this was written makes times after it a second late.
    pub static LEAPS: [(u32, u8); 3] = [(1_341_100_800, 16), (1_435_708_800, 17), (1_483_228_800, 18)];
}
