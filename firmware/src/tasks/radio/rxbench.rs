//! TERM-42 `bk rxaf`, `bk rxif` and `bk hold` (decisions 305, 315): bench overrides of the BK4829's receive
//! registers, a bench build's only (TERM-38). Nothing here runs unless the terminal asked: no override at boot, and
//! RAM only.
//!
//! - `bk rxaf`: REG_2B bits 10:8 written after every FM tune (`tune_finish`), so the override outlives watch hops,
//!   Battery Save's wakes and every retune; a key-up's `flat`/`data` restore puts REG_2B back as it found it and the
//!   unkey's retune writes the override again.

use super::*;

impl Radio {
    /// TERM-42: the override set, ended or asked. A change retunes the slots' chips (not while keyed: the unkey's
    /// retune comes anyway), so it takes effect now.
    pub(super) fn rxaf_ask(&mut self, set: Option<Option<u16>>) -> DebugAns {
        if let Some(bits) = set {
            self.rxaf = bits.map(|b| b & 0xF700);
            if self.path.keyed().is_none() {
                for s in self.tuned.map(|t| t.map(|(s, _)| s)).into_iter().flatten().filter(|&s| (s as usize) < SLOTS) {
                    self.retune(s);
                }
            }
        }
        DebugAns::RxAf(self.rxaf)
    }

    /// TERM-42.2: the IF override set, ended or asked; a change retunes as `rxaf_ask`'s does.
    pub(super) fn rxif_ask(&mut self, set: Option<Option<u16>>) -> DebugAns {
        if let Some(v) = set {
            self.rxif = v;
            if self.path.keyed().is_none() {
                for s in self.tuned.map(|t| t.map(|(s, _)| s)).into_iter().flatten().filter(|&s| (s as usize) < SLOTS) {
                    self.retune(s);
                }
            }
        }
        DebugAns::RxIf(self.rxif)
    }

    /// TERM-42.3: a held register added or replaced, all ended, or asked; a change retunes as `rxaf_ask`'s does.
    pub(super) fn hold_ask(&mut self, set: Option<Option<(u8, u16)>>) -> DebugAns {
        if let Some(h) = set {
            match h {
                None => self.holds = [(0, 0); ferrite_core::msg::HOLDS],
                Some((r, v)) => {
                    let at = self.holds.iter().position(|x| x.0 == r).or_else(|| self.holds.iter().position(|x| x.0 == 0));
                    match at {
                        Some(i) => self.holds[i] = (r, v),
                        None => return DebugAns::Refused("four registers held already: bk hold off first"),
                    }
                }
            }
            if self.path.keyed().is_none() {
                for s in self.tuned.map(|t| t.map(|(s, _)| s)).into_iter().flatten().filter(|&s| (s as usize) < SLOTS) {
                    self.retune(s);
                }
            }
        }
        DebugAns::Hold(self.holds)
    }
}
