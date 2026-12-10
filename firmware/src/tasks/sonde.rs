//! The radiosondes' side of the UI task (SONDE-3), beside D-STAR's: the DSP task's decoder slot is the sonde
//! receiver's while the Radio task listens for them ([`ferrite_app::App::sonde_decoding`], [`DspCmd::Sonde`]); what
//! it hears comes back on [`SONDE_RX`] and goes to the screen's list, in the store's `extra`
//! ([`ferrite_app::App::sonde_heard`]).

use super::dsp::SONDE_RX;
use crate::chan::DSP;
use ferrite_app::App;
use ferrite_core::msg::{DspCmd, LiveAll};

pub struct Sonde {
    /// What the DSP task was last told (None: not yet).
    on: Option<bool>,
}

impl Sonde {
    pub const fn new() -> Self {
        Sonde { on: None }
    }

    /// Whether the next turn has anything to do.
    pub fn due(&self, app: &App, live: &LiveAll) -> bool {
        self.on != Some(app.sonde_decoding(live)) || !SONDE_RX.is_empty()
    }

    /// One turn of the UI task's loop.
    pub fn poll(&mut self, app: &App, live: &LiveAll) {
        let want = app.sonde_decoding(live);
        if self.on != Some(want) && DSP.try_send(DspCmd::Sonde(want)).is_ok() {
            self.on = Some(want);
        }
        // the store is made before the UI task's loop starts: it is there whenever this runs
        let Some(store) = crate::store::STORE.try_get() else { return };
        while let Ok(h) = SONDE_RX.try_receive() {
            app.sonde_heard(store.0, &h);
        }
    }
}
