//! Focused-slot speaker gate: at most one cpal speaker, owned by the
//! focused slot while its applied client mode is highmem. A queued memory
//! setting never affects the speaker. The gate is generic so the
//! open/close decision is unit-testable without a real audio device; the
//! panel instantiates it with `client::sound::output::AudioOut`.

use std::sync::Mutex;

/// What a frame's reconcile did to the speaker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioChange {
    None,
    Opened,
    Closed,
}

/// The speaker belongs to the focused slot only when its applied client
/// memory mode enables sound.
fn should_own(name: &str, focused: Option<&str>, music_on: bool) -> bool {
    music_on && focused == Some(name)
}

/// Slot threads reconcile from their applied client mode through
/// [`AudioGate::frame`]; the open closure runs on the client-owning thread.
/// Stopped slots release their speaker through [`AudioGate::release`].
pub struct AudioGate<S> {
    inner: Mutex<GateInner<S>>,
}

struct GateInner<S> {
    /// The slot that owns the open speaker.
    owner: Option<String>,
    /// The open speaker; dropping it stops the device callback.
    speaker: Option<S>,
}

impl<S> Default for AudioGate<S> {
    fn default() -> Self {
        Self::new()
    }
}

impl<S> AudioGate<S> {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(GateInner {
                owner: None,
                speaker: None,
            }),
        }
    }

    /// The slot that currently owns the speaker, if any.
    pub fn owner(&self) -> Option<String> {
        self.inner
            .lock()
            .expect("inner mutex poisoned")
            .owner
            .clone()
    }

    /// Tear down the speaker if `name` owns it (a slot stopped/removed).
    pub fn release(&self, name: &str) -> AudioChange {
        let mut g = self.inner.lock().expect("inner mutex poisoned");
        if g.owner.as_deref() == Some(name) {
            g.speaker = None;
            g.owner = None;
            return AudioChange::Closed;
        }
        AudioChange::None
    }

    /// Reconcile this slot's speaker with the policy. `open` runs once on
    /// the slot thread that owns the `Client` when this slot is the one
    /// that should hold the speaker; a failed open stays silent (spec:
    /// audio device failure is not fatal).
    pub fn frame(
        &self,
        name: &str,
        focused: Option<&str>,
        music_on: bool,
        open: impl FnOnce() -> Option<S>,
    ) -> AudioChange {
        let mut g = self.inner.lock().expect("inner mutex poisoned");
        if should_own(name, focused, music_on) {
            if g.owner.as_deref() != Some(name) {
                // Retarget: any open speaker belonged to a slot that lost
                // the focus (or a failed open); replace it with ours.
                g.speaker = None;
                g.owner = None;
                if let Some(s) = open() {
                    g.speaker = Some(s);
                    g.owner = Some(name.to_string());
                    return AudioChange::Opened;
                }
            }
            return AudioChange::None;
        }
        if g.owner.as_deref() == Some(name) {
            g.speaker = None;
            g.owner = None;
            return AudioChange::Closed;
        }
        AudioChange::None
    }
}
