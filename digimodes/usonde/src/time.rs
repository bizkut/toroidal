//! Times as Unix seconds (UTC): from GPS week and time of week (RS41), and from a calendar date (DFM).

use core::num::NonZeroU32;

/// A moment, UTC.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Time {
    /// Seconds since 1970-01-01 00:00 UTC (Unix time).
    pub unix: NonZeroU32,
    /// Milliseconds into the second, 0 to 999.
    pub ms: u16,
}

/// The GPS epoch, 1980-01-06 00:00 UTC, in Unix seconds.
const GPS_EPOCH: u32 = 315_964_800;

use crate::tables::per_frame::LEAPS;

/// GPS week (counted from 1980, not modulo 1024) and milliseconds into it, as UTC. None for a time of week past
/// the week's end.
pub fn from_gps(week: u16, tow_ms: u32) -> Option<Time> {
    if tow_ms >= 604_800_000 {
        return None;
    }
    let gps = GPS_EPOCH as u64 + week as u64 * 604_800 + (tow_ms / 1000) as u64;
    let mut leap = 15;
    for &(from, n) in &LEAPS {
        if gps - n as u64 >= from as u64 {
            leap = n;
        }
    }
    let unix = u32::try_from(gps - leap as u64).ok()?;
    Some(Time { unix: NonZeroU32::new(unix)?, ms: (tow_ms % 1000) as u16 })
}

/// Days from 1970-01-01 to a date of the Gregorian calendar (month 1 to 12).
pub fn days_from_civil(year: i32, month: u32, day: u32) -> i32 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400; // 0 to 399
    let mp = (month + 9) % 12; // March = 0
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe as u32 * 365 + yoe as u32 / 4 - yoe as u32 / 100 + doy;
    era * 146_097 + doe as i32 - 719_468
}

/// A date and time of day as Unix seconds; None for a field out of range or a time before 1970.
pub fn unix(year: u16, month: u8, day: u8, hour: u8, minute: u8, second: u8) -> Option<NonZeroU32> {
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let days = days_from_civil(year as i32, month as u32, day as u32);
    let s = days as i64 * 86_400 + hour as i64 * 3600 + minute as i64 * 60 + second as i64;
    NonZeroU32::new(u32::try_from(s).ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
        assert_eq!(unix(2017, 1, 1, 0, 0, 0).unwrap().get(), 1_483_228_800);
        assert_eq!(unix(2019, 2, 10, 5, 32, 21).unwrap().get(), 1_549_776_741);
        assert_eq!(unix(2019, 13, 10, 5, 32, 21), None);
    }

    /// The prototype's frames (rs41-result.txt): GPS week and time of week to UTC, with the leap seconds of the
    /// day.
    #[test]
    fn gps_weeks() {
        // w1801 tow 390733.999 = 2014-07-17 12:31:57 UTC (16 s)
        assert_eq!(from_gps(1801, 390_733_999), Some(Time { unix: unix(2014, 7, 17, 12, 31, 57).unwrap(), ms: 999 }));
        // w2149 tow 274539.001 = 2021-03-17 04:15:21 UTC (18 s)
        assert_eq!(from_gps(2149, 274_539_001), Some(Time { unix: unix(2021, 3, 17, 4, 15, 21).unwrap(), ms: 1 }));
        // w2303 tow 511501.000 = 2024-03-01 22:04:43 UTC
        assert_eq!(from_gps(2303, 511_501_000), Some(Time { unix: unix(2024, 3, 1, 22, 4, 43).unwrap(), ms: 0 }));
        assert_eq!(from_gps(2303, 604_800_000), None);
    }
}
