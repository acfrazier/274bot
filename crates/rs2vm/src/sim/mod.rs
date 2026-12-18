//! Concrete, guided RuneScript bytecode simulator for offline quest verification.
//!
//! Executes compiled Lost City scripts directly against a concrete player state
//! (`varps`, `stats`, `inv`/`worn`, `player_pos`) while recording every branch
//! predicate, inventory check, stat requirement, teleport, varp mutation, and
//! dialog prompt for offline auditing and minimum-solve analysis.

mod exec;
mod ops_cmd;
mod ops_db;
mod ops_inv;
mod ops_obj;
mod ops_player;
mod ops_world;
mod state;
mod trace;

pub use state::{SimInv, SimState};
pub use trace::{
    BranchCheck, DialogPrompt, InvDelta, Origin, RngRoll, SimRun, SimStop, SimTrace, VarpWrite,
};

use crate::program::Program;
use crate::{Coord, ScriptId};

/// Read-only world and client-cache hooks supplied by the caller (e.g. `nav-bake`).
pub trait SimWorldView {
    /// Whether an object id stacks in normal inventories.
    fn obj_stackable(&self, obj_id: i32) -> bool {
        let _ = obj_id;
        false
    }
    /// Client display name for an object id.
    fn obj_name(&self, obj_id: i32) -> Option<&str> {
        let _ = obj_id;
        None
    }
    /// Client cost for an object id.
    fn obj_cost(&self, obj_id: i32) -> i32 {
        let _ = obj_id;
        0
    }
    /// Whether an object id is members-only.
    fn obj_members(&self, obj_id: i32) -> bool {
        let _ = obj_id;
        false
    }
    /// Client display name for an NPC id.
    fn npc_name(&self, npc_id: i32) -> Option<&str> {
        let _ = npc_id;
        None
    }
    /// Client display name for a loc id.
    fn loc_name(&self, loc_id: i32) -> Option<&str> {
        let _ = loc_id;
        None
    }
    /// Whether a loc of `loc_id` exists at `coord`.
    fn loc_exists(&self, coord: Coord, loc_id: i32) -> bool {
        let _ = (coord, loc_id);
        true
    }
    /// Whether an NPC of `npc_id` exists within `distance` of `coord`, returning its coord.
    fn npc_find(&self, coord: Coord, npc_id: i32, distance: i32) -> Option<Coord> {
        let _ = (npc_id, distance);
        Some(coord)
    }
    /// Whether a tile is blocked for walking.
    fn map_blocked(&self, coord: Coord) -> bool {
        let _ = coord;
        false
    }
}

/// Default permissive world view for standalone tests.
pub struct DummyWorldView;

impl SimWorldView for DummyWorldView {}

/// Per-invocation context for running one script trigger.
#[derive(Clone, Debug)]
pub struct SimContext {
    /// Entry script id.
    pub script: ScriptId,
    /// Optional integer arguments for `[proc,...]` / `[queue,...]` entries.
    pub int_args: Vec<i32>,
    /// Optional string arguments.
    pub string_args: Vec<String>,
    /// Active loc `(id, coord, shape, angle)`.
    pub active_loc: Option<(i32, Coord, u8, u8)>,
    /// Active NPC `(id, coord)`.
    pub active_npc: Option<(i32, Coord)>,
    /// `last_useitem` for `opnpcu`/`oplocu`/`opheldu`.
    pub last_useitem: i32,
    /// `last_useslot` for `opnpcu`/`oplocu`/`opheldu`.
    pub last_useslot: i32,
    /// `last_item` for `opheld*`/`opheldu`.
    pub last_item: i32,
    /// `last_slot` for `opheld*`/`opheldu`.
    pub last_slot: i32,
    /// Ordered dialog choices authored for this step.
    pub choices: Vec<String>,
    /// Maximum instructions executed before halting.
    pub max_instructions: u32,
    /// Value returned by `stat_random` (defaults true to trace happy path).
    pub stat_random_succeeds: bool,
    /// Fixed value returned by `random(n)` (clamped to `0..n`).
    pub random_value: i32,
    /// Whether to drain `queue`/`strongqueue`/`weakqueue` scripts after entry returns.
    pub run_queued: bool,
}

impl SimContext {
    /// Create a default execution context for `script`.
    pub fn new(script: ScriptId) -> Self {
        Self {
            script,
            int_args: Vec::new(),
            string_args: Vec::new(),
            active_loc: None,
            active_npc: None,
            last_useitem: -1,
            last_useslot: -1,
            last_item: -1,
            last_slot: -1,
            choices: Vec::new(),
            max_instructions: 200_000,
            stat_random_succeeds: true,
            random_value: 0,
            run_queued: true,
        }
    }
}

/// Execute `ctx.script` (and any queued follow-ups if `ctx.run_queued`) against `state`.
pub fn run_script(
    program: &Program,
    state: &mut SimState,
    ctx: &SimContext,
    world: &dyn SimWorldView,
) -> SimRun {
    exec::run(program, state, ctx, world)
}
