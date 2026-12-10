//! Earth-centred coordinates (ECEF, WGS-84) to latitude, longitude and height, and an ECEF velocity to speed,
//! course and climb. Integer only, 64-bit, once a frame.
//!
//! Bowring's method, one step, which is good to well under a millimetre at any height a balloon reaches:
//! - p = √(x² + y²); the reduced latitude θ from tan θ = z·a / (p·b);
//! - tan φ = (z + e'²·b·sin³θ) / (p − e²·a·cos³θ);
//! - h = p·cos φ + z·sin φ − a·√(1 − e²·sin²φ).
//!
//! Every sine and cosine is a ratio of two of these lengths (sin θ = z·a / √((z·a)² + (p·b)²) and so on), so no
//! trigonometric function is needed; the two angles out come from a CORDIC arctangent ([`atan2`]). Lengths are
//! centimetres, ratios Q30. Measured against the textbook iteration in `f64` (`tests::against_f64`): under 10 cm
//! horizontally and 5 cm in height, from the surface to 50 km (the angles come out to 1e-7°, about a centimetre).

/// WGS-84 semi-major axis, cm.
const A: i64 = 637_813_700;
/// b/a = 1 − f, Q30.
const B_OVER_A: i64 = 1_070_141_771;
/// e²·a and e'²·b, cm.
const E2_A: i64 = 4_269_767;
const EP2_B: i64 = 4_284_131;
/// e², Q30.
const E2: i64 = 7_188_036;

const ONE: i64 = 1 << 30;

use crate::tables::per_frame::ATAN;

/// √v, rounded down.
pub fn isqrt(v: u64) -> u64 {
    let (mut rem, mut root) = (v, 0u64);
    let mut bit = 1u64 << ((63 - v.max(1).leading_zeros()) & !1);
    while bit != 0 {
        if rem >= root + bit {
            rem -= root + bit;
            root = (root >> 1) + bit;
        } else {
            root >>= 1;
        }
        bit >>= 2;
    }
    root
}

/// The angle of (x, y) from the x axis, in 2^-32 of a turn (-2^31 to 2^31: ±180°). (0, 0) gives 0.
pub fn atan2(y: i64, x: i64) -> i32 {
    // scale the larger to 2^40 (CORDIC grows it by 1.65)
    let big = x.unsigned_abs().max(y.unsigned_abs());
    if big == 0 {
        return 0;
    }
    let lz = big.leading_zeros() as i32 - 23;
    let (mut x, mut y) = if lz >= 0 { (x << lz, y << lz) } else { (x >> -lz, y >> -lz) };
    let mut ang = 0u32;
    if x < 0 {
        (x, y, ang) = (-x, -y, 1 << 31);
    }
    for (i, &t) in ATAN.iter().enumerate() {
        let (dx, dy) = (x >> i, y >> i);
        if y > 0 {
            (x, y, ang) = (x + dy, y - dx, ang.wrapping_add(t));
        } else {
            (x, y, ang) = (x - dy, y + dx, ang.wrapping_sub(t));
        }
    }
    ang as i32
}

/// A turn fraction (2^-32) in degrees x 1e7.
fn deg_e7(turns: i32) -> i32 {
    ((turns as i64 * 3_600_000_000 + (1 << 31)) >> 32) as i32
}

/// Where an ECEF position is, and the turn from ECEF to local east, north, up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geodetic {
    /// Degrees x 1e7.
    pub lat: i32,
    pub lon: i32,
    /// Height above the WGS-84 ellipsoid, cm.
    pub alt: i32,
    /// sin and cos of latitude and longitude, Q30.
    sin_lat: i64,
    cos_lat: i64,
    sin_lon: i64,
    cos_lon: i64,
}

/// Furthest from the centre a coordinate may be, cm (10,737 km): past it, not a sonde (and the squares would
/// overflow).
const FAR: i64 = 1 << 30;

impl Geodetic {
    /// ECEF x, y, z in cm. None for the origin or a coordinate past 10,737 km.
    pub fn from_ecef(x: i32, y: i32, z: i32) -> Option<Self> {
        let (x, y, z) = (x as i64, y as i64, z as i64);
        if x.abs() > FAR || y.abs() > FAR || z.abs() > FAR {
            return None;
        }
        let p = isqrt((x * x + y * y) as u64) as i64;
        // reduced latitude
        let v = (p * B_OVER_A) >> 30;
        let r = isqrt((z * z + v * v) as u64) as i64;
        if r == 0 {
            return None;
        }
        let (s, c) = ((z << 30) / r, (v << 30) / r);
        let s3 = (((s * s) >> 30) * s) >> 30;
        let c3 = (((c * c) >> 30) * c) >> 30;
        let num = z + ((EP2_B * s3) >> 30);
        let den = p - ((E2_A * c3) >> 30);
        let hyp = isqrt((num * num + den * den) as u64) as i64;
        if hyp == 0 {
            return None;
        }
        let (sin_lat, cos_lat) = ((num << 30) / hyp, (den << 30) / hyp);
        let w = isqrt(((1i64 << 60) - E2 * ((sin_lat * sin_lat) >> 30)) as u64) as i64; // Q30
        let alt = (p * cos_lat + z * sin_lat - A * w) >> 30;
        let (sin_lon, cos_lon) = if p == 0 { (0, ONE) } else { ((y << 30) / p, (x << 30) / p) };
        Some(Geodetic {
            lat: deg_e7(atan2(num, den)),
            lon: deg_e7(atan2(y, x)),
            alt: alt.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
            sin_lat,
            cos_lat,
            sin_lon,
            cos_lon,
        })
    }

    /// An ECEF velocity (cm/s) here as horizontal speed (cm/s), course (hundredths of a degree from north, 0 to
    /// 35999) and climb (cm/s).
    pub fn velocity(&self, vx: i16, vy: i16, vz: i16) -> (u16, u16, i16) {
        let (vx, vy, vz) = ((vx as i64) << 8, (vy as i64) << 8, (vz as i64) << 8); // Q8
        let east = (-self.sin_lon * vx + self.cos_lon * vy) >> 30;
        let t = (self.cos_lon * vx + self.sin_lon * vy) >> 30;
        let north = (-self.sin_lat * t + self.cos_lat * vz) >> 30;
        let up = (self.cos_lat * t + self.sin_lat * vz) >> 30;
        let speed = (isqrt((east * east + north * north) as u64) + 128) >> 8;
        let course = (atan2(east, north) as u32 as u64 * 36000 + (1 << 31)) >> 32;
        let climb = (up + 128) >> 8;
        (speed.min(u16::MAX as u64) as u16, (course % 36000) as u16, climb.clamp(i16::MIN as i64, i16::MAX as i64) as i16)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The textbook iteration in f64 (what the prototype does).
    fn reference(x: f64, y: f64, z: f64) -> (f64, f64, f64) {
        let a = 6378137.0;
        let f = 1.0 / 298.257223563;
        let e2 = f * (2.0 - f);
        let lon = y.atan2(x);
        let p = x.hypot(y);
        let mut lat = z.atan2(p * (1.0 - e2));
        let mut h = 0.0;
        for _ in 0..10 {
            let n = a / (1.0 - e2 * lat.sin().powi(2)).sqrt();
            h = p / lat.cos() - n;
            lat = z.atan2(p * (1.0 - e2 * n / (n + h)));
        }
        (lat.to_degrees(), lon.to_degrees(), h)
    }

    fn ecef(lat: f64, lon: f64, h: f64) -> (f64, f64, f64) {
        let a = 6378137.0;
        let f = 1.0 / 298.257223563;
        let e2 = f * (2.0 - f);
        let (la, lo) = (lat.to_radians(), lon.to_radians());
        let n = a / (1.0 - e2 * la.sin().powi(2)).sqrt();
        ((n + h) * la.cos() * lo.cos(), (n + h) * la.cos() * lo.sin(), (n * (1.0 - e2) + h) * la.sin())
    }

    #[test]
    fn isqrt_exact() {
        for v in [0u64, 1, 2, 3, 4, 15, 16, 17, 1 << 40, (1 << 61) - 1, u64::MAX] {
            let r = isqrt(v);
            assert!(r * r <= v && (r + 1).checked_mul(r + 1).is_none_or(|s| s > v), "{v}");
        }
    }

    #[test]
    fn atan2_every_quadrant() {
        for k in 0..3600 {
            let a = (k as f64 / 10.0 - 180.0).to_radians();
            for m in [1000.0, 6.4e8, 2.0e9] {
                let got = atan2((a.sin() * m) as i64, (a.cos() * m) as i64) as f64 / 4294967296.0 * 360.0;
                let mut d = got - a.to_degrees();
                d -= 360.0 * (d / 360.0).round();
                assert!(d.abs() < if m < 2000.0 { 0.1 } else { 1e-6 }, "{k} {m}: {d}");
            }
        }
    }

    /// Positions over the globe from the surface to 50 km: within 10 cm of f64 horizontally and 5 cm in height.
    #[test]
    fn against_f64() {
        let mut worst = (0f64, 0f64);
        for i in 0..4000 {
            let lat = (i as f64 * 0.0451).rem_euclid(180.0) - 90.0;
            let lon = (i as f64 * 7.3).rem_euclid(360.0) - 180.0;
            let h = (i % 50) as f64 * 1000.0 + (i % 7) as f64 * 3.3 - 100.0;
            let (x, y, z) = ecef(lat, lon, h);
            let (x, y, z) = ((x * 100.0).round() as i32, (y * 100.0).round() as i32, (z * 100.0).round() as i32);
            let (rlat, rlon, rh) = reference(x as f64 / 100.0, y as f64 / 100.0, z as f64 / 100.0);
            let g = Geodetic::from_ecef(x, y, z).unwrap();
            let dn = (g.lat as f64 * 1e-7 - rlat).to_radians() * 6.37e6;
            let mut dlon = g.lon as f64 * 1e-7 - rlon;
            dlon -= 360.0 * (dlon / 360.0).round();
            let de = dlon.to_radians() * 6.37e6 * rlat.to_radians().cos();
            let horiz = dn.hypot(de);
            let dh = (g.alt as f64 / 100.0 - rh).abs();
            worst = (worst.0.max(horiz), worst.1.max(dh));
        }
        assert!(worst.0 < 0.1 && worst.1 < 0.05, "worst {worst:?} m");
    }

    #[test]
    fn velocity_east_north_up() {
        // on the equator at 0°E: x is up, y east, z north
        let g = Geodetic::from_ecef(637_813_700, 0, 0).unwrap();
        assert!(g.lat.abs() <= 1 && g.lon.abs() <= 1 && g.alt == 0, "{g:?}");
        assert_eq!(g.velocity(300, 400, 0), (400, 9000, 300));
        assert_eq!(g.velocity(-10, 0, 500), (500, 0, -10));
        assert_eq!(g.velocity(0, -300, -400), (500, 21687, 0));
        assert_eq!(Geodetic::from_ecef(0, 0, 0), None);
    }
}
