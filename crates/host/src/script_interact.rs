use super::script_nav::CompatWalkBot;
use super::NavBot;
use api::bank_memory::BankMemory;
use api::snapshot::{GameSnapshot, WorldTile};
use client_adapter::config::Cache;
use nav_planner::world::NavWorld;
use nav_planner::WorldState;
use parking_lot::RwLock;
use std::collections::HashMap;
use std::sync::Arc;

#[path = "script_interact/interact_validate.rs"]
mod interact_validate;
pub(crate) use interact_validate::*;
#[path = "script_interact/interact_dispatch.rs"]
mod interact_dispatch;
pub(crate) use interact_dispatch::*;
#[path = "script_interact/interact_single.rs"]
mod interact_single;
use interact_single::*;
#[path = "script_interact/interact_objects.rs"]
mod interact_objects;
use interact_objects::*;
#[path = "script_interact/interact_walk.rs"]
mod interact_walk;
use interact_walk::*;
#[path = "script_interact/interact_resolve.rs"]
mod interact_resolve;
use interact_resolve::*;

pub(crate) struct BankDepositDispatch {
    pub accepted: bool,
    pub refusal: Option<String>,
}

/// Borrowed authority-independent inputs for one exclusive ordered drain.
pub(crate) struct OrderedDispatchContext<'a> {
    pub snapshot: &'a GameSnapshot,
    pub selected: Option<&'a api::game_data::SelectedGameData>,
    pub input: Option<&'a crate::SlotInput>,
    /// Derived by the host from the exact active compiled Gatherer run, never the payload.
    pub builtin_gatherer_knife: bool,
}

/// The slot context at one interaction dispatch boundary. Dispatches borrow the
/// same frame's gating facts; the snapshot borrow is confined to that dispatch
/// so test-only ordered hooks can mutate it between requests. The driver stays
/// separate because the pass also writes through it. Only an arm that
/// queues work takes a shared `Arc` handle at the event boundary.
#[derive(Clone, Copy)]
pub(crate) struct InteractContext<'a> {
    pub(crate) snapshot: &'a GameSnapshot,
    pub(crate) obj_names: Option<&'a api::obj_names::ObjNames>,
    pub(crate) here: Option<(i32, i32, i32)>,
    pub(crate) navs: &'a Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    pub(crate) world: &'a Option<Arc<NavWorld>>,
    pub(crate) state: Option<&'a Arc<WorldState>>,
    pub(crate) bank: Option<&'a RwLock<BankMemory>>,
    pub(crate) name: &'a str,
    pub(crate) compatibility_scope: Option<api::identity::Scope>,
    pub(crate) cache: &'a Option<Arc<Cache>>,
    pub(crate) obj_names_arc: &'a Option<Arc<api::obj_names::ObjNames>>,
}

/// What one interaction dispatch learned beyond whether it wrote. The native
/// single-request path reads it; a multi-request dispatch keeps the last
/// gated world operation's.
#[derive(Default)]
pub(crate) struct InteractOutcome {
    pub(crate) wrote: bool,
    /// The reach class of the last gated world operation. `Unreachable` means
    /// the owned path refused it and wrote nothing.
    pub(crate) reach: Option<api::interact::OpReach>,
    /// The stall watch an accepted world operation armed.
    pub(crate) watch: Option<api::interact::ApproachWatch>,
}

/// Parameters for one bank-item slot drag interaction.
struct BankDragArgs {
    id: i32,
    item_slot: i32,
    component: i32,
    target_slot: i32,
    insert: bool,
    bank_generation: u64,
}

/// Parameters for one shop buy/sell button click.
struct ShopButtonArgs<'a> {
    kind: &'a str,
    id: i32,
    item_slot: i32,
    component: i32,
    chunk: i32,
}

/// Parameters for locating a scene, NPC, ground, or inventory op target.
struct OpTargetQuery<'a> {
    kind: &'a str,
    target_name: Option<&'a str>,
    target_item_id: Option<i32>,
    target_item_slot: Option<i32>,
    tile: WorldTile,
    index: Option<i32>,
    target_id: Option<i32>,
}

/// Parameters for arming one scripted navigation walk request.
struct WalkRequestArgs {
    dest: WorldTile,
    radius: i32,
    exact: bool,
    compat_tile_intent: bool,
    allow_teleports: bool,
    allow_wilderness: bool,
    allow_bank_fetch: bool,
    allow_prereq_dialogue: Option<bool>,
    allow_quest_start: Option<bool>,
    request_id: u64,
    track_door_crossing: bool,
    avoid: Vec<script::interact::InspectAvoidWire>,
    cross: Vec<String>,
    /// A Luau walk's own request to cross every danger zone, still under the
    /// admission's survivability bound.
    allow_danger_zones: bool,
}

/// Parameters for queueing one route-inspection query.
struct InspectRouteArgs {
    from: WorldTile,
    to: WorldTile,
    allow_teleports: bool,
    allow_wilderness: bool,
    allow_bank_fetch: bool,
    avoid: Vec<script::interact::InspectAvoidWire>,
    cross: Vec<String>,
    request_id: u64,
    max_expansions: Option<u64>,
}

/// Parameters for dispatching one `UseOn` item-on-target interaction.
struct UseOnArgs<'a> {
    name: &'a str,
    kind: &'a str,
    target_name: Option<&'a str>,
    x: i32,
    z: i32,
    level: i32,
    index: Option<i32>,
    source_item_id: Option<i32>,
    source_item_slot: Option<i32>,
    target_item_id: Option<i32>,
    target_item_slot: Option<i32>,
}
