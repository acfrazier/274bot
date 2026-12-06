//! Rust-owned `Reach.npcDialog` sequencing, the `reach-npc-dialog`
//! [`crate::machine`] family.
//!
//! JavaScript passes name/stand/`openMs` and the `log` / `sustain` hooks and
//! awaits the status. The close-in and stand walks are the frozen
//! `walkResilient` ladder (`Reach.ts:61–68, 283–287`: radius 3 / 1,
//! `attempts: 4`, 90 s), whose `unreachable` ending (a dead verify probe)
//! is the reach's `unreachable`; any other walk ending keeps the frozen
//! `retry` (close-in) or goes on to the talk (stand). The talk is frozen
//! `reachThroughDoors` (`Reach.ts:156–211, 288–300`: up to eight rounds,
//! retry after a timeout, the scene probe and door clearing, a dialogue the
//! click produced), [`crate::compat::reach_entity::NpcReach`]. Game actions reuse the
//! existing FlatBuffer walk, loc and npc verbs.

use crate::compat::reach_entity::{world_tile, NpcReach, NpcReachOpts, TalkExpect};
use crate::machine::{Begin, Call, Cx, Family, Reply, Step};
use crate::scene::observed::{self, EntityRow, Ops, Scene, Text};
use crate::scene::walk_wait;
use crate::wire::Snapshot;
use api::snapshot::WorldTile;
use script::interact::InteractReq;
use script::reach_rules::Target;
use script::travel::walk::Resilient;
use serde::Deserialize;
use serde_json::{json, Value};
use std::cell::Cell;
use std::collections::VecDeque;

/// Frozen close-in / stand walk bound.
pub const WALK_BOUND_MS: u64 = 90_000;
/// Frozen `openMs` default.
pub const OPEN_MS: u64 = 15_000;
/// Frozen close-in and stand `walkResilient` `attempts` (`Reach.ts:62, 283`).
const WALK_ATTEMPTS: u32 = 4;
const CLOSE_IN_RADIUS: i32 = 3;
const STAND_RADIUS: i32 = 1;
const LOG: usize = 0;
const SUSTAIN: usize = 1;

#[derive(Deserialize)]
pub(crate) struct SceneTargetArgs {
    max_ticks: f64,
}

pub(crate) struct SceneTarget {
    waits_left: u64,
    last_query: Option<u64>,
}

impl Family for SceneTarget {
    const NAME: &'static str = "find-scene-target";
    const CALLBACKS: &'static [&'static str] = &["read"];
    const KICK_ON_START: bool = true;
    type Args = SceneTargetArgs;
    type Output = Value;

    fn begin(args: SceneTargetArgs, _: &mut Cx<'_>) -> Begin<Self> {
        Begin::Run(Self {
            waits_left: args.max_ticks.ceil() as u64,
            last_query: None,
        })
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        let tick = observed::with(|scene| scene.tick()).unwrap_or_default();
        if self.last_query.is_some_and(|last| tick <= last) {
            return Step::Wait;
        }
        // Reach.ts:15–21 re-queries once per posted game tick while the
        // scene is rebuilding after a teleport or plane change.
        let Ok(present) = cx.ask(0, &[]) else {
            return Step::Wait;
        };
        if present == Value::Bool(true) || self.waits_left == 0 {
            return Step::Done(Value::Null);
        }
        self.last_query = Some(tick);
        self.waits_left -= 1;
        Step::Wait
    }
}

thread_local! {
    /// Posts that carried the `hold || ours` cooperative interrupt.
    static PENDING_POSTS: Cell<u64> = const { Cell::new(0) };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Tile {
    x: i32,
    z: i32,
    level: i32,
}

impl Tile {
    fn world(self) -> WorldTile {
        world_tile(self.x, self.z, self.level)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Npc {
    name: Text,
    actions: Ops,
    index: i32,
    tile: Tile,
    distance: i32,
    size: i32,
}

/// The posted facts this module decides from, read from the isolate scene.
#[derive(Clone)]
struct Observation {
    ingame: bool,
    here: Option<Tile>,
    hold: bool,
    ours: bool,
    chat_modal_id: i32,
    npcs: Vec<Npc>,
}

impl Observation {
    /// A logout forgets the session: only pages posted since login count.
    fn from_scene(scene: &Scene) -> Self {
        let session = scene.since_login();
        let here = session.here();
        Self {
            ingame: session.ingame().unwrap_or(false),
            here: here.map(|tile| Tile {
                x: tile.x,
                z: tile.z,
                level: tile.level,
            }),
            hold: session.hold().unwrap_or(false),
            ours: session.ours().unwrap_or(false),
            chat_modal_id: session.chat_modal_id().unwrap_or(-1),
            npcs: session
                .npcs()
                .map(|rows| nearby_npcs(rows, here))
                .unwrap_or_default(),
        }
    }

    /// The posted `hold || ours` cooperative interrupt.
    fn pending_in(scene: &Scene) -> bool {
        let session = scene.since_login();
        session.hold().unwrap_or(false) || session.ours().unwrap_or(false)
    }

    fn pending(&self) -> bool {
        self.hold || self.ours
    }

    fn is_open(&self) -> bool {
        self.chat_modal_id != -1
    }
}

fn nearby_npcs(rows: &[EntityRow], here: Option<observed::Tile>) -> Vec<Npc> {
    rows.iter().filter_map(|npc| npc_entry(npc, here)).collect()
}

fn npc_entry(npc: &EntityRow, here: Option<observed::Tile>) -> Option<Npc> {
    let here = here?;
    let tile = npc.network_tile()?;
    let distance = crate::compat::reach_entity::npc_network_distance(
        world_tile(here.x, here.z, here.level),
        world_tile(tile.x, tile.z, tile.level),
        npc.size,
    )?;
    Some(Npc {
        name: npc.name.clone().unwrap_or_default(),
        actions: npc.actions.clone(),
        index: npc.index,
        tile: Tile {
            x: tile.x,
            z: tile.z,
            level: tile.level,
        },
        distance,
        size: npc.size,
    })
}

fn open_ms_of(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| float_ms(value))
}

fn float_ms(value: &Value) -> Option<u64> {
    value.as_f64().filter(|n| *n >= 0.0).map(|n| n as u64)
}

enum Phase {
    /// Frozen `closeIn` (`Reach.ts:61–68`).
    CloseIn(Resilient),
    /// Frozen stand walk before the talk (`Reach.ts:283–287`).
    WalkStand(Resilient),
    /// Frozen `reachThroughDoors` over the talk op (`Reach.ts:288–300`).
    Talk(NpcReach),
}

/// After the isolate applied `snap` to the scene: count a post that carries
/// the cooperative interrupt, so a live reach or dialogue sees one posted
/// between its steps.
pub fn on_snapshot(snap: &Snapshot<'_>) {
    walk_wait::on_snapshot(snap);
    if observed::with(Observation::pending_in) {
        PENDING_POSTS.with(|posts| posts.set(posts.get() + 1));
    }
}

/// How many posts so far carried the cooperative interrupt.
pub(crate) fn pending_posts() -> u64 {
    PENDING_POSTS.with(Cell::get)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NpcDialogArgs {
    #[serde(default)]
    name: String,
    #[serde(default)]
    near: NearArg,
    /// A negative, fractional or absent value keeps the frozen 15 s.
    #[serde(default)]
    open_ms: Value,
}

#[derive(Default, Deserialize)]
struct NearArg {
    #[serde(default)]
    x: Value,
    #[serde(default)]
    z: Value,
    #[serde(default)]
    level: Value,
}

/// One frozen `Reach.npcDialog`.
pub(crate) struct NpcDialog {
    phase: Phase,
    npc_name: String,
    near: Tile,
    open_ms: u64,
    /// [`pending_posts`] when the reach began.
    pending_mark: u64,
    logs: VecDeque<String>,
    result: Option<&'static str>,
    /// This tick's advance already ended waiting (a log was written after).
    waiting: bool,
    /// `Sustain.run()` already ran for this ladder pass.
    pumped: bool,
}

impl Family for NpcDialog {
    const NAME: &'static str = "reach-npc-dialog";
    /// A new reach replaces the one in flight.
    const EXCLUSIVE: bool = true;
    const CALLBACKS: &'static [&'static str] = &["log", "sustain"];
    /// Frozen `log(...)` is not awaited; the ladder's `await Sustain.run()`
    /// (`Traversal.ts:130`) is.
    const SYNC_HOOKS: &'static [usize] = &[LOG];
    type Args = NpcDialogArgs;
    /// `done`, `retry` or `unreachable`.
    type Output = &'static str;

    fn begin(args: NpcDialogArgs, cx: &mut Cx<'_>) -> Begin<Self> {
        let obs = observed::with(Observation::from_scene);
        if !obs.ingame || obs.pending() {
            return Begin::Done("retry");
        }
        let open_ms = open_ms_of(&args.open_ms).unwrap_or(OPEN_MS);
        let mut reach = Self {
            // Replaced by `start` before the row runs.
            phase: Phase::Talk(NpcReach::new("", talk_opts(open_ms))),
            npc_name: args.name.trim().to_string(),
            near: Tile {
                x: json_i32(&args.near.x),
                z: json_i32(&args.near.z),
                level: json_i32(&args.near.level),
            },
            open_ms,
            pending_mark: pending_posts(),
            logs: VecDeque::new(),
            result: None,
            waiting: false,
            pumped: false,
        };
        match reach.start(&obs, cx) {
            // A start that settles at once has written no ladder log.
            Some(status) => Begin::Done(status),
            None => Begin::Run(reach),
        }
    }

    /// A superseded reach stops the walk it armed.
    fn release(&self) -> Option<InteractReq> {
        match &self.phase {
            Phase::CloseIn(walk) | Phase::WalkStand(walk) => walk.release(),
            Phase::Talk(reach) => reach.release(),
        }
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<&'static str> {
        if let Some(Reply::Threw(thrown)) = cx.reply() {
            return Step::Fail(thrown);
        }
        loop {
            if let Some(stop) = self.turn(cx) {
                return stop;
            }
        }
    }
}

impl NpcDialog {
    /// One pass of the reach loop; `Some` returns that step to the caller.
    fn turn(&mut self, cx: &mut Cx<'_>) -> Option<Step<&'static str>> {
        if let Some(line) = self.logs.pop_front() {
            return cx.has(LOG).then(|| {
                Step::Call(Call {
                    hook: LOG,
                    args: vec![json!(line)],
                })
            });
        }
        if let Some(status) = self.result {
            return Some(Step::Done(status));
        }
        if std::mem::take(&mut self.waiting) {
            self.pumped = false;
            return Some(Step::Wait);
        }
        let obs = observed::with(Observation::from_scene);
        if self.abandoned(&obs) {
            // Stop the walk this reach armed: the host follow is only
            // frozen by a hold and would resume after it.
            if let Some(op) = self.release() {
                cx.emit(op);
            }
            return Some(Step::Done("retry"));
        }
        if self.wants_sustain(cx) {
            self.pumped = true;
            return Some(Step::Call(Call {
                hook: SUSTAIN,
                args: Vec::new(),
            }));
        }
        let out = match self.phase {
            Phase::CloseIn(_) | Phase::WalkStand(_) => self.ladder_step(cx),
            Phase::Talk(_) => self.talk_step(cx),
        };
        self.settle(out)
    }

    /// Records a finished phase's status, or waits for the next row.
    fn settle(&mut self, out: Option<&'static str>) -> Option<Step<&'static str>> {
        match out {
            Some(status) => {
                self.result = Some(status);
                None
            }
            None if self.logs.is_empty() => {
                self.pumped = false;
                Some(Step::Wait)
            }
            None => {
                self.waiting = true;
                None
            }
        }
    }

    fn abandoned(&self, obs: &Observation) -> bool {
        !obs.ingame || pending_posts() != self.pending_mark || obs.pending()
    }

    fn wants_sustain(&self, cx: &Cx<'_>) -> bool {
        let walking = matches!(self.phase, Phase::CloseIn(_) | Phase::WalkStand(_));
        walking && !self.pumped && cx.has(SUSTAIN)
    }
}

/// `reachThroughDoors` as `Reach.npcDialog` calls it (`Reach.ts:288–300`):
/// retry after a timeout, probe the scene for an unreachable NPC, always
/// click. A dialogue counts only when the click produced it.
fn talk_opts(open_ms: u64) -> NpcReachOpts {
    NpcReachOpts {
        expect: TalkExpect::FreshDialog,
        expect_ms: open_ms,
        retry_after_timeout: true,
        probe_unreachable: true,
        skip_click_when_expected: false,
    }
}

impl NpcDialog {
    /// `Some(status)` when the reach settled before any wait.
    fn start(&mut self, obs: &Observation, cx: &mut Cx<'_>) -> Option<&'static str> {
        if obs.is_open() {
            return Some(if owned_adjacent(obs, &self.npc_name) {
                "done"
            } else {
                "retry"
            });
        }
        match talk_target(&obs.npcs, &self.npc_name) {
            None => {
                if within(obs.here, self.near, CLOSE_IN_RADIUS) {
                    return Some("retry");
                }
                match self.ladder(CLOSE_IN_RADIUS, cx) {
                    Ok(walk) => {
                        self.phase = Phase::CloseIn(walk);
                        None
                    }
                    // `closeIn` is `retry` unless the ladder said unreachable.
                    Err(_) => Some("retry"),
                }
            }
            Some(_) => {
                if !within(obs.here, self.near, STAND_RADIUS) {
                    if let Ok(walk) = self.ladder(STAND_RADIUS, cx) {
                        self.phase = Phase::WalkStand(walk);
                        return None;
                    }
                }
                self.talk(cx)
            }
        }
    }

    /// Frozen `Traversal.walkResilient(near, { radius, attempts: 4,
    /// timeoutMs: 90_000, log })` (`Reach.ts:62, 283`). `Err` when it ended
    /// before a walk (arrived, or no posted tile).
    fn ladder(&self, radius: i32, cx: &mut Cx<'_>) -> Result<Resilient, bool> {
        Resilient::new(
            self.near.world(),
            radius,
            WALK_BOUND_MS,
            Some(WALK_ATTEMPTS),
            false,
        )
        .start(cx)
    }

    fn ladder_step(&mut self, cx: &mut Cx<'_>) -> Option<&'static str> {
        let (Phase::CloseIn(walk) | Phase::WalkStand(walk)) = &mut self.phase else {
            return None;
        };
        let out = walk.step(cx);
        let unreachable = walk.unreachable();
        while let Some(line) = walk.pop_log() {
            self.logs.push_back(line);
        }
        let arrived = out?;
        let near = self.near;
        let close_in = matches!(self.phase, Phase::CloseIn(_));
        if !arrived && unreachable {
            self.logs.push_back(if close_in {
                format!(
                    "reach: hint ({},{},{}) is unreachable",
                    near.x, near.z, near.level
                )
            } else {
                format!(
                    "reach: stand ({},{},{}) unreachable",
                    near.x, near.z, near.level
                )
            });
            return Some("unreachable");
        }
        if close_in {
            return Some("retry");
        }
        self.talk(cx)
    }

    /// Frozen `reachThroughDoors(...)` after the stand (`Reach.ts:288–300`).
    fn talk(&mut self, cx: &mut Cx<'_>) -> Option<&'static str> {
        self.phase = Phase::Talk(NpcReach::new(&self.npc_name, talk_opts(self.open_ms)));
        self.talk_step(cx)
    }

    fn talk_step(&mut self, cx: &mut Cx<'_>) -> Option<&'static str> {
        let Phase::Talk(reach) = &mut self.phase else {
            return None;
        };
        let out = reach.step(cx);
        while let Some(line) = reach.pop_log() {
            self.logs.push_back(line);
        }
        out
    }
}

/// Whether the player operates the named NPC that owns the open dialogue right
/// now: beside its whole rectangle across a wall-valid edge, never inside it
/// (the engine's NPC operate rule, `script::reach_rules`).
fn owned_adjacent(obs: &Observation, name: &str) -> bool {
    let Some(here) = obs.here else {
        return false;
    };
    let Some(npc) = nearest_named(&obs.npcs, name) else {
        return false;
    };
    npc.tile.level == here.level
        && crate::materialize::reach_query::with_view(|view| {
            Target::npc_at(npc.tile.world(), npc.size)
                .npc_operable_in(view.available.then_some(view), here.world())
        })
}

fn nearest_named<'a>(npcs: &'a [Npc], wanted: &str) -> Option<&'a Npc> {
    let want = wanted.trim().to_ascii_lowercase();
    if want.is_empty() {
        return None;
    }
    npcs.iter()
        .filter(|npc| npc.name.trim().to_ascii_lowercase() == want)
        .min_by_key(|npc| npc.distance)
}

fn talk_target(npcs: &[Npc], wanted: &str) -> Option<Npc> {
    let want = wanted.trim().to_ascii_lowercase();
    if want.is_empty() {
        return None;
    }
    npcs.iter()
        .filter(|npc| npc.name.trim().to_ascii_lowercase() == want)
        .filter(|npc| talk_op(&npc.actions).is_some())
        .min_by_key(|npc| npc.distance)
        .cloned()
}

fn talk_op(actions: &[Text]) -> Option<&str> {
    actions
        .iter()
        .find(|action| is_talk(action))
        .map(|action| &**action)
}

fn is_talk(action: &str) -> bool {
    action
        .get(..4)
        .is_some_and(|head| head.eq_ignore_ascii_case("talk"))
}

fn within(here: Option<Tile>, dest: Tile, radius: i32) -> bool {
    here.is_some_and(|here| here.level == dest.level && chebyshev(here, dest) <= radius)
}

fn chebyshev(a: Tile, b: Tile) -> i32 {
    (a.x - b.x).abs().max((a.z - b.z).abs())
}

/// A whole JS number (a float beyond int32), else 0.
fn json_i32(value: &Value) -> i32 {
    value
        .as_i64()
        .or_else(|| whole_f64(value))
        .and_then(|n| i32::try_from(n).ok())
        .unwrap_or(0)
}

fn whole_f64(value: &Value) -> Option<i64> {
    value
        .as_f64()
        .filter(|n| n.fract() == 0.0)
        .map(|n| n as i64)
}
