//! D-STAR's side of the UI task (DSTAR-3, DSTAR-5), beside the SSTV and ACARS tasks: the DSP task's decoder slot is
//! D-STAR's while the Radio task listens for it ([`ferrite_app::App::dstar_decoding`], [`DspCmd::Dstar`]); what it
//! hears comes back on [`DSTAR_RX`]: the news goes into the list, the voice frames onto the tape in the SPI flash
//! ([`ferrite_core::dstartape::Recorder`], through the store's queue), and once a transmission has ended and its
//! voice is all on the chip the DSP task is told to play it ([`DspCmd::DstarPlay`]).

use super::dsp::DSTAR_RX;
use crate::chan::DSP;
use crate::store::Store;
use ferrite_app::App;
use ferrite_core::dstar::Heard;
use ferrite_core::dstartape::Recorder;
use ferrite_core::msg::{DspCmd, LiveAll};

pub struct Dstar {
    /// What the DSP task was last told (None: not yet).
    on: Option<bool>,
    rec: Recorder,
    /// A recording the DSP task is still to be told to play: its first frame and how many.
    play: Option<(u16, u16)>,
}

impl Dstar {
    pub const fn new() -> Self {
        Dstar { on: None, rec: Recorder::new(), play: None }
    }

    /// The tape has something to do on time: a chunk waiting for the store, a recording waiting to be played.
    pub fn busy(&self) -> bool {
        self.rec.busy() || self.play.is_some()
    }

    /// Whether the next turn has anything to do.
    pub fn due(&self, app: &App, live: &LiveAll) -> bool {
        self.on != Some(app.dstar_decoding(live)) || !DSTAR_RX.is_empty() || self.busy()
    }

    /// One turn of the UI task's loop.
    pub fn poll(&mut self, app: &App, store: &Store, live: &LiveAll, now_ms: u32) {
        let want = app.dstar_decoding(live);
        if self.on != Some(want) && DSP.try_send(DspCmd::Dstar(want)).is_ok() {
            self.on = Some(want);
        }
        if !want {
            // the slot is someone else's: nothing waits to be written or played
            self.rec.close();
            self.play = None;
        }
        loop {
            if let Some(p) = self.rec.poll(store, now_ms) {
                self.play = Some(p);
            }
            if !self.rec.ready() {
                break; // a chunk waits for the store: the news behind it waits too, in its order
            }
            let Ok(h) = DSTAR_RX.try_receive() else { break };
            self.rec.heard(&h, now_ms);
            if !matches!(h, Heard::Voice { .. }) {
                app.dstar_heard(store, &h);
            }
        }
        if let Some((from, frames)) = self.play {
            if DSP.try_send(DspCmd::DstarPlay { from, frames }).is_ok() {
                self.play = None;
            }
        }
    }
}
