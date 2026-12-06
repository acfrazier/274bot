//! Profile preparation progress: the stages and units the loading banner
//! names, the latest-progress view, and the worker channel that feeds it.

use std::sync::Arc;

/// One stage of profile preparation, as the loading banner names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProgressStage {
    SelectingServerProfile,
    CheckingGameFiles,
    CheckingNavigationFiles,
    CheckingCache,
    PreparingCache,
    ReadingCacheArchives,
    LoadingGameData,
    PreparingNavigation,
    FinalChecks,
}

impl ProgressStage {
    fn from_host(stage: host_play::progress::ProfileProgressStage) -> Self {
        use host_play::progress::ProfileProgressStage as S;
        match stage {
            S::SelectingServerProfile => Self::SelectingServerProfile,
            S::CheckingGameFiles => Self::CheckingGameFiles,
            S::CheckingNavigationFiles => Self::CheckingNavigationFiles,
            S::CheckingCache => Self::CheckingCache,
            S::PreparingCache => Self::PreparingCache,
            S::ReadingCacheArchives => Self::ReadingCacheArchives,
            S::LoadingGameData => Self::LoadingGameData,
            S::PreparingNavigation => Self::PreparingNavigation,
            S::FinalChecks => Self::FinalChecks,
        }
    }

    /// The banner text for this stage.
    pub fn description(self) -> &'static str {
        match self {
            Self::SelectingServerProfile => "Selecting server profile",
            Self::CheckingGameFiles => "Checking game files",
            Self::CheckingNavigationFiles => "Verifying custom navigation",
            Self::CheckingCache => "Checking prepared cache",
            Self::PreparingCache => "Preparing cache snapshot",
            Self::ReadingCacheArchives => "Reading cache archives",
            Self::LoadingGameData => "Loading game data",
            Self::PreparingNavigation => "Loading navigation",
            Self::FinalChecks => "Final checks",
        }
    }
}

/// What a progress count counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProgressUnit {
    Bytes,
    Files,
    Steps,
}

/// The latest progress a preparation reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProgressView {
    stage: ProgressStage,
    completed: u64,
    total: u64,
    unit: ProgressUnit,
}

impl ProgressView {
    fn from_host(progress: host_play::progress::ProfileProgress) -> Self {
        use host_play::progress::ProfileProgressUnit as U;
        Self {
            stage: ProgressStage::from_host(progress.stage),
            completed: progress.completed,
            total: progress.total,
            unit: match progress.unit {
                U::Bytes => ProgressUnit::Bytes,
                U::Files => ProgressUnit::Files,
                U::Steps => ProgressUnit::Steps,
            },
        }
    }

    /// A step count in `stage`.
    pub fn steps(stage: ProgressStage, completed: u64, total: u64) -> Self {
        Self {
            stage,
            completed,
            total,
            unit: ProgressUnit::Steps,
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn to_host(self) -> host_play::progress::ProfileProgress {
        use host_play::progress::ProfileProgress;
        let stage = stage_to_host(self.stage);
        match self.unit {
            ProgressUnit::Bytes => ProfileProgress::bytes(stage, self.completed, self.total),
            ProgressUnit::Files => ProfileProgress::files(stage, self.completed, self.total),
            ProgressUnit::Steps => ProfileProgress::steps(stage, self.completed, self.total),
        }
    }

    /// A byte count in `stage`.
    pub fn bytes(stage: ProgressStage, completed: u64, total: u64) -> Self {
        Self {
            stage,
            completed,
            total,
            unit: ProgressUnit::Bytes,
        }
    }

    /// A file count in `stage`.
    pub fn files(stage: ProgressStage, completed: u64, total: u64) -> Self {
        Self {
            stage,
            completed,
            total,
            unit: ProgressUnit::Files,
        }
    }

    pub fn stage(&self) -> ProgressStage {
        self.stage
    }

    pub fn completed(&self) -> u64 {
        self.completed
    }

    pub fn total(&self) -> u64 {
        self.total
    }

    pub fn unit(&self) -> ProgressUnit {
        self.unit
    }
}

pub(super) type LatestProgress =
    Arc<std::sync::Mutex<Option<host_play::progress::ProfileProgress>>>;

pub(super) fn progress_channel(
    initial: host_play::progress::ProfileProgress,
) -> (host_play::progress::ProfileProgressObserver, LatestProgress) {
    let latest = Arc::new(std::sync::Mutex::new(Some(initial)));
    let worker_latest = Arc::clone(&latest);
    let observer = host_play::progress::ProfileProgressObserver::new(move |progress| {
        if let Ok(mut latest) = worker_latest.try_lock() {
            *latest = Some(progress);
        }
    });
    (observer, latest)
}

pub(super) fn latest_view(latest: &LatestProgress) -> Option<ProgressView> {
    latest
        .lock()
        .ok()?
        .as_ref()
        .copied()
        .map(ProgressView::from_host)
}

#[cfg(any(test, feature = "test-support"))]
fn stage_to_host(stage: ProgressStage) -> host_play::progress::ProfileProgressStage {
    use host_play::progress::ProfileProgressStage as S;
    match stage {
        ProgressStage::SelectingServerProfile => S::SelectingServerProfile,
        ProgressStage::CheckingGameFiles => S::CheckingGameFiles,
        ProgressStage::CheckingNavigationFiles => S::CheckingNavigationFiles,
        ProgressStage::CheckingCache => S::CheckingCache,
        ProgressStage::PreparingCache => S::PreparingCache,
        ProgressStage::ReadingCacheArchives => S::ReadingCacheArchives,
        ProgressStage::LoadingGameData => S::LoadingGameData,
        ProgressStage::PreparingNavigation => S::PreparingNavigation,
        ProgressStage::FinalChecks => S::FinalChecks,
    }
}
