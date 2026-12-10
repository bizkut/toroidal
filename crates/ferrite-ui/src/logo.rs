//! The boot logo's SPI part (decision 335, UPD-23; [`ferrite_core::part::LOGO`]): Toroidal draws no logo, so the
//! part is written with no masks in it. It stays in the update file's parts, `logo.bin`, as the `.ffw` format has it.
//!
//! Body: ring length u16, windings length u16, then the masks' bytes (none here: both lengths 0).

/// The part's body (host builds: the packer writes it): two empty masks.
#[cfg(feature = "std")]
pub fn body() -> std::vec::Vec<u8> {
    std::vec![0; 4]
}
