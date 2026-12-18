//! Speaker output over the adapted `Client`'s shared sound state.

use std::sync::Arc;

use client::sound::{AudioError, AudioOut};

use super::Client;

impl Client {
    /// Open the default speaker over this client's synth, fade, and wave playback.
    pub fn open_audio_out(&self) -> Result<AudioOut, AudioError> {
        AudioOut::try_open(
            Arc::clone(&self.0.midi),
            Arc::clone(&self.0.waves),
            Arc::clone(&self.0.fade),
        )
    }
}
