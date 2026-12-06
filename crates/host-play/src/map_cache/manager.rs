//! Application-level map demand manager.

use crate::map_cache::charge::host_map_bake_charge;
use crate::map_cache::demand::{upgrade_demand, MapDemand, MapJobStatus};
use crate::map_cache::error::MapCacheError;
use crate::map_cache::handle::MapDemandHandle;
use crate::map_cache::job::{
    ready_slot_satisfies, ActiveJob, JobKey, ManagerInner, ManagerJobs, MapBakeTicket, PendingJob,
    ReadyCache,
};
use crate::map_cache::layout::MapCacheRoot;
use crate::map_cache::profile::{cache_root_key, ArtifactKind, MapProfileDescriptor};
use crate::map_cache::ready::{run_once, ReadyCatalogue, ReadyImages, ReadyMap};
use crate::map_cache::request::{bake_request, BakeRequest, MapBakeInput, MapBakeProducer};
use crate::map_cache::storage::{clear_checkpoint, sync_directory};
use crate::map_cache::{ShippedMap, ShippedSource};
use api::identity::Cancellation;
use api::work::{JobError, WorkAdmission};
use nav_planner::map::MapError;
use parking_lot::{Mutex, MutexGuard};
use script::work_admission::WorkService;
use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
use std::sync::{Arc, Weak};
mod tickets;

/// One application-level map worker.  Clone this owner for panel/TUI callers;
/// the owner remains shared and no bot receives a map copy.
#[derive(Clone)]
pub struct MapDemandManager {
    pub(in crate::map_cache) inner: Arc<ManagerInner>,
}

impl fmt::Debug for MapDemandManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MapDemandManager")
            .field("root", &self.inner.root)
            .finish_non_exhaustive()
    }
}

impl MapDemandManager {
    pub fn new(root: MapCacheRoot, producer: Arc<dyn MapBakeProducer>) -> Self {
        Self::build(root, producer, None)
    }

    /// A manager that installs map data shipped under `shipped` for a
    /// catalogue or image identity that matches it exactly, instead of
    /// deriving or baking that artifact locally.
    pub fn with_shipped_map(
        root: MapCacheRoot,
        producer: Arc<dyn MapBakeProducer>,
        shipped: ShippedMap,
    ) -> Self {
        Self::build(root, producer, Some(Arc::new(ShippedSource::new(shipped))))
    }

    pub(in crate::map_cache) fn build(
        root: MapCacheRoot,
        producer: Arc<dyn MapBakeProducer>,
        shipped: Option<Arc<ShippedSource>>,
    ) -> Self {
        Self {
            inner: Arc::new(ManagerInner {
                root,
                producer,
                shipped,
                jobs: Mutex::new(ManagerJobs {
                    active: None,
                    pending: None,
                    next_generation: 1,
                }),
                ready: Mutex::new(ReadyCache {
                    catalogues: BTreeMap::new(),
                    images: BTreeMap::new(),
                }),
            }),
        }
    }

    pub fn root(&self) -> &MapCacheRoot {
        &self.inner.root
    }

    /// Published terrain imagery for `descriptor` (baked earlier, or shipped
    /// and installed), independent of the catalogue: a missing or stale
    /// catalogue is supplied cheaply by the worker, terrain is the expensive
    /// local bake. The returned value holds a shared lease, so capacity
    /// pruning cannot remove that terrain while it is retained.
    pub fn ready_images(
        &self,
        descriptor: &MapProfileDescriptor,
    ) -> Result<Option<Arc<ReadyImages>>, MapCacheError> {
        self.cached_images(descriptor.revision())
    }

    /// Terrain shipped with this release for `descriptor`'s revision, not yet
    /// found unusable in this process: the worker installs it instead of
    /// baking. Reads only the small shipped description; the worker verifies
    /// every released file while installing.
    pub fn shipped_images_available(&self, descriptor: &MapProfileDescriptor) -> bool {
        self.inner
            .shipped
            .as_ref()
            .is_some_and(|shipped| shipped.images_bundle(descriptor.revision()).is_some())
    }

    pub(in crate::map_cache) fn input_for(
        &self,
        descriptor: &MapProfileDescriptor,
        key: JobKey,
        generation: u64,
        artifact: ArtifactKind,
    ) -> Result<(MapBakeInput, BakeRequest), MapCacheError> {
        let request = bake_request(&self.inner.root, descriptor.clone(), artifact);
        let input = MapBakeInput {
            key,
            generation,
            artifact,
            charge: host_map_bake_charge(&request, self.inner.producer.charge(&request)?)?,
        };
        Ok((input, request))
    }

    pub(in crate::map_cache) fn pending_for(
        &self,
        descriptor: MapProfileDescriptor,
        key: JobKey,
        generation: u64,
        demand: MapDemand,
        artifact: ArtifactKind,
    ) -> Result<PendingJob, MapCacheError> {
        let (input, request) = self.input_for(&descriptor, key, generation, artifact)?;
        let active = ActiveJob {
            key,
            descriptor,
            generation,
            demand: Arc::new(AtomicUsize::new(demand.flag())),
            consumers: Arc::new(AtomicUsize::new(1)),
            status: Arc::new(Mutex::new(MapJobStatus::Queued)),
            ready: Arc::new(Mutex::new(None)),
            artifact,
            ticket: None,
            progress_sequence: 0,
            cancel_requested: false,
        };
        Ok(PendingJob {
            active,
            input,
            request,
            capacity_sequence: None,
        })
    }

    pub(in crate::map_cache) fn running_handle(
        &self,
        descriptor: MapProfileDescriptor,
        demand: MapDemand,
        active: &ActiveJob,
    ) -> MapDemandHandle {
        MapDemandHandle::running(
            self.clone(),
            descriptor,
            demand,
            active.generation,
            Arc::clone(&active.status),
            Arc::clone(&active.ready),
        )
    }

    pub fn request(
        &self,
        descriptor: MapProfileDescriptor,
        demand: MapDemand,
    ) -> Result<MapDemandHandle, MapCacheError> {
        self.reap();
        let key = JobKey::for_revision(descriptor.revision());
        let mut jobs = self.inner.jobs.lock();
        if let Some(handle) = self.join_pending(&mut jobs, key, &descriptor, demand) {
            drop(jobs);
            self.try_submit_pending(true);
            return Ok(handle);
        }
        if let Some((handle, submit)) = self.join_active(&mut jobs, key, &descriptor, demand) {
            drop(jobs);
            if submit {
                self.try_submit_pending(true);
            }
            return Ok(handle);
        }
        self.replace_with_pending(jobs, descriptor, key, demand)
    }

    fn join_pending(
        &self,
        jobs: &mut ManagerJobs,
        key: JobKey,
        descriptor: &MapProfileDescriptor,
        demand: MapDemand,
    ) -> Option<MapDemandHandle> {
        let pending = jobs
            .pending
            .as_mut()
            .filter(|pending| pending.active.key == key)?;
        upgrade_demand(&pending.active.demand, demand);
        pending
            .active
            .consumers
            .fetch_add(1, AtomicOrdering::AcqRel);
        Some(self.running_handle(descriptor.clone().without_input(), demand, &pending.active))
    }

    /// Joins the active job for `key` when it can serve `demand`. The flag asks
    /// the caller to resubmit pending work after releasing the jobs lock.
    fn join_active(
        &self,
        jobs: &mut ManagerJobs,
        key: JobKey,
        descriptor: &MapProfileDescriptor,
        demand: MapDemand,
    ) -> Option<(MapDemandHandle, bool)> {
        let active = jobs.active.as_mut().filter(|active| active.key == key)?;
        let status = active.status.lock().clone();
        if matches!(
            status,
            MapJobStatus::Failed(_) | MapJobStatus::Paused | MapJobStatus::Cancelled
        ) {
            let handle = MapDemandHandle::terminal(
                self.clone(),
                descriptor.clone().without_input(),
                demand,
                status,
            );
            return Some((handle, false));
        }
        if !active.cancel_requested && !is_terminal(&status) {
            upgrade_demand(&active.demand, demand);
            active.consumers.fetch_add(1, AtomicOrdering::AcqRel);
            let handle = self.running_handle(descriptor.clone().without_input(), demand, active);
            return Some((handle, true));
        }
        if status == MapJobStatus::Ready
            && ready_slot_satisfies(&active.ready, active.artifact, demand)
        {
            active.consumers.fetch_add(1, AtomicOrdering::AcqRel);
            let handle = self.running_handle(descriptor.clone().without_input(), demand, active);
            return Some((handle, false));
        }
        None
    }

    fn replace_with_pending(
        &self,
        mut jobs: MutexGuard<'_, ManagerJobs>,
        descriptor: MapProfileDescriptor,
        key: JobKey,
        demand: MapDemand,
    ) -> Result<MapDemandHandle, MapCacheError> {
        // Cache hits still enter the admitted job's bounded preflight.
        let artifact = ArtifactKind::Catalogue;
        let handle_descriptor = descriptor.clone().without_input();
        let superseded = Self::supersede_active(&mut jobs);
        let generation = jobs.next_generation;
        jobs.next_generation = generation
            .checked_add(1)
            .ok_or_else(|| MapCacheError::Message("map bake generation exhausted".into()))?;
        let pending = self.pending_for(descriptor, key, generation, demand, artifact)?;
        let handle = self.running_handle(handle_descriptor, demand, &pending.active);
        if let Some(previous) = jobs.pending.replace(pending) {
            *previous.active.status.lock() = MapJobStatus::Paused;
            previous.active.ready.lock().take();
        }
        drop(jobs);
        if let Some(ticket) = superseded {
            self.cancel_ticket(ticket, Cancellation::Superseded);
        }
        self.try_submit_pending(true);
        Ok(handle)
    }

    /// Marks a live active job superseded and returns its ticket to cancel. A
    /// job that is no longer live is dropped from the slot.
    fn supersede_active(jobs: &mut ManagerJobs) -> Option<MapBakeTicket> {
        let active_is_live = jobs
            .active
            .as_ref()
            .is_some_and(|active| !is_terminal(&active.status.lock()));
        if !active_is_live {
            jobs.active.take();
            return None;
        }
        let active = jobs.active.as_mut()?;
        if active.cancel_requested {
            return None;
        }
        active.cancel_requested = true;
        active.ticket
    }
    pub fn request_catalogue(
        &self,
        descriptor: MapProfileDescriptor,
    ) -> Result<MapDemandHandle, MapCacheError> {
        self.request(descriptor, MapDemand::CatalogueOnly)
    }

    pub fn request_images(
        &self,
        descriptor: MapProfileDescriptor,
    ) -> Result<MapDemandHandle, MapCacheError> {
        self.request(descriptor, MapDemand::Images)
    }

    /// Explicitly retry a failed/paused identity.  Ordinary `request` does
    /// not turn a failed worker into an automatic open/retry loop.
    pub fn retry(
        &self,
        descriptor: MapProfileDescriptor,
        demand: MapDemand,
    ) -> Result<MapDemandHandle, MapCacheError> {
        let key = JobKey::for_revision(descriptor.revision());
        let mut jobs = self.inner.jobs.lock();
        if jobs
            .active
            .as_ref()
            .is_some_and(|job| job.key == key && is_terminal(&job.status.lock()))
        {
            jobs.active.take();
        }
        drop(jobs);
        self.request(descriptor, demand)
    }

    pub(in crate::map_cache) fn cancel_ticket(&self, ticket: MapBakeTicket, reason: Cancellation) {
        if let Ok(shared) = WorkService::shared() {
            let _ = shared.lock().cancel(ticket.work_ticket(), reason);
        }
    }

    pub(in crate::map_cache) fn fail_pending(&self, message: String) {
        let pending = self.inner.jobs.lock().pending.take();
        if let Some(pending) = pending {
            *pending.active.status.lock() = MapJobStatus::Failed(message);
            pending.active.ready.lock().take();
        }
    }

    pub(in crate::map_cache) fn cached_catalogue(
        &self,
        revision: u16,
    ) -> Result<Option<Arc<ReadyCatalogue>>, MapCacheError> {
        let key = cache_root_key(revision, ArtifactKind::Catalogue);
        let mut cache = self.inner.ready.lock();
        let Some(value) = cache.catalogues.get(&key).and_then(Weak::upgrade) else {
            cache.catalogues.remove(&key);
            return Ok(None);
        };
        Ok(Some(value))
    }

    pub(in crate::map_cache) fn cached_images(
        &self,
        revision: u16,
    ) -> Result<Option<Arc<ReadyImages>>, MapCacheError> {
        let key = cache_root_key(revision, ArtifactKind::Images);
        let mut cache = self.inner.ready.lock();
        let Some(value) = cache.images.get(&key).and_then(Weak::upgrade) else {
            cache.images.remove(&key);
            return Ok(None);
        };
        Ok(Some(value))
    }

    pub(in crate::map_cache) fn lookup_ready(
        &self,
        descriptor: &MapProfileDescriptor,
        demand: MapDemand,
    ) -> Result<Option<ReadyMap>, MapCacheError> {
        let Some(catalogue) = self.cached_catalogue(descriptor.revision())? else {
            return Ok(None);
        };
        let images = if demand.wants_images() {
            let Some(images) = self.cached_images(descriptor.revision())? else {
                return Ok(None);
            };
            Some(images)
        } else {
            None
        };
        Ok(Some(ReadyMap { catalogue, images }))
    }

    /// Whether a live lease from an admitted, preflighted job is available.
    pub fn ready_for(
        &self,
        descriptor: &MapProfileDescriptor,
        demand: MapDemand,
    ) -> Result<bool, MapCacheError> {
        Ok(self.lookup_ready(descriptor, demand)?.is_some())
    }

    /// Clone only a live lease published by an admitted, preflighted job.
    /// Disk cache hits are opened by the WorkService job, never here.
    pub fn open_ready(
        &self,
        descriptor: &MapProfileDescriptor,
        demand: MapDemand,
    ) -> Result<ReadyMap, MapCacheError> {
        let catalogue = self
            .cached_catalogue(descriptor.revision())?
            .ok_or(MapCacheError::Message("catalogue is not ready".into()))?;
        let images = if demand.wants_images() {
            Some(
                self.cached_images(descriptor.revision())?
                    .ok_or(MapCacheError::Message("images are not ready".into()))?,
            )
        } else {
            None
        };
        Ok(ReadyMap { catalogue, images })
    }

    pub(in crate::map_cache) fn release(&self, generation: u64) {
        let mut cancelled = None;
        let mut jobs = self.inner.jobs.lock();
        if jobs
            .pending
            .as_ref()
            .is_some_and(|pending| pending.active.generation == generation)
        {
            let pending = jobs.pending.as_mut().expect("pending generation checked");
            if pending
                .active
                .consumers
                .fetch_sub(1, AtomicOrdering::AcqRel)
                == 1
            {
                let pending = jobs.pending.take().expect("pending generation checked");
                *pending.active.status.lock() = MapJobStatus::Paused;
                pending.active.ready.lock().take();
            }
            return;
        }
        if let Some(active) = jobs
            .active
            .as_mut()
            .filter(|active| active.generation == generation)
        {
            if active.consumers.fetch_sub(1, AtomicOrdering::AcqRel) == 1 {
                active.ready.lock().take();
                if !is_terminal(&active.status.lock()) && !active.cancel_requested {
                    active.cancel_requested = true;
                    cancelled = active.ticket;
                }
            }
        }
        drop(jobs);
        if let Some(ticket) = cancelled {
            self.cancel_ticket(ticket, Cancellation::Operator);
        }
    }

    /// Advance the manager's view of shared WorkAdmission publications and
    /// retry bounded pending demand on this ordinary manager turn.
    pub fn reap(&self) {
        self.refresh_active(true);
    }
}

pub(super) fn is_terminal(status: &MapJobStatus) -> bool {
    matches!(
        status,
        MapJobStatus::Ready
            | MapJobStatus::Paused
            | MapJobStatus::Cancelled
            | MapJobStatus::Failed(_)
    )
}

pub(in crate::map_cache) fn status_for_job_error(error: JobError<MapCacheError>) -> MapJobStatus {
    match error {
        JobError::Family(MapCacheError::Cancelled) => MapJobStatus::Paused,
        error => MapJobStatus::Failed(error.to_string()),
    }
}

/// Atomically publish a finished partial directory as `ready`.
pub(super) fn publish_partial(partial: &Path, ready: &Path) -> Result<(), MapCacheError> {
    run_once(|| fs::rename(partial, ready))?;
    sync_directory(ready.parent().ok_or(MapCacheError::Map(MapError::Path))?)?;
    clear_checkpoint(ready)
}
