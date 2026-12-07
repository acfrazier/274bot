//! The `EdgeFacts` surface of a borrowed compact row.

use api_read::query::loc_approach::LocApproach;
use api_read::selected::QuestGate;
use api_read::snapshot::WorldTile;

use crate::transport::{Condition, DoorDir, EdgeFacts, NameList, TransportKind};

use super::edge_ref::EdgeRef;
use super::req_table::{
    RUN_CONSUMED, RUN_FORBIDDEN_HELD, RUN_FORBIDDEN_WORN, RUN_ITEM, RUN_RETURNS, RUN_SKILL,
    RUN_VARP, RUN_WORN, RUN_WORN_ALL,
};

impl<'a> EdgeFacts<'a> for EdgeRef<'a> {
    fn conditions(self) -> &'a [Condition] {
        self.state.map_or(&[], |extra| &extra.conditions)
    }
    fn walk_through(self) -> bool {
        self.state.is_some_and(|extra| extra.walk_through)
    }
    fn sequence(self) -> Option<u16> {
        self.state.and_then(|extra| extra.sequence)
    }
    fn kind(self) -> TransportKind {
        self.body.kind
    }
    fn at(self) -> WorldTile {
        self.body.at
    }
    fn to(self) -> WorldTile {
        self.body.to
    }
    fn takeoff(self) -> Option<WorldTile> {
        self.body.takeoff()
    }
    fn player_delta(self) -> Option<WorldTile> {
        self.body.player_delta()
    }
    fn loc_id(self) -> i32 {
        self.body.loc_id
    }
    fn option(self) -> i32 {
        self.body.option
    }
    fn ticks(self) -> i32 {
        self.body.ticks
    }
    fn dir(self) -> Option<DoorDir> {
        self.body.dir()
    }
    fn open_loc_id(self) -> Option<i32> {
        self.body.open_loc_id()
    }
    fn skill_req(self) -> &'a [(i32, i32)] {
        self.set.pairs(self.reqs, RUN_SKILL)
    }
    fn item_req(self) -> &'a [(i32, i32)] {
        self.set.pairs(self.reqs, RUN_ITEM)
    }
    fn consumed_req(self) -> &'a [(i32, i32)] {
        self.set.pairs(self.reqs, RUN_CONSUMED)
    }
    fn item_returns(self) -> &'a [(i32, i32)] {
        self.set.pairs(self.reqs, RUN_RETURNS)
    }
    fn quest_req(self) -> NameList<'a> {
        NameList::Boxes(self.set.names(self.reqs))
    }
    fn varp_req(self) -> &'a [(i32, i32)] {
        self.set.pairs(self.reqs, RUN_VARP)
    }
    fn worn_req(self) -> &'a [i32] {
        self.set.ids(self.reqs, RUN_WORN)
    }
    fn worn_all_req(self) -> &'a [i32] {
        self.set.ids(self.reqs, RUN_WORN_ALL)
    }
    fn forbidden_held(self) -> &'a [i32] {
        self.set.ids(self.reqs, RUN_FORBIDDEN_HELD)
    }
    fn forbidden_worn(self) -> &'a [i32] {
        self.set.ids(self.reqs, RUN_FORBIDDEN_WORN)
    }
    fn members_req(self) -> bool {
        self.set.members()
    }
    fn wildy_cap(self) -> Option<i32> {
        self.set.wildy_cap
    }
    fn quest_gates(self) -> &'a [QuestGate] {
        self.set.conditions(self.reqs)
    }
    fn approach(self) -> Option<LocApproach> {
        self.body.approach()
    }
    fn row(self) -> u32 {
        self.row
    }
    fn landing_from(self, from: WorldTile) -> Option<WorldTile> {
        match self.player_delta() {
            Some(delta) => Some(WorldTile {
                x: from.x.checked_add(delta.x)?,
                z: from.z.checked_add(delta.z)?,
                level: from.level.checked_add(delta.level)?,
            }),
            None => Some(self.to()),
        }
    }
    fn crossing_id(self) -> Option<api_read::prereq_steps::CrossingId> {
        edge_crossing_id(self)
    }
    fn is_slashable_web(self) -> bool {
        self.kind() == TransportKind::Door
            && self.loc_id() == 733
            && self.open_loc_id() == Some(734)
            && self.dir().is_some()
            && matches!(self.option(), 0 | 1)
    }
    fn far_landing_arrival_radius(self) -> Option<i32> {
        if !matches!(self.kind(), TransportKind::Ladder | TransportKind::Stairs)
            || self.takeoff().is_some()
            || self.player_delta().is_some()
        {
            return None;
        }
        let at = self.at();
        let to = self.to();
        let apart = (to.x - at.x).abs().max((to.z - at.z).abs());
        (to.level != at.level || apart > 2 * crate::transport::SCATTER_ARRIVE_RADIUS + 1)
            .then_some(crate::transport::SCATTER_ARRIVE_RADIUS)
    }
}

fn edge_crossing_id<'a>(edge: impl EdgeFacts<'a>) -> Option<api_read::prereq_steps::CrossingId> {
    use api_read::prereq_steps::{CrossingId, CrossingKind};
    Some(CrossingId {
        loc_id: edge.loc_id(),
        option: u8::try_from(edge.option()).ok()?,
        at: edge.at(),
        takeoff: edge
            .takeoff()
            .or_else(|| crate::transport::wall_door_takeoff_geometry_facts(edge))
            .unwrap_or_else(|| edge.at()),
        to: edge.to(),
        kind: match edge.kind() {
            TransportKind::Door => CrossingKind::Door,
            TransportKind::Ladder => CrossingKind::Ladder,
            TransportKind::Stairs => CrossingKind::Stairs,
            TransportKind::Boat => CrossingKind::Boat,
            TransportKind::Teleport => CrossingKind::Teleport,
            TransportKind::AgilityShortcut => CrossingKind::AgilityShortcut,
            TransportKind::Glider => CrossingKind::Glider,
            TransportKind::SpiritTree => CrossingKind::SpiritTree,
            TransportKind::Npc => CrossingKind::Npc,
            TransportKind::EssenceExit => CrossingKind::EssenceExit,
        },
    })
}

impl std::fmt::Debug for EdgeRef<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&(*self).to_owned(), f)
    }
}
