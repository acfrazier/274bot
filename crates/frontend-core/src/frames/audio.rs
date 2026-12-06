//! The focused-slot speaker gate: at most one speaker, owned by the focused
//! slot while its applied client mode plays music.

/// What a speaker-gate step did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioChange {
    None,
    Opened,
    Closed,
}

impl AudioChange {
    fn from_host(change: host_play::audio::AudioChange) -> Self {
        match change {
            host_play::audio::AudioChange::None => Self::None,
            host_play::audio::AudioChange::Opened => Self::Opened,
            host_play::audio::AudioChange::Closed => Self::Closed,
        }
    }
}

/// The focused-slot speaker gate: at most one speaker `S`, owned by the
/// focused slot while its applied client mode plays music.
pub struct AudioGate<S>(host_play::audio::AudioGate<S>);

impl<S> Default for AudioGate<S> {
    fn default() -> Self {
        Self(host_play::audio::AudioGate::new())
    }
}

impl<S> AudioGate<S> {
    /// The slot holding the speaker.
    pub fn owner(&self) -> Option<String> {
        self.0.owner()
    }

    /// `name` left: close its speaker if it holds it.
    pub fn release(&self, name: &str) -> AudioChange {
        AudioChange::from_host(self.0.release(name))
    }

    /// One frame of `name`: open a speaker through `open` when it should
    /// own one, close it when it should not.
    pub fn frame(
        &self,
        name: &str,
        focused: Option<&str>,
        music_on: bool,
        open: impl FnOnce() -> Option<S>,
    ) -> AudioChange {
        AudioChange::from_host(self.0.frame(name, focused, music_on, open))
    }
}
