//! Every table, by how often it is read, so the firmware can place them: [`per_frame`] (once a frame, or once per
//! harmonic as it is set up: slow flash will do) and [`per_sample`] (in the synthesis's sample loops: fast flash).
//! All are named `static`s.

pub mod per_frame;
pub mod per_sample;
