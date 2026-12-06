//! Work-admission specification, tickets and manager job bookkeeping.

use crate::map_cache::demand::{MapDemand, MapJobStatus, MapStage};
use crate::map_cache::error::MapCacheError;
use crate::map_cache::layout::MapCacheRoot;
use crate::map_cache::lock::{CapacityLock, PublishLock};
use crate::map_cache::profile::{cache_root_key, ArtifactKind, MapProfileDescriptor};
use crate::map_cache::ready::{ReadyCatalogue, ReadyImages, ReadyMap};
use crate::map_cache::request::{BakeRequest, MapBakeInput, MapBakeProducer, MapBakeResult};
use crate::map_cache::ShippedSource;
use api::identity::{Cancellation, PublishSequence, WorkIdentity};
use api::work::{
    InputRevision, MapBakePhase, WorkAdmission, WorkCharge, WorkFamily, WorkFamilySpec, WorkTicket,
};
use nav_planner::map::identity::Digest;
use parking_lot::Mutex;
use script::work_admission::WorkService;
use std::collections::BTreeMap;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Weak};

pub(super) struct MapBakeSpec;

impl WorkFamilySpec for MapBakeSpec {
    const FAMILY: WorkFamily = WorkFamily::MapBake;
    type Input = MapBakeInput;
    type Output = MapBakeResult;
    type Error = MapCacheError;
    type Phase = MapBakePhase;

    fn revision(input: &Self::Input) -> InputRevision {
        InputRevision::new(input.generation)
    }

    fn charge(input: &Self::Input) -> WorkCharge {
        input.charge
    }

    fn map_cancellation(reason: Cancellation) -> Cancellation {
        reason
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct JobKey {
    pub(in crate::map_cache) image: Digest,
    pub(in crate::map_cache) catalogue: Digest,
}
impl JobKey {
    pub(in crate::map_cache) fn for_revision(revision: u16) -> Self {
        Self {
            image: cache_root_key(revision, ArtifactKind::Images),
            catalogue: cache_root_key(revision, ArtifactKind::Catalogue),
        }
    }
}

// WorkTicket's frozen marker contains a function pointer, which the seam checker refuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct MapBakeTicket {
    pub(in crate::map_cache) identity: WorkIdentity,
    pub(in crate::map_cache) revision: InputRevision,
}

impl MapBakeTicket {
    pub(in crate::map_cache) fn new(ticket: WorkTicket<MapBakeSpec>) -> Self {
        Self {
            identity: ticket.identity(),
            revision: ticket.revision(),
        }
    }

    pub(in crate::map_cache) fn work_ticket(self) -> WorkTicket<MapBakeSpec> {
        WorkTicket::new(self.identity, self.revision)
    }
}

pub(super) struct ActiveJob {
    pub(in crate::map_cache) key: JobKey,
    pub(in crate::map_cache) descriptor: MapProfileDescriptor,
    pub(in crate::map_cache) generation: u64,
    pub(in crate::map_cache) demand: Arc<AtomicUsize>,
    pub(in crate::map_cache) consumers: Arc<AtomicUsize>,
    pub(in crate::map_cache) status: Arc<Mutex<MapJobStatus>>,
    pub(in crate::map_cache) ready: Arc<Mutex<Option<ReadyMap>>>,
    pub(in crate::map_cache) artifact: ArtifactKind,
    pub(in crate::map_cache) ticket: Option<MapBakeTicket>,
    pub(in crate::map_cache) progress_sequence: u64,
    pub(in crate::map_cache) cancel_requested: bool,
}
pub(super) struct PendingJob {
    pub(in crate::map_cache) active: ActiveJob,
    pub(in crate::map_cache) input: MapBakeInput,
    pub(in crate::map_cache) request: BakeRequest,
    pub(in crate::map_cache) capacity_sequence: Option<PublishSequence>,
}
pub(super) struct ManagerJobs {
    pub(in crate::map_cache) active: Option<ActiveJob>,
    pub(in crate::map_cache) pending: Option<PendingJob>,
    pub(in crate::map_cache) next_generation: u64,
}
pub(super) struct ReadyCache {
    pub(in crate::map_cache) catalogues: BTreeMap<Digest, Weak<ReadyCatalogue>>,
    pub(in crate::map_cache) images: BTreeMap<Digest, Weak<ReadyImages>>,
}

pub(super) fn ready_slot_satisfies(
    slot: &Mutex<Option<ReadyMap>>,
    artifact: ArtifactKind,
    demand: MapDemand,
) -> bool {
    slot.lock().as_ref().is_some_and(|ready| match demand {
        MapDemand::CatalogueOnly => true,
        MapDemand::Images => ready.images.is_some(),
        MapDemand::ReadyImages => ready.images.is_some() || artifact == ArtifactKind::Images,
    })
}

pub(super) struct ManagerInner {
    pub(in crate::map_cache) root: MapCacheRoot,
    pub(in crate::map_cache) producer: Arc<dyn MapBakeProducer>,
    pub(in crate::map_cache) shipped: Option<Arc<ShippedSource>>,
    pub(in crate::map_cache) jobs: Mutex<ManagerJobs>,
    pub(in crate::map_cache) ready: Mutex<ReadyCache>,
}

impl Drop for ManagerInner {
    fn drop(&mut self) {
        let Some(ticket) = self
            .jobs
            .get_mut()
            .active
            .as_ref()
            .and_then(|active| active.ticket)
        else {
            return;
        };
        // No manager remains to consume this job's eventual terminal. Abandon
        // custody now; WorkAdmission keeps its charge until the worker returns.
        if let Ok(shared) = WorkService::shared() {
            shared
                .lock()
                .abandon(ticket.work_ticket(), Cancellation::ScopeInvalidated);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MapBakeJobStage {
    PreparePaths,
    Census,
    Prune,
    OpenExisting,
    PrepareCursor,
    Cursor,
    Serialize,
    Finish,
    Publish,
    OpenPublished,
    Complete,
}

pub(super) enum OpenReady {
    Busy,
    Stale,
    Ready(Option<ReadyMap>),
}

pub(super) enum ExclusiveAcquire {
    Busy,
    Stale,
    Locked(MutationLock),
}

pub(super) struct MutationLock {
    pub(in crate::map_cache) _capacity: CapacityLock,
    pub(in crate::map_cache) _key: PublishLock,
}

pub(super) fn map_bake_phase(stage: MapStage) -> MapBakePhase {
    match stage {
        MapStage::ReadingCache => MapBakePhase::ReadingCache,
        MapStage::DerivingPois => MapBakePhase::DerivingPois,
        MapStage::BakingPlane => MapBakePhase::BakingPlane,
        MapStage::BuildingZoomLevels => MapBakePhase::BuildingZoomLevels,
        MapStage::Publishing => MapBakePhase::Publishing,
    }
}
