use nav_planner::tile::Tile;

/// Slot eligibility used by a walk-send checklist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalkSlotStatus {
    origin: Option<Tile>,
    exclusion: Option<WalkExclude>,
}

impl WalkSlotStatus {
    pub(crate) fn from_host(status: host_play::walk_map::WalkSlotStatus) -> Self {
        match status {
            host_play::walk_map::WalkSlotStatus::Eligible(ready) => Self {
                origin: Some(ready.origin),
                exclusion: None,
            },
            host_play::walk_map::WalkSlotStatus::Excluded(reason) => Self {
                origin: None,
                exclusion: Some(WalkExclude::from_host(reason)),
            },
        }
    }
    pub fn eligible(origin: Tile) -> Self {
        Self {
            origin: Some(origin),
            exclusion: None,
        }
    }
    pub fn excluded(reason: WalkExclude) -> Self {
        Self {
            origin: None,
            exclusion: Some(reason),
        }
    }
    pub fn is_eligible(self) -> bool {
        self.origin.is_some()
    }
    pub fn origin(self) -> Option<Tile> {
        self.origin
    }
    pub fn exclusion(self) -> Option<WalkExclude> {
        self.exclusion
    }
}

/// Why a slot cannot take a group Walk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalkExclude {
    NotLoggedIn,
    NoPosition,
    RunningScript,
}

impl WalkExclude {
    fn from_host(reason: host_play::walk_map::WalkExclude) -> Self {
        match reason {
            host_play::walk_map::WalkExclude::NotLoggedIn => Self::NotLoggedIn,
            host_play::walk_map::WalkExclude::NoPosition => Self::NoPosition,
            host_play::walk_map::WalkExclude::RunningScript => Self::RunningScript,
        }
    }
    fn to_host(self) -> host_play::walk_map::WalkExclude {
        match self {
            Self::NotLoggedIn => host_play::walk_map::WalkExclude::NotLoggedIn,
            Self::NoPosition => host_play::walk_map::WalkExclude::NoPosition,
            Self::RunningScript => host_play::walk_map::WalkExclude::RunningScript,
        }
    }
    pub fn as_str(self) -> &'static str {
        self.to_host().as_str()
    }
}
