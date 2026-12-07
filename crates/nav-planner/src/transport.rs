//! Runtime transport graph types and policies.
//!
//! Content producers live in `nav-bake`; the planner keeps the graph schema,
//! runtime edge admission, supply accounting, and shared transport rules.

use api::prereq_steps::{CrossingId, CrossingKind};
use api::snapshot::WorldTile;

use crate::collision::WorldCollision;
use crate::quest_gates::QuestGates;

mod compact;
mod edge_facts;
mod facts_boxed;
mod facts_double_ref;
mod facts_owned;
mod facts_ref;
mod name_list;
mod state;
mod static_routes;
mod webs;
mod wilderness;

pub(crate) use compact::{
    pack_approach, pack_run, MAX_RUN_LEN, MAX_RUN_START, MEMBERS_FLAG, NO_OPEN_LOC,
    PLAYER_RELATIVE, REQ_RUN_COUNT, RUN_CONDITIONS, RUN_CONSUMED, RUN_FORBIDDEN_HELD,
    RUN_FORBIDDEN_WORN, RUN_ITEM, RUN_QUEST, RUN_RETURNS, RUN_SKILL, RUN_STATE_CONDITIONS,
    RUN_VARP, RUN_WORN, RUN_WORN_ALL, TAKEOFF_PRESENT,
};
pub use compact::{
    EdgeBody, EdgeRef, EdgeRow, GraphCounts, GraphView, ReqSet, ReqTable, RowRun, TakeoffIndex,
    TransportGraph, TransportGraphBuilder,
};
pub(crate) use state::observe_values;
pub use state::{
    Condition, EdgeExtra, Observed, OperateAction, Probe, ProbeSeen, Sequence, SlotContent,
    StateTables, StateTerm, StateValue, StateVar, StateVarId, UnknownWhy,
};
pub use static_routes::{CartFareRoute, SHILO_CART_ROUTES};
pub(crate) use webs::select_web_action;
pub use webs::WEB_USE_OPTION;
pub use wilderness::{WildernessRules, WildernessZone};

pub use edge_facts::EdgeFacts;
pub use facts_ref::EdgeFactsRef;
pub use name_list::NameList;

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
#[derive(Clone, PartialEq, Eq)]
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
    /// State conditions and attributes carried by an owned edge only.
    pub extra: Option<Box<EdgeExtra>>,
}

struct QuestGatesFieldDebug<'a>(&'a [api::selected::QuestGate]);

impl std::fmt::Debug for QuestGatesFieldDebug<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        struct GateSetDebug<'a>(&'a [api::selected::QuestGate]);
        impl std::fmt::Debug for GateSetDebug<'_> {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.debug_struct("GateSet").field("gates", &self.0).finish()
            }
        }
        if self.0.is_empty() {
            return f.write_str("None");
        }
        f.write_str("Some(")?;
        f.debug_tuple("QuestGates")
            .field(&GateSetDebug(self.0))
            .finish()?;
        f.write_str(")")
    }
}

impl std::fmt::Debug for TransportEdge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fmt_edge(
            f,
            self,
            self.to,
            self.extra
                .as_deref()
                .map(|extra| extra as &dyn std::fmt::Debug),
        )
    }
}

/// Format the same facts from owned and compact edges without cloning them.
pub(crate) fn fmt_edge<'a>(
    f: &mut std::fmt::Formatter<'_>,
    edge: impl EdgeFacts<'a>,
    to: WorldTile,
    extra: Option<&dyn std::fmt::Debug>,
) -> std::fmt::Result {
    let mut out = f.debug_struct("TransportEdge");
    write_identity_fields(&mut out, edge, to);
    write_requirement_fields(&mut out, edge);
    if let Some(extra) = extra {
        out.field("extra", extra);
    }
    out.finish()
}

fn write_identity_fields<'a>(
    out: &mut std::fmt::DebugStruct<'_, '_>,
    edge: impl EdgeFacts<'a>,
    to: WorldTile,
) {
    out.field("kind", &edge.kind())
        .field("at", &edge.at())
        .field("to", &to)
        .field("takeoff", &edge.takeoff())
        .field("player_delta", &edge.player_delta())
        .field("loc_id", &edge.loc_id())
        .field("option", &edge.option())
        .field("ticks", &edge.ticks())
        .field("dir", &edge.dir())
        .field("open_loc_id", &edge.open_loc_id());
}

fn write_requirement_fields<'a>(out: &mut std::fmt::DebugStruct<'_, '_>, edge: impl EdgeFacts<'a>) {
    out.field("skill_req", &edge.skill_req())
        .field("item_req", &edge.item_req())
        .field("consumed_req", &edge.consumed_req())
        .field("item_returns", &edge.item_returns())
        .field("quest_req", &edge.quest_req())
        .field("varp_req", &edge.varp_req())
        .field("worn_req", &edge.worn_req())
        .field("worn_all_req", &edge.worn_all_req())
        .field("forbidden_held", &edge.forbidden_held())
        .field("forbidden_worn", &edge.forbidden_worn())
        .field("members_req", &edge.members_req())
        .field("wildy_cap", &edge.wildy_cap())
        .field("quest_gates", &QuestGatesFieldDebug(edge.quest_gates()));
}

impl TransportEdge {
    /// Supply consumed at this hop's carried balance. The Shilo carts
    /// pack a minimum; their content charges five percent, clamped to
    /// 10–200. Other edges use the packed fixed consumption.
    pub fn consumption_count(&self, id: i32, packed_count: i32, carried: i32) -> i32 {
        static_routes::cart_fare(self, id, carried).unwrap_or(packed_count)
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
pub fn dir_delta(dir: DoorDir) -> (i32, i32) {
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
