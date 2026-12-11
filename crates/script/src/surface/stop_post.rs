//! The posted Stop request of ADR 0023 item 29.
//!
//! A Stop of a surface whose script code runs inside the slot's dispatch waits
//! for the slot lock. The dispatch in flight holds that lock, so the Stop
//! first asks the run to end its entry at the next check. The ask needs no
//! slot lock: the host keeps one [`StopPost`] beside each slot lock, and the
//! slot arms it with the request handle of its live run.

use std::sync::{Arc, Mutex, MutexGuard};

/// The request handle of one live run. `post` asks the run to end the entry
/// in flight at its next check and to refuse each later dispatch. It never
/// blocks and never enters the script runtime; the Stop that follows still
/// runs the run's stop hook.
pub trait StopRequest: Send + Sync {
    /// Write the request. A run that already has a terminal cause keeps it.
    fn post(&self);
}

struct ArmedStop {
    request: Arc<dyn StopRequest>,
    identity: Option<String>,
    generation: u64,
}

/// The posted-Stop cell of one slot. The slot arms it while it holds a run
/// with a request handle. A control thread posts through it with no slot
/// lock. The inner lock is held for one handle call at most, never while
/// script code runs.
#[derive(Default)]
pub struct StopPost {
    armed: Mutex<Option<ArmedStop>>,
}

impl StopPost {
    fn armed(&self) -> MutexGuard<'_, Option<ArmedStop>> {
        self.armed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Post to the live run, if the slot has one. Returns whether a run
    /// received the request.
    pub fn post(&self) -> bool {
        match self.armed().as_ref() {
            Some(armed) => {
                armed.request.post();
                true
            }
            None => false,
        }
    }

    /// Post only to the run with this source identity and runtime
    /// generation, the pair a conditional Stop checks under the slot lock.
    pub fn post_if(&self, identity: &str, generation: u64) -> bool {
        match self.armed().as_ref() {
            Some(armed)
                if armed.generation == generation
                    && armed.identity.as_deref() == Some(identity) =>
            {
                armed.request.post();
                true
            }
            _ => false,
        }
    }

    pub(crate) fn arm(
        &self,
        request: Arc<dyn StopRequest>,
        identity: Option<String>,
        generation: u64,
    ) {
        *self.armed() = Some(ArmedStop {
            request,
            identity,
            generation,
        });
    }

    pub(crate) fn disarm(&self) {
        *self.armed() = None;
    }
}
