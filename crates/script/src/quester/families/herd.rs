//! Directional NPC interactions using the posted reach flood and scene walk clicks.
//! NPC ops require a cardinal stand (Player.ts:1150-1170; RectangleBoundary.ts:15-27).
//! Sheep Herder's Prod uses a cardinal direction (diseased_sheep.rs2:88;
//! coord_procs.rs2:78-108,147-158). Its independent 25-tick timer restores
//! spawn-directed wandering (NpcOps.ts:216-218; Npc.ts:429-441,705-728).
use super::super::compile::{
    CompileContext, CompileError, StepContext, StepGoal, StepPlan, StepRun,
};
use super::{reach, AnchorArg};
use crate::native::{ActionError, WaitDeadline};
use api::WorldTile;
use serde::Deserialize;
use std::sync::Arc;

mod geometry;
mod poll;
mod prod;
mod progress;
mod run;
mod timing;
mod walk;

use run::Run;
use timing::TimerPhase;

// One host dispatch/observation turn and one server movement/observation turn.
// Movement itself allows one tick per recovered scene-path step (walking,
// not running). No world-route planning is involved.
const WALK_OVERHEAD_TICKS: u64 = 2;
// npc_setmode(null) resets timerInterval to type.timer, 25, after npc_settimer:
// diseased_sheep.rs2:110-113; NpcOps.ts:216-218; Npc.ts:429-441;
// quest_sheepherder.npc:160. The timer does not restart on Prod.
const RECOVERY_TICKS: u64 = 25;
// Measured Prod submit-to-motion is at most three ticks (gh7 12/12; gh11
// 40/40 arrival Prods). One extra observation tick distinguishes late motion
// from a still Prod.
const PROD_MOTION_TICKS: u64 = 4;
const MAX_STILL_PRODS: u32 = (RECOVERY_TICKS / PROD_MOTION_TICKS) as u32;
// The server reads a Prod on the tick after submit. The script starts with
// p_arrivedelay (diseased_sheep.rs2:24), which suspends it one more tick when
// the player moved on the submit tick (PlayerOps.ts:359-367; Player.ts:695 sets
// lastMovement = tick + 1). NPCs, and so the sheep timer, run before players
// in each tick (World.ts:367,378). gh11: 40/40 Prods sent on an arrival tick
// moved the sheep at submit + 3, and 4/4 Prods sent from a still player at
// submit + 2. The script runs one tick before that motion.
const PROD_SCRIPT_TICKS: u64 = 1;
// A one-step stand click arrived one tick after submit (gh11: 44/44).
const STAND_STEP_TICKS: u64 = 1;
// Move a Prod or a one-step stand click by at most three ticks: less than one
// measured four-tick turnaround, never a whole timer period.
const MAX_PHASE_SHIFT_TICKS: u64 = PROD_MOTION_TICKS - 1;
// The gate script runs at submit + 2 after an arrival Prod. Its p_delay(2)
// resumes three ticks later (PlayerOps.ts:376-379: tick + 1 + n), and then it
// sends its message (diseased_sheep.rs2:90-100). Add one observation tick.
const GATE_DELAY_TICKS: u64 = 1 + 2;
const GOAL_SIGNAL_TICKS: u64 = prod_script_lag(true) + GATE_DELAY_TICKS + 1;
// Cover one fixed timer period plus one measured four-tick Prod turnaround.
const PROGRESS_WINDOW_TICKS: u64 = RECOVERY_TICKS + PROD_MOTION_TICKS;
// A sheep can walk one tile/tick (PathingEntity.ts:144-148). Allow the three
// tiles it can move during the measured three-tick Prod observation latency.
const REGRESSION_MARGIN_TILES: i32 = 3;
// Two measured four-tick turnarounds plus one observation tick. This starts
// bounded recovery, not a terminal failure.
const MAX_PROD_GAP_TICKS: u64 = 2 * PROD_MOTION_TICKS + 1;
// The server lists NPCs within 15 tiles of the player
// (network/rsbuf/build.ts:57,259); a pinned NPC that walks farther ends the
// pass as lost.
const NPC_VIEW_TILES: i32 = 15;
// Follow a walking NPC beyond this gap. It gains at most one tile per tick
// while the player is not walking: one click tick plus two overhead ticks per
// stand walk. Allow two such walks inside the view.
const FOLLOW_TILES: i32 = NPC_VIEW_TILES - 2 * (1 + WALK_OVERHEAD_TICKS as i32);
// Timer and Prod speech (diseased_sheep.rs2:112,82).
const TIMER_SAY: &str = "Baa";
const PROD_SAY: &str = "BAAAAA!";

/// Ticks from Prod submit to its script run (see `PROD_SCRIPT_TICKS`).
const fn prod_script_lag(moved_on_submit: bool) -> u64 {
    PROD_SCRIPT_TICKS + moved_on_submit as u64
}

/// p_arrivedelay reads whether the player stepped on the submit tick. An
/// unobserved previous tick counts as still: a script late by one tick runs
/// after the timer, which is safer than one tick before it.
fn moved_since_last_tick(
    previous: Option<WorldTile>,
    previous_poll: Option<u64>,
    here: WorldTile,
    now: u64,
) -> bool {
    previous.is_some_and(|tile| tile != here)
        && previous_poll.is_some_and(|tick| tick.saturating_add(1) == now)
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct Args {
    /// NPC config whose operation says BAAAAA! and pushes it one tile away from the player.
    npc: String,
    /// Offered directional operation, for example Sheep Herder Prod.
    op: String,
    /// Named area the NPC must reach. Use intermediate areas around barriers.
    goal: String,
    /// The NPC's spawn tile, cited from its map file. It is the initial search
    /// anchor and the home that a timer return walks to. The pin follows the
    /// same NPC after it leaves this area.
    anchor: AnchorArg,
    /// Initial NPC search radius, with the shared chooser's ten-tile minimum.
    #[cfg_attr(feature = "path-schema", schemars(range(min = 0)))]
    radius: i32,
    /// Total observed ticks, including approach and NPC movement waits.
    #[cfg_attr(feature = "path-schema", schemars(range(min = 1)))]
    max_ticks: u32,
    /// Maximum admitted pushes plus failed stand walks. Re-prods spend this budget.
    #[cfg_attr(feature = "path-schema", schemars(range(min = 1)))]
    max_prods: u32,
}

#[derive(Clone)]
struct Plan {
    config: Arc<Config>,
    goal: Option<StepGoal>,
}

struct Config {
    id: i32,
    name: Arc<str>,
    op: Arc<str>,
    boxes: Arc<[[i32; 5]]>,
    anchor: WorldTile,
    wanderrange: i32,
    radius: i32,
    max_ticks: u32,
    max_prods: u32,
}

pub(super) fn compile(
    arg: Args,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn StepPlan>, CompileError> {
    if arg.radius < 0 || arg.max_ticks == 0 || arg.max_prods == 0 {
        return Err(CompileError::code("invalid-args"));
    }
    let id = super::resolve_npc(cx, &arg.npc)?;
    let npc = cx.selected.npc_by_config(&arg.npc).expect("resolved NPC");
    super::offered(&npc.ops, &arg.op)?;
    let name = npc
        .display
        .as_deref()
        .ok_or_else(|| CompileError::code("unresolved-npc").with_detail(arg.npc.as_str()))?;
    let boxes = cx
        .areas
        .get(&arg.goal)
        .filter(|boxes| !boxes.is_empty())
        .ok_or_else(|| CompileError::code("unresolved-area").with_detail(arg.goal.as_str()))?;
    let anchor = super::anchor_tile(Some(&arg.anchor))?.expect("required anchor");
    Ok(Arc::new(Plan {
        config: Arc::new(Config {
            id,
            name: Arc::from(name),
            op: Arc::from(arg.op),
            boxes: boxes.clone().into(),
            anchor,
            wanderrange: npc.wanderrange,
            radius: arg.radius,
            max_ticks: arg.max_ticks,
            max_prods: arg.max_prods,
        }),
        goal: None,
    }))
}

impl StepPlan for Plan {
    fn anchor(&self) -> Option<WorldTile> {
        Some(self.config.anchor)
    }

    fn with_goal(&self, goal: StepGoal) -> Option<Arc<dyn StepPlan>> {
        Some(Arc::new(Self {
            goal: Some(goal),
            ..self.clone()
        }))
    }

    fn polls_goal_while_advancing(&self) -> bool {
        true
    }

    fn begin(&self, cx: &mut StepContext<'_, '_>) -> Result<Box<dyn StepRun>, ActionError> {
        let mut run = Run {
            plan: Arc::clone(&self.config),
            goal: self.goal.clone(),
            started: cx.tick.cx.evidence().tick,
            last_tick: 0,
            polled: false,
            pin: None,
            prods: 0,
            completed_push: false,
            progress: None,
            signal_armed: false,
            pushed: None,
            walk: None,
            chat_since: reach::last_chat_seq(&cx.tick.cx),
            policy: Some(
                cx.tick.cx.hold_run_policy(
                    api::run_policy::RunPolicyOverride {
                        run_auto: Some(false),
                        energy_min: None,
                    },
                    WaitDeadline::Tick(
                        cx.tick
                            .cx
                            .evidence()
                            .tick
                            .saturating_add(u64::from(self.config.max_ticks))
                            .saturating_add(4),
                    ),
                )?,
            ),
            run_on: None,
            run_toggle: None,
            terminal: None,
            previous_npc: None,
            npc_stepped: false,
            npc_homeward: false,
            home_wait: None,
            player: None,
            player_moved: false,
            last_prod: None,
            recovery: None,
            timer: TimerPhase::default(),
            still_prods: 0,
        };
        run.signal(cx);
        Ok(Box::new(run))
    }
}
