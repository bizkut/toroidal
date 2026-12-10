//! International Morse (ITU-R M.1677-1): one table for what the radio sends (CW ID, `tonegen::Cw`) and what the CW
//! keyer's screen reads back (CW-5, [`Decoder`]). The rules are in [`crate::keyer`].
//!
//! A character's code is its elements after a leading 1, oldest first, a dah 1 and a dit 0: A (.-) is 0b101, E (.)
//! 0b10. The longest, the error sign (eight dits), takes nine bits.

/// A code with no elements yet.
pub const EMPTY: u16 = 1;
/// A code with more elements than any in the table (nothing to look up).
const TOO_LONG: u16 = 1 << 9;

/// The code for dits (`.`) and dahs (`-`).
pub const fn code(p: &[u8]) -> u16 {
    let mut c = EMPTY;
    let mut i = 0;
    while i < p.len() {
        c = c << 1 | (p[i] == b'-') as u16;
        i += 1;
    }
    c
}

/// Letters, figures and punctuation, as ITU-R M.1677-1 gives them (its multiplication sign is the letter X).
const TABLE: [(u8, u16); 49] = [
    (b'A', code(b".-")),
    (b'B', code(b"-...")),
    (b'C', code(b"-.-.")),
    (b'D', code(b"-..")),
    (b'E', code(b".")),
    (b'F', code(b"..-.")),
    (b'G', code(b"--.")),
    (b'H', code(b"....")),
    (b'I', code(b"..")),
    (b'J', code(b".---")),
    (b'K', code(b"-.-")),
    (b'L', code(b".-..")),
    (b'M', code(b"--")),
    (b'N', code(b"-.")),
    (b'O', code(b"---")),
    (b'P', code(b".--.")),
    (b'Q', code(b"--.-")),
    (b'R', code(b".-.")),
    (b'S', code(b"...")),
    (b'T', code(b"-")),
    (b'U', code(b"..-")),
    (b'V', code(b"...-")),
    (b'W', code(b".--")),
    (b'X', code(b"-..-")),
    (b'Y', code(b"-.--")),
    (b'Z', code(b"--..")),
    (b'0', code(b"-----")),
    (b'1', code(b".----")),
    (b'2', code(b"..---")),
    (b'3', code(b"...--")),
    (b'4', code(b"....-")),
    (b'5', code(b".....")),
    (b'6', code(b"-....")),
    (b'7', code(b"--...")),
    (b'8', code(b"---..")),
    (b'9', code(b"----.")),
    (b'.', code(b".-.-.-")),
    (b',', code(b"--..--")),
    (b':', code(b"---...")),
    (b'?', code(b"..--..")),
    (b'\'', code(b".----.")),
    (b'-', code(b"-....-")),
    (b'/', code(b"-..-.")),
    (b'(', code(b"-.--.")),
    (b')', code(b"-.--.-")),
    (b'"', code(b".-..-.")),
    // the double hyphen (BT)
    (b'=', code(b"-...-")),
    // the cross (AR)
    (b'+', code(b".-.-.")),
    (b'@', code(b".--.-.")),
];

/// [`TABLE`] as the radio keeps it: the character in the high byte, its code in the low (each fits eight bits).
pub static CHARS: [u16; 49] = pack(&TABLE);

const fn pack(t: &[(u8, u16); 49]) -> [u16; 49] {
    let mut out = [0; 49];
    let mut i = 0;
    while i < t.len() {
        assert!(t[i].1 < 0x100);
        out[i] = (t[i].0 as u16) << 8 | t[i].1;
        i += 1;
    }
    out
}

/// M.1677-1's signs without a character of their own, shown by their usual names in angle brackets: understood,
/// wait, end of work, starting signal, error.
pub static PROSIGNS: [([u8; 2], u16); 5] = [
    (*b"SN", code(b"...-.")),
    (*b"AS", code(b".-...")),
    (*b"SK", code(b"...-.-")),
    (*b"KA", code(b"-.-.-")),
    (*b"HH", code(b"........")),
];

/// The code for a character (either case); None for one Morse has no sign for.
pub fn encode(c: u8) -> Option<u16> {
    let c = c.to_ascii_uppercase() as u16;
    CHARS.iter().find(|&&v| v >> 8 == c).map(|&v| v & 0xFF)
}

/// The code for a sign named in [`PROSIGNS`] ("SK").
pub fn prosign(name: &[u8]) -> Option<u16> {
    PROSIGNS.iter().find(|(n, _)| n.as_slice() == name).map(|&(_, v)| v)
}

/// The elements of a code, oldest first: true for a dah.
pub fn elements(code: u16) -> impl DoubleEndedIterator<Item = bool> {
    let n = 15u32.saturating_sub(code.leading_zeros());
    (0..n).rev().map(move |i| code >> i & 1 != 0)
}

/// What a code reads as: its character, a sign's name in angle brackets ("<SK>"), or `*` for no sign.
pub fn text(code: u16, out: &mut impl FnMut(&[u8])) {
    if let Some(&v) = CHARS.iter().find(|&&v| v & 0xFF == code) {
        return out(&[(v >> 8) as u8]);
    }
    match PROSIGNS.iter().find(|(_, v)| *v == code) {
        Some((n, _)) => out(&[b'<', n[0], n[1], b'>']),
        None => out(b"*"),
    }
}

/// The fastest and slowest sender the decode follows (wpm): its unit stays between these.
const TRACK_WPM: (u32, u32) = (4, 60);

/// CW-5: what was keyed, read back as text. The thresholds are the standard decision points between the PARIS
/// lengths: a key-down of two units or more is a dah (1 and 3); a key-up of two units or more ends the character
/// (1 and 3), and of five or more is a word space (3 and 7). The unit starts at the keyer's speed and follows the
/// sender (a hand key's speed drifts): each element moves it an eighth of the way to what that element says it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Decoder {
    /// The unit now, sixteenths of a ms (so the eighths it moves by aren't lost to rounding).
    unit: u16,
    /// The character so far ([`EMPTY`]: none).
    code: u16,
    /// This key-up's character is out; its word space is out; anything is out at all (no space before the first).
    done: bool,
    spaced: bool,
    any: bool,
}

impl Decoder {
    pub const fn new(wpm: u8) -> Self {
        Decoder { unit: unit16(wpm), code: EMPTY, done: true, spaced: true, any: false }
    }

    /// The keyer's speed changed: the unit starts again from it.
    pub fn set_wpm(&mut self, wpm: u8) {
        self.unit = unit16(wpm);
    }

    /// The sender's speed as read (wpm, PARIS), rounded.
    pub fn wpm(&self) -> u8 {
        let u = self.unit.max(1) as u32;
        ((1200 * 16 + u / 2) / u).min(255) as u8
    }

    /// A key-down of `ms` ended: a dit or a dah, and the unit follows it.
    #[inline(never)]
    pub fn element(&mut self, ms: u32) {
        let u = self.unit as u32;
        let ms16 = ms.min(60_000) * 16;
        let dah = ms16 >= 2 * u;
        self.code = if self.code >= TOO_LONG { TOO_LONG } else { self.code << 1 | dah as u16 };
        let said = (if dah { ms16 / 3 } else { ms16 }).clamp(u / 2, u * 2);
        let (lo, hi) = (1200 * 16 / TRACK_WPM.1, 1200 * 16 / TRACK_WPM.0);
        self.unit = ((u * 7 + said + 4) / 8).clamp(lo, hi) as u16;
        (self.done, self.spaced) = (false, false);
    }

    /// The key has been up `ms` (and may still be): the character ends at two units, the word at five; each once.
    /// `out` gets the text.
    #[inline(never)]
    pub fn idle(&mut self, ms: u32, out: &mut impl FnMut(&[u8])) {
        let u = self.unit as u32;
        let ms16 = ms.min(60_000) * 16;
        if !self.done && ms16 >= 2 * u {
            self.done = true;
            if self.code != EMPTY {
                text(if self.code >= TOO_LONG { 0 } else { self.code }, out);
                self.any = true;
            }
            self.code = EMPTY;
        }
        if self.done && !self.spaced && ms16 >= 5 * u {
            self.spaced = true;
            if self.any {
                out(b" ");
            }
        }
    }
}

/// One unit at `wpm` (sixteenths of a ms, PARIS: 1200 / wpm ms), at least 1 wpm.
const fn unit16(wpm: u8) -> u16 {
    (1200 * 16 / if wpm == 0 { 1 } else { wpm as u32 }) as u16
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    /// CW-5: every sign in the table has its own code (no two read alike), and each reads back as itself.
    #[test]
    fn cw_5_table_is_one_to_one() {
        let mut codes: Vec<u16> = TABLE.iter().map(|c| c.1).chain(PROSIGNS.iter().map(|p| p.1)).collect();
        let n = codes.len();
        codes.sort();
        codes.dedup();
        assert_eq!(codes.len(), n, "a code twice");
        for &(c, v) in TABLE.iter() {
            assert_eq!(encode(c), Some(v));
            let mut got = Vec::new();
            text(v, &mut |b| got.extend_from_slice(b));
            assert_eq!(got, [c]);
        }
        let mut got = Vec::new();
        text(prosign(b"SK").unwrap(), &mut |b| got.extend_from_slice(b));
        assert_eq!(got, b"<SK>");
        assert_eq!(elements(code(b"-.-.")).collect::<Vec<_>>(), [true, false, true, false]);
        assert_eq!(elements(prosign(b"HH").unwrap()).count(), 8);
        assert_eq!(encode(b'a'), encode(b'A'));
        assert_eq!(encode(b'#'), None);
    }
}
