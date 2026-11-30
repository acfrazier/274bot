//! Directional NPC interactions using the posted reach flood and scene walk clicks.
//! NPC ops require a cardinal stand (Player.ts:1150-1170; RectangleBoundary.ts:15-27).
//! Sheep Herder's Prod uses a cardinal direction (diseased_sheep.rs2:88;
//! coord_procs.rs2:78-108,147-158). Its independent 25-tick timer restores
//! spawn-directed wandering (NpcOps.ts:216-218; Npc.ts:429-441,705-728).

use super::super::compile::{
    CompileContext, CompileError, PredicateContext, StepContext, StepGoal, StepOutcome, StepPlan,
    StepRun,
};
use super::{reach, AnchorArg};
use crate::interact::InteractReq;
use crate::native::{
    ActionContext, ActionError, ActionHandle, NativeActions, NativeMachine, RunPolicyLease,
    WaitDeadline,
};
use crate::quester::npc_pin::NpcSighting;
use api::selected::Truth;
use api::WorldTile;
use serde::Deserialize;
use std::num::NonZeroU64;
use std::sync::Arc;
use std::task::Poll;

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

struct StandArgs {
    from: WorldTile,
    target: WorldTile,
    steps: u64,
}

/// A fenced scene click, not a world-navigation request. Keep its owner until
/// the host accepts it and the player's network coordinate reaches the stand.
struct StandWalk {
    request: u64,
    target: WorldTile,
    submitted: u64,
    deadline: u64,
    dispatch_seen: bool,
}

impl NativeMachine for StandWalk {
    type Args = StandArgs;
    type Output = ();

    fn begin(args: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        let submitted = cx.evidence().tick;
        let budget = args.steps.saturating_add(WALK_OVERHEAD_TICKS);
        let request = cx.emit(InteractReq::WalkTo {
            x: args.target.x,
            z: args.target.z,
            level: args.target.level,
        })?;
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "herd-stand-submit tick={submitted} request={request} from={:?} target={:?} steps={} budget_ticks={budget}",
            args.from,
            args.target,
            args.steps,
        );
        Ok(Self {
            request,
            target: args.target,
            submitted,
            deadline: submitted.saturating_add(budget),
            dispatch_seen: false,
        })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<(), ActionError>> {
        let now = cx.evidence().tick;
        if let Some(receipt) = cx.interaction_receipt(self.request) {
            if !self.dispatch_seen {
                api::host_log!(
                    api::hostlog::Category::NavTrace,
                    api::hostlog::Level::Debug,
                    "herd-stand-dispatch tick={} request={} submitted={} latency_ticks={} accepted={}",
                    receipt.evidence.tick,
                    self.request,
                    self.submitted,
                    receipt.evidence.tick.saturating_sub(self.submitted),
                    receipt.accepted,
                );
                self.dispatch_seen = true;
            }
            if !receipt.accepted {
                return Poll::Ready(Err(ActionError::Failed(
                    "herd direct stand click was rejected".into(),
                )));
            }
            if cx
                .snapshot()
                .local_player()
                .is_some_and(|player| player.value.player.network == self.target)
            {
                api::host_log!(
                    api::hostlog::Category::NavTrace,
                    api::hostlog::Level::Debug,
                    "herd-stand-arrive tick={now} request={} elapsed_ticks={} budget_ticks={}",
                    self.request,
                    now.saturating_sub(self.submitted),
                    self.deadline.saturating_sub(self.submitted),
                );
                return Poll::Ready(Ok(()));
            }
        }
        if now >= self.deadline {
            return Poll::Ready(Err(ActionError::Failed(
                "herd direct stand walk exceeded its path-length tick budget".into(),
            )));
        }
        Poll::Pending
    }
}

#[derive(Clone, Copy, Debug)]
struct DistanceWindow {
    started: u64,
    ended: u64,
    from: i32,
    to: i32,
}

impl std::fmt::Display for DistanceWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "ticks {}..{} distance {} to {}",
            self.started, self.ended, self.from, self.to,
        )
    }
}

struct DistanceProgress {
    initial: i32,
    current: i32,
    window_distance: i32,
    window_started: u64,
    losing_started: u64,
    losing_from: Option<i32>,
}

impl DistanceProgress {
    fn new(distance: i32, now: u64) -> Self {
        Self {
            initial: distance,
            current: distance,
            window_distance: distance,
            window_started: now,
            losing_started: 0,
            losing_from: None,
        }
    }

    fn observe(
        &mut self,
        distance: i32,
        now: u64,
    ) -> Option<(DistanceWindow, Option<DistanceWindow>)> {
        self.current = distance;
        if now.saturating_sub(self.window_started) < PROGRESS_WINDOW_TICKS {
            return None;
        }
        let window = DistanceWindow {
            started: self.window_started,
            ended: now,
            from: self.window_distance,
            to: distance,
        };
        let regressed = distance > self.window_distance.saturating_add(REGRESSION_MARGIN_TILES);
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "herd-progress-window tick={now} ticks={} from_distance={} to_distance={distance} net_tiles={} regression_margin={REGRESSION_MARGIN_TILES} regressed={regressed}",
            now.saturating_sub(self.window_started),
            self.window_distance,
            self.window_distance - distance,
        );
        // A previous loss ends exactly where this window starts. Keep its
        // start only, rather than retain the shared boundary twice per bot.
        let previous = self.losing_from.map(|from| DistanceWindow {
            started: self.losing_started,
            ended: self.window_started,
            from,
            to: self.window_distance,
        });
        self.window_distance = distance;
        self.window_started = now;
        if regressed {
            // Each window includes a timer return. One loss can be recovered.
            // Two consecutive losses show a regain rate below the return rate.
            self.losing_started = window.started;
            self.losing_from = Some(window.from);
            Some((window, previous))
        } else {
            self.losing_from = None;
            None
        }
    }

    fn improved(&self) -> bool {
        self.current < self.initial
    }
}

#[derive(Default)]
struct TimerPhase {
    baa_tick: u64,
    observed: bool,
    baa_visible: bool,
    /// Expected script tick of the latest Prod, for the timer-tick log.
    prod_script: Option<NonZeroU64>,
}

impl TimerPhase {
    fn observe(&mut self, overhead: Option<&str>, now: u64) {
        if let Some((result, cause)) = self.timer_tick(overhead, now) {
            api::host_log!(
                api::hostlog::Category::NavTrace,
                api::hostlog::Level::Debug,
                "herd-timer-tick tick={now} result={result} cause={cause} overhead={overhead:?} prod_script_tick={:?}",
                self.prod_script,
            );
        }
        let baa = overhead == Some(TIMER_SAY);
        if baa && !self.baa_visible {
            self.baa_tick = now;
            self.observed = true;
            let next = now.saturating_add(RECOVERY_TICKS);
            api::host_log!(
                api::hostlog::Category::NavTrace,
                api::hostlog::Level::Debug,
                "herd-timer tick={now} next_tick={next} arrival_submit_tick={} still_submit_tick={}",
                next - prod_script_lag(true),
                next - prod_script_lag(false),
            );
        }
        self.baa_visible = baa;
    }

    /// Classify an expected timer tick. The timer says `Baa` in the NPC phase
    /// and a Prod script that runs later in the same tick says `BAAAAA!`
    /// (World.ts:367,378). The tick's last SAY is the one the client shows.
    fn timer_tick(&self, overhead: Option<&str>, now: u64) -> Option<(&'static str, &'static str)> {
        if !self.observed
            || now == self.baa_tick
            || !(now - self.baa_tick).is_multiple_of(RECOVERY_TICKS)
        {
            return None;
        }
        Some(match overhead {
            Some(PROD_SAY) => (
                "hit",
                "Prod speech replaced the timer speech on the timer tick",
            ),
            Some(TIMER_SAY) => (
                "miss",
                match self.prod_script.map(NonZeroU64::get) {
                    Some(script) if script == now => {
                        "the Prod due on this tick did not run after the timer"
                    }
                    Some(script) if script < now => "the last Prod ran before this timer tick",
                    Some(_) => "the last Prod is due after this timer tick",
                    None => "no Prod was sent",
                },
            ),
            _ => ("unseen", "neither timer nor Prod speech is visible"),
        })
    }

    /// The first timer tick after `now`. The fixed period is retained when
    /// Prod speech overwrites the timer speech.
    fn next_timer(&self, now: u64) -> Option<u64> {
        self.observed
            .then(|| now + RECOVERY_TICKS - now.saturating_sub(self.baa_tick) % RECOVERY_TICKS)
    }

    /// Hold an action whose Prod script would run one to three ticks before
    /// the next timer tick. That timer starts wandering again after the Prod
    /// (diseased_sheep.rs2:113), and its 1/8 wander roll replaces the Prod's
    /// one-tile waypoint (Npc.ts:720-726; PathingEntity.ts:259-262). A Prod
    /// whose script runs on the timer tick runs after it and sets mode none
    /// again (diseased_sheep.rs2:83).
    fn holds(&self, script: u64, now: u64) -> bool {
        self.next_timer(now).is_some_and(|timer| {
            (1..=MAX_PHASE_SHIFT_TICKS).contains(&timer.saturating_sub(script))
        })
    }

    /// A still player sends at timer - 1; a player who arrived on this tick
    /// sends at timer - 2. Both scripts run on the timer tick.
    fn wait_for_prod(&self, now: u64, moved_on_submit: bool) -> bool {
        self.holds(now + prod_script_lag(moved_on_submit), now)
    }

    /// Click a one-step stand at timer - 3, so that the player arrives at
    /// timer - 2 and sends the Prod on that arrival tick. Its reach check then
    /// runs at timer - 1, before the wander roll.
    fn pace_stand(&self, now: u64) -> bool {
        self.holds(now + STAND_STEP_TICKS + prod_script_lag(true), now)
    }
}

struct PushArgs {
    plan: Arc<Config>,
    pin: NpcSighting,
    from: WorldTile,
    push_tile: WorldTile,
    goal_signal: bool,
    moved_on_submit: bool,
}

/// Keep the native owner until the requested one-tile push or the goal signal.
/// The client exposes persistent speech text, not a fresh NPC SAY stamp.
struct Push {
    request: u64,
    pin: NpcSighting,
    from: WorldTile,
    submitted: u64,
    dispatch_tick: Option<u64>,
    plan: Arc<Config>,
    push_motion_seen: bool,
    goal_signal: bool,
    push_tile: WorldTile,
    /// Chat sequence at submit. A later refusal belongs to this Prod.
    chat_since: i32,
    /// Last chat sequence already logged while this Prod is outstanding.
    chat_seen: i32,
}

enum PushOutcome {
    Moved,
    Still { push_tile: WorldTile, refused: bool },
}

impl NativeMachine for Push {
    type Args = PushArgs;
    type Output = PushOutcome;

    fn begin(args: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        let chat_since = reach::last_chat_seq(cx);
        let request = cx.emit(InteractReq::Npc {
            name: args.plan.name.to_string(),
            action: args.plan.op.to_string(),
            index: Some(args.pin.index() as i32),
        })?;
        let submitted = cx.evidence().tick;
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "herd-prod-submit tick={submitted} request={request} npc={} from={:?} player={:?} moved_on_submit={} script_tick={} goal_signal={}",
            args.pin.index(),
            args.from,
            cx.snapshot().local_player().map(|player| player.value.player.network),
            args.moved_on_submit,
            submitted + prod_script_lag(args.moved_on_submit),
            args.goal_signal,
        );
        cx.set_quester_npc_pin(args.pin.index());
        Ok(Self {
            request,
            pin: args.pin,
            from: args.from,
            submitted,
            dispatch_tick: None,
            plan: args.plan,
            push_motion_seen: false,
            goal_signal: args.goal_signal,
            push_tile: args.push_tile,
            chat_since,
            chat_seen: chat_since,
        })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<PushOutcome, ActionError>> {
        let now = cx.evidence().tick;
        if let Some(lines) = cx.snapshot().chat_lines(self.chat_seen) {
            for line in lines.value.iter() {
                api::host_log!(
                    api::hostlog::Category::NavTrace,
                    api::hostlog::Level::Debug,
                    "herd-prod-chat tick={now} request={} sequence={} type={} username={:?} text={:?}",
                    self.request,
                    line.sequence,
                    line.type_,
                    line.username,
                    line.text,
                );
                self.chat_seen = self.chat_seen.max(line.sequence);
            }
        }
        let Some(npcs) = cx.snapshot().npcs() else {
            return Poll::Pending;
        };
        let Some(npc) = npcs
            .value
            .iter()
            .find(|npc| npc.index == self.pin.index() && self.pin.admits(npc))
        else {
            if self.goal_signal && now.saturating_sub(self.submitted) < GOAL_SIGNAL_TICKS {
                return Poll::Pending;
            }
            return Poll::Ready(Err(ActionError::Failed(
                "herd pinned NPC was lost or changed".into(),
            )));
        };
        self.pin.follow(npc);
        let tile = npc.network;
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "herd-prod-observe tick={now} request={} npc={} tile={tile:?} player={:?} overhead={:?} push={:?} occupants={:?}",
            self.request,
            self.pin.index(),
            cx.snapshot().local_player().map(|player| player.value.player.network),
            npc.overhead_text.as_deref(),
            self.push_tile,
            PushOccupants { snapshot: cx.snapshot(), tile: self.push_tile },
        );
        let dispatch_tick = if let Some(dispatch_tick) = self.dispatch_tick {
            dispatch_tick
        } else {
            let Some(receipt) = cx.interaction_receipt(self.request) else {
                return Poll::Pending;
            };
            if !receipt.accepted {
                return Poll::Ready(Err(ActionError::Failed(
                    "herd operation dispatch rejected".into(),
                )));
            }
            let dispatch_tick = receipt.evidence.tick;
            self.dispatch_tick = Some(dispatch_tick);
            dispatch_tick
        };
        // The engine ended this interaction: the target was out of reach and
        // the player could not step (Player.ts:1290-1296). No script will run.
        if reach::saw_cant_reach(cx, self.chat_since) {
            api::host_log!(
                api::hostlog::Category::NavTrace,
                api::hostlog::Level::Debug,
                "herd-prod-refused tick={now} request={} npc={tile:?} player={:?}",
                self.request,
                cx.snapshot()
                    .local_player()
                    .map(|player| player.value.player.network),
            );
            return Poll::Ready(Ok(PushOutcome::Still {
                push_tile: self.push_tile,
                refused: true,
            }));
        }
        if now > dispatch_tick {
            // Exact goalward motion, not persistent overhead text, proves a push.
            self.push_motion_seen |= tile == self.push_tile;
            let timer_return = !self.push_motion_seen
                && npc.overhead_text.as_deref() == Some(TIMER_SAY)
                && distance(&self.plan.boxes, tile)
                    .zip(distance(&self.plan.boxes, self.from))
                    .is_some_and(|(current, before)| current > before);
            if timer_return {
                api::host_log!(
                    api::hostlog::Category::NavTrace,
                    api::hostlog::Level::Debug,
                    "herd-prod-timer-return tick={now} request={} from={:?} to={tile:?}",
                    self.request,
                    self.from,
                );
                return Poll::Ready(Ok(PushOutcome::Still {
                    push_tile: self.push_tile,
                    refused: false,
                }));
            }
        }
        if self.goal_signal || !self.push_motion_seen {
            let bound = if self.goal_signal {
                GOAL_SIGNAL_TICKS
            } else {
                PROD_MOTION_TICKS
            };
            if now.saturating_sub(self.submitted) >= bound {
                return Poll::Ready(Ok(PushOutcome::Still {
                    push_tile: self.push_tile,
                    refused: false,
                }));
            }
            return Poll::Pending;
        }
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "herd-prod-complete tick={now} request={} dispatch_latency_ticks={} from={:?} to={:?}",
            self.request,
            dispatch_tick.saturating_sub(self.submitted),
            self.from,
            tile,
        );
        Poll::Ready(Ok(PushOutcome::Moved))
    }
}

struct RunMode {
    request: u64,
    on: bool,
    submitted: u64,
}

impl NativeMachine for RunMode {
    type Args = bool;
    type Output = bool;

    fn begin(on: bool, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        let request = cx.emit(InteractReq::SetRun { on })?;
        let submitted = cx.evidence().tick;
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "herd-run-submit tick={submitted} request={request} on={on} energy={:?}",
            cx.snapshot().run_energy().map(|energy| energy.value),
        );
        Ok(Self {
            request,
            on,
            submitted,
        })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<bool, ActionError>> {
        if let Some(receipt) = cx.interaction_receipt(self.request) {
            if !receipt.accepted {
                return Poll::Ready(Err(ActionError::Failed(
                    "herd run control dispatch rejected".into(),
                )));
            }
            api::host_log!(
                api::hostlog::Category::NavTrace,
                api::hostlog::Level::Debug,
                "herd-run-dispatch tick={} request={} on={} latency_ticks={} energy={:?}",
                cx.evidence().tick,
                self.request,
                self.on,
                receipt.evidence.tick.saturating_sub(self.submitted),
                cx.snapshot().run_energy().map(|energy| energy.value),
            );
            return Poll::Ready(Ok(self.on));
        }
        if cx.evidence().tick.saturating_sub(self.submitted) >= WALK_OVERHEAD_TICKS {
            return Poll::Ready(Err(ActionError::Failed(
                "herd run control exceeded its dispatch tick budget".into(),
            )));
        }
        Poll::Pending
    }
}

/// A sheep that steps on every tick is walking to a wander destination near
/// its spawn (Npc.ts:705-728). A Prod sent from a stand cardinal to its tile
/// at submit is checked one tick later, after its next step. A diagonal player
/// then gets "I can't reach that!" (Player.ts:423,1290-1296). Wait for it to
/// stop instead. The walk is at most the Chebyshev distance to the spawn plus
/// `wanderrange` steps, at one tile per tick (Npc.ts:420-422).
#[derive(Clone, Copy)]
struct HomeWait {
    until: NonZeroU64,
    bound: u32,
}

impl HomeWait {
    fn new(plan: &Config, npc: WorldTile, now: u64) -> Self {
        let home = (npc.x - plan.anchor.x)
            .abs()
            .max((npc.z - plan.anchor.z).abs())
            .saturating_add(plan.wanderrange.max(0));
        // One more tick observes the stop.
        let bound = u32::try_from(home).unwrap_or(0).saturating_add(1);
        Self {
            until: NonZeroU64::new(now.saturating_add(u64::from(bound)))
                .expect("the bound is at least one tick"),
            bound,
        }
    }

    fn started(&self) -> u64 {
        self.until.get() - u64::from(self.bound)
    }
}

struct Run {
    plan: Arc<Config>,
    goal: Option<StepGoal>,
    started: u64,
    last_tick: u64,
    polled: bool,
    pin: Option<NpcSighting>,
    prods: u32,
    completed_push: bool,
    progress: Option<DistanceProgress>,
    signal_armed: bool,
    pushed: Option<ActionHandle<Push>>,
    walk: Option<ActionHandle<StandWalk>>,
    chat_since: i32,
    policy: Option<RunPolicyLease>,
    run_on: Option<bool>,
    run_toggle: Option<ActionHandle<RunMode>>,
    terminal: Option<Result<(), ActionError>>,
    previous_npc: Option<WorldTile>,
    /// The pinned NPC's network tile changed on this observed tick.
    npc_stepped: bool,
    /// That step moved the NPC away from the goal.
    npc_homeward: bool,
    home_wait: Option<HomeWait>,
    /// The local player's tile at the previous poll.
    player: Option<WorldTile>,
    /// The local player's tile changed since the previous tick.
    player_moved: bool,
    last_prod: Option<u64>,
    recovery: Option<Recovery>,
    timer: TimerPhase,
    still_prods: u32,
}

struct Recovery {
    started: u64,
    last_detail: RetryDetail,
}

enum RetryDetail {
    Walk(ActionError),
    Still {
        accepted: u32,
        npc: WorldTile,
        push: WorldTile,
        refused: bool,
    },
    Occupied(WorldTile),
    Cadence,
    Regression(DistanceWindow),
}

impl std::fmt::Display for RetryDetail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Walk(error) => write!(f, "{error}"),
            Self::Still { accepted, npc, push, refused } => write!(
                f,
                "herd Prod accepted {accepted} consecutive times at npc={},{} push={},{} without a confirmed one-tile Prod{}",
                npc.x, npc.z, push.x, push.z,
                if *refused { "; the last one got \"I can't reach that!\"" } else { "" },
            ),
            Self::Occupied(push) => write!(
                f, "herd push tile {},{} holds an observed NPC or player", push.x, push.z,
            ),
            Self::Cadence => f.write_str("herd could not re-prod within 9 observed ticks"),
            Self::Regression(window) => write!(
                f,
                "herd regressed more than 3 goal tiles over 29 observed ticks: {window}",
            ),
        }
    }
}

struct PushOccupants<'a> {
    snapshot: api::snapshot::SnapshotView<'a>,
    tile: WorldTile,
}

impl PushOccupants<'_> {
    fn occupied(&self) -> bool {
        // The local player must leave the push tile to reach the opposite stand.
        // Count other actors while planning; at Prod time the local player is
        // already on that exact stand, never on this tile.
        let local_index = self
            .snapshot
            .local_player()
            .map(|player| player.value.player.index);
        self.snapshot
            .npcs()
            .is_some_and(|npcs| npcs.value.iter().any(|npc| npc.network == self.tile))
            || self.snapshot.players().is_some_and(|players| {
                players
                    .value
                    .iter()
                    .any(|player| player.network == self.tile && Some(player.index) != local_index)
            })
    }
}

impl std::fmt::Debug for PushOccupants<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut list = f.debug_list();
        if let Some(npcs) = self.snapshot.npcs() {
            for npc in npcs.value.iter().filter(|npc| npc.network == self.tile) {
                list.entry(&("npc", npc.index, npc.r#type));
            }
        }
        if let Some(players) = self.snapshot.players() {
            for player in players
                .value
                .iter()
                .filter(|player| player.network == self.tile)
            {
                list.entry(&("player", player.index));
            }
        }
        if let Some(player) = self.snapshot.local_player() {
            if player.value.player.network == self.tile {
                list.entry(&("local-player", player.value.player.index));
            }
        }
        list.finish()
    }
}

fn push_tile(npc: WorldTile, stand: WorldTile) -> WorldTile {
    WorldTile {
        x: npc.x + (npc.x - stand.x).signum(),
        z: npc.z + (npc.z - stand.z).signum(),
        ..npc
    }
}

fn distance(boxes: &[[i32; 5]], tile: WorldTile) -> Option<i32> {
    boxes
        .iter()
        .filter(|b| b[4] == tile.level)
        .map(|b| {
            (tile.x - tile.x.clamp(b[0], b[2])).abs() + (tile.z - tile.z.clamp(b[1], b[3])).abs()
        })
        .min()
}

/// Recover the existing flood's path length by following its least-rank legal
/// predecessor. This reads posted results; it runs no search and allocates
/// nothing. A predecessor's dequeue rank strictly decreases at every step.
fn walk_length(
    view: &api::query::ReachQueryView,
    from: WorldTile,
    mut at: WorldTile,
) -> Option<u64> {
    let rank = |tile: WorldTile| {
        let x = tile.x - view.base_x;
        let z = tile.z - view.base_z;
        if tile.level != view.level || x < 0 || z < 0 || x >= view.width || z >= view.height {
            return None;
        }
        view.exact_rank
            .get(x as usize * view.height as usize + z as usize)
            .copied()
            .filter(|&rank| rank != u16::MAX)
    };
    if !view.available || rank(from)? != 0 {
        return None;
    }
    let mut steps = 0;
    while at != from {
        let current = rank(at)?;
        let mut best = None;
        for dx in -1..=1 {
            for dz in -1..=1 {
                let previous = WorldTile {
                    x: at.x + dx,
                    z: at.z + dz,
                    ..at
                };
                let Some(previous_rank) = rank(previous).filter(|&rank| rank < current) else {
                    continue;
                };
                if view.can_step(previous, at) && best.is_none_or(|(old, _)| previous_rank < old) {
                    best = Some((previous_rank, previous));
                }
            }
        }
        at = best?.1;
        steps += 1;
    }
    Some(steps)
}

/// Cardinal stands only: a diagonal NPC click first approaches a cardinal
/// side, so it cannot preserve the chosen Prod direction (Player.ts:1150-1170).
fn stand(
    boxes: &[[i32; 5]],
    npc: WorldTile,
    here: WorldTile,
    view: &api::query::ReachQueryView,
    snapshot: Option<api::snapshot::SnapshotView<'_>>,
) -> Option<WorldTile> {
    let before = distance(boxes, npc)?;
    let options = api::query::SceneReachOptions {
        max_steps: Some(u32::MAX),
        adjacent_ok: false,
    };
    let mut best = None;
    for (dx, dz) in [(-1, 0), (0, -1), (0, 1), (1, 0)] {
        let push = WorldTile {
            x: npc.x + dx,
            z: npc.z + dz,
            ..npc
        };
        let at = WorldTile {
            x: npc.x - dx,
            z: npc.z - dz,
            ..npc
        };
        let Some(after) = distance(boxes, push).filter(|after| before == 0 || *after < before)
        else {
            continue;
        };
        if !view.can_step(npc, push)
            || !view.can_step(at, npc)
            || !view.walkable(at)
            || !view.can_reach(at, &options)
            || snapshot.is_some_and(|snapshot| {
                PushOccupants {
                    snapshot,
                    tile: push,
                }
                .occupied()
            })
        {
            continue;
        }
        let approach = (at.x - here.x).abs().max((at.z - here.z).abs());
        let key = if before == 0 {
            // Arrival is already proven. Preserve a live cardinal stand for
            // the final content operation rather than spending a timer slot.
            (approach, after)
        } else {
            (after, approach)
        };
        if best.is_none_or(|(old, _)| key < old) {
            best = Some((key, at));
        }
    }
    best.map(|(_, tile)| tile)
}

impl Run {
    fn finish(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        result: Result<(), ActionError>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        self.walk = None;
        self.pushed = None;
        if self.terminal.is_none() {
            self.terminal = Some(result);
        }
        self.poll_finish(cx)
    }

    fn poll_finish(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        // Finish an in-flight run-off; the step never turns run on.
        if self.run_toggle.is_some() {
            if let Err(error) = std::task::ready!(self.run_off(cx)) {
                self.policy = None;
                return Poll::Ready(Err(error));
            }
        }
        self.policy = None;
        Poll::Ready(
            self.terminal
                .take()
                .expect("finishing result")
                .map(|()| StepOutcome {
                    progress: None,
                    evidence: cx.tick.cx.evidence(),
                    receipt: None,
                }),
        )
    }

    /// Herding walks: one tile per tick keeps the one-step stand timing.
    fn run_off(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<(), ActionError>> {
        if let Some(toggle) = &self.run_toggle {
            self.run_on = Some(std::task::ready!(cx
                .tick
                .actions
                .poll(toggle, &mut cx.tick.cx))?);
            self.run_toggle = None;
        }
        if self.run_on == Some(false) {
            return Poll::Ready(Ok(()));
        }
        self.run_toggle = Some(std::task::ready!(crate::native::defer_budget(
            cx.tick.actions.begin::<RunMode>(false, &mut cx.tick.cx)
        ))?);
        Poll::Pending
    }

    fn observe_motion(&mut self, tile: WorldTile) {
        self.npc_stepped = self.previous_npc.is_some_and(|previous| previous != tile);
        self.npc_homeward = self
            .previous_npc
            .filter(|_| self.npc_stepped)
            .and_then(|previous| distance(&self.plan.boxes, previous))
            .zip(distance(&self.plan.boxes, tile))
            .is_some_and(|(before, current)| current > before);
        self.previous_npc = Some(tile);
    }

    fn observe_player(&mut self, here: Option<WorldTile>, now: u64, previous_poll: Option<u64>) {
        self.player_moved =
            here.is_some_and(|here| moved_since_last_tick(self.player, previous_poll, here, now));
        self.player = here;
    }

    fn cadence_late(&self, now: u64) -> bool {
        self.last_prod
            .is_some_and(|last| now.saturating_sub(last) > MAX_PROD_GAP_TICKS)
    }

    /// The wait owns an escaped timer return. Its Still Prods and the Prod
    /// cadence clock must not start or end the 25-tick approach recovery
    /// while the NPC walks; R2-1's distance windows, `max_ticks` and
    /// `max_prods` stay the terminal bounds.
    fn start_home_wait(&mut self, npc: WorldTile, now: u64) {
        let wait = HomeWait::new(&self.plan, npc, now);
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "herd-home-wait-start tick={now} npc={npc:?} spawn={:?} wanderrange={} bound_ticks={} cleared_recovery={}",
            self.plan.anchor,
            self.plan.wanderrange,
            wait.bound,
            self.recovery.is_some(),
        );
        self.home_wait = Some(wait);
        self.recovery = None;
        self.still_prods = 0;
        self.last_prod = None;
    }

    /// Keep a walking NPC inside the client's NPC view without operating on
    /// it. In gh12 a sheep that walked home from 326 left the view and ended
    /// the pass as a lost pin.
    fn follow(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        here: WorldTile,
        npc: WorldTile,
        now: u64,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        if let Some(walk) = &self.walk {
            match cx.tick.actions.poll(walk, &mut cx.tick.cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(result) => {
                    if let Err(error) = result {
                        api::host_log!(
                            api::hostlog::Category::NavTrace,
                            api::hostlog::Level::Debug,
                            "herd-follow-walk-end tick={now} error={error}",
                        );
                    }
                    self.walk = None;
                }
            }
        }
        let gap = (npc.x - here.x).abs().max((npc.z - here.z).abs());
        if npc.level != here.level || gap <= FOLLOW_TILES {
            return Poll::Pending;
        }
        let Some(view) = crate::reach_rules::flood::live(
            cx.tick.cx.snapshot().reach().map(|r| r.value),
            Some(here),
        ) else {
            return Poll::Pending;
        };
        // The tile beside the NPC on the player's side; the NPC walks away
        // from it, so the click can arrive exactly.
        let target = WorldTile {
            x: npc.x - (npc.x - here.x).signum(),
            z: npc.z - (npc.z - here.z).signum(),
            ..npc
        };
        let Some(steps) = walk_length(view, here, target) else {
            return Poll::Pending;
        };
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "herd-follow tick={now} npc={npc:?} player={here:?} gap_tiles={gap} target={target:?} steps={steps}",
        );
        self.walk = Some(std::task::ready!(crate::native::defer_budget(
            cx.tick.actions.begin::<StandWalk>(
                StandArgs {
                    from: here,
                    target,
                    steps,
                },
                &mut cx.tick.cx,
            )
        ))?);
        Poll::Pending
    }

    fn recover(&mut self, now: u64, detail: RetryDetail) {
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "herd-retry tick={now} spent={} budget_ticks={RECOVERY_TICKS} attempts={} detail={detail}",
            self.recovery.as_ref().map_or(0, |recovery| now.saturating_sub(recovery.started)),
            self.prods,
        );
        if let Some(recovery) = &mut self.recovery {
            recovery.last_detail = detail;
        } else {
            self.recovery = Some(Recovery {
                started: now,
                last_detail: detail,
            });
        }
    }

    fn retry_error(&mut self) -> ActionError {
        match self.recovery.take().expect("retry detail").last_detail {
            RetryDetail::Walk(error) => error,
            detail => ActionError::Failed(detail.to_string().into()),
        }
    }

    fn end_attempt(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        reason: &'static str,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        if self.recovery.is_some() {
            let error = self.retry_error();
            return self.finish(cx, Err(error));
        }
        // A bounded pass is one progress window. NPC motion alone, including
        // a walk home, is not progress and must not reset the runner watchdog.
        if self.completed_push
            && self.pushed.is_none()
            && self
                .progress
                .as_ref()
                .is_some_and(DistanceProgress::improved)
        {
            self.finish(cx, Ok(()))
        } else {
            self.finish(cx, Err(ActionError::Failed(reason.into())))
        }
    }

    fn at_goal(&self, cx: &StepContext<'_, '_>) -> bool {
        cx.tick.cx.snapshot().npcs().is_some_and(|npcs| {
            npcs.value.iter().any(|npc| {
                npc.r#type == Some(self.plan.id as usize)
                    && self.pin.is_none_or(|pin| pin.admits(npc))
                    && self
                        .plan
                        .boxes
                        .iter()
                        .any(|b| super::super::path::box_contains(*b, npc.network))
            })
        })
    }

    fn signal(&mut self, cx: &StepContext<'_, '_>) -> bool {
        let Some(goal) = self.goal.as_ref() else {
            return false;
        };
        let settled = goal.settle.evaluate(&PredicateContext {
            cx: &cx.tick.cx,
            pairs: cx.tick.pairs,
            quests: cx.quests,
            progress: cx.progress,
            required_after: cx.required_after,
            chat_since: self.chat_since,
            outcome: None,
        }) == Truth::True;
        // An unconditional settle (All([])) cannot replace the NPC's area
        // goal. Only a newly observed content signal can end the native run.
        if !settled {
            self.signal_armed = true;
        }
        settled && self.signal_armed
    }
}

impl StepRun for Run {
    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        let now = cx.tick.cx.evidence().tick;
        if self.polled && self.last_tick == now {
            return Poll::Pending;
        }
        let previous_poll = self.polled.then_some(self.last_tick);
        self.last_tick = now;
        self.polled = true;
        if self.terminal.is_some() {
            return self.poll_finish(cx);
        }
        let signalled = self.signal(cx);
        if signalled || (self.at_goal(cx) && !self.signal_armed) {
            return self.finish(cx, Ok(()));
        }
        if now.saturating_sub(self.started) >= u64::from(self.plan.max_ticks) {
            return self.end_attempt(cx, "herd exceeded its observed tick budget");
        }
        let snapshot = cx.tick.cx.snapshot();
        let here = snapshot.local_player().map(|p| p.value.player.network);
        self.observe_player(here, now, previous_poll);
        let Some(here) = here else {
            return Poll::Pending;
        };
        let Some(npcs) = snapshot.npcs() else {
            return Poll::Pending;
        };
        let selected = match self.pin {
            Some(pin) => npcs
                .value
                .iter()
                .find(|npc| npc.index == pin.index() && pin.admits(npc)),
            None => reach::choose_npc(
                &cx.tick.cx,
                self.plan.id,
                Some(&self.plan.op),
                reach::Area::new(Some(self.plan.anchor), self.plan.radius),
                &reach::Avoid::default(),
            )
            .any(),
        };
        let Some(npc) = selected else {
            if let Some(submitted) = self
                .pushed
                .as_ref()
                .and_then(|push| push.inspect(|push| push.goal_signal.then_some(push.submitted)))
                .flatten()
            {
                // The gate script teleports, deletes and replaces the sheep
                // before its delayed message (diseased_sheep.rs2:90-100).
                if now.saturating_sub(submitted) < GOAL_SIGNAL_TICKS {
                    return Poll::Pending;
                }
                return self.finish(
                    cx,
                    Err(ActionError::Failed(
                        "herd goal Prod lost its NPC without the delayed content signal".into(),
                    )),
                );
            }
            if self.pin.is_some() {
                return self.finish(
                    cx,
                    Err(ActionError::Failed(
                        "herd pinned NPC was lost or changed".into(),
                    )),
                );
            }
            return Poll::Pending;
        };
        let tile = npc.network;
        let pin = if let Some(mut pin) = self.pin {
            pin.follow(npc);
            pin
        } else {
            let Some(pin) = NpcSighting::of(npc) else {
                return Poll::Pending;
            };
            pin
        };
        self.pin = Some(pin);
        self.observe_motion(tile);
        self.timer.observe(npc.overhead_text.as_deref(), now);
        if let Some(distance) = distance(&self.plan.boxes, tile) {
            if let Some((window, previous)) = self
                .progress
                .get_or_insert_with(|| DistanceProgress::new(distance, now))
                .observe(distance, now)
            {
                let detail = RetryDetail::Regression(window);
                if let Some(previous) = previous {
                    return self.finish(
                        cx,
                        Err(ActionError::Failed(
                            format!("{detail}; previous losing window: {previous}").into(),
                        )),
                    );
                }
                // This recovery lasts through the next complete distance window,
                // not the separate 25-tick approach-failure budget. This rule
                // also decides an escaped timer return: the home wait below
                // suspends the 25-tick bound until the NPC stops.
                api::host_log!(
                    api::hostlog::Category::NavTrace,
                    api::hostlog::Level::Debug,
                    "herd-regression-recovery tick={now} detail={detail}",
                );
            }
        }
        if self
            .recovery
            .as_ref()
            .is_some_and(|recovery| now.saturating_sub(recovery.started) >= RECOVERY_TICKS)
        {
            let error = self.retry_error();
            return self.finish(cx, Err(error));
        }
        if self.run_on.is_none() || self.run_toggle.is_some() {
            if let Err(error) = std::task::ready!(self.run_off(cx)) {
                return self.finish(cx, Err(error));
            }
        }
        if self.cadence_late(now) && self.recovery.is_none() {
            self.recover(now, RetryDetail::Cadence);
        }
        if let Some(push) = &self.pushed {
            match cx.tick.actions.poll(push, &mut cx.tick.cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(error)) => return self.finish(cx, Err(error)),
                Poll::Ready(Ok(PushOutcome::Moved)) => {
                    self.pushed = None;
                    self.completed_push = true;
                    self.recovery = None;
                    self.still_prods = 0;
                }
                Poll::Ready(Ok(PushOutcome::Still { push_tile, refused })) => {
                    self.pushed = None;
                    self.still_prods += 1;
                    self.recover(
                        now,
                        RetryDetail::Still {
                            accepted: self.still_prods,
                            npc: tile,
                            push: push_tile,
                            refused,
                        },
                    );
                    if self.still_prods >= MAX_STILL_PRODS {
                        let error = self.retry_error();
                        return self.finish(cx, Err(error));
                    }
                }
            }
        }
        if self.prods >= self.plan.max_prods {
            if self.recovery.is_some() {
                let error = self.retry_error();
                return self.finish(cx, Err(error));
            }
            return self.end_attempt(cx, "herd exceeded its push budget");
        }
        if let Some(wait) = self.home_wait {
            if self.npc_stepped && now < wait.until.get() {
                return self.follow(cx, here, tile, now);
            }
            api::host_log!(
                api::hostlog::Category::NavTrace,
                api::hostlog::Level::Debug,
                "herd-home-wait-end tick={now} waited_ticks={} bound_ticks={} stopped={} npc={tile:?} player={here:?}",
                now - wait.started(),
                wait.bound,
                !self.npc_stepped,
            );
            self.home_wait = None;
            if self.npc_stepped {
                // The walk outlasted the bound from its first tile. Bound the
                // rest of it from the tile it reached; R2-1 and max_ticks end
                // the pass if the NPC keeps walking.
                self.start_home_wait(tile, now);
                return self.follow(cx, here, tile, now);
            }
            // Approach afresh from the observed tiles.
            self.walk = None;
        } else if self.npc_homeward {
            self.walk = None;
            self.start_home_wait(tile, now);
            return self.follow(cx, here, tile, now);
        }
        let Some(view) =
            crate::reach_rules::flood::live(snapshot.reach().map(|r| r.value), Some(here))
        else {
            return Poll::Pending;
        };
        let destination = stand(&self.plan.boxes, tile, here, view, Some(snapshot));
        let Some(current_stand) = destination else {
            self.walk = None;
            if let Some(at) = stand(&self.plan.boxes, tile, here, view, None) {
                let push = push_tile(tile, at);
                api::host_log!(
                    api::hostlog::Category::NavTrace,
                    api::hostlog::Level::Debug,
                    "herd-push-occupied tick={now} npc={tile:?} push={push:?} occupants={:?}",
                    PushOccupants {
                        snapshot,
                        tile: push
                    },
                );
                self.recover(now, RetryDetail::Occupied(push));
            }
            return Poll::Pending;
        };
        let goal_signal = self.signal_armed && distance(&self.plan.boxes, tile) == Some(0);
        // A live cardinal stand wins over a stale approach. Prod now.
        if here == current_stand {
            if let Some(walk) = &self.walk {
                if walk.inspect(|walk| walk.target == here) == Some(true) {
                    if let Poll::Ready(Err(error)) = cx.tick.actions.poll(walk, &mut cx.tick.cx) {
                        self.walk = None;
                        self.prods += 1;
                        self.recover(now, RetryDetail::Walk(error));
                        return Poll::Pending;
                    }
                }
            }
            self.walk = None;
        } else {
            if let Some(walk) = &self.walk {
                match cx.tick.actions.poll(walk, &mut cx.tick.cx) {
                    Poll::Pending => return Poll::Pending,
                    Poll::Ready(Err(error)) => {
                        self.walk = None;
                        self.prods += 1;
                        self.recover(now, RetryDetail::Walk(error));
                        return Poll::Pending;
                    }
                    Poll::Ready(Ok(())) => self.walk = None,
                }
            }
            let Some(steps) = walk_length(view, here, current_stand) else {
                return Poll::Pending;
            };
            // Do not defer the gate Prod to a new timer cycle.
            if steps == 1 && !goal_signal && self.timer.pace_stand(now) {
                api::host_log!(
                    api::hostlog::Category::NavTrace,
                    api::hostlog::Level::Debug,
                    "herd-stand-phase-wait tick={now} next_timer_tick={:?}",
                    self.timer.next_timer(now),
                );
                return Poll::Pending;
            }
            self.walk = Some(std::task::ready!(crate::native::defer_budget(
                cx.tick.actions.begin::<StandWalk>(
                    StandArgs {
                        from: here,
                        target: current_stand,
                        steps,
                    },
                    &mut cx.tick.cx,
                )
            ))?);
            return Poll::Pending;
        }
        let moved_on_submit = self.player_moved;
        if !goal_signal && self.timer.wait_for_prod(now, moved_on_submit) {
            api::host_log!(
                api::hostlog::Category::NavTrace,
                api::hostlog::Level::Debug,
                "herd-prod-phase-wait tick={now} moved_on_submit={moved_on_submit} next_timer_tick={:?}",
                self.timer.next_timer(now),
            );
            return Poll::Pending;
        }
        self.pushed = Some(std::task::ready!(crate::native::defer_budget(
            cx.tick.actions.begin::<Push>(
                PushArgs {
                    plan: Arc::clone(&self.plan),
                    pin,
                    from: tile,
                    push_tile: push_tile(tile, here),
                    goal_signal,
                    moved_on_submit,
                },
                &mut cx.tick.cx,
            )
        ))?);
        self.timer.prod_script = NonZeroU64::new(now + prod_script_lag(moved_on_submit));
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "herd-prod-gap tick={now} ticks={:?}",
            self.last_prod.map(|last| now.saturating_sub(last)),
        );
        self.prods += 1;
        self.last_prod = Some(now);
        Poll::Pending
    }

    fn cancel(&mut self, _actions: &mut NativeActions) {
        self.walk = None;
        self.pushed = None;
        self.run_toggle = None;
        self.policy = None;
    }

    fn waiting_for(&self) -> Option<(&'static str, &Arc<str>)> {
        Some(("Herding NPC", &self.plan.name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn herding_state_is_bounded() {
        let bytes = std::mem::size_of::<Run>();
        assert!(bytes <= 512, "herding run retains {bytes} bytes");
    }

    #[test]
    fn herding_walk_length_recovers_a_detour_without_allocating() {
        let from = WorldTile {
            x: 0,
            z: 1,
            level: 0,
        };
        let target = WorldTile {
            x: 4,
            z: 1,
            level: 0,
        };
        let mut scene = api::snapshot::SceneView {
            available: true,
            base_x: 0,
            base_z: 0,
            level: 0,
            width: 5,
            height: 5,
            collision_flags: vec![0; 25],
        };
        for z in 0..4 {
            scene.collision_flags[2 * 5 + z] = client::dash3d::CollisionFlag::SQ_BLOCKED;
        }
        let flood = api::query::SceneQuery::new(&scene, Some(from)).flood_reach();
        let view = api::query::pack_reach_query(&scene, flood.as_ref());
        assert_eq!(walk_length(&view, from, target), Some(8));
        let allocations = allocation_counter::measure(|| {
            for _ in 0..128 {
                assert_eq!(
                    std::hint::black_box(walk_length(&view, from, target)),
                    Some(8)
                );
            }
        });
        assert_eq!(allocations.count_total, 0, "{allocations:?}");
        assert_eq!(
            walk_length(&view, target, from),
            None,
            "reject a stale flood"
        );
    }

    #[test]
    fn herding_progress_counts_net_distance_over_the_bounded_pass() {
        let mut progress = DistanceProgress::new(10, 1);
        assert!(progress.observe(9, 2).is_none());
        assert!(progress.observe(12, 20).is_none());
        assert!(!progress.improved(), "a prior push cannot hide lost ground");
        assert!(progress.observe(8, 30).is_none());
        assert!(progress.improved());
        assert_eq!(progress.window_started, 30);
        assert_eq!(progress.window_distance, 8);
    }

    #[test]
    fn herding_regression_window_has_a_three_tile_margin() {
        let mut allowed = DistanceProgress::new(10, 1);
        assert!(allowed.observe(13, 30).is_none());
        let mut regressed = DistanceProgress::new(10, 1);
        assert!(
            regressed.observe(14, 29).is_none(),
            "the full window is not due"
        );
        let (window, previous) = regressed.observe(14, 30).unwrap();
        assert!(previous.is_none(), "the first loss must recover");
        assert_eq!((window.from, window.to), (10, 14));
        let (window, previous) = regressed.observe(18, 59).unwrap();
        assert_eq!((window.from, window.to), (14, 18));
        let previous = previous.expect("the second consecutive loss exhausts recovery");
        assert_eq!((previous.from, previous.to), (10, 14));
    }

    #[test]
    fn herding_nonlosing_window_resets_regression_recovery() {
        for middle_distance in [10, 14, 17] {
            let mut progress = DistanceProgress::new(10, 1);
            assert!(matches!(progress.observe(14, 30), Some((_, None))));
            assert!(progress.observe(middle_distance, 59).is_none());
            assert!(matches!(
                progress.observe(middle_distance + 4, 88),
                Some((_, None))
            ));
        }
    }

    #[test]
    fn herding_gh10_nine_tile_return_keeps_a_working_recovery() {
        let mut progress = DistanceProgress::new(6, 256);
        // gh10-signal: timer at259, nine homeward tiles by270, then the
        // maximum content gain of one tile per four ticks at273,277,281,285.
        for tick in 257..=285 {
            let distance = if tick < 259 {
                6
            } else if tick <= 260 {
                5
            } else if tick <= 270 {
                5 + (tick - 261).min(9) as i32
            } else {
                14 - ((tick - 269) / PROD_MOTION_TICKS) as i32
            };
            let outcome = progress.observe(distance, tick);
            if tick == 285 {
                let (window, previous) = outcome.expect("the first loss starts recovery");
                assert!(previous.is_none());
                assert_eq!((window.from, window.to), (6, 10));
            } else {
                assert!(outcome.is_none());
            }
        }
        // Keep the new baseline while the same four-tick pushes regain ground.
        for tick in 286..=314 {
            assert!(progress
                .observe(14 - ((tick - 269) / PROD_MOTION_TICKS) as i32, tick)
                .is_none());
        }
        assert!(progress.losing_from.is_none());
        assert_eq!(progress.window_distance, 3);
    }

    #[test]
    fn herding_prod_script_lag_follows_the_players_last_move() {
        let at = |x| WorldTile { x, z: 0, level: 0 };
        // p_arrivedelay delays the script one tick only after a step on the
        // submit tick. gh11 motion: arrival submit + 3 (40/40), still + 2 (4/4).
        assert_eq!(prod_script_lag(false), 1);
        assert_eq!(prod_script_lag(true), 2);
        assert_eq!(prod_script_lag(false) + 1, 2);
        assert_eq!(prod_script_lag(true) + 1, 3);
        assert!(
            !moved_since_last_tick(None, Some(4), at(0), 5),
            "unknown counts as still"
        );
        assert!(!moved_since_last_tick(Some(at(0)), Some(4), at(0), 5));
        assert!(moved_since_last_tick(Some(at(0)), Some(4), at(1), 5));
        assert!(
            !moved_since_last_tick(Some(at(0)), Some(3), at(1), 5),
            "an unobserved tick may hold the step"
        );
        assert!(!moved_since_last_tick(Some(at(0)), None, at(1), 5));
    }

    #[test]
    fn herding_timer_lock_runs_still_and_arrival_prods_on_the_timer_tick() {
        let mut timer = TimerPhase::default();
        timer.observe(None, 0);
        assert!(!timer.wait_for_prod(20, false));
        assert!(!timer.pace_stand(20));
        timer.observe(Some("Baa"), 10);
        for tick in 11..=16 {
            timer.observe(Some("Baa"), tick);
        }
        assert!(timer.observed);
        assert_eq!(timer.baa_tick, 10);
        for cycle in 0..3 {
            let base = 10 + cycle * RECOVERY_TICKS;
            let timer_tick = base + RECOVERY_TICKS;
            for phase in 0..RECOVERY_TICKS {
                let now = base + phase;
                assert_eq!(timer.next_timer(now), Some(timer_tick));
                // A still player waits at T-4..T-2 and sends at T-1.
                assert_eq!(timer.wait_for_prod(now, false), (21..=23).contains(&phase));
                // An arriving player waits at T-5..T-3 and sends at T-2.
                assert_eq!(timer.wait_for_prod(now, true), (20..=22).contains(&phase));
                for moved in [false, true] {
                    let script = now + prod_script_lag(moved);
                    if !timer.wait_for_prod(now, moved) {
                        assert!(
                            !(timer_tick - MAX_PHASE_SHIFT_TICKS..timer_tick).contains(&script),
                            "a sent Prod never runs just before the timer: {now} {moved}"
                        );
                    }
                }
            }
            assert_eq!(timer_tick - 1 + prod_script_lag(false), timer_tick);
            assert_eq!(timer_tick - 2 + prod_script_lag(true), timer_tick);
        }
        timer.observe(Some("BAAAAA!"), 20);
        timer.observe(Some("Baa"), 35);
        assert_eq!(timer.baa_tick, 35);
    }

    #[test]
    fn herding_paces_a_one_step_click_to_send_the_prod_on_its_arrival_tick() {
        let mut timer = TimerPhase::default();
        timer.observe(Some("Baa"), 10);
        let timer_tick = 35;
        for now in 11..timer_tick {
            assert_eq!(timer.pace_stand(now), (29..=31).contains(&now), "{now}");
        }
        // A push confirmed at 29 needs one step. Hold the click to T-3.
        let mut now = 29;
        while timer.pace_stand(now) {
            now += 1;
        }
        assert_eq!(now, timer_tick - 3);
        let arrival = now + STAND_STEP_TICKS;
        assert_eq!(arrival, timer_tick - 2);
        assert!(!timer.wait_for_prod(arrival, true));
        assert_eq!(arrival + prod_script_lag(true), timer_tick);
        // A click that would arrive after T-2 is not held: a late script
        // still runs after the timer.
        assert!(!timer.pace_stand(timer_tick - 2));
        assert!(!timer.pace_stand(timer_tick));
    }

    #[test]
    fn herding_timer_tick_logs_a_hit_only_when_prod_speech_replaces_baa() {
        // gh11 onsets 283 and 383: 308 showed BAAAAA! (hit); request 270 ran
        // at 407 and 408 showed Baa (miss).
        let mut timer = TimerPhase::default();
        timer.observe(Some("Baa"), 283);
        timer.observe(None, 290);
        assert_eq!(timer.timer_tick(Some("Baa"), 283), None);
        assert_eq!(timer.timer_tick(Some("BAAAAA!"), 307), None);
        timer.prod_script = NonZeroU64::new(308);
        assert_eq!(timer.timer_tick(Some("BAAAAA!"), 308).unwrap().0, "hit");
        timer.prod_script = NonZeroU64::new(407);
        assert_eq!(
            timer.timer_tick(Some("Baa"), 408),
            Some(("miss", "the last Prod ran before this timer tick"))
        );
        timer.prod_script = NonZeroU64::new(408);
        assert_eq!(
            timer.timer_tick(Some("Baa"), 408).unwrap().1,
            "the Prod due on this tick did not run after the timer"
        );
        timer.prod_script = NonZeroU64::new(409);
        assert_eq!(
            timer.timer_tick(Some("Baa"), 408).unwrap().1,
            "the last Prod is due after this timer tick"
        );
        assert_eq!(timer.timer_tick(None, 408).unwrap().0, "unseen");
    }

    #[test]
    fn herding_progress_and_timer_polls_allocate_nothing() {
        let mut progress = DistanceProgress::new(10, 0);
        let mut timer = TimerPhase::default();
        let allocations = allocation_counter::measure(|| {
            for tick in 1..=1000_u64 {
                let baa = tick.is_multiple_of(RECOVERY_TICKS).then_some("Baa");
                timer.observe(baa, tick);
                std::hint::black_box(timer.wait_for_prod(tick, tick.is_multiple_of(2)));
                std::hint::black_box(timer.pace_stand(tick));
                assert!(progress.observe(10, tick).is_none());
            }
        });
        assert_eq!(allocations.count_total, 0, "{allocations:?}");
    }

    #[test]
    fn herding_home_wait_is_bounded_by_the_walk_to_spawn() {
        let tile = |x, z| WorldTile { x, z, level: 0 };
        let plan = Config {
            id: 0,
            name: Arc::from("Diseased sheep"),
            op: Arc::from("Prod"),
            boxes: Arc::from([[2592, 3360, 2594, 3363, 0]]),
            anchor: tile(2611, 3390),
            wanderrange: 3,
            radius: 48,
            max_ticks: 1728,
            max_prods: 144,
        };
        // gh11: the sheep escaped at 408 from 2596,3366. Its walk to a wander
        // destination is at most 24 + 3 steps; one more tick sees the stop.
        let wait = HomeWait::new(&plan, tile(2596, 3366), 408);
        assert_eq!((wait.started(), wait.until.get()), (408, 436));
        let near = HomeWait::new(&plan, tile(2611, 3390), 10);
        assert_eq!(
            near.until.get(),
            14,
            "a sheep on its spawn walks at most 3 tiles"
        );
    }
}
