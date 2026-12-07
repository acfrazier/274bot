//! The shared static predicate surface over one transport row.

use api_read::prereq_steps::CrossingId;
use api_read::query::loc_approach::LocApproach;
use api_read::selected::QuestGate;
use api_read::snapshot::WorldTile;

use super::name_list::NameList;
use super::state::Condition;
use super::static_routes;
use super::{DoorDir, TransportKind};

/// The facts admission reads from one transport row. Both an owned
/// [`crate::transport::TransportEdge`] and a borrowed compact [`crate::transport::EdgeRef`] implement it, so the
/// router and executor share one static predicate surface.
pub trait EdgeFacts<'a>: Copy {
    fn kind(self) -> TransportKind;
    fn at(self) -> WorldTile;
    fn to(self) -> WorldTile;
    fn takeoff(self) -> Option<WorldTile>;
    fn player_delta(self) -> Option<WorldTile>;
    fn loc_id(self) -> i32;
    fn option(self) -> i32;
    fn ticks(self) -> i32;
    fn dir(self) -> Option<DoorDir>;
    fn open_loc_id(self) -> Option<i32>;
    fn skill_req(self) -> &'a [(i32, i32)];
    fn item_req(self) -> &'a [(i32, i32)];
    fn consumed_req(self) -> &'a [(i32, i32)];
    fn item_returns(self) -> &'a [(i32, i32)];
    fn quest_req(self) -> NameList<'a>;
    fn varp_req(self) -> &'a [(i32, i32)];
    fn worn_req(self) -> &'a [i32];
    fn worn_all_req(self) -> &'a [i32];
    fn forbidden_held(self) -> &'a [i32];
    fn forbidden_worn(self) -> &'a [i32];
    fn members_req(self) -> bool;
    fn wildy_cap(self) -> Option<i32>;
    fn quest_gates(self) -> &'a [QuestGate];
    fn conditions(self) -> &'a [Condition];
    fn walk_through(self) -> bool;
    fn sequence(self) -> Option<u16>;
    fn approach(self) -> Option<LocApproach>;
    fn row(self) -> u32;
    fn landing_from(self, from: WorldTile) -> Option<WorldTile>;
    fn crossing_id(self) -> Option<CrossingId>;
    fn is_slashable_web(self) -> bool;
    fn far_landing_arrival_radius(self) -> Option<i32>;

    /// Supply consumed at this hop's carried balance.
    fn consumption_count(self, id: i32, packed_count: i32, carried: i32) -> i32 {
        static_routes::cart_fare(self, id, carried).unwrap_or(packed_count)
    }

    /// Minimum pre-hop stack that leaves `needed_after` after consumption.
    fn required_supply_before(self, id: i32, packed_count: i32, needed_after: i32) -> i32 {
        if static_routes::cart_fare(self, id, 0).is_none() {
            return needed_after.saturating_add(packed_count);
        }
        let mut low = needed_after.saturating_add(10);
        let mut high = needed_after.saturating_add(200);
        while low < high {
            let mid = low + (high - low) / 2;
            let fare = self.consumption_count(id, packed_count, mid);
            if mid.saturating_sub(fare) >= needed_after {
                high = mid;
            } else {
                low = mid + 1;
            }
        }
        low
    }

    /// Whether `other` is this same crossing offered under another set of
    /// requirements: equal body and fixed gates, differing only in the
    /// requirement sets.
    fn same_crossing_other_requirements<'b>(self, other: impl EdgeFacts<'b>) -> bool {
        self.kind() == other.kind()
            && self.at() == other.at()
            && self.to() == other.to()
            && self.takeoff() == other.takeoff()
            && self.player_delta() == other.player_delta()
            && self.loc_id() == other.loc_id()
            && self.option() == other.option()
            && self.ticks() == other.ticks()
            && self.dir() == other.dir()
            && self.open_loc_id() == other.open_loc_id()
            && self.skill_req() == other.skill_req()
            && self.consumed_req() == other.consumed_req()
            && self.item_returns() == other.item_returns()
            && self.quest_req().iter().eq(other.quest_req().iter())
            && self.varp_req() == other.varp_req()
            && self.forbidden_held() == other.forbidden_held()
            && self.forbidden_worn() == other.forbidden_worn()
            && self.members_req() == other.members_req()
            && self.wildy_cap() == other.wildy_cap()
            && self.conditions() == other.conditions()
            && self.walk_through() == other.walk_through()
            && self.sequence() == other.sequence()
    }

    /// Whether `carried` is the carried form of this worn-any variant.
    fn has_carried_form<'b>(self, carried: impl EdgeFacts<'b>) -> bool {
        !self.worn_req().is_empty()
            && carried.worn_req().is_empty()
            && self.worn_all_req() == carried.worn_all_req()
            && self.quest_gates() == carried.quest_gates()
            && carried.item_req().len() == self.item_req().len() + 1
            && self
                .item_req()
                .iter()
                .all(|row| carried.item_req().contains(row))
            && carried.item_req().iter().any(|row| {
                !self.item_req().contains(row) && row.1 == 1 && self.worn_req().contains(&row.0)
            })
    }
}
