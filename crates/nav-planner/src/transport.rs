//! Runtime transport graph types and policies.
//!
//! Content producers live in `nav-bake`; the planner keeps the graph schema,
//! runtime edge admission, supply accounting, and shared transport rules.

use std::collections::HashMap;

use api::prereq_steps::{CrossingId, CrossingKind};
use api::snapshot::WorldTile;

use crate::collision::WorldCollision;
use crate::quest_gates::QuestGates;

mod static_routes;
mod webs;
mod wilderness;

pub use static_routes::{CartFareRoute, SHILO_CART_ROUTES};
pub(crate) use webs::select_web_action;
pub use webs::WEB_USE_OPTION;
pub use wilderness::{WildernessRules, WildernessZone};
use api::query::loc_approach::LocApproach;
use api::selected::QuestGate;

/// A borrowed list of requirement names. Compact graphs store boxed strings;
/// owned edges keep their historical `String` vector.
#[derive(Clone, Copy)]
pub enum NameList<'a> {
    Strings(&'a [String]),
    Boxes(&'a [Box<str>]),
}

impl<'a> NameList<'a> {
    pub fn is_empty(self) -> bool {
        self.len() == 0
    }

    pub fn len(self) -> usize {
        match self {
            Self::Strings(values) => values.len(),
            Self::Boxes(values) => values.len(),
        }
    }

    pub fn iter(self) -> impl Iterator<Item = &'a str> {
        let mut index = 0;
        std::iter::from_fn(move || {
            let value = match self {
                Self::Strings(values) => values.get(index)?.as_str(),
                Self::Boxes(values) => values.get(index)?.as_ref(),
            };
            index += 1;
            Some(value)
        })
    }

    pub fn contains(self, needle: &str) -> bool {
        self.iter().any(|value| value == needle)
    }
}
/// A borrowed transport row. `Copy`: the body, requirement set and row index.
#[derive(Clone, Copy)]
pub struct EdgeRef<'a> {
    edge: &'a TransportEdge,
    approach: Option<LocApproach>,
    row: u32,
}

impl<'a> EdgeRef<'a> {
    /// Row index in its graph array (ordinary or teleport).
    pub const fn row(self) -> u32 {
        self.row
    }

    /// The owned edge this borrowed row stands for in the Step 2a layout.
    pub const fn owned(self) -> &'a TransportEdge {
        self.edge
    }

    /// Clone the owned edge behind this borrowed row.
    pub fn to_owned(self) -> TransportEdge {
        self.edge.clone()
    }
}

/// The facts admission reads from one transport row. Both an owned
/// [`TransportEdge`] and a borrowed compact [`EdgeRef`] implement it, so the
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
}

fn wall_door_takeoff_geometry_facts<'a>(edge: impl EdgeFacts<'a>) -> Option<WorldTile> {
    if edge.kind() != TransportKind::Door || edge.player_delta().is_some() {
        return None;
    }
    let (dx, dz) = dir_delta(edge.dir()?);
    let at = edge.at();
    let to = edge.to();
    if to == at {
        return Some(WorldTile {
            x: at.x - dx,
            z: at.z - dz,
            level: at.level,
        });
    }
    let forward = to.x == at.x + dx && to.z == at.z + dz && to.level == at.level;
    forward.then_some(at)
}

impl<'a> EdgeFacts<'a> for &'a TransportEdge {
    fn kind(self) -> TransportKind { self.kind }
    fn at(self) -> WorldTile { self.at }
    fn to(self) -> WorldTile { self.to }
    fn takeoff(self) -> Option<WorldTile> { self.takeoff }
    fn player_delta(self) -> Option<WorldTile> { self.player_delta }
    fn loc_id(self) -> i32 { self.loc_id }
    fn option(self) -> i32 { self.option }
    fn ticks(self) -> i32 { self.ticks }
    fn dir(self) -> Option<DoorDir> { self.dir }
    fn open_loc_id(self) -> Option<i32> { self.open_loc_id }
    fn skill_req(self) -> &'a [(i32, i32)] { &self.skill_req }
    fn item_req(self) -> &'a [(i32, i32)] { &self.item_req }
    fn consumed_req(self) -> &'a [(i32, i32)] { &self.consumed_req }
    fn item_returns(self) -> &'a [(i32, i32)] { &self.item_returns }
    fn quest_req(self) -> NameList<'a> { NameList::Strings(&self.quest_req) }
    fn varp_req(self) -> &'a [(i32, i32)] { &self.varp_req }
    fn worn_req(self) -> &'a [i32] { &self.worn_req }
    fn worn_all_req(self) -> &'a [i32] { &self.worn_all_req }
    fn forbidden_held(self) -> &'a [i32] { &self.forbidden_held }
    fn forbidden_worn(self) -> &'a [i32] { &self.forbidden_worn }
    fn members_req(self) -> bool { self.members_req }
    fn wildy_cap(self) -> Option<i32> { self.wildy_cap }
    fn quest_gates(self) -> &'a [QuestGate] {
        self.quest_gates.as_ref().map_or(&[], QuestGates::gates)
    }
    fn approach(self) -> Option<LocApproach> { None }
    fn row(self) -> u32 { 0 }
    fn landing_from(self, from: WorldTile) -> Option<WorldTile> {
        TransportEdge::landing_from(self, from)
    }
    fn crossing_id(self) -> Option<CrossingId> { TransportEdge::crossing_id(self) }
    fn is_slashable_web(self) -> bool { TransportEdge::is_slashable_web(self) }
    fn far_landing_arrival_radius(self) -> Option<i32> {
        TransportEdge::far_landing_arrival_radius(self)
    }
}

impl<'a> EdgeFacts<'a> for EdgeRef<'a> {
    fn kind(self) -> TransportKind { self.edge.kind }
    fn at(self) -> WorldTile { self.edge.at }
    fn to(self) -> WorldTile { self.edge.to }
    fn takeoff(self) -> Option<WorldTile> { self.edge.takeoff }
    fn player_delta(self) -> Option<WorldTile> { self.edge.player_delta }
    fn loc_id(self) -> i32 { self.edge.loc_id }
    fn option(self) -> i32 { self.edge.option }
    fn ticks(self) -> i32 { self.edge.ticks }
    fn dir(self) -> Option<DoorDir> { self.edge.dir }
    fn open_loc_id(self) -> Option<i32> { self.edge.open_loc_id }
    fn skill_req(self) -> &'a [(i32, i32)] { &self.edge.skill_req }
    fn item_req(self) -> &'a [(i32, i32)] { &self.edge.item_req }
    fn consumed_req(self) -> &'a [(i32, i32)] { &self.edge.consumed_req }
    fn item_returns(self) -> &'a [(i32, i32)] { &self.edge.item_returns }
    fn quest_req(self) -> NameList<'a> { NameList::Strings(&self.edge.quest_req) }
    fn varp_req(self) -> &'a [(i32, i32)] { &self.edge.varp_req }
    fn worn_req(self) -> &'a [i32] { &self.edge.worn_req }
    fn worn_all_req(self) -> &'a [i32] { &self.edge.worn_all_req }
    fn forbidden_held(self) -> &'a [i32] { &self.edge.forbidden_held }
    fn forbidden_worn(self) -> &'a [i32] { &self.edge.forbidden_worn }
    fn members_req(self) -> bool { self.edge.members_req }
    fn wildy_cap(self) -> Option<i32> { self.edge.wildy_cap }
    fn quest_gates(self) -> &'a [QuestGate] {
        self.edge.quest_gates.as_ref().map_or(&[], QuestGates::gates)
    }
    fn approach(self) -> Option<LocApproach> { self.approach }
    fn row(self) -> u32 { self.row }
    fn landing_from(self, from: WorldTile) -> Option<WorldTile> {
        self.edge.landing_from(from)
    }
    fn crossing_id(self) -> Option<CrossingId> { self.edge.crossing_id() }
    fn is_slashable_web(self) -> bool { self.edge.is_slashable_web() }
    fn far_landing_arrival_radius(self) -> Option<i32> {
        self.edge.far_landing_arrival_radius()
    }
}
impl<'a, 'b: 'a> EdgeFacts<'a> for &'b &'a TransportEdge {
    fn kind(self) -> TransportKind { (*self).kind() }
    fn at(self) -> WorldTile { (*self).at() }
    fn to(self) -> WorldTile { (*self).to() }
    fn takeoff(self) -> Option<WorldTile> { (*self).takeoff() }
    fn player_delta(self) -> Option<WorldTile> { (*self).player_delta() }
    fn loc_id(self) -> i32 { (*self).loc_id() }
    fn option(self) -> i32 { (*self).option() }
    fn ticks(self) -> i32 { (*self).ticks() }
    fn dir(self) -> Option<DoorDir> { (*self).dir() }
    fn open_loc_id(self) -> Option<i32> { (*self).open_loc_id() }
    fn skill_req(self) -> &'a [(i32, i32)] { (*self).skill_req() }
    fn item_req(self) -> &'a [(i32, i32)] { (*self).item_req() }
    fn consumed_req(self) -> &'a [(i32, i32)] { (*self).consumed_req() }
    fn item_returns(self) -> &'a [(i32, i32)] { (*self).item_returns() }
    fn quest_req(self) -> NameList<'a> { (*self).quest_req() }
    fn varp_req(self) -> &'a [(i32, i32)] { (*self).varp_req() }
    fn worn_req(self) -> &'a [i32] { (*self).worn_req() }
    fn worn_all_req(self) -> &'a [i32] { (*self).worn_all_req() }
    fn forbidden_held(self) -> &'a [i32] { (*self).forbidden_held() }
    fn forbidden_worn(self) -> &'a [i32] { (*self).forbidden_worn() }
    fn members_req(self) -> bool { (*self).members_req() }
    fn wildy_cap(self) -> Option<i32> { (*self).wildy_cap() }
    fn quest_gates(self) -> &'a [QuestGate] { (*self).quest_gates() }
    fn approach(self) -> Option<LocApproach> { (*self).approach() }
    fn row(self) -> u32 { (*self).row() }
    fn landing_from(self, from: WorldTile) -> Option<WorldTile> { (*self).landing_from(from) }
    fn crossing_id(self) -> Option<CrossingId> { (*self).crossing_id() }
    fn is_slashable_web(self) -> bool { (*self).is_slashable_web() }
    fn far_landing_arrival_radius(self) -> Option<i32> { (*self).far_landing_arrival_radius() }
}

impl<'a, 'b: 'a> EdgeFacts<'a> for &'b Box<TransportEdge> {
    fn kind(self) -> TransportKind { (**self).kind() }
    fn at(self) -> WorldTile { (**self).at() }
    fn to(self) -> WorldTile { (**self).to() }
    fn takeoff(self) -> Option<WorldTile> { (**self).takeoff() }
    fn player_delta(self) -> Option<WorldTile> { (**self).player_delta() }
    fn loc_id(self) -> i32 { (**self).loc_id() }
    fn option(self) -> i32 { (**self).option() }
    fn ticks(self) -> i32 { (**self).ticks() }
    fn dir(self) -> Option<DoorDir> { (**self).dir() }
    fn open_loc_id(self) -> Option<i32> { (**self).open_loc_id() }
    fn skill_req(self) -> &'a [(i32, i32)] { &(**self).skill_req }
    fn item_req(self) -> &'a [(i32, i32)] { &(**self).item_req }
    fn consumed_req(self) -> &'a [(i32, i32)] { &(**self).consumed_req }
    fn item_returns(self) -> &'a [(i32, i32)] { &(**self).item_returns }
    fn quest_req(self) -> NameList<'a> { NameList::Strings(&(**self).quest_req) }
    fn varp_req(self) -> &'a [(i32, i32)] { &(**self).varp_req }
    fn worn_req(self) -> &'a [i32] { &(**self).worn_req }
    fn worn_all_req(self) -> &'a [i32] { &(**self).worn_all_req }
    fn forbidden_held(self) -> &'a [i32] { &(**self).forbidden_held }
    fn forbidden_worn(self) -> &'a [i32] { &(**self).forbidden_worn }
    fn members_req(self) -> bool { (**self).members_req }
    fn wildy_cap(self) -> Option<i32> { (**self).wildy_cap }
    fn quest_gates(self) -> &'a [QuestGate] {
        (**self).quest_gates.as_ref().map_or(&[], QuestGates::gates)
    }
    fn approach(self) -> Option<LocApproach> { None }
    fn row(self) -> u32 { 0 }
    fn landing_from(self, from: WorldTile) -> Option<WorldTile> { (**self).landing_from(from) }
    fn crossing_id(self) -> Option<CrossingId> { (**self).crossing_id() }
    fn is_slashable_web(self) -> bool { (**self).is_slashable_web() }
    fn far_landing_arrival_radius(self) -> Option<i32> { (**self).far_landing_arrival_radius() }
}
impl TransportGraph {
    /// Number of ordinary transport rows.
    pub fn edge_count(&self) -> usize {
        self.edges.len()
    }

    /// Number of any-tile teleport rows.
    pub fn teleport_count(&self) -> usize {
        self.teleports.len()
    }

    /// Borrow one ordinary row.
    pub fn edge(&self, index: usize) -> Option<EdgeRef<'_>> {
        Some(EdgeRef {
            edge: self.edges.get(index)?,
            approach: self.approaches.get(index).copied().flatten(),
            row: u32::try_from(index).ok()?,
        })
    }

    /// Borrow one teleport row.
    pub fn teleport(&self, index: usize) -> Option<EdgeRef<'_>> {
        Some(EdgeRef {
            edge: self.teleports.get(index)?,
            approach: None,
            row: u32::try_from(index).ok()?,
        })
    }

    /// Every ordinary row in packed order.
    pub fn edges(&self) -> impl Iterator<Item = EdgeRef<'_>> {
        self.edges.iter().enumerate().map(|(index, edge)| EdgeRef {
            edge,
            approach: self.approaches.get(index).copied().flatten(),
            row: index as u32,
        })
    }

    /// Every teleport row in packed order.
    pub fn teleports(&self) -> impl Iterator<Item = EdgeRef<'_>> {
        self.teleports
            .iter()
            .enumerate()
            .map(|(index, edge)| EdgeRef {
                edge,
                approach: None,
                row: index as u32,
            })
    }

    /// Row indexes indexed at `tile`, in ascending order.
    pub fn rows_at(&self, tile: WorldTile) -> impl Iterator<Item = u32> + '_ {
        self.at
            .get(&tile)
            .into_iter()
            .flatten()
            .map(|&index| index as u32)
    }

    /// Footprint geometry of one ordinary row.
    pub fn approach(&self, index: usize) -> Option<LocApproach> {
        self.approaches.get(index).copied().flatten()
    }
}

/// One graph row array borrowed for a traveller or dialog consumer.
#[derive(Clone, Copy)]
pub struct GraphView<'a> {
    source: GraphViewSource<'a>,
}

#[derive(Clone, Copy)]
enum GraphViewSource<'a> {
    Graph(&'a TransportGraph, bool),
    Owned(&'a [TransportEdge]),
}

impl<'a> GraphView<'a> {
    /// The ordinary transport rows.
    pub const fn edges(graph: &'a TransportGraph) -> Self {
        Self {
            source: GraphViewSource::Graph(graph, false),
        }
    }

    /// The any-tile teleport rows.
    pub const fn teleports(graph: &'a TransportGraph) -> Self {
        Self {
            source: GraphViewSource::Graph(graph, true),
        }
    }

    /// A synthetic row list, for tests and non-packed fixtures.
    pub const fn owned(edges: &'a [TransportEdge]) -> Self {
        Self {
            source: GraphViewSource::Owned(edges),
        }
    }

    pub fn len(self) -> usize {
        match self.source {
            GraphViewSource::Graph(graph, true) => graph.teleport_count(),
            GraphViewSource::Graph(graph, false) => graph.edge_count(),
            GraphViewSource::Owned(edges) => edges.len(),
        }
    }

    pub fn is_empty(self) -> bool {
        self.len() == 0
    }

    pub fn get(self, index: usize) -> Option<EdgeRef<'a>> {
        match self.source {
            GraphViewSource::Graph(graph, true) => graph.teleport(index),
            GraphViewSource::Graph(graph, false) => graph.edge(index),
            GraphViewSource::Owned(edges) => Some(EdgeRef {
                edge: edges.get(index)?,
                approach: None,
                row: u32::try_from(index).ok()?,
            }),
        }
    }

    pub fn iter(self) -> impl Iterator<Item = EdgeRef<'a>> + 'a {
        (0..self.len()).filter_map(move |index| self.get(index))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TransportKind {
    /// A closed/open directional loc crossing (wall doors and slashable webs).
    Door,
    /// A ladder placement (climb up/down per the script's op).
    Ladder,
    /// A staircase placement.
    Stairs,
    /// A ship/boat journey (origin is the dock NPC's tile).
    Boat,
    /// A magic teleport spell (destination is the spell's landing).
    Teleport,
    /// An agility shortcut (stile, wall climb, …).
    AgilityShortcut,
    /// A gnome-glider flight between two fixed platforms.
    Glider,
    /// A spirit-tree journey between a tree loc tile and a sibling tree's
    /// tile (the `^…_tree` destination constant).
    SpiritTree,
    /// An NPC-triggered transport hop (carts, essence-mine wizards,
    /// Elkoy's maze escorts).
    Npc,
    /// The Rune Essence mine exit portal (`blankrunestone_exit_portal`):
    /// never packed — the pack carries wizard → mine-pad entry edges
    /// only. The router synthesizes one per live [`crate::essence::EssenceSession`],
    /// returning to the entry wizard's overworld anchor.
    EssenceExit,
}

/// The crossing direction of a door edge (step 2 derives it from the door
/// angle); `None` for every other edge kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DoorDir {
    N,
    E,
    S,
    W,
}

/// One directed transport hop. `at` remains the loc/NPC interaction anchor
/// and `to` the resolved landing; optional `takeoff` pins conditional or
/// multi-step content to its exact required game-plane starting tile. A
/// pinned takeoff is the only admissible stand, rather than a nearby approach.
/// Requirement vectors are `(skill id, level)` /
/// `(item id, count)` pairs and spell/quest names and `(varp, value)` pairs,
/// filled from what the source scripts/defs declare. `item_req` is a
/// reusable held-item gate: satisfying it does not consume the item.
/// `consumed_req` is the `(obj id, count)` supply spent by this hop.
/// `item_returns` is the `(obj id, count)` replacement credited after that
/// spend, derived only when the source proves an inventory transformation.
/// `worn_req` is the obj ids of which **any one** must be equipped (a Dramen
/// staff is a one-id list; slashable webs list every blade whose
/// `slashattack_anim` is not unarmed). `worn_all_req` is a conjunctive
/// equipment gate: every listed obj id must currently be equipped. `option` 0
/// on a loc hop means use the first `item_req` obj on the loc (`oplocu`);
/// option 1 is `oploc1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransportEdge {
    pub kind: TransportKind,
    pub at: WorldTile,
    pub to: WorldTile,
    /// Exact required starting tile; `None` preserves radius/footprint
    /// admission for existing transports.
    pub takeoff: Option<WorldTile>,
    /// Content `movecoord(coord, ...)` displacement from the actual operable
    /// takeoff stand. `None` is an absolute landing. The V21 `player_relative`
    /// attribute uses the canonical graph's `to - at` as the displacement.
    pub player_delta: Option<WorldTile>,
    pub loc_id: i32,
    pub option: i32,
    pub ticks: i32,
    pub dir: Option<DoorDir>,
    pub open_loc_id: Option<i32>,
    pub skill_req: Vec<(i32, i32)>,
    /// Reusable held-item requirement `(obj id, count)` pairs.
    pub item_req: Vec<(i32, i32)>,
    /// Consumable inventory supply spent by a successful hop.
    pub consumed_req: Vec<(i32, i32)>,
    /// Content-derived replacement inventory credited after consumption.
    pub item_returns: Vec<(i32, i32)>,
    pub quest_req: Vec<String>,
    pub varp_req: Vec<(i32, i32)>,
    pub worn_req: Vec<i32>,
    /// Conjunctive equipment prerequisites: every obj id must be equipped.
    /// Unlike `worn_req`, this cannot be satisfied by an alternative, a
    /// carried item, or a banked item.
    pub worn_all_req: Vec<i32>,
    /// Sorted object ids that must be absent from an observed held inventory.
    pub forbidden_held: Vec<i32>,
    /// Sorted object ids that must be absent from observed worn equipment.
    /// Carried or banked copies do not violate this gate.
    pub forbidden_worn: Vec<i32>,
    /// WORLD membership required (`MAP_MEMBERS`). Set from the edge's source
    /// handler (see `members_guard`): an F2P refusal on its leading path
    /// gates every edge through it; gliders, Zanaris, spirit trees, stage
    /// doors and the spell table read their own `map_members` shape. The
    /// bake refuses a graph whose free edge's source reads `map_members`,
    /// or whose members edge has no refusal or pinned members arm.
    pub members_req: bool,
    /// Content-derived max wilderness level this teleport may be used from
    /// (`~wilderness_level(coord) > cap` refuses). `None` = no wilderness cap.
    pub wildy_cap: Option<i32>,
    /// Quest-stage gates: a completed quest or a closed stage window over a
    /// selected progress signal. Only resolved progress evidence can open
    /// a gated edge; snapshot varps and the quest list never do.
    pub quest_gates: Option<QuestGates>,
}

impl TransportEdge {
    /// Supply consumed at this hop's carried balance. The Shilo carts
    /// pack a minimum; their content charges five percent, clamped to
    /// 10–200. Other edges use the packed fixed consumption.
    pub fn consumption_count(&self, id: i32, packed_count: i32, carried: i32) -> i32 {
        static_routes::cart_fare(self, id, carried).unwrap_or(packed_count)
    }

    /// Minimum pre-hop stack that leaves `needed_after` after consumption.
    /// Backward route budgeting avoids underfetching when a larger coin
    /// float itself raises the cart fare.
    pub(crate) fn required_supply_before(
        &self,
        id: i32,
        packed_count: i32,
        needed_after: i32,
    ) -> i32 {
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
    /// requirements: the same hop, landing, loc, option, cost, consumption
    /// and fixed gates, differing only in `item_req`, `worn_req`,
    /// `worn_all_req` and `quest_gates`. The baker emits one such variant
    /// per way content lets a player cross (for example each machete,
    /// axe and map combination of a Legends jungle tree).
    pub(crate) fn same_crossing_other_requirements(&self, other: &Self) -> bool {
        self.kind == other.kind
            && self.at == other.at
            && self.to == other.to
            && self.takeoff == other.takeoff
            && self.player_delta == other.player_delta
            && self.loc_id == other.loc_id
            && self.option == other.option
            && self.ticks == other.ticks
            && self.dir == other.dir
            && self.open_loc_id == other.open_loc_id
            && self.skill_req == other.skill_req
            && self.consumed_req == other.consumed_req
            && self.item_returns == other.item_returns
            && self.quest_req == other.quest_req
            && self.varp_req == other.varp_req
            && self.forbidden_held == other.forbidden_held
            && self.forbidden_worn == other.forbidden_worn
            && self.members_req == other.members_req
            && self.wildy_cap == other.wildy_cap
    }

    /// Whether `carried` is the carried form of this worn-any variant of one
    /// crossing: the same requirements, except that this edge wants any of
    /// its `worn_req` worn and `carried` wants one of those objs carried
    /// instead (one extra `item_req` row, no `worn_req`). The baker emits
    /// both for content that accepts a tool in the inventory or in the
    /// hand (a Legends jungle tree accepts any axe either way,
    /// `jungle_tree.rs2:8-25`). Callers pass two variants of one crossing
    /// ([`Self::same_crossing_other_requirements`]).
    pub(crate) fn has_carried_form(&self, carried: &Self) -> bool {
        !self.worn_req.is_empty()
            && carried.worn_req.is_empty()
            && self.worn_all_req == carried.worn_all_req
            && self.quest_gates == carried.quest_gates
            && carried.item_req.len() == self.item_req.len() + 1
            && self
                .item_req
                .iter()
                .all(|row| carried.item_req.contains(row))
            && carried.item_req.iter().any(|row| {
                !self.item_req.contains(row) && row.1 == 1 && self.worn_req.contains(&row.0)
            })
    }

    /// Resolve a landing from the actual takeoff, not the loc's anchor.
    /// Reconstructed route edges keep their exact planned `to` while retaining
    /// this content delta for live settlement from the stand used at send time.
    /// Returns `None` when applying the relative displacement overflows.
    pub fn landing_from(&self, from: WorldTile) -> Option<WorldTile> {
        match self.player_delta {
            Some(delta) => Some(WorldTile {
                x: from.x.checked_add(delta.x)?,
                z: from.z.checked_add(delta.z)?,
                level: from.level.checked_add(delta.level)?,
            }),
            None => Some(self.to),
        }
    }

    /// Stable API identity: the loc anchor and exact directed takeoff stay separate.
    ///
    /// An option that cannot be represented by the shared `u8` identity is
    /// unavailable rather than truncated.
    pub fn crossing_id(&self) -> Option<CrossingId> {
        Some(CrossingId {
            loc_id: self.loc_id,
            option: u8::try_from(self.option).ok()?,
            at: self.at,
            takeoff: self
                .takeoff
                .or_else(|| wall_door_takeoff_geometry(self))
                .unwrap_or(self.at),
            to: self.to,
            kind: match self.kind {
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

    /// Whether this is one of the packed `bigweb_slashable` crossings.
    /// Revision 289 identifies the closed/slashed loc pair as 733/734.
    pub(crate) fn is_slashable_web(&self) -> bool {
        self.kind == TransportKind::Door
            && self.loc_id == 733
            && self.open_loc_id == Some(734)
            && self.dir.is_some()
            && matches!(self.option, 0 | 1)
    }
    /// Arrival radius around the baked landing of a far absolute climb.
    ///
    /// The Ape Atoll ropes (`quest_mm.rs2:1000-1017`) land on
    /// `map_findsquare(to, 0, 2, lineofwalk)`: the game tile is random within
    /// radius 2 of the script destination, while the bake's `to` can itself
    /// be up to 2 tiles from that destination. Radius 4 covers both choices.
    /// The packed edge has no scatter marker, so only absolute ladder/stair
    /// landings on another level or far enough from `at` use this rule.
    /// Pinned and player-relative moves keep their existing arrival proofs.
    pub fn far_landing_arrival_radius(&self) -> Option<i32> {
        if !matches!(self.kind, TransportKind::Ladder | TransportKind::Stairs)
            || self.takeoff.is_some()
            || self.player_delta.is_some()
        {
            return None;
        }
        let apart = (self.to.x - self.at.x)
            .abs()
            .max((self.to.z - self.at.z).abs());
        (self.to.level != self.at.level || apart > 2 * SCATTER_ARRIVE_RADIUS + 1)
            .then_some(SCATTER_ARRIVE_RADIUS)
    }
}

/// Transport edges indexed by exact pinned takeoff tiles, operable footprint
/// stands, or radius-one interact anchors (`graph.at` lists edge indexes).
#[derive(Debug, Default)]
pub struct TransportGraph {
    pub edges: Vec<TransportEdge>,
    pub at: HashMap<WorldTile, Vec<usize>>,
    /// Rotated footprint geometry aligned with `edges`. Absent geometry,
    /// including an empty vector on synthetic graphs, retains radius one.
    pub approaches: Vec<Option<api::query::loc_approach::LocApproach>>,
    /// Any-tile teleport edges (spells + jewellery rubs), kept out of
    /// `edges`/`at` so the default [`crate::router::find`] never sees
    /// them. [`crate::router::find_allow_teleports`] unions them in from
    /// any node. `at` is a wire-only placeholder, never indexed.
    pub teleports: Vec<TransportEdge>,
    /// Zones + `(z − origin_z) / divisor + offset` derived from
    /// `wilderness_levels.rs2` / `wilderness_zones.dbrow`. Empty on graphs
    /// that did not see those sources (fixtures).
    pub wilderness: WildernessRules,
    /// Optional packed exclusion-zone table. `None` for legacy grids and
    /// intentionally synthetic worlds.
    pub zones: Option<crate::zones::ZoneTable>,

    /// Sorted unique packed multiway 8×8 cell keys (`level << 28 | x << 14 | z`).
    /// Empty on legacy grids and synthetic graphs that did not consume a
    /// revision's `maps/multiway.csv`.
    pub multiway: Box<[u32]>,
}

impl TransportGraph {
    /// The same footprint/face predicate used by live loc interactions.
    #[inline(always)]
    pub fn admissible_from(
        &self,
        collision: &WorldCollision,
        index: usize,
        from: WorldTile,
    ) -> bool {
        let edge = &self.edges[index];
        if edge.takeoff.is_some_and(|takeoff| from != takeoff)
            || !collision.standable(from)
            || from.level != edge.at.level
        {
            return false;
        }
        match self.approaches.get(index).copied().flatten() {
            Some(approach) => approach.can_operate(
                edge.at,
                from,
                collision.walkable_word(from.x, from.z, from.level) as i32,
            ),
            None => match wall_door_takeoff(edge, collision) {
                Some(takeoff) => from == takeoff,
                None => (from.x - edge.at.x).abs().max((from.z - edge.at.z).abs()) <= 1,
            },
        }
    }

    pub fn takeoff_bounds(&self, index: usize) -> (WorldTile, WorldTile) {
        let edge = &self.edges[index];
        if let Some(takeoff) = edge.takeoff {
            return (takeoff, takeoff);
        }
        let at = edge.at;
        let approach = self.approaches.get(index).copied().flatten();
        (
            WorldTile {
                x: at.x - 1,
                z: at.z - 1,
                level: at.level,
            },
            WorldTile {
                x: at.x + approach.map_or(1, |shape| i32::from(shape.width)),
                z: at.z + approach.map_or(1, |shape| i32::from(shape.length)),
                level: at.level,
            },
        )
    }

    /// Index pinned transports only at their exact admissible takeoff;
    /// footprint edges use operable stands and the rest keep their anchor.
    pub fn rebuild_index(&mut self, collision: &WorldCollision) {
        self.at.clear();
        for (index, edge) in self.edges.iter().enumerate() {
            if let Some(takeoff) = edge.takeoff {
                if self.admissible_from(collision, index, takeoff) {
                    self.at.entry(takeoff).or_default().push(index);
                }
                continue;
            }
            if self.approaches.get(index).copied().flatten().is_none() {
                self.at.entry(edge.at).or_default().push(index);
                continue;
            }
            let (min, max) = self.takeoff_bounds(index);
            for x in min.x..=max.x {
                for z in min.z..=max.z {
                    let from = WorldTile {
                        x,
                        z,
                        level: min.level,
                    };
                    if self.admissible_from(collision, index, from) {
                        self.at.entry(from).or_default().push(index);
                    }
                }
            }
        }
        // Nearly every router probe misses this sparse index. Footprint
        // stands can fill the last slots of a hash-table size class, making
        // those misses scan multiple control groups. Keep spare capacity
        // once at load/bake time instead of paying that cost for every tile.
        self.at.reserve(self.at.len());
    }
}

/// The one tile a straight wall-door crossing starts from. The engine opens a
/// straight wall loc from its own tile, from the tile across the wall, or
/// from a side neighbour of the loc tile that its walls do not cut off
/// (`ReachStrategy.ts:79-80` and `reachWall1` `WALL_STRAIGHT`, lines
/// 101-127); the crossing itself is then the one step through the wall, so it
/// starts on the wall's near side. A forward crossing (`to == at + dir`)
/// starts on the loc tile `at`; a reverse crossing lands on `at`
/// (`to == at`) and starts on the tile across the wall, `at - dir`. From a
/// side neighbour the player opens the door and still steps onto the near
/// side before crossing, which the walk search reaches at the same cost.
/// Admitting every tile within one of `at` let a route "cross" from a tile
/// the wall separates from the door (the Varrock loc 1530 at (3241,3382)
/// entered from (3241,3381)).
///
/// `None` keeps radius-one admission: non-door edges, directionless doors,
/// relative landings, and a door whose loc tile is not standable (a closed
/// diagonal door blocks its own tile and is opened from a cardinal
/// neighbour, `transport/doors.rs` `diagonal_door_crossings`).
#[inline(always)]
fn wall_door_takeoff(edge: &TransportEdge, collision: &WorldCollision) -> Option<WorldTile> {
    let takeoff = wall_door_takeoff_geometry(edge)?;
    (takeoff != edge.at || collision.standable(edge.at)).then_some(takeoff)
}

fn wall_door_takeoff_geometry(edge: &TransportEdge) -> Option<WorldTile> {
    if edge.kind != TransportKind::Door || edge.player_delta.is_some() {
        return None;
    }
    let (dx, dz) = dir_delta(edge.dir?);
    if edge.to == edge.at {
        return Some(WorldTile {
            x: edge.at.x - dx,
            z: edge.at.z - dz,
            level: edge.at.level,
        });
    }
    let forward = edge.to.x == edge.at.x + dx
        && edge.to.z == edge.at.z + dz
        && edge.to.level == edge.at.level;
    forward.then_some(edge.at)
}
/// The `(dx, dz)` tile step of a crossing direction.
fn dir_delta(dir: DoorDir) -> (i32, i32) {
    match dir {
        DoorDir::N => (0, 1),
        DoorDir::S => (0, -1),
        DoorDir::E => (1, 0),
        DoorDir::W => (-1, 0),
    }
}

/// `ladder_cellar`'s +6400/-6400 z shift (m8aq `CELLAR_SHIFT`).
pub const CELLAR_SHIFT: i32 = 6400;

/// Widest `map_findsquare` radius modeled for absolute ladder/stair landings.
/// The revision-289 Ape Atoll ropes use radius 2 (`quest_mm.rs2:1000-1017`).
pub const SCATTER_MAX_RADIUS: i32 = 2;

/// A scattered landing may be twice the script radius from the baked center:
/// both the bake and `map_findsquare` can choose any point within radius 2.
pub const SCATTER_ARRIVE_RADIUS: i32 = 2 * SCATTER_MAX_RADIUS;
// ---------------------------------------------------------------------------
// Al Kharid border toll and the Shantay northbound hop (item-gated gates).
// ---------------------------------------------------------------------------

/// The Shantay henge doorway loc id (`shantay_pass_henge_doorway` in
/// `pack/loc.pack`): the two loc-4031 Door edges both interact it, and
/// the traveller drives the gated branch's pass-handover chat dialogs
/// for this loc (see [`crate::traveller`]).
pub const SHANTAY_HENGE_LOC_ID: i32 = 4031;
/// `border_gate_toll_left` in `pack/loc.pack`: the southern Al Kharid
/// border gate (m51_50 (4,27) = (3268,3227)).
pub const AL_KHARID_TOLL_LEFT_LOC_ID: i32 = 2882;
/// `border_gate_toll_right` in `pack/loc.pack`: the northern Al Kharid
/// border gate (m51_50 (4,28) = (3268,3228)).
pub const AL_KHARID_TOLL_RIGHT_LOC_ID: i32 = 2883;
/// `wildinlever` in `pack/loc.pack`: the Ardougne lever (m40_51 (1,47) =
/// (2561,3311)) that teleports into the Wilderness.
pub const ARDOUGNE_WILDERNESS_LEVER_LOC_ID: i32 = 1814;

/// Dialogue-driven Door hops: the Al Kharid border toll (`border_gate.rs2`
/// `oploc1` → border-guard `p_choice3`), the Shantay henge
/// (`shantay_pass.rs2` `oploc1` pass handover / first-crossing disclaimer)
/// and the Ardougne Wilderness lever (`wilderness_lever.rs2`
/// `[oploc1,wildinlever]`: while `%warning_wilderness_teleport_lever` is
/// false, a warning `~mesbox` and a `~p_choice3_header` come before the pull).
pub(crate) fn is_dialogue_door_loc(loc_id: i32) -> bool {
    loc_id == SHANTAY_HENGE_LOC_ID
        || loc_id == AL_KHARID_TOLL_LEFT_LOC_ID
        || loc_id == AL_KHARID_TOLL_RIGHT_LOC_ID
        || loc_id == ARDOUGNE_WILDERNESS_LEVER_LOC_ID
}

#[cfg(test)]
#[path = "transport_tests.rs"]
mod tests;
