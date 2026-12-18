//! Declarative `EdgeFacts` forwarding for owned `TransportEdge` references.

use api::prereq_steps::CrossingId;
use api::query::loc_approach::LocApproach;
use api::selected::QuestGate;
use api::snapshot::WorldTile;

use crate::quest_gates::QuestGates;

use super::{Condition, DoorDir, EdgeFacts, NameList, TransportEdge, TransportKind};

macro_rules! impl_owned_edge_facts {
    (($lt:lifetime $(, $other:lifetime : $bound:lifetime)*) => $ty:ty) => {
        impl<$lt $(, $other: $bound)*> EdgeFacts<$lt> for $ty {
            fn kind(self) -> TransportKind {
                let edge: &$lt TransportEdge = self;
                edge.kind
            }
            fn at(self) -> WorldTile {
                let edge: &$lt TransportEdge = self;
                edge.at
            }
            fn to(self) -> WorldTile {
                let edge: &$lt TransportEdge = self;
                edge.to
            }
            fn takeoff(self) -> Option<WorldTile> {
                let edge: &$lt TransportEdge = self;
                edge.takeoff
            }
            fn player_delta(self) -> Option<WorldTile> {
                let edge: &$lt TransportEdge = self;
                edge.player_delta
            }
            fn loc_id(self) -> i32 {
                let edge: &$lt TransportEdge = self;
                edge.loc_id
            }
            fn option(self) -> i32 {
                let edge: &$lt TransportEdge = self;
                edge.option
            }
            fn ticks(self) -> i32 {
                let edge: &$lt TransportEdge = self;
                edge.ticks
            }
            fn dir(self) -> Option<DoorDir> {
                let edge: &$lt TransportEdge = self;
                edge.dir
            }
            fn open_loc_id(self) -> Option<i32> {
                let edge: &$lt TransportEdge = self;
                edge.open_loc_id
            }
            fn skill_req(self) -> &$lt [(i32, i32)] {
                let edge: &$lt TransportEdge = self;
                &edge.skill_req
            }
            fn item_req(self) -> &$lt [(i32, i32)] {
                let edge: &$lt TransportEdge = self;
                &edge.item_req
            }
            fn consumed_req(self) -> &$lt [(i32, i32)] {
                let edge: &$lt TransportEdge = self;
                &edge.consumed_req
            }
            fn item_returns(self) -> &$lt [(i32, i32)] {
                let edge: &$lt TransportEdge = self;
                &edge.item_returns
            }
            fn quest_req(self) -> NameList<$lt> {
                let edge: &$lt TransportEdge = self;
                NameList::Strings(&edge.quest_req)
            }
            fn varp_req(self) -> &$lt [(i32, i32)] {
                let edge: &$lt TransportEdge = self;
                &edge.varp_req
            }
            fn worn_req(self) -> &$lt [i32] {
                let edge: &$lt TransportEdge = self;
                &edge.worn_req
            }
            fn worn_all_req(self) -> &$lt [i32] {
                let edge: &$lt TransportEdge = self;
                &edge.worn_all_req
            }
            fn forbidden_held(self) -> &$lt [i32] {
                let edge: &$lt TransportEdge = self;
                &edge.forbidden_held
            }
            fn forbidden_worn(self) -> &$lt [i32] {
                let edge: &$lt TransportEdge = self;
                &edge.forbidden_worn
            }
            fn members_req(self) -> bool {
                let edge: &$lt TransportEdge = self;
                edge.members_req
            }
            fn wildy_cap(self) -> Option<i32> {
                let edge: &$lt TransportEdge = self;
                edge.wildy_cap
            }
            fn quest_gates(self) -> &$lt [QuestGate] {
                let edge: &$lt TransportEdge = self;
                edge.quest_gates.as_ref().map_or(&[], QuestGates::gates)
            }
            fn conditions(self) -> &$lt [Condition] {
                let edge: &$lt TransportEdge = self;
                edge.extra.as_deref().map_or(&[], |extra| &extra.conditions)
            }
            fn walk_through(self) -> bool {
                let edge: &$lt TransportEdge = self;
                edge.extra
                    .as_deref()
                    .is_some_and(|extra| extra.walk_through)
            }
            fn sequence(self) -> Option<u16> {
                let edge: &$lt TransportEdge = self;
                edge.extra.as_deref().and_then(|extra| extra.sequence)
            }
            fn approach(self) -> Option<LocApproach> {
                None
            }
            fn row(self) -> u32 {
                0
            }
            fn landing_from(self, from: WorldTile) -> Option<WorldTile> {
                let edge: &$lt TransportEdge = self;
                TransportEdge::landing_from(edge, from)
            }
            fn crossing_id(self) -> Option<CrossingId> {
                let edge: &$lt TransportEdge = self;
                TransportEdge::crossing_id(edge)
            }
            fn is_slashable_web(self) -> bool {
                let edge: &$lt TransportEdge = self;
                TransportEdge::is_slashable_web(edge)
            }
            fn far_landing_arrival_radius(self) -> Option<i32> {
                let edge: &$lt TransportEdge = self;
                TransportEdge::far_landing_arrival_radius(edge)
            }
        }
    };
}

impl_owned_edge_facts!(('a) => &'a TransportEdge);
impl_owned_edge_facts!(('a, 'b: 'a) => &'b Box<TransportEdge>);
impl_owned_edge_facts!(('a, 'b: 'a) => &'b &'a TransportEdge);
