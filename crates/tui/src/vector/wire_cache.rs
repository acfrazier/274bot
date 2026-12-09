//! A byte-capped, least-recently-used cache of model wireframes, shared by
//! the 3D viewport and the inventory grid.
//!
//! A wireframe is keyed by the cache-model ids it was built from, so two NPC
//! types, a loc and an item that share a model share one entry. Building one
//! decodes a model, which a frame cannot afford many of: [`WireCache`] lets a
//! frame build [`LOADS_PER_FRAME`] and answers `None` (the caller draws its
//! fallback) for the rest. A model that is not available yet is remembered for
//! [`RETRY`] so it is not asked for again every frame.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::model::Wireframe;

/// The cache's byte cap.
pub const WIRE_CACHE_BYTES: usize = 8 << 20;
/// Wireframes a frame may build.
pub const LOADS_PER_FRAME: u8 = 2;
/// How long a model that was not available stays unasked.
pub const RETRY: Duration = Duration::from_secs(4);
/// A wireframe bigger than this share of the cap is not kept (a model that
/// large would evict everything else and still not draw readably).
const MAX_SHARE: usize = 8;
/// What a slot costs besides its wireframe: the map entry, the slot and the
/// key's header.
const SLOT_OVERHEAD: usize = 96;

struct Slot {
    wire: Option<Arc<Wireframe>>,
    bytes: usize,
    used: u64,
    /// When a slot without a wireframe may ask again; `None` is never.
    retry: Option<Instant>,
}

/// The cache. Memory is bounded by [`WireCache::bytes`] `<=` its cap at every
/// call's return.
pub struct WireCache {
    slots: HashMap<Box<[i32]>, Slot>,
    bytes: usize,
    cap: usize,
    clock: u64,
    loads: u8,
}

impl Default for WireCache {
    fn default() -> Self {
        Self::with_cap(WIRE_CACHE_BYTES)
    }
}

impl WireCache {
    pub fn with_cap(cap: usize) -> Self {
        Self {
            slots: HashMap::new(),
            bytes: 0,
            cap,
            clock: 0,
            loads: LOADS_PER_FRAME,
        }
    }

    /// Bytes the cache holds, keys and slots included.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// Whether `models` has a wireframe in the cache (no load, no touch).
    pub fn holds(&self, models: &[i32]) -> bool {
        self.slots
            .get(models)
            .is_some_and(|slot| slot.wire.is_some())
    }

    /// A new frame: the build allowance is whole again.
    pub fn begin_frame(&mut self) {
        self.loads = LOADS_PER_FRAME;
    }

    /// The wireframe of `models`, building it with `build` when the cache has
    /// none and the frame's allowance and the retry time permit. `None` means
    /// draw the fallback this frame.
    pub fn get(
        &mut self,
        models: &[i32],
        now: Instant,
        build: impl FnOnce(&[i32]) -> Option<Wireframe>,
    ) -> Option<Arc<Wireframe>> {
        if models.is_empty() {
            return None;
        }
        self.clock += 1;
        let clock = self.clock;
        if let Some(slot) = self.slots.get_mut(models) {
            slot.used = clock;
            if let Some(wire) = &slot.wire {
                return Some(Arc::clone(wire));
            }
            if !slot.retry.is_some_and(|at| now >= at) {
                return None;
            }
        }
        if self.loads == 0 {
            return None;
        }
        self.loads -= 1;
        match build(models) {
            Some(wire) => self.insert(models, wire, now),
            None => {
                self.store(models, None, 0, Some(now + RETRY));
                None
            }
        }
    }

    /// Keep `wire` for `models` (replacing any slot), evicting the least
    /// recently used slots to stay under the cap. A wireframe over the size
    /// limit is refused and remembered as unavailable.
    pub fn insert(
        &mut self,
        models: &[i32],
        wire: Wireframe,
        now: Instant,
    ) -> Option<Arc<Wireframe>> {
        let bytes = wire.heap_bytes();
        if bytes > self.cap / MAX_SHARE {
            self.store(models, None, 0, None);
            return None;
        }
        let wire = Arc::new(wire);
        self.store(models, Some(Arc::clone(&wire)), bytes, Some(now + RETRY));
        Some(wire)
    }

    fn store(
        &mut self,
        models: &[i32],
        wire: Option<Arc<Wireframe>>,
        bytes: usize,
        retry: Option<Instant>,
    ) {
        let cost = bytes + SLOT_OVERHEAD + std::mem::size_of_val(models);
        self.clock += 1;
        let slot = Slot {
            wire,
            bytes: cost,
            used: self.clock,
            retry,
        };
        if let Some(old) = self.slots.insert(models.into(), slot) {
            self.bytes -= old.bytes;
        }
        self.bytes += cost;
        self.evict(models);
    }

    /// Drop the least recently used slots (never `keep`) until under the cap.
    fn evict(&mut self, keep: &[i32]) {
        while self.bytes > self.cap {
            let oldest = self
                .slots
                .iter()
                .filter(|(key, _)| key.as_ref() != keep)
                .min_by_key(|(_, slot)| slot.used)
                .map(|(key, _)| key.clone());
            let Some(key) = oldest else {
                return;
            };
            if let Some(slot) = self.slots.remove(&key) {
                self.bytes -= slot.bytes;
            }
        }
    }
}

#[cfg(test)]
#[path = "wire_cache_tests.rs"]
mod tests;
