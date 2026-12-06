/// Stable status variant for a map demand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalkMapJobState {
    Queued,
    Running,
    Ready,
    Paused,
    Cancelled,
    Failed,
}

/// Worker stage currently reported by a map demand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalkMapStage {
    ReadingCache,
    DerivingPois,
    BakingPlane,
    BuildingZoomLevels,
    Publishing,
}

impl WalkMapStage {
    pub(crate) fn from_host(stage: host_play::map_cache::MapStage) -> Self {
        match stage {
            host_play::map_cache::MapStage::ReadingCache => Self::ReadingCache,
            host_play::map_cache::MapStage::DerivingPois => Self::DerivingPois,
            host_play::map_cache::MapStage::BakingPlane => Self::BakingPlane,
            host_play::map_cache::MapStage::BuildingZoomLevels => Self::BuildingZoomLevels,
            host_play::map_cache::MapStage::Publishing => Self::Publishing,
        }
    }
}

/// Non-owning read of the progress attached to one status value.
pub struct WalkMapProgressView<'a> {
    stage: WalkMapStage,
    completed: u32,
    total: u32,
    message: &'a str,
}

impl WalkMapProgressView<'_> {
    pub fn stage(&self) -> WalkMapStage {
        self.stage
    }
    pub fn completed(&self) -> u32 {
        self.completed
    }
    pub fn total(&self) -> u32 {
        self.total
    }
    pub fn message(&self) -> &str {
        self.message
    }
}

/// Current map demand state. Error/progress strings are private and borrowed
/// through accessors so the renderer cannot retain host worker state.
pub struct WalkMapJobStatus {
    state: WalkMapJobState,
    progress: Option<(WalkMapStage, u32, u32, String)>,
    failure: Option<String>,
}

impl WalkMapJobStatus {
    pub(super) fn from_host(status: host_play::map_cache::MapJobStatus) -> Self {
        use host_play::map_cache::MapJobStatus as H;
        match status {
            H::Queued => Self {
                state: WalkMapJobState::Queued,
                progress: None,
                failure: None,
            },
            H::Running(progress) => Self {
                state: WalkMapJobState::Running,
                progress: Some((
                    WalkMapStage::from_host(progress.stage),
                    progress.completed,
                    progress.total,
                    progress.message,
                )),
                failure: None,
            },
            H::Ready => Self {
                state: WalkMapJobState::Ready,
                progress: None,
                failure: None,
            },
            H::Paused => Self {
                state: WalkMapJobState::Paused,
                progress: None,
                failure: None,
            },
            H::Cancelled => Self {
                state: WalkMapJobState::Cancelled,
                progress: None,
                failure: None,
            },
            H::Failed(error) => Self {
                state: WalkMapJobState::Failed,
                progress: None,
                failure: Some(error),
            },
        }
    }
    pub fn state(&self) -> WalkMapJobState {
        self.state
    }
    pub fn progress(&self) -> Option<WalkMapProgressView<'_>> {
        self.progress
            .as_ref()
            .map(|(stage, completed, total, message)| WalkMapProgressView {
                stage: *stage,
                completed: *completed,
                total: *total,
                message,
            })
    }
    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }
}
