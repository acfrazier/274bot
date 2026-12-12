//! Lean process render-head registry.
//!
//! Tracks attached render heads (`(SlotKey, HeadGeneration)`) up to
//! [`RENDER_HEAD_CAP`] with fixed inline storage and zero dynamic heap
//! allocations per attach or retire. Each attached head renders its own scene
//! directly on the backend without cross-slot lease reservations or pumps.

use std::fmt;
use std::num::NonZeroU64;
use std::sync::{Arc, Mutex, MutexGuard};

use api::identity::SlotKey;
use thiserror::Error;

/// Maximum number of simultaneously attached render heads.
pub const RENDER_HEAD_CAP: usize = 128;

/// A render-head generation, distinct from the slot worker's [`SlotKey`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct HeadGeneration(NonZeroU64);

impl HeadGeneration {
    /// The opaque scalar passed to a render backend or diagnostics row.
    pub const fn get(self) -> u64 {
        self.0.get()
    }
}

/// A head identity: one slot's current attachment to the render service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HeadIdentity {
    slot: SlotKey,
    generation: HeadGeneration,
}

impl HeadIdentity {
    /// The slot worker lifetime that owns this head.
    pub const fn slot(self) -> SlotKey {
        self.slot
    }

    /// The monotonic generation that advances on every attach.
    pub const fn generation(self) -> HeadGeneration {
        self.generation
    }
}

/// Typed admission refusal when attaching a head.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum RenderRefusal {
    #[error("render head cap reached ({cap})")]
    HeadCap { cap: usize },
    #[error("slot already has an attached render head")]
    SlotAlreadyAttached,
}

/// Typed render-service failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum RenderError {
    #[error(transparent)]
    Refused(#[from] RenderRefusal),
    #[error("head lease belongs to a different render service")]
    WrongService,
    #[error("render head is already retired")]
    StaleHead,
    #[error("render configuration is locked after initialization")]
    ConfigurationLocked,
    #[error("render head generation space is exhausted")]
    HeadGenerationExhausted,
}

struct ServiceState {
    heads: [Option<HeadIdentity>; RENDER_HEAD_CAP],
    last_generation: u64,
}

struct ServiceInner {
    state: Mutex<ServiceState>,
}

fn lock_state(inner: &ServiceInner) -> MutexGuard<'_, ServiceState> {
    inner
        .state
        .lock()
        .expect("render service lock is never poisoned")
}

/// Non-Clone attachment lease for one active render head.
///
/// Dropping a live lease retires its head slot automatically.
pub struct HeadLease {
    service: Arc<ServiceInner>,
    identity: HeadIdentity,
    active: bool,
}

impl fmt::Debug for HeadLease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HeadLease")
            .field("identity", &self.identity)
            .field("active", &self.active)
            .finish()
    }
}

impl HeadLease {
    /// The slot and generation bound to this head attachment.
    pub const fn identity(&self) -> HeadIdentity {
        self.identity
    }
}

impl Drop for HeadLease {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        let mut state = lock_state(&self.service);
        retire_slot(&mut state, self.identity);
    }
}

fn retire_slot(state: &mut ServiceState, identity: HeadIdentity) -> bool {
    let Some(entry) = state
        .heads
        .iter_mut()
        .find(|entry| **entry == Some(identity))
    else {
        return false;
    };
    *entry = None;
    true
}

/// Bounded registry of currently attached render heads.
#[derive(Clone)]
pub struct RenderService {
    inner: Arc<ServiceInner>,
}

impl fmt::Debug for RenderService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RenderService").finish_non_exhaustive()
    }
}

impl Default for RenderService {
    fn default() -> Self {
        Self::new()
    }
}

impl RenderService {
    /// Construct an empty render-head registry.
    pub fn new() -> Self {
        Self {
            inner: Arc::new(ServiceInner {
                state: Mutex::new(ServiceState {
                    heads: [None; RENDER_HEAD_CAP],
                    last_generation: 0,
                }),
            }),
        }
    }

    /// Attach `slot` and mint a fresh [`HeadIdentity`].
    pub fn attach(&self, slot: SlotKey) -> Result<HeadLease, RenderError> {
        let mut state = lock_state(&self.inner);
        if state
            .heads
            .iter()
            .flatten()
            .any(|existing| existing.slot == slot)
        {
            return Err(RenderError::Refused(RenderRefusal::SlotAlreadyAttached));
        }
        let Some(seat_index) = state.heads.iter().position(Option::is_none) else {
            return Err(RenderError::Refused(RenderRefusal::HeadCap {
                cap: RENDER_HEAD_CAP,
            }));
        };
        let next_raw = state
            .last_generation
            .checked_add(1)
            .and_then(NonZeroU64::new)
            .ok_or(RenderError::HeadGenerationExhausted)?;
        state.last_generation = next_raw.get();
        let identity = HeadIdentity {
            slot,
            generation: HeadGeneration(next_raw),
        };
        state.heads[seat_index] = Some(identity);
        drop(state);
        Ok(HeadLease {
            service: Arc::clone(&self.inner),
            identity,
            active: true,
        })
    }

    /// Explicitly retire an attached head lease.
    pub fn retire(&self, head: &mut HeadLease) -> Result<(), RenderError> {
        if !Arc::ptr_eq(&self.inner, &head.service) {
            return Err(RenderError::WrongService);
        }
        if !head.active {
            return Err(RenderError::StaleHead);
        }
        let mut state = lock_state(&self.inner);
        if !retire_slot(&mut state, head.identity) {
            head.active = false;
            return Err(RenderError::StaleHead);
        }
        head.active = false;
        Ok(())
    }
}

#[cfg(feature = "render-test-hooks")]
pub(crate) const fn service_arc_allocation_bytes() -> usize {
    std::alloc::Layout::new::<(usize, usize, ServiceInner)>()
        .pad_to_align()
        .size()
}

#[cfg(test)]
#[path = "render_tests.rs"]
mod tests;
