use nav_planner::map::poi::{Eligibility, PoiKind, PoiRecord};
use nav_planner::tile::Tile;
use nav_planner::transport::EdgeFactsRef;

use super::search::WalkDisplayName;

/// One borrowed map catalogue row.
#[derive(Clone, Copy)]
pub struct WalkMapEntry<'a>(pub(super) host_play::walk_map::Entry<'a>);

impl<'a> WalkMapEntry<'a> {
    pub fn index(self) -> usize {
        self.0.index()
    }
    pub fn records(self) -> impl Iterator<Item = &'a PoiRecord> + 'a {
        self.0.records()
    }
    pub fn name(self) -> &'a str {
        self.0.name()
    }
    pub fn display_name(self) -> WalkDisplayName<'a> {
        WalkDisplayName(self.0.name())
    }
    pub fn kind(self) -> PoiKind {
        self.0.kind()
    }
    pub fn meaning(self) -> WalkMeaning {
        WalkMeaning::from_host(self.0.meaning())
    }
    pub fn anchor(self) -> Tile {
        self.0.anchor()
    }
    pub fn walk_target(self) -> Option<Tile> {
        self.0.walk_target()
    }
    pub fn eligibility(self) -> Eligibility {
        self.0.eligibility()
    }
    pub fn approach_known(self) -> bool {
        self.0.approach_known()
    }
    pub fn provenance(self) -> &'static str {
        self.0.provenance()
    }
    pub fn bank_note(self) -> Option<&'static str> {
        self.0.bank_note()
    }
    pub fn packed_banks(self) -> impl Iterator<Item = &'a nav_planner::pack::BankStand> + 'a {
        self.0.packed_banks()
    }
    pub fn transports(self) -> impl Iterator<Item = EdgeFactsRef<'a>> + 'a {
        self.0.transports()
    }
}

/// POI meaning independent of its navigation evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalkMeaning {
    Access,
    Annotation,
    PlaceLabel,
    Transport,
    TeleportLanding,
}

impl WalkMeaning {
    fn from_host(meaning: host_play::walk_map::Meaning) -> Self {
        match meaning {
            host_play::walk_map::Meaning::Access => Self::Access,
            host_play::walk_map::Meaning::Annotation => Self::Annotation,
            host_play::walk_map::Meaning::PlaceLabel => Self::PlaceLabel,
            host_play::walk_map::Meaning::Transport => Self::Transport,
            host_play::walk_map::Meaning::TeleportLanding => Self::TeleportLanding,
        }
    }
}

/// Whether one catalogue input was available at bind time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalkSourceStatus {
    Available,
    Unavailable,
}

impl WalkSourceStatus {
    pub(super) fn from_host(status: host_play::walk_map::SourceStatus) -> Self {
        match status {
            host_play::walk_map::SourceStatus::Available => Self::Available,
            host_play::walk_map::SourceStatus::Unavailable => Self::Unavailable,
        }
    }
}
