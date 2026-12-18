use std::ops::{Deref, DerefMut};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::launch::BoundProfile;
use crate::{MapDesk, OperatorSession};

use super::{
    peek_walk_catalogue, WalkCatalogueBuildInputs, WalkMapDemand, WalkMapJobState, WalkMapStage,
    WalkReadyCatalogue, WalkReadyImages,
};

const PROBE_INTERVAL: Duration = Duration::from_secs(1);

pub fn walk_map_stage_label(stage: WalkMapStage) -> &'static str {
    match stage {
        WalkMapStage::ReadingCache => "reading cache",
        WalkMapStage::DerivingPois => "deriving POIs",
        WalkMapStage::BakingPlane => "baking terrain",
        WalkMapStage::BuildingZoomLevels => "building zoom levels",
        WalkMapStage::Publishing => "publishing",
    }
}

pub struct WalkMapController {
    desk: MapDesk,
    pub(super) named: bool,
    pub(super) failed: Option<WalkCatalogueBuildInputs>,
    pub(super) last_retry: Option<Instant>,
    last_peek: Option<Instant>,
}

impl Deref for WalkMapController {
    type Target = MapDesk;

    fn deref(&self) -> &MapDesk {
        &self.desk
    }
}

impl DerefMut for WalkMapController {
    fn deref_mut(&mut self) -> &mut MapDesk {
        &mut self.desk
    }
}

impl WalkMapController {
    pub fn new(desk: MapDesk) -> Self {
        Self {
            desk,
            named: false,
            failed: None,
            last_retry: None,
            last_peek: None,
        }
    }

    #[must_use]
    pub fn stage_open(&mut self, profile: &BoundProfile, kind: WalkMapDemand) -> bool {
        if self.desk.map_demand().is_some() {
            return false;
        }
        self.desk.stage_open_demand(profile.share(), kind);
        true
    }

    #[must_use]
    pub fn prepare_release(&mut self) -> bool {
        self.failed = None;
        self.named = false;
        self.last_retry = None;
        self.last_peek = None;
        self.desk.needs_release()
    }

    pub fn unavailable(&self) -> bool {
        self.failed.is_some()
    }

    pub fn poll<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        profile: &BoundProfile,
        bound: bool,
    ) -> Option<Arc<WalkReadyCatalogue>> {
        core.poll_map_demand(&mut self.desk);
        let handle = self.desk.map_demand()?;
        if handle.is_ready() {
            return handle.ready_catalogue().ok();
        }
        if bound && self.named || !probe_due(&mut self.last_peek) {
            return None;
        }
        peek_walk_catalogue(profile)
    }

    pub fn ready_images(&mut self) -> Option<Arc<WalkReadyImages>> {
        let handle = self.desk.map_demand().filter(|handle| handle.is_ready())?;
        let kind = handle.demand();
        let images = handle.ready_images().ok().flatten();
        if images.is_none() {
            self.desk.note_ready_without_terrain(kind);
        }
        images
    }

    pub fn bind_status(&self) -> Option<String> {
        if self.unavailable() {
            return Some("map catalogue unavailable".into());
        }
        let status = self.desk.map_demand()?.status();
        match status.state() {
            WalkMapJobState::Ready => None,
            WalkMapJobState::Queued => Some("map queued".into()),
            WalkMapJobState::Running => Some(match status.progress() {
                Some(p) if !p.message().is_empty() => p.message().to_owned(),
                Some(p) => format!(
                    "{} · {}/{}",
                    walk_map_stage_label(p.stage()),
                    p.completed(),
                    p.total()
                ),
                None => "map running".into(),
            }),
            WalkMapJobState::Paused => Some("map bake paused".into()),
            WalkMapJobState::Cancelled => Some("map bake cancelled".into()),
            WalkMapJobState::Failed => Some(format!(
                "map bake failed: {}",
                status.failure().unwrap_or("unknown error")
            )),
        }
    }
}

pub(super) fn probe_due(last: &mut Option<Instant>) -> bool {
    let now = Instant::now();
    if last.is_some_and(|at| now.duration_since(at) < PROBE_INTERVAL) {
        return false;
    }
    *last = Some(now);
    true
}
