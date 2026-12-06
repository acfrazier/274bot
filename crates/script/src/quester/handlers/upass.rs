//! Underground Pass floor grid (`x:upass:cross_grid`).
//!
//! Content stores one safe route per player in `ibanmulti` bits 22 to 31, three
//! decimal digits: the safe lane (1 to 5) in each of three columns
//! (`upass_grid.rs2:47-58`). Each next digit is the previous one or a
//! neighbour of it (`:53-56`). While the player stands on the grid, a one-tick
//! timer sends them to the spike pit when no column's safe block holds their
//! tile (`:61-83`, `quest_upass.rs2:71-78`). The fall teleports to the pit,
//! then `damage_self(15)` (`:85-99`). A climb on the pit's hand holds returns
//! the player to the entrance tile (`:101-106`).
//!
//! `ibanmulti` has no `transmit` flag (`quest_upass.varp:4-5`; the engine sends
//! only `transmit=yes` varps, `Player.ts:514-521` and `VarPlayerType.ts:98-99`),
//! so the client cannot read the route. The step learns it by trying lanes:
//!
//! 1. Per column it tries the lanes content allows (all five for column 1, the
//!    previous lane and its neighbours for the next two). It stands on a tile
//!    that only this column's block covers and waits for the trap's own signal
//!    (the line "It's a trap!" or the pit teleport), counted in observed ticks.
//! 2. A trap rules that lane out for this player. The step climbs out,
//!    walks back along the lanes it already knows and tries the next lane.
//! 3. A quiet wait confirms the lane. The next column starts from there.
//!
//! Every walk between probes goes through tiles that a confirmed lane
//! proves safe (a breadth-first search over a 13 by 10 tile window), and only
//! the last one or two tiles of a probe are unproven. What it learned is kept
//! twice. The run's retained cell (`QuesterRetained::upass_grid`, 8 bytes)
//! holds the route and the trap count, so a step the runner builds again in
//! the same run (survival drops it) does not trap twice on a lane, and the
//! bound of 8 traps holds for the run. The account's saved route
//! (`upass_store.rs`: one SQLite `knowledge` fact of the local-state service) is the
//! cross-run copy: a new run, a relog or a new process starts from it with no
//! traps taken, and a later crossing (Regicide) starts from the learned route.
//!
//! Each probe needs more than 15 Hitpoints, the fall's damage; the step
//! stops with that reason otherwise, and the runner's survival hold feeds or
//! rests the bot before the step restarts (`hazard` on the guide step).
use crate::native::{ActionError, ActionHandle, NativeActions};
use crate::quester::compile::{
    CompileContext, CompileError, StepContext, StepOutcome, StepPlan, StepRun,
};
use crate::quester::families::{begin_approach_walk, reach, settle_approach_walk, ApproachRecovery};
use crate::quester::prereq::walk::PrereqWalk;
use api::WorldTile;
use super::upass_store::{self, RouteStore};
use serde::Deserialize;
use std::sync::Arc;
use std::task::Poll;

/// Lanes per column (`upass_grid.rs2:51` `~random_range(1, 5)`).
const LANES: u8 = 5;
/// Columns of the route: three digits (`:51-57`, the loop at `:53` runs twice).
const COLUMNS: usize = 3;
/// Most lanes one column can hold after the first: the previous lane and its two
/// neighbours (`:54` `random_range(max(d-1,1), min(d+1,5))`).
const NEIGHBOUR_LANES: u8 = 3;
/// Traps one fixed route can cost: all lanes but the last in column 1, all but
/// the last of three in columns 2 and 3. The last candidate cannot trap.
pub(super) const MAX_TRAPS: u8 = (LANES - 1) + 2 * (NEIGHBOUR_LANES - 1);
/// The fall's damage, always (`upass_grid.rs2:99` `~damage_self(15)`).
const TRAP_DAMAGE: i32 = 15;
/// Hitpoints stat index (`api` `StatView::index` 3).
const HITPOINTS: i32 = 3;

/// x of `^upass_grid_col1`, `col3`, `col5` (`quest_upass.constant:36-38`:
/// `0_38_151_43_9`, `0_38_151_39_9`, `0_38_151_35_9`; 38 * 64 + local x).
const COL_X: [i32; COLUMNS] = [2475, 2471, 2467];
/// Row of lane 1 (`0_38_151_*_9`: 151 * 64 + 9). Lane `k` spans two rows,
/// `GRID_Z + 2(k-1)` and the next (`upass_grid.rs2:67-81`, offsets `2k-2`, `2k-1`).
const GRID_Z: i32 = 9673;
const LANE_HEIGHT: i32 = 2;
/// Inclusive x range of each column's safe block (`upass_grid.rs2:67-81`): the
/// first two columns span `col-2 ..= col+3`, the third `col ..= col+3`.
const BLOCK_X: [(i32, i32); COLUMNS] = [
    (COL_X[0] - 2, COL_X[0] + 3),
    (COL_X[1] - 2, COL_X[1] + 3),
    (COL_X[2], COL_X[2] + 3),
];
/// The timer's area (`:66` `inzone(col5, col1 + (1, 0, 9))`): x range; its z
/// range is the five lanes.
const AREA_X: (i32, i32) = (COL_X[2], COL_X[0] + 1);
/// x of the tile only column `k`'s block covers: the tile a probe stands on.
const PROBE_X: [i32; COLUMNS] = [AREA_X.1, COL_X[1] + 1, COL_X[2] + 1];
/// x of the tile that columns `k-1` and `k` both cover (column 1: east of the
/// area, where nothing traps). A probe starts its unproven part from here.
const LAUNCH_X: [i32; COLUMNS] = [AREA_X.1 + 1, BLOCK_X[1].1, BLOCK_X[2].1];
/// Walk window: one tile past the area on the west (the far side) and two on
/// the east (the entrance and its teleport tile).
const WIN_X: (i32, i32) = (AREA_X.0 - 1, AREA_X.1 + 2);
const WIN_Z: (i32, i32) = (GRID_Z, GRID_Z + LANES as i32 * LANE_HEIGHT - 1);
const WIDTH: usize = (WIN_X.1 - WIN_X.0 + 1) as usize;
const HEIGHT: usize = (WIN_Z.1 - WIN_Z.0 + 1) as usize;
const CELLS: usize = WIDTH * HEIGHT;
/// Lane order for column 1, nearest the entrance row first. The climb returns
/// the player to `0_38_151_45_13` (z 9677, lane 3; `upass_grid.rs2:106`).
const FIRST_COLUMN_ORDER: [u8; LANES as usize] = [3, 2, 4, 1, 5];
/// Where the climb leaves the player (`upass_grid.rs2:106`, `0_38_151_45_13`).
const ENTRY: WorldTile = WorldTile {
    x: 2477,
    z: 9677,
    level: 0,
};
/// The pit: `0_37_149_27_23` plus `random(2)` on x and z (`:94`).
const PIT: WorldTile = WorldTile {
    x: 2395,
    z: 9559,
    level: 0,
};
/// The line the trap sends first (`upass_grid.rs2:88`).
const TRAP_MESSAGE: &str = "It's a trap!";
/// Observed ticks a probe stands before its lane counts as safe. The timer runs
/// one tick after the player stands there (`quest_upass.rs2:71` `settimer(..., 1)`,
/// timers run before movement, `World.ts:701-717`), then `p_stopaction;
/// p_delay(0)` (`:86-87`) puts "It's a trap!" one tick later (`:88`), and one
/// more tick covers a late frame.
const OBSERVE_TICKS: u64 = 4;
/// Observed ticks from the trap line to the pit teleport: `anim; sound;
/// p_delay(0)` (`:89-91`), then `mes; p_teleport` (`:92-94`) is one tick, and
/// one more tick covers a late frame; doubled.
const FALL_TICKS: u64 = 4;
/// Ticks to wait after the pit shows before the climb click: the fall script
/// keeps the player delayed until `anim(null); say; damage_self` (`:95-99`),
/// one `p_delay(0)` after the teleport (`:96`), and one more covers a late frame.
const POST_FALL_TICKS: u64 = 2;
/// Observed ticks from the climb click to the teleport: the op runs the next
/// tick, then two `p_delay(0)` (`:102`, `:104`) pass before `p_teleport`
/// (`:106`), and one for a late frame; doubled.
const CLIMB_TICKS: u64 = 8;
/// Climb clicks before the step fails. The climb has no check in content; a
/// click lost to the fall script's delay is the only reason to repeat it.
const CLIMB_ATTEMPTS: u8 = 3;
/// Observed ticks to wait for the stats row before the step stops.
const STATS_TICKS: u8 = 10;
/// The far side counts as reached within this many tiles of the authored tile,
/// once outside the timer's area (x below `AREA_X.0`): a tile inside the area
/// can still trap.
const ARRIVAL_RADIUS: i32 = 1;

#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct Args {
    /// The far side of the grid, west of its area. The step ends there.
    arrival: ArrivalArg,
}

#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct ArrivalArg {
    /// x, z, level; west of the grid area on level 0.
    tile: [i32; 3],
    /// Source citation for this authored tile.
    source: String,
}

pub(super) const STEPS: &[crate::quester::compile::StepHandler] =
    &[crate::quester::compile::step!(
        "x:upass:cross_grid",
        1,
        Explicit,
        Args,
        compile
    )];

pub(super) const FACTS: &[crate::quester::compile::PredicateHandler] = &[];

fn compile(args: Args, cx: &CompileContext<'_>) -> Result<Arc<dyn StepPlan>, CompileError> {
    if args.arrival.source.trim().is_empty() {
        return Err(CompileError::code("tile-source-required"));
    }
    let [x, z, level] = args.arrival.tile;
    if !(0..=16383).contains(&x) || !(0..=16383).contains(&z) || !(0..=3).contains(&level) {
        return Err(CompileError::code("invalid-tile"));
    }
    if level != 0 || x >= AREA_X.0 || !(WIN_Z.0..=WIN_Z.1).contains(&z) {
        return Err(CompileError::code("invalid-tile").with_detail(
            "x:upass:cross_grid: arrival must lie west of the grid on level 0, in its lanes",
        ));
    }
    let hand_holds = cx
        .selected
        .loc_by_config("upass_grilltrap_hand_holds")
        .ok_or_else(|| CompileError::code("unresolved-loc"))?;
    if !hand_holds
        .ops
        .iter()
        .any(|op| op.eq_ignore_ascii_case("Climb"))
    {
        return Err(CompileError::code("unavailable-op"));
    }
    Ok(Arc::new(Plan {
        arrival: WorldTile { x, z, level },
        hand_holds_id: hand_holds.id,
    }))
}

// ---------------------------------------------------------------------------
// The route model: what the step knows, and which tiles that proves safe.

mod grid;
pub use self::grid::*;

mod step;
use self::step::*;
