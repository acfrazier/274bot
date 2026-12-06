//! Explicit demand handles returned to panel and TUI callers.

use crate::map_cache::demand::{MapDemand, MapJobStatus};
use crate::map_cache::error::MapCacheError;
use crate::map_cache::manager::{is_terminal, MapDemandManager};
use crate::map_cache::profile::MapProfileDescriptor;
use crate::map_cache::ready::{ConsumerLease, ReadyImages, ReadyMap};
use parking_lot::Mutex;
use script::work_admission::WorkService;
use std::fmt;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

/// Handle returned by an explicit panel/TUI demand.  Dropping the last active
/// handle parks the worker at its latest validated checkpoint; it does not
/// delete completed units or automatically retry a failure.
pub struct MapDemandHandle {
    pub(in crate::map_cache) manager: MapDemandManager,
    pub(in crate::map_cache) descriptor: MapProfileDescriptor,
    pub(in crate::map_cache) demand: MapDemand,
    pub(in crate::map_cache) generation: Option<u64>,
    pub(in crate::map_cache) status: Arc<Mutex<MapJobStatus>>,
    pub(in crate::map_cache) ready_slot: Option<Arc<Mutex<Option<ReadyMap>>>>,
    pub(in crate::map_cache) ready_owner: Option<Arc<ReadyMap>>,
    pub(in crate::map_cache) lease: Option<Arc<ConsumerLease>>,
    /// Terrain lease kept from an admission decision (see
    /// [`Self::with_terrain_pin`]).
    pub(in crate::map_cache) terrain_pin: Option<Arc<ReadyImages>>,
}

impl fmt::Debug for MapDemandHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MapDemandHandle")
            .field("demand", &self.demand)
            .field("generation", &self.generation)
            .field("status", &self.status())
            .finish()
    }
}

impl MapDemandHandle {
    pub(in crate::map_cache) fn running(
        manager: MapDemandManager,
        descriptor: MapProfileDescriptor,
        demand: MapDemand,
        generation: u64,
        status: Arc<Mutex<MapJobStatus>>,
        ready_slot: Arc<Mutex<Option<ReadyMap>>>,
    ) -> Self {
        let lease = Arc::new(ConsumerLease {
            manager: Arc::clone(&manager.inner),
            generation,
            released: AtomicBool::new(false),
        });
        Self {
            manager,
            descriptor,
            demand,
            generation: Some(generation),
            status,
            ready_slot: Some(ready_slot),
            ready_owner: None,
            lease: Some(lease),
            terrain_pin: None,
        }
    }

    pub(in crate::map_cache) fn already_ready(
        manager: MapDemandManager,
        descriptor: MapProfileDescriptor,
        demand: MapDemand,
        ready: Arc<ReadyMap>,
    ) -> Self {
        Self {
            manager,
            descriptor,
            demand,
            generation: None,
            status: Arc::new(Mutex::new(MapJobStatus::Ready)),
            ready_slot: None,
            ready_owner: Some(ready),
            lease: None,
            terrain_pin: None,
        }
    }
    pub(in crate::map_cache) fn terminal(
        manager: MapDemandManager,
        descriptor: MapProfileDescriptor,
        demand: MapDemand,
        status: MapJobStatus,
    ) -> Self {
        Self {
            manager,
            descriptor,
            demand,
            generation: None,
            status: Arc::new(Mutex::new(status)),
            ready_slot: None,
            ready_owner: None,
            lease: None,
            terrain_pin: None,
        }
    }

    pub fn demand(&self) -> MapDemand {
        self.demand
    }
    pub fn generation(&self) -> Option<u64> {
        self.generation
    }
    /// Ready without cloning the status (no allocation on a UI frame).
    pub fn is_ready(&self) -> bool {
        self.manager.reap();
        matches!(&*self.status.lock(), MapJobStatus::Ready)
    }
    pub fn status(&self) -> MapJobStatus {
        self.manager.reap();
        self.status.lock().clone()
    }
    /// Wait for one shared WorkAdmission publication without holding the
    /// manager or UI state lock. A timeout is a normal poll boundary.
    pub fn wait_for_change(
        &self,
        timeout: Duration,
    ) -> script::work_admission::PublicationWaitOutcome {
        let Ok(shared) = WorkService::shared() else {
            return script::work_admission::PublicationWaitOutcome::Unavailable;
        };
        let observed = shared.lock().publication_epoch();
        self.manager.reap();
        if is_terminal(&self.status.lock()) {
            return script::work_admission::PublicationWaitOutcome::Changed;
        }
        WorkService::wait_for_publication_change(&shared, observed, timeout)
    }
    pub fn cancel(&self) {
        if let Some(lease) = &self.lease {
            lease.release();
        }
    }
    pub fn ready(&self) -> Result<ReadyMap, MapCacheError> {
        if let Some(owner) = &self.ready_owner {
            return Ok((**owner).clone());
        }
        if let Some(slot) = &self.ready_slot {
            if let Some(ready) = slot.lock().as_ref() {
                return Ok(ready.clone());
            }
        }
        self.manager.open_ready(&self.descriptor, self.demand)
    }
    pub fn descriptor(&self) -> &MapProfileDescriptor {
        &self.descriptor
    }
    /// Keep `terrain` leased for this handle's lifetime, so the terrain an
    /// admission decision relied on cannot be pruned while the worker derives
    /// the catalogue and adopts it.
    pub fn with_terrain_pin(mut self, terrain: Arc<ReadyImages>) -> Self {
        self.terrain_pin = Some(terrain);
        self
    }
}

impl Clone for MapDemandHandle {
    fn clone(&self) -> Self {
        let mut clone = self.clone_demand();
        clone.terrain_pin = self.terrain_pin.as_ref().map(Arc::clone);
        clone
    }
}

impl MapDemandHandle {
    pub(in crate::map_cache) fn clone_demand(&self) -> Self {
        if let Some(lease) = &self.lease {
            // A cloned UI view shares one cancellation lease.  The original
            // and clone therefore cannot accidentally cancel each other twice.
            Self {
                manager: self.manager.clone(),
                descriptor: self.descriptor.clone(),
                demand: self.demand,
                generation: self.generation,
                status: Arc::clone(&self.status),
                ready_slot: self.ready_slot.as_ref().map(Arc::clone),
                ready_owner: self.ready_owner.as_ref().map(Arc::clone),
                lease: Some(Arc::clone(lease)),
                terrain_pin: self.terrain_pin.as_ref().map(Arc::clone),
            }
        } else if let Some(owner) = &self.ready_owner {
            Self::already_ready(
                self.manager.clone(),
                self.descriptor.clone(),
                self.demand,
                Arc::clone(owner),
            )
        } else {
            Self::terminal(
                self.manager.clone(),
                self.descriptor.clone(),
                self.demand,
                self.status(),
            )
        }
    }
}
