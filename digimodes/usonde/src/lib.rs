//! # usonde
//!
//! Weather radiosondes for microcontrollers: who is up there (the sonde's serial number), where (latitude,
//! longitude, height), how it moves (speed, course, climb), when (GPS time), and what it measures (temperature,
//! humidity, pressure), from FM discriminator audio. Part of udigimodes: `no_std`, no allocation, integers only
//! but for the sensor formulas ([`ptu`], single-precision floats once a frame).
//!
//! - [`Receiver`]: audio in, a [`Report`] out per frame with a readable status: Vaisala RS41 (RS41-SG, -SGP, -SGE;
//!   the RS41-SGM's position is encrypted) and Graw DFM (DFM-06, -09, -09P, -17, -17P, PS-15). It listens for
//!   both at once and each report says which it was.
//! - [`rs41`] and [`dfm`]: each type's framing and fields, from bits.
//! - [`rs`]: RS41's Reed-Solomon code. [`geo`]: earth-centred coordinates to latitude, longitude and height.
//! - [`ptu`]: temperature, humidity and pressure.
//! - [`m10`]: Meteomodem M10 frames (checksum and fields) from bytes; there is no M10 receiver: its 9600
//!   half-symbols a second do not pass a 3 kHz audio path or 24000 samples a second.
//! - [`encode`]: frames from fields, for tests and a bench generator.
//!
//! The formats' facts and where each was read are in the README.

#![no_std]
#![allow(clippy::needless_range_loop)]

pub mod demod;
pub mod dfm;
pub mod encode;
mod fmath;
pub mod geo;
pub mod m10;
pub mod ptu;
pub mod rs;
pub mod rs41;
mod rx;
pub mod tables;
pub mod time;

use core::num::{NonZeroU32, NonZeroU8};

pub use rx::{Counts, Receiver};
pub use time::Time;

/// The sonde types received.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Rs41,
    Dfm,
}

/// Which sonde a report is from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Sonde {
    /// Vaisala RS41: its serial number as printed on it, eight ASCII characters (e.g. `S3450125`).
    Rs41 { serial: [u8; 8] },
    /// Graw DFM. The serial number comes in two halves on one configuration channel, a cycle of the channels
    /// apart: None for up to about 14 s (DFM-09) or 16 s (DFM-17) after the first frame. The model is known with
    /// it. A DFM-06's (and DFM-06P's) serial is six hex digits (print it in hex); the others' are decimal.
    Dfm { model: DfmModel, serial: Option<NonZeroU32> },
}

impl Sonde {
    pub fn kind(&self) -> Kind {
        match self {
            Sonde::Rs41 { .. } => Kind::Rs41,
            Sonde::Dfm { .. } => Kind::Dfm,
        }
    }
}

/// A DFM's model, from the configuration channel its serial number is on (6: DFM-06; 7, 8: DFM-06P or PS-15;
/// 0xA: DFM-09; 0xB: DFM-17; 0xC: DFM-09P or DFM-17 by the sensor; 0xD: DFM-17P). A DFM-17 with a serial from
/// 23000000 on uses channel 0xA, like a DFM-09: the two are told apart by the signal's polarity (DFM-17s send
/// their Manchester code the other way up), so on a radio whose discriminator turns the audio over the guess
/// between those two is the wrong way round.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DfmModel {
    /// Not yet known (the serial number has not come).
    Unknown,
    Dfm06,
    Dfm06P,
    Ps15,
    Dfm09,
    Dfm09P,
    Dfm17,
    Dfm17P,
}

/// What a report says about position.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Gps {
    /// A position: [`Report::pos`].
    Fix,
    /// The sonde has no fix: its position was zeros, or no satellites were used.
    NoFix,
    /// The frame had no position block.
    Absent,
    /// The position block was there but damaged (its CRC failed), or the frame was beyond repair and none was
    /// found.
    Failed,
    /// An RS41-SGM in an encrypted mode: the position is in the encrypted block.
    Encrypted,
}

/// A position and velocity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Pos {
    /// Degrees x 1e7, north and east positive.
    pub lat: i32,
    pub lon: i32,
    /// Height above the WGS-84 ellipsoid (not above sea level), cm.
    pub alt: i32,
    /// Horizontal speed, cm/s.
    pub speed: u16,
    /// Course over the ground, hundredths of a degree from true north, 0 to 35999.
    pub course: u16,
    /// Vertical speed, cm/s, up positive.
    pub climb: i16,
    /// Satellites used (RS41) or tracked (DFM: the bits set in its satellite map). None when not known: a newer
    /// RS41's satellite block was missing, or a DFM's map has not come yet.
    pub sats: Option<NonZeroU8>,
}

/// What the sonde measured, where its calibration allows (see [`ptu`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Weather {
    /// Air temperature, hundredths of a degree Celsius.
    pub temp: Option<i16>,
    /// Relative humidity, hundredths of a percent (0 to 10000). RS41 only.
    pub humidity: Option<u16>,
    /// Pressure, pascals (hundredths of a hectopascal). RS41-SGP only.
    pub pressure: Option<NonZeroU32>,
}

/// One report: an RS41 frame (one a second), or a DFM's position (its frames carry one, in pieces, each second).
///
/// What the caller should still check, because a frame that passed every check can be wrong by luck, and sondes
/// do send nonsense now and then (a DFM about once a flight sends a frame of invalid GPS data, and its positions
/// can jump): drop a position that implies more than 300 m/s from the sonde's last one (`time` gives the
/// interval), and a report whose time is more than a few hours from the radio's own clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Report {
    pub sonde: Sonde,
    /// RS41: the frame number (one more each second). DFM: the GPS packet counter (8 bits).
    pub frame: u16,
    /// GPS time of the frame, as UTC. None when the time block failed or was absent (an encrypted RS41-SGM) or a
    /// DFM's date has not come yet.
    pub time: Option<Time>,
    pub gps: Gps,
    /// With [`Gps::Fix`] only.
    pub pos: Option<Pos>,
    pub weather: Weather,
    /// What the error correction repaired: RS41, bytes (both Reed-Solomon words; 0 also when a word was beyond
    /// repair and only blocks with good CRCs were used); DFM, bits (since the last report).
    pub corrected: u8,
}

impl Report {
    pub fn kind(&self) -> Kind {
        self.sonde.kind()
    }
}
