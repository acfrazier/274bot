//! Edge facts through a reference to an owned transport edge.

use api_read::prereq_steps::CrossingId;
use api_read::query::loc_approach::LocApproach;
use api_read::selected::QuestGate;
use api_read::snapshot::WorldTile;

use super::{Condition, DoorDir, EdgeFacts, NameList, TransportEdge, TransportKind};

impl<'a, 'b: 'a> EdgeFacts<'a> for &'b &'a TransportEdge {
    fn kind(self) -> TransportKind {
        (*self).kind()
    }
    fn at(self) -> WorldTile {
        (*self).at()
    }
    fn to(self) -> WorldTile {
        (*self).to()
    }
    fn takeoff(self) -> Option<WorldTile> {
        (*self).takeoff()
    }
    fn player_delta(self) -> Option<WorldTile> {
        (*self).player_delta()
    }
    fn loc_id(self) -> i32 {
        (*self).loc_id()
    }
    fn option(self) -> i32 {
        (*self).option()
    }
    fn ticks(self) -> i32 {
        (*self).ticks()
    }
    fn dir(self) -> Option<DoorDir> {
        (*self).dir()
    }
    fn open_loc_id(self) -> Option<i32> {
        (*self).open_loc_id()
    }
    fn skill_req(self) -> &'a [(i32, i32)] {
        (*self).skill_req()
    }
    fn item_req(self) -> &'a [(i32, i32)] {
        (*self).item_req()
    }
    fn consumed_req(self) -> &'a [(i32, i32)] {
        (*self).consumed_req()
    }
    fn item_returns(self) -> &'a [(i32, i32)] {
        (*self).item_returns()
    }
    fn quest_req(self) -> NameList<'a> {
        (*self).quest_req()
    }
    fn varp_req(self) -> &'a [(i32, i32)] {
        (*self).varp_req()
    }
    fn worn_req(self) -> &'a [i32] {
        (*self).worn_req()
    }
    fn worn_all_req(self) -> &'a [i32] {
        (*self).worn_all_req()
    }
    fn forbidden_held(self) -> &'a [i32] {
        (*self).forbidden_held()
    }
    fn forbidden_worn(self) -> &'a [i32] {
        (*self).forbidden_worn()
    }
    fn members_req(self) -> bool {
        (*self).members_req()
    }
    fn wildy_cap(self) -> Option<i32> {
        (*self).wildy_cap()
    }
    fn quest_gates(self) -> &'a [QuestGate] {
        (*self).quest_gates()
    }
    fn conditions(self) -> &'a [Condition] {
        (*self).conditions()
    }
    fn walk_through(self) -> bool {
        (*self).walk_through()
    }
    fn sequence(self) -> Option<u16> {
        (*self).sequence()
    }
    fn approach(self) -> Option<LocApproach> {
        (*self).approach()
    }
    fn row(self) -> u32 {
        (*self).row()
    }
    fn landing_from(self, from: WorldTile) -> Option<WorldTile> {
        (*self).landing_from(from)
    }
    fn crossing_id(self) -> Option<CrossingId> {
        (*self).crossing_id()
    }
    fn is_slashable_web(self) -> bool {
        (*self).is_slashable_web()
    }
    fn far_landing_arrival_radius(self) -> Option<i32> {
        (*self).far_landing_arrival_radius()
    }
}
