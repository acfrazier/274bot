//! A borrowed row from either the compact graph or an owned edge.

use api_read::prereq_steps::CrossingId;
use api_read::query::loc_approach::LocApproach;
use api_read::selected::QuestGate;
use api_read::snapshot::WorldTile;

use super::{Condition, DoorDir, EdgeFacts, EdgeRef, NameList, TransportEdge, TransportKind};

/// A borrowed row from either the compact graph or an owned edge.
#[derive(Clone, Copy, Debug)]
pub enum EdgeFactsRef<'a> {
    Owned(&'a TransportEdge),
    Compact(EdgeRef<'a>),
}

impl<'a> EdgeFactsRef<'a> {
    pub const fn owned(edge: &'a TransportEdge) -> Self {
        Self::Owned(edge)
    }

    pub fn to_owned(self) -> TransportEdge {
        match self {
            Self::Owned(edge) => edge.clone(),
            Self::Compact(edge) => edge.to_owned(),
        }
    }
}

impl<'a> EdgeFacts<'a> for EdgeFactsRef<'a> {
    fn kind(self) -> TransportKind {
        match self {
            Self::Owned(edge) => edge.kind(),
            Self::Compact(edge) => edge.kind(),
        }
    }
    fn at(self) -> WorldTile {
        match self {
            Self::Owned(edge) => edge.at(),
            Self::Compact(edge) => edge.at(),
        }
    }
    fn to(self) -> WorldTile {
        match self {
            Self::Owned(edge) => edge.to(),
            Self::Compact(edge) => edge.to(),
        }
    }
    fn takeoff(self) -> Option<WorldTile> {
        match self {
            Self::Owned(edge) => edge.takeoff(),
            Self::Compact(edge) => edge.takeoff(),
        }
    }
    fn player_delta(self) -> Option<WorldTile> {
        match self {
            Self::Owned(edge) => edge.player_delta(),
            Self::Compact(edge) => edge.player_delta(),
        }
    }
    fn loc_id(self) -> i32 {
        match self {
            Self::Owned(edge) => edge.loc_id(),
            Self::Compact(edge) => edge.loc_id(),
        }
    }
    fn option(self) -> i32 {
        match self {
            Self::Owned(edge) => edge.option(),
            Self::Compact(edge) => edge.option(),
        }
    }
    fn ticks(self) -> i32 {
        match self {
            Self::Owned(edge) => edge.ticks(),
            Self::Compact(edge) => edge.ticks(),
        }
    }
    fn dir(self) -> Option<DoorDir> {
        match self {
            Self::Owned(edge) => edge.dir(),
            Self::Compact(edge) => edge.dir(),
        }
    }
    fn open_loc_id(self) -> Option<i32> {
        match self {
            Self::Owned(edge) => edge.open_loc_id(),
            Self::Compact(edge) => edge.open_loc_id(),
        }
    }
    fn skill_req(self) -> &'a [(i32, i32)] {
        match self {
            Self::Owned(edge) => edge.skill_req(),
            Self::Compact(edge) => edge.skill_req(),
        }
    }
    fn item_req(self) -> &'a [(i32, i32)] {
        match self {
            Self::Owned(edge) => edge.item_req(),
            Self::Compact(edge) => edge.item_req(),
        }
    }
    fn consumed_req(self) -> &'a [(i32, i32)] {
        match self {
            Self::Owned(edge) => edge.consumed_req(),
            Self::Compact(edge) => edge.consumed_req(),
        }
    }
    fn item_returns(self) -> &'a [(i32, i32)] {
        match self {
            Self::Owned(edge) => edge.item_returns(),
            Self::Compact(edge) => edge.item_returns(),
        }
    }
    fn quest_req(self) -> NameList<'a> {
        match self {
            Self::Owned(edge) => edge.quest_req(),
            Self::Compact(edge) => edge.quest_req(),
        }
    }
    fn varp_req(self) -> &'a [(i32, i32)] {
        match self {
            Self::Owned(edge) => edge.varp_req(),
            Self::Compact(edge) => edge.varp_req(),
        }
    }
    fn worn_req(self) -> &'a [i32] {
        match self {
            Self::Owned(edge) => edge.worn_req(),
            Self::Compact(edge) => edge.worn_req(),
        }
    }
    fn worn_all_req(self) -> &'a [i32] {
        match self {
            Self::Owned(edge) => edge.worn_all_req(),
            Self::Compact(edge) => edge.worn_all_req(),
        }
    }
    fn forbidden_held(self) -> &'a [i32] {
        match self {
            Self::Owned(edge) => edge.forbidden_held(),
            Self::Compact(edge) => edge.forbidden_held(),
        }
    }
    fn forbidden_worn(self) -> &'a [i32] {
        match self {
            Self::Owned(edge) => edge.forbidden_worn(),
            Self::Compact(edge) => edge.forbidden_worn(),
        }
    }
    fn members_req(self) -> bool {
        match self {
            Self::Owned(edge) => edge.members_req(),
            Self::Compact(edge) => edge.members_req(),
        }
    }
    fn wildy_cap(self) -> Option<i32> {
        match self {
            Self::Owned(edge) => edge.wildy_cap(),
            Self::Compact(edge) => edge.wildy_cap(),
        }
    }
    fn quest_gates(self) -> &'a [QuestGate] {
        match self {
            Self::Owned(edge) => edge.quest_gates(),
            Self::Compact(edge) => edge.quest_gates(),
        }
    }
    fn approach(self) -> Option<LocApproach> {
        match self {
            Self::Owned(edge) => edge.approach(),
            Self::Compact(edge) => edge.approach(),
        }
    }
    fn conditions(self) -> &'a [Condition] {
        match self {
            Self::Owned(edge) => edge.conditions(),
            Self::Compact(edge) => edge.conditions(),
        }
    }
    fn walk_through(self) -> bool {
        match self {
            Self::Owned(edge) => edge.walk_through(),
            Self::Compact(edge) => edge.walk_through(),
        }
    }
    fn sequence(self) -> Option<u16> {
        match self {
            Self::Owned(edge) => edge.sequence(),
            Self::Compact(edge) => edge.sequence(),
        }
    }
    fn row(self) -> u32 {
        match self {
            Self::Owned(edge) => edge.row(),
            Self::Compact(edge) => edge.row(),
        }
    }
    fn landing_from(self, from: WorldTile) -> Option<WorldTile> {
        match self {
            Self::Owned(edge) => edge.landing_from(from),
            Self::Compact(edge) => edge.landing_from(from),
        }
    }
    fn crossing_id(self) -> Option<CrossingId> {
        match self {
            Self::Owned(edge) => edge.crossing_id(),
            Self::Compact(edge) => edge.crossing_id(),
        }
    }
    fn is_slashable_web(self) -> bool {
        match self {
            Self::Owned(edge) => edge.is_slashable_web(),
            Self::Compact(edge) => edge.is_slashable_web(),
        }
    }
    fn far_landing_arrival_radius(self) -> Option<i32> {
        match self {
            Self::Owned(edge) => edge.far_landing_arrival_radius(),
            Self::Compact(edge) => edge.far_landing_arrival_radius(),
        }
    }
}
