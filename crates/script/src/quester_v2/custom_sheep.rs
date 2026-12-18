//! Cardinal Sheep Herder pushes against the built scene, with a separate gate Prod.

use super::emit::PendingEmit;
use super::exec::{idle, latest_chat_seq, StepPoll};
use super::exec_approach::{poll_approach, ApproachGoal, ApproachState};
use super::exec_lookup::chat_is_open;
use super::schema::tile_from_array;
use crate::interact::InteractReq;
use crate::native::{ActionError, NativeTick, WalkOptions};
use api::query::SceneQuery;
use api::snapshot::{NpcView, SceneView, SnapshotView};
use api::WorldTile as Tile;
use serde::Deserialize;
use std::collections::VecDeque;
use std::sync::Arc;

const TRIGGER_AREA: [i32; 5] = [2592, 3360, 2594, 3363, 0];
const CARDINAL: [(i32, i32); 4] = [(1, 0), (0, 1), (-1, 0), (0, -1)];
/// quest_sheepherder.npc:87–161: reconsider temporary obstructions on the wandering timer.
const WANDER: u64 = 25;
/// exec_interact.rs:22,346–359: use the same refusal budget and settled NPC observation window.
const SETTLE: u64 = 5;
const MAX_RETRIES: u16 = 200;

#[derive(Deserialize)]
struct Args {
    npc_id: usize,
    spawn_tile: [i32; 3],
    #[serde(default)]
    waypoints: Vec<[i32; 3]>,
    #[serde(default = "default_pen_gate")]
    pen_gate: [i32; 3],
    #[serde(default = "default_pen_area")]
    pen_area: [i32; 5],
}

const fn default_pen_gate() -> [i32; 3] {
    [2594, 3362, 0]
}

const fn default_pen_area() -> [i32; 5] {
    [2595, 3351, 2609, 3364, 0]
}

fn inside(t: Tile, [x, z, east, north, level]: [i32; 5]) -> bool {
    t.level == level && (x..=east).contains(&t.x) && (z..=north).contains(&t.z)
}

fn distance(a: Tile, b: Tile) -> i32 {
    (a.x - b.x).abs().max((a.z - b.z).abs())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Push {
    sheep: Tile,
    stand: Tile,
}

impl Push {
    fn next(self) -> Tile {
        let s = self.sheep;
        Tile::new(2 * s.x - self.stand.x, 2 * s.z - self.stand.z, s.level)
    }

    fn terminal(self) -> bool {
        inside(self.sheep, TRIGGER_AREA)
    }
}

struct Board<'a> {
    scene: SceneQuery<'a>,
    map: &'a SceneView,
    args: &'a Args,
    blocked: &'a [(Push, u64)],
    occupied: Vec<bool>,
}

impl<'a> Board<'a> {
    fn new(map: &'a SceneView, args: &'a Args, blocked: &'a [(Push, u64)]) -> Self {
        Self {
            scene: SceneQuery::new(map, None),
            map,
            args,
            blocked,
            occupied: vec![false; map.collision_flags.len()],
        }
    }

    fn index(&self, t: Tile) -> usize {
        ((t.x - self.map.base_x) * self.map.height + t.z - self.map.base_z) as usize
    }

    fn occupy(&mut self, t: Tile) {
        if self.scene.probeable(t) {
            let i = self.index(t);
            self.occupied[i] = true;
        }
    }

    fn legal(&self, p: Push) -> bool {
        let next = p.next();
        let stand = self.scene.walkable(p.stand)
            && !inside(p.stand, self.args.pen_area)
            && self.scene.can_step(p.stand, p.sheep);
        stand
            && !self.blocked.iter().any(|&(edge, _)| edge == p)
            && (p.terminal()
                || (!inside(next, self.args.pen_area)
                    && self.scene.can_step(p.sheep, next)
                    && !self.occupied[self.index(next)]))
    }

    fn directions(&self, s: Tile, player: Tile) -> [(i32, i32); 4] {
        let mut dirs = CARDINAL;
        let aim = self
            .args
            .waypoints
            .iter()
            .copied()
            .map(tile_from_array)
            .find(|&t| distance(t, s) < distance(t, player))
            .unwrap_or_else(|| tile_from_array(self.args.pen_gate));
        dirs.sort_by_key(|&(dx, dz)| {
            let stand = Tile::new(s.x - dx, s.z - dz, s.level);
            let next = Tile::new(s.x + dx, s.z + dz, s.level);
            (stand != player, distance(next, aim))
        });
        if self.args.npc_id == 292 && s.z <= 3352 && !inside(s, TRIGGER_AREA) {
            dirs = if s.x < 2613 {
                CARDINAL
            } else {
                [(0, 1), (-1, 0), (1, 0), (0, -1)]
            };
        }
        dirs
    }

    fn route(&self, sheep: Tile, here: Tile) -> Option<(usize, VecDeque<Push>)> {
        let mut walk = Footwork::new(self.occupied.len());
        let mut seen = vec![0_u8; self.occupied.len()];
        let mut nodes = vec![Node {
            sheep,
            player: here,
            parent: 0,
            cost: 0,
        }];
        let mut head = 0;
        while let Some(&node) = nodes.get(head) {
            for (dx, dz) in self.directions(node.sheep, node.player) {
                let stand = Tile::new(node.sheep.x - dx, node.sheep.z - dz, sheep.level);
                let push = Push {
                    sheep: node.sheep,
                    stand,
                };
                let Some(steps) = walk.edge(self, node, push, &mut seen) else {
                    continue;
                };
                let cost = if head == 0 { steps } else { node.cost };
                if push.terminal() {
                    return Some((cost, unwind(&nodes, head, push)));
                }
                nodes.push(Node {
                    sheep: push.next(),
                    player: push.sheep,
                    parent: head,
                    cost,
                });
            }
            head += 1;
        }
        None
    }
}

#[derive(Clone, Copy)]
struct Node {
    sheep: Tile,
    player: Tile,
    parent: usize,
    cost: usize,
}

fn unwind(nodes: &[Node], mut head: usize, last: Push) -> VecDeque<Push> {
    let mut path = VecDeque::from([last]);
    while head != 0 {
        let node = nodes[head];
        let stand = Push {
            sheep: node.player,
            stand: node.sheep,
        }
        .next();
        path.push_front(Push {
            sheep: node.player,
            stand,
        });
        head = node.parent;
    }
    path
}

/// A turn may need to go around a wall. Never flood through the sheep itself.
struct Footwork {
    marks: Vec<usize>,
    stamp: usize,
    queue: VecDeque<(Tile, usize)>,
}

impl Footwork {
    fn new(size: usize) -> Self {
        Self {
            marks: vec![0; size],
            stamp: 0,
            queue: VecDeque::new(),
        }
    }

    fn edge(&mut self, board: &Board<'_>, node: Node, p: Push, seen: &mut [u8]) -> Option<usize> {
        if !board.legal(p) {
            return None;
        }
        let i = board.index(p.sheep);
        let side = match (p.stand.x - p.sheep.x, p.stand.z - p.sheep.z) {
            (1, 0) => 1,
            (-1, 0) => 2,
            (0, 1) => 4,
            _ => 8,
        };
        if seen[i] & side != 0 {
            return None;
        }
        let steps = self.distance(board, node.player, p)?;
        seen[i] |= side;
        Some(steps)
    }

    fn distance(&mut self, board: &Board<'_>, from: Tile, p: Push) -> Option<usize> {
        if from == p.stand {
            return Some(0);
        }
        self.stamp += 1;
        self.queue.clear();
        self.queue.push_back((from, 0));
        self.marks[board.index(from)] = self.stamp;
        while let Some((t, steps)) = self.queue.pop_front() {
            if t == p.stand {
                return Some(steps);
            }
            self.expand(board, t, steps, p.sheep);
        }
        None
    }

    fn expand(&mut self, board: &Board<'_>, t: Tile, steps: usize, sheep: Tile) {
        for (dx, dz) in CARDINAL {
            let to = Tile::new(t.x + dx, t.z + dz, t.level);
            if to == sheep || !board.scene.can_step(t, to) {
                continue;
            }
            let i = board.index(to);
            if self.marks[i] != self.stamp {
                self.marks[i] = self.stamp;
                self.queue.push_back((to, steps + 1));
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Motion {
    Walk(Tile),
    Prod,
}

#[derive(Clone, Copy, Debug)]
struct Flight {
    push: Push,
    motion: Motion,
    since: u64,
}

pub struct SheepHerdExec {
    args: Args,
    approach: ApproachState,
    emit: PendingEmit,
    pin: Option<usize>,
    path: VecDeque<Push>,
    blocked: Vec<(Push, u64)>,
    flight: Option<Flight>,
    jump_chat: Option<i32>,
    missing: Option<u64>,
    no_path_since: Option<u64>,
    failures: u16,
    disposed: bool,
}

impl SheepHerdExec {
    pub fn from_args(args: &serde_json::Value) -> Result<Self, ActionError> {
        let args = Args::deserialize(args).map_err(|err| {
            ActionError::Blocked(Arc::from(format!("sheep_herd invalid args: {err}")))
        })?;
        Ok(Self {
            args,
            approach: ApproachState::default(),
            emit: PendingEmit::new(),
            pin: None,
            path: VecDeque::new(),
            blocked: Vec::new(),
            flight: None,
            jump_chat: None,
            missing: None,
            no_path_since: None,
            failures: 0,
            disposed: false,
        })
    }

    pub fn poll(
        &mut self,
        tick: &mut NativeTick<'_>,
        opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        let snap = tick.cx.snapshot();
        if (self.emit.busy() && self.receipt(tick)?) || self.continue_chat(tick) {
            return Ok(idle());
        }
        if self.disposed {
            return Err(ActionError::Blocked(Arc::from(
                "sheep already disposed; cannot advance to feed",
            )));
        }
        let (Some(here), Some(npcs)) = (snap.here(), snap.npcs()) else {
            return Ok(idle());
        };
        self.observe(tick, here.value, npcs.value, opts)
    }

    fn receipt(&mut self, tick: &mut NativeTick<'_>) -> Result<bool, ActionError> {
        let Some(accepted) = self.emit.poll(tick.actions, &mut tick.cx) else {
            return Ok(true);
        };
        api::host_log!(
            api::hostlog::Category::ScriptLifecycle,
            api::hostlog::Level::Debug,
            "sheep {:?} {:?} accepted={accepted}",
            self.pin,
            self.flight
        );
        if !accepted {
            self.failure("interaction refused")?;
        }
        Ok(false)
    }

    fn continue_chat(&mut self, tick: &mut NativeTick<'_>) -> bool {
        let snap = tick.cx.snapshot();
        if !chat_is_open(&snap) {
            return false;
        }
        if let Some(m) = snap.chat_modal() {
            self.disposed |= m
                .value
                .texts
                .iter()
                .any(|s| s.to_ascii_lowercase().contains("already disposed"));
        }
        let component_id = snap.chat_continue().map(|c| c.value).filter(|&id| id >= 0);
        if component_id.is_some() {
            self.emit.send(
                tick.actions,
                &mut tick.cx,
                InteractReq::ContinueDialog { component_id },
            );
        }
        true
    }

    fn observe(
        &mut self,
        tick: &mut NativeTick<'_>,
        here: Tile,
        npcs: &[NpcView],
        opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        let now = tick.cx.evidence().tick;
        let id = self.args.npc_id;
        let matches = |n: &&NpcView| n.r#type == Some(id) && n.network.level == 0;
        let mut flock = npcs.iter().filter(matches);
        let enclosed = flock.clone().any(|n| {
            inside(n.network, self.args.pen_area)
                && (self.jump_chat.is_none() || self.pin != Some(n.index))
        });
        if enclosed || self.jumped(&tick.cx.snapshot()) {
            self.pin = None;
            return Ok(StepPoll::Done);
        }
        let pinned = flock.clone().find(|n| Some(n.index) == self.pin);
        if self.wait_jump(now, pinned)? || (pinned.is_none() && self.lost(now)) {
            return Ok(idle());
        }
        if self.approach.walk.is_some() || self.approach.modal_emit.busy() || flock.next().is_none()
        {
            return self.approach_spawn(tick, opts);
        }
        self.local(tick, here, npcs, pinned)
    }

    fn jumped(&self, snap: &SnapshotView<'_>) -> bool {
        let Some(lines) = self.jump_chat.and_then(|seq| snap.chat_lines(seq)) else {
            return false;
        };
        let found = lines
            .value
            .iter()
            .any(|l| l.text.contains("jumps over the gate"));
        found
    }

    fn wait_jump(&mut self, now: u64, pinned: Option<&NpcView>) -> Result<bool, ActionError> {
        if self.jump_chat.is_none() {
            return Ok(false);
        }
        if self
            .flight
            .is_some_and(|f| now.saturating_sub(f.since) < SETTLE)
        {
            return Ok(true);
        }
        if pinned.is_some_and(|n| inside(n.network, self.args.pen_area)) {
            self.failure("waiting for replacement after gate teleport")?;
            return Ok(true);
        }
        Ok(false)
    }

    fn lost(&mut self, now: u64) -> bool {
        if self.pin.is_none() {
            return false;
        }
        if now.saturating_sub(*self.missing.get_or_insert(now)) < SETTLE {
            return true;
        }
        self.pin = None;
        self.path.clear();
        self.flight = None;
        self.jump_chat = None;
        false
    }

    fn approach_spawn(
        &mut self,
        tick: &mut NativeTick<'_>,
        opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        let goal = ApproachGoal {
            tile: Some(tile_from_array(self.args.spawn_tile)),
            radius: 4,
            require_reach: false,
            loc_id: None,
        };
        if poll_approach(&mut self.approach, goal, tick.actions, &mut tick.cx, opts)? {
            self.approach.reset();
            self.failure("no matching sheep near spawn")?;
        }
        Ok(idle())
    }

    fn local(
        &mut self,
        tick: &mut NativeTick<'_>,
        here: Tile,
        npcs: &[NpcView],
        pinned: Option<&NpcView>,
    ) -> Result<StepPoll, ActionError> {
        let now = tick.cx.evidence().tick;
        self.missing = None;
        if pinned
            .map(|n| self.settle(n.network, here, tick))
            .transpose()?
            .unwrap_or(false)
        {
            return Ok(idle());
        }
        let Some(map) = tick
            .frame()
            .snapshot()
            .map(|s| s.scene())
            .filter(|m| m.available)
        else {
            return Ok(idle());
        };
        self.blocked.retain(|&(_, until)| now < until);
        let Some((sheep, push)) = self.choose(map, npcs, here, pinned) else {
            return self.handle_no_path(now);
        };
        self.no_path_since = None;
        self.dispatch(tick, sheep, push, here)?;
        Ok(idle())
    }

    fn handle_no_path(&mut self, now: u64) -> Result<StepPoll, ActionError> {
        let since = *self.no_path_since.get_or_insert(now);
        let waited = now.saturating_sub(since);
        if waited >= 8 && self.pin.is_some() {
            self.pin = None;
            self.path.clear();
            self.blocked.clear();
        }
        if waited > 0 && waited.is_multiple_of(15) {
            self.failure("no reachable cardinal push path to trigger")?;
        }
        Ok(idle())
    }

    fn settle(
        &mut self,
        sheep: Tile,
        here: Tile,
        tick: &mut NativeTick<'_>,
    ) -> Result<bool, ActionError> {
        let Some(mut f) = self.flight else {
            return Ok(false);
        };
        let now = tick.cx.evidence().tick;
        if matches!(f.motion, Motion::Walk(last) if last != here) {
            f.motion = Motion::Walk(here);
            f.since = now;
            self.flight = Some(f);
        }
        let arrived = matches!(f.motion, Motion::Walk(_)) && here == f.push.stand;
        let unchanged = sheep == f.push.sheep && !arrived;
        let walking = matches!(f.motion, Motion::Walk(_)) && !arrived;
        if (unchanged || walking) && now.saturating_sub(f.since) < SETTLE {
            return Ok(true);
        }
        self.flight = None;
        self.jump_chat = None;
        api::host_log!(
            api::hostlog::Category::ScriptLifecycle,
            api::hostlog::Level::Debug,
            "sheep {:?} {f:?} next={:?} observed={sheep:?} here={here:?}",
            self.pin,
            f.push.next()
        );
        if unchanged {
            self.blocked.push((f.push, now + WANDER));
            self.path.clear();
            self.failure("no displacement after settled action")?;
        } else if matches!(f.motion, Motion::Prod) && sheep == f.push.next() {
            self.path.pop_front();
            self.failures = 0;
            tick.note_progress();
        }
        Ok(false)
    }

    fn choose<'a>(
        &mut self,
        map: &SceneView,
        npcs: &'a [NpcView],
        here: Tile,
        pinned: Option<&'a NpcView>,
    ) -> Option<(&'a NpcView, Push)> {
        if !SceneQuery::new(map, None).probeable(here) {
            return None;
        }
        let mut board = Board::new(map, &self.args, &self.blocked);
        for n in npcs {
            if Some(n.index) != self.pin {
                board.occupy(n.network);
            }
        }
        if let (Some(n), Some(&p)) = (pinned, self.path.front()) {
            if n.network == p.sheep && board.legal(p) {
                return Some((n, p));
            }
        }
        let candidates = npcs.iter().filter(|n| {
            n.r#type == Some(self.args.npc_id)
                && n.network.level == here.level
                && (self.pin.is_none() || self.pin == Some(n.index))
        });
        let (_, n, path) = candidates
            .filter_map(|n| {
                if !board.scene.probeable(n.network) {
                    return None;
                }
                let i = board.index(n.network);
                board.occupied[i] = false;
                let result = board.route(n.network, here);
                board.occupied[i] = true;
                let (cost, path) = result?;
                Some((cost, n, path))
            })
            .min_by_key(|(cost, _, path)| (*cost, path.len()))?;
        self.pin = Some(n.index);
        self.path = path;
        Some((n, *self.path.front()?))
    }

    fn dispatch(
        &mut self,
        tick: &mut NativeTick<'_>,
        n: &NpcView,
        push: Push,
        here: Tile,
    ) -> Result<(), ActionError> {
        let (motion, req) = if here == push.stand {
            (
                Motion::Prod,
                InteractReq::Npc {
                    index: Some(n.index as i32),
                    name: n
                        .name
                        .clone()
                        .unwrap_or_else(|| "Diseased sheep".to_owned()),
                    action: "Prod".to_owned(),
                },
            )
        } else {
            let Tile { x, z, level } = push.stand;
            (Motion::Walk(here), InteractReq::WalkTo { x, z, level })
        };
        if !self.emit.send(tick.actions, &mut tick.cx, req) {
            return self.failure("could not emit sheep action");
        }
        if push.terminal() && matches!(motion, Motion::Prod) {
            self.jump_chat = Some(latest_chat_seq(&tick.cx.snapshot()));
        }
        self.flight = Some(Flight {
            push,
            motion,
            since: tick.cx.evidence().tick,
        });
        Ok(())
    }

    fn failure(&mut self, reason: &str) -> Result<(), ActionError> {
        self.failures += 1;
        if self.failures > MAX_RETRIES {
            return Err(ActionError::Blocked(Arc::from(format!(
                "sheep {} index {:?}: {reason}; last blocked edge {:?}",
                self.args.npc_id,
                self.pin,
                self.blocked.last()
            ))));
        }
        Ok(())
    }
}
