//! `api/acquisition/flaxPocket.ts`: the posted flax loc on a tile, the bounded
//! `canStep` pocket search, and the carve-out task.
//!
//! 289 flax blocks walking until a Pick removes it from its tile
//! (`content/scripts/skill_crafting/configs/spinning_wheels.loc:9-16`), so a
//! picker can wall itself into a pocket; the carve picks the walls nearest
//! the gate.

use crate::bank::ops::{side_observation, BankRow, LocRow};
use crate::interact::InteractReq;
use crate::task::{item_offers, Host, SceneView, Start, Tick, Ticked};
use api::snapshot::WorldTile;
use serde::Deserialize;
use serde_json::{json, Value};

/// `flaxPocket.ts:9`: a flood that reaches this many tiles is open ground.
pub const POCKET_CAP: usize = 40;
/// `flaxPocket.ts:10`: flax dropped per drop round.
pub const CARVE_DROP: u32 = 5;
const DIRECTIONS: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
/// `flaxPocket.ts:80`: carve rounds before giving up.
const CARVE_ROUNDS: u32 = 20;
/// `flaxPocket.ts:74` drop wait and `:95` pick wait, as ticks or ms.
const DROP_WAIT: (u32, u64) = (4, 2_000);
const PICK_WAIT: (u32, u64) = (7, 4_000);
/// `flaxPocket.ts:92`: the back-off after a refused click.
const REFUSED_TICKS: u32 = 2;
/// The bank side backpack (`Inventory.ts:8,15`).
const BANK_SIDE_CAPACITY: i32 = 28;

/// The carve's callbacks: `log`, called synchronously.
pub const CALLBACKS: &[&str] = &["log"];
const LOG: usize = 0;
/// [`CALLBACKS`] called without `await`.
pub const SYNC_HOOKS: &[usize] = &[LOG];

/// Whether one adjacent step from the first tile to the second is clear.
pub type CanStep<'a> = &'a dyn Fn(WorldTile, WorldTile) -> bool;

/// `Locs.query().name(name).action(op)` on one exact tile, nearest first:
/// trimmed, case-insensitive name; case-insensitive op without `hidden` and
/// empty slots.
pub fn flax_row<S: SceneView>(scene: &S, name: &str, op: &str, tile: WorldTile) -> Option<S::Loc> {
    let want_name = name.trim().to_lowercase();
    let want_op = op.to_lowercase();
    scene
        .locs()?
        .iter()
        .filter(|loc| loc.tile() == tile)
        .filter(|loc| matches!(loc.name(), Some(have) if have.trim().to_lowercase() == want_name))
        .filter(|loc| crate::task::loc_offers(*loc, &want_op))
        .min_by_key(|loc| loc.distance())
        .cloned()
}

/// `findFlaxBoundary` from `start` (`flaxPocket.ts:20-50`): the `canStep`
/// flood from the player, `None` once it holds [`POCKET_CAP`] tiles, else
/// every `lookup` hit on the unvisited tiles around it, in discovery order.
pub fn pocket_walls<T, E>(
    start: WorldTile,
    can_step: CanStep<'_>,
    mut lookup: impl FnMut(WorldTile) -> Result<Option<T>, E>,
) -> Result<Option<Vec<T>>, E> {
    let mut pocket = vec![start];
    let mut visited = vec![(start.x, start.z)];
    let mut index = 0;
    while index < pocket.len() {
        let tile = pocket[index];
        for (dx, dz) in DIRECTIONS {
            let next = WorldTile {
                x: tile.x + dx,
                z: tile.z + dz,
                level: tile.level,
            };
            if visited.contains(&(next.x, next.z)) || !can_step(tile, next) {
                continue;
            }
            visited.push((next.x, next.z));
            pocket.push(next);
        }
        if pocket.len() >= POCKET_CAP {
            return Ok(None);
        }
        index += 1;
    }
    let mut walls = Vec::new();
    for tile in &pocket {
        for (dx, dz) in DIRECTIONS {
            let (x, z) = (tile.x + dx, tile.z + dz);
            if visited.contains(&(x, z)) {
                continue;
            }
            visited.push((x, z));
            if let Some(wall) = lookup(WorldTile {
                x,
                z,
                level: start.level,
            })? {
                walls.push(wall);
            }
        }
    }
    Ok(Some(walls))
}

/// `findFlaxBoundary(flaxAt)` over the posted scene from the last posted
/// player tile; empty with no posted tile (`flaxPocket.ts:22`).
pub fn scene_walls<S: SceneView>(
    scene: &S,
    name: &str,
    op: &str,
    can_step: CanStep<'_>,
) -> Option<Vec<S::Loc>> {
    let Some(start) = scene.latest_here() else {
        return Some(Vec::new());
    };
    let walls: Result<_, std::convert::Infallible> =
        pocket_walls(start, can_step, |tile| Ok(flax_row(scene, name, op, tile)));
    walls.unwrap_or_else(|never| match never {})
}

/// `flaxBlocksExit` (`flaxPocket.ts:52-55`).
pub fn blocks_exit<S: SceneView>(scene: &S, name: &str, op: &str, can_step: CanStep<'_>) -> bool {
    scene_walls(scene, name, op, can_step).is_some_and(|walls| !walls.is_empty())
}

/// `backpackSnapshots()` with `backpackCapacity()` (`Inventory.ts:10-16`).
fn backpack<S: SceneView>(scene: &S) -> Option<(&[S::Item], i32)> {
    if scene.bank_open()? {
        let side_root = scene.side_modal_id().unwrap_or(-1);
        let rows = side_observation(true, side_root, scene.bank_side()?)?;
        Some((rows, BANK_SIDE_CAPACITY))
    } else {
        Some((scene.inv()?, scene.inv_size().unwrap_or_default()))
    }
}

/// `Inventory.count(name)`: case-insensitive exact name.
fn count_named<R: BankRow>(rows: &[R], name: &str) -> i32 {
    let wanted = name.to_lowercase();
    rows.iter()
        .filter(|row| matches!(row.name(), Some(have) if have.to_lowercase() == wanted))
        .map(|row| row.count())
        .sum()
}

/// The first pack row whose lowercased name holds `lowered` and offers Drop,
/// with its name and the flax count (`Inventory.count`) before the drop.
fn drop_target<S: SceneView>(scene: &S, lowered: &str, name: &str) -> Option<(String, i32)> {
    let (rows, _) = backpack(scene)?;
    let row = rows.iter().find(|row| {
        row.name()
            .unwrap_or_default()
            .to_lowercase()
            .contains(lowered)
    })?;
    // `InvItem.interact` returns false without a Drop op.
    item_offers(row, "Drop").then(|| {
        (
            row.name().unwrap_or_default().to_owned(),
            count_named(rows, name),
        )
    })
}

/// Whether the pack holds fewer flax named `name` than `before`.
fn named_below<S: SceneView>(scene: &S, name: &str, before: i32) -> bool {
    backpack(scene).is_some_and(|(rows, _)| count_named(rows, name) < before)
}

/// Whether the pack has no free slot left.
fn pack_full<S: SceneView>(scene: &S) -> bool {
    backpack(scene).is_some_and(|(rows, size)| {
        size > 0 && i32::try_from(rows.len()).unwrap_or(i32::MAX) >= size
    })
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Timing {
    Ticks,
    Time,
}

#[derive(Clone, Copy, Deserialize)]
struct Gate {
    x: i32,
    z: i32,
    level: i32,
}

#[derive(Deserialize)]
pub struct CarveArgs {
    name: String,
    op: String,
    gate: Gate,
    timing: Timing,
}

/// A bounded wait: game ticks left, or the run clock.
#[derive(Clone, Copy)]
enum Bound {
    Ticks(u32),
    Clock,
}

/// What follows a `dropFlax()` run.
enum AfterDrop<L> {
    /// The next carve round.
    Round(u32),
    /// The full-pack drop inside round `0`: click one of `1` next.
    Pick(u32, Vec<L>),
}

enum Phase<L> {
    /// `dropFlax()` with `left` drops to go.
    Drop {
        left: u32,
        after: AfterDrop<L>,
    },
    /// A drop was sent: wait for the count to fall below `before`.
    Dropping {
        left: u32,
        after: AfterDrop<L>,
        before: i32,
        bound: Bound,
    },
    /// The top of carve round `0` (0-based).
    Round(u32),
    /// The click was refused: `delayTicks(2)`, then the next round.
    Refused {
        round: u32,
        ticks: u32,
    },
    /// Wait for the picked flax to leave `tile`.
    Picking {
        round: u32,
        tile: WorldTile,
        bound: Bound,
    },
    /// Log the open-ground exit, then finish.
    Opened,
    Finished,
}

/// `carveFlaxPocket` (`flaxPocket.ts:57-99`) over the surface's loc rows `L`.
pub struct CarveFlaxPocket<L> {
    args: CarveArgs,
    phase: Phase<L>,
}

impl<L: LocRow + Clone> CarveFlaxPocket<L> {
    pub fn begin(args: CarveArgs) -> Start<Self, Value> {
        Start::Run(Self {
            args,
            phase: Phase::Drop {
                left: CARVE_DROP,
                after: AfterDrop::Round(0),
            },
        })
    }

    fn bound<H: Host>(&self, (ticks, ms): (u32, u64), host: &mut H) -> Bound {
        match self.args.timing {
            Timing::Ticks => Bound::Ticks(ticks),
            Timing::Time => {
                host.arm(ms);
                Bound::Clock
            }
        }
    }

    /// Spend one tick of `bound`; true once it has run out. A tick bound
    /// re-checks its condition on each of its `n` ticks (`Execution.ts:32-41`).
    fn expired<H: Host>(bound: &mut Bound, host: &H) -> bool {
        match bound {
            Bound::Ticks(left) => {
                *left = left.saturating_sub(1);
                *left == 0
            }
            Bound::Clock => host.bound_reached(),
        }
    }

    /// One `dropFlax()` pass: drop the first pack item whose name contains
    /// the flax name (`flaxPocket.ts:68-77`).
    fn drop_one<H: Host<Scene = S>, S: SceneView<Loc = L>>(
        &mut self,
        left: u32,
        after: AfterDrop<L>,
        host: &mut H,
    ) -> Phase<L> {
        if left == 0 {
            return self.after_drop(after, host);
        }
        let lowered = self.args.name.to_lowercase();
        let found = host.observe(|scene| drop_target(scene, &lowered, &self.args.name));
        match found {
            Some((held, before)) => {
                // The isolate wire carries Held by name; slot-exact Held is native-only.
                host.emit(InteractReq::Held {
                    name: held,
                    action: "Drop".to_owned(),
                    slot: None,
                    target_item_id: None,
                });
                Phase::Dropping {
                    left: left - 1,
                    after,
                    before,
                    bound: self.bound(DROP_WAIT, host),
                }
            }
            None => self.after_drop(after, host),
        }
    }

    fn after_drop<H: Host>(&mut self, after: AfterDrop<L>, host: &mut H) -> Phase<L> {
        match after {
            AfterDrop::Round(round) => Phase::Round(round),
            AfterDrop::Pick(round, walls) => self.click(round, walls, host),
        }
    }

    /// `walls.sort(by distance to gate)[0].interact(op)` (`flaxPocket.ts:89-95`).
    fn click<H: Host>(&mut self, round: u32, mut walls: Vec<L>, host: &mut H) -> Phase<L> {
        let gate = self.args.gate;
        // `Tile.distanceTo`: Chebyshev, plus 1_000_000 across planes. The
        // sort is stable, so ties keep discovery order.
        walls.sort_by_key(|loc| {
            let tile = loc.tile();
            let xz = i64::from((tile.x - gate.x).abs().max((tile.z - gate.z).abs()));
            if tile.level == gate.level {
                xz
            } else {
                1_000_000 + xz
            }
        });
        let Some(target) = walls.first() else {
            return Phase::Finished;
        };
        let op = &self.args.op;
        if !(1..=target.op_len()).any(
            |slot| matches!(target.op_label(slot), Some(have) if have.eq_ignore_ascii_case(op)),
        ) {
            return Phase::Refused {
                round,
                ticks: REFUSED_TICKS,
            };
        }
        let tile = target.tile();
        host.emit(InteractReq::Loc {
            x: tile.x,
            z: tile.z,
            level: tile.level,
            action: op.clone(),
            id: Some(target.id()),
        });
        Phase::Picking {
            round,
            tile,
            bound: self.bound(PICK_WAIT, host),
        }
    }

    /// The top of one carve round (`flaxPocket.ts:80-88`).
    fn round<H: Host<Scene = S>, S: SceneView<Loc = L>>(
        &mut self,
        round: u32,
        host: &mut H,
        can_step: CanStep<'_>,
    ) -> Phase<L> {
        if round >= CARVE_ROUNDS {
            return Phase::Finished;
        }
        let dialog = host.observe(|scene| scene.chat_continue() == Some(true));
        if dialog || host.event_pending() {
            return Phase::Finished;
        }
        let Some(walls) =
            host.observe(|scene| scene_walls(scene, &self.args.name, &self.args.op, can_step))
        else {
            return Phase::Opened;
        };
        if walls.is_empty() {
            return Phase::Finished;
        }
        let full = host.observe(pack_full);
        if full {
            return Phase::Drop {
                left: CARVE_DROP,
                after: AfterDrop::Pick(round, walls),
            };
        }
        self.click(round, walls, host)
    }

    pub fn step<H: Host<Scene = S>, S: SceneView<Loc = L>>(
        &mut self,
        host: &mut H,
        can_step: CanStep<'_>,
    ) -> Ticked<Value, H> {
        // Settle every transition that needs no new tick; each path ends on
        // a sent op, a back-off tick, or the end.
        loop {
            match std::mem::replace(&mut self.phase, Phase::Finished) {
                Phase::Opened => return Self::finish_opened(host),
                Phase::Finished => return Ok(Tick::Done(Value::Null)),
                phase => {
                    self.phase = self.transition(phase, host, can_step);
                    // A freshly sent op waits for the next tick before its check.
                    if matches!(
                        self.phase,
                        Phase::Dropping { .. } | Phase::Picking { .. } | Phase::Refused { .. }
                    ) {
                        return Ok(Tick::Wait);
                    }
                }
            }
        }
    }

    /// One non-terminal step. A returned `Dropping`, `Picking` or `Refused`
    /// phase waits for the next tick.
    fn transition<H: Host<Scene = S>, S: SceneView<Loc = L>>(
        &mut self,
        phase: Phase<L>,
        host: &mut H,
        can_step: CanStep<'_>,
    ) -> Phase<L> {
        match phase {
            Phase::Drop { left, after } => self.drop_one(left, after, host),
            Phase::Dropping {
                left,
                after,
                before,
                mut bound,
            } => {
                let dropped = host.observe(|scene| named_below(scene, &self.args.name, before));
                if dropped || Self::expired(&mut bound, host) {
                    Phase::Drop { left, after }
                } else {
                    Phase::Dropping {
                        left,
                        after,
                        before,
                        bound,
                    }
                }
            }
            Phase::Round(round) => self.round(round, host, can_step),
            Phase::Refused { round, ticks } => {
                // The refusal tick counts as none: `delayTicks(2)` resumes
                // on the second tick after it.
                if ticks <= 1 {
                    Phase::Round(round + 1)
                } else {
                    Phase::Refused {
                        round,
                        ticks: ticks - 1,
                    }
                }
            }
            Phase::Picking {
                round,
                tile,
                mut bound,
            } => {
                let gone = host.observe(|scene| {
                    flax_row(scene, &self.args.name, &self.args.op, tile).is_none()
                });
                if gone || Self::expired(&mut bound, host) {
                    Phase::Round(round + 1)
                } else {
                    Phase::Picking { round, tile, bound }
                }
            }
            terminal @ (Phase::Opened | Phase::Finished) => terminal,
        }
    }

    /// The open-ground exit: log it, then finish.
    fn finish_opened<H: Host>(host: &mut H) -> Ticked<Value, H> {
        if !host.has(LOG) {
            return Ok(Tick::error("carveFlaxPocket: log is not a function"));
        }
        host.ask(LOG, &[json!("carved back out to open ground")])?;
        Ok(Tick::Done(Value::Null))
    }
}
