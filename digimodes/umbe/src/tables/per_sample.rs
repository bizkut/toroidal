//! The tables read in the synthesis's per-sample loops, for the firmware to keep in fast flash: only the window.
//!
//! mbelib 1.3's synthesis window at 8000 samples/s (`Ws` in `mbelib_const.h`), Copyright (C) 2010 mbelib Author,
//! under the ISC licence in `LICENSE-mbelib.txt`.

/// mbelib's window `Ws` (321 values) is 0 up to 55, a ramp up in steps of 0.02 to 1 at 105, 1 to 215, the same ramp
/// down to 0 at 265, then 0; each of its literals is k/50. These are the ramps' insides, 0.02 to 0.98 and back:
/// this frame's half of the window, `Ws[n]`, is 0 below n = 56, `RAMP_UP[n - 56]` from 56 to 104 and 1 from 105;
/// the previous frame's, `Ws[n + 160]`, is 1 below 56, `RAMP_DOWN[n - 56]` from 56 to 104 and 0 from 105.
pub static RAMP_UP: [f32; 49] = ramp(false);
pub static RAMP_DOWN: [f32; 49] = ramp(true);

const fn ramp(down: bool) -> [f32; 49] {
    let mut r = [0.0; 49];
    let mut k = 0;
    while k < 49 {
        r[k] = (if down { 49 - k } else { k + 1 }) as f32 / 50.0;
        k += 1;
    }
    r
}
