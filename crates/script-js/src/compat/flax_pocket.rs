//! Native `api/acquisition/flaxPocket.ts`: the posted flax loc on a tile,
//! the bounded `canStep` pocket search, and the carve-out machine.
//!
//! 289 flax blocks walking until a Pick removes it from its tile
//! (`content/scripts/skill_crafting/configs/spinning_wheels.loc:9-16`), so a
//! picker can wall itself into a pocket; the carve picks the walls nearest
//! the gate.

use crate::machine::{Begin, Cx, Family, Step, Thrown};
use crate::materialize::reach_query;
use crate::scene::observed::{self, ItemRow, Scene, SceneRow};
use api::snapshot::WorldTile;
use script::bank::ops::side_observation;
use script::interact::InteractReq;
use serde::Deserialize;
use serde_json::{json, Value};

/// `flaxPocket.ts:9`: a flood that reaches this many tiles is open ground.
pub(crate) const POCKET_CAP: usize = 40;
/// `flaxPocket.ts:10`: flax dropped per drop round.
pub(crate) const CARVE_DROP: u32 = 5;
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

/// `Locs.query().name(name).action(op)` on one exact tile, nearest first:
/// trimmed, case-insensitive name; case-insensitive op without `hidden` and
/// empty slots (the native query filters in `materialize/entities_v8.rs`).
pub(crate) fn flax_row(scene: &Scene, name: &str, op: &str, tile: WorldTile) -> Option<SceneRow> {
    let want_name = name.trim().to_lowercase();
    let want_op = op.to_lowercase();
    scene
        .since_login()
        .locs()?
        .iter()
        .filter(|loc| loc.x == tile.x && loc.z == tile.z && loc.level == tile.level)
        .filter(|loc| {
            loc.name
                .as_deref()
                .is_some_and(|have| have.trim().to_lowercase() == want_name)
        })
        .filter(|loc| {
            loc.actions.iter().any(|have| {
                !have.is_empty() && &**have != "hidden" && have.to_lowercase() == want_op
            })
        })
        .min_by_key(|loc| loc.distance)
        .cloned()
}

/// `findFlaxBoundary` from `start` (`flaxPocket.ts:20-50`): the `canStep`
/// flood from the player, `None` once it holds [`POCKET_CAP`] tiles, else
/// every `lookup` hit on the unvisited tiles around it, in discovery order.
pub(crate) fn pocket_walls<T, E>(
    start: WorldTile,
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
            if visited.contains(&(next.x, next.z))
                || !reach_query::with_view(|view| view.can_step(tile, next))
            {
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

/// `findFlaxBoundary(flaxAt)` over the posted scene; empty with no posted
/// player tile (`flaxPocket.ts:22`).
fn scene_walls(name: &str, op: &str) -> Option<Vec<SceneRow>> {
    let Some(start) = reach_query::posted_here() else {
        return Some(Vec::new());
    };
    let walls: Result<_, std::convert::Infallible> =
        observed::with(|scene| pocket_walls(start, |tile| Ok(flax_row(scene, name, op, tile))));
    walls.unwrap_or_else(|never| match never {})
}

/// `flaxBlocksExit` (`flaxPocket.ts:52-55`).
pub(crate) fn blocks_exit(name: &str, op: &str) -> bool {
    scene_walls(name, op).is_some_and(|walls| !walls.is_empty())
}

/// `backpackSnapshots()` with `backpackCapacity()` (`Inventory.ts:10-16`).
fn backpack(scene: &Scene) -> Option<(Vec<ItemRow>, i32)> {
    let view = scene.since_login();
    if view.bank_open()? {
        let side_root = view.side_modal_id().unwrap_or(-1);
        let rows = side_observation(true, side_root, view.bank_side()?)?;
        Some((rows.to_vec(), BANK_SIDE_CAPACITY))
    } else {
        Some((view.inv()?.clone(), view.inv_size().unwrap_or_default()))
    }
}

/// `Inventory.count(name)`: case-insensitive exact name.
fn count_named(rows: &[ItemRow], name: &str) -> i32 {
    let wanted = name.to_lowercase();
    rows.iter()
        .filter(|row| {
            row.name
                .as_deref()
                .is_some_and(|have| have.to_lowercase() == wanted)
        })
        .map(|row| row.count)
        .sum()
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
pub(crate) struct CarveArgs {
    name: String,
    op: String,
    gate: Gate,
    timing: Timing,
}

/// A bounded wait: game ticks left, or the row clock.
#[derive(Clone, Copy)]
enum Bound {
    Ticks(u32),
    Clock,
}

/// What follows a `dropFlax()` run.
enum AfterDrop {
    /// The next carve round.
    Round(u32),
    /// The full-pack drop inside round `0`: click one of `1` next.
    Pick(u32, Vec<SceneRow>),
}

enum Phase {
    /// `dropFlax()` with `left` drops to go.
    Drop {
        left: u32,
        after: AfterDrop,
    },
    /// A drop was sent: wait for the count to fall below `before`.
    Dropping {
        left: u32,
        after: AfterDrop,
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

const LOG: usize = 0;

pub(crate) struct CarveFlaxPocket {
    args: CarveArgs,
    phase: Phase,
}

impl CarveFlaxPocket {
    fn bound(&self, (ticks, ms): (u32, u64), cx: &mut Cx<'_>) -> Bound {
        match self.args.timing {
            Timing::Ticks => Bound::Ticks(ticks),
            Timing::Time => {
                cx.clock().arm(ms);
                Bound::Clock
            }
        }
    }

    /// Spend one tick of `bound`; true once it has run out. A tick bound
    /// re-checks its condition on each of its `n` ticks (`Execution.ts:32-41`).
    fn expired(bound: &mut Bound, cx: &mut Cx<'_>) -> bool {
        match bound {
            Bound::Ticks(left) => {
                *left = left.saturating_sub(1);
                *left == 0
            }
            Bound::Clock => cx.clock().bound_reached(),
        }
    }

    /// One `dropFlax()` pass: drop the first pack item whose name contains
    /// the flax name (`flaxPocket.ts:68-77`).
    fn drop_one(&mut self, left: u32, after: AfterDrop, cx: &mut Cx<'_>) -> Phase {
        if left == 0 {
            return self.after_drop(after, cx);
        }
        let name = self.args.name.to_lowercase();
        let before = observed::with(|scene| {
            let (rows, _) = backpack(scene)?;
            let row = rows.iter().find(|row| {
                row.name
                    .as_deref()
                    .unwrap_or_default()
                    .to_lowercase()
                    .contains(&name)
            })?;
            // `InvItem.interact` returns false without a Drop op.
            row.ops
                .iter()
                .any(|op| op.eq_ignore_ascii_case("Drop"))
                .then(|| {
                    // The isolate wire carries Held by name; slot-exact Held is native-only.
                    cx.emit(InteractReq::Held {
                        name: row.name_or_empty().to_owned(),
                        action: "Drop".to_owned(),
                        slot: None,
                        target_item_id: None,
                    });
                    count_named(&rows, &self.args.name)
                })
        });
        match before {
            Some(before) => Phase::Dropping {
                left: left - 1,
                after,
                before,
                bound: self.bound(DROP_WAIT, cx),
            },
            None => self.after_drop(after, cx),
        }
    }

    fn after_drop(&mut self, after: AfterDrop, cx: &mut Cx<'_>) -> Phase {
        match after {
            AfterDrop::Round(round) => Phase::Round(round),
            AfterDrop::Pick(round, walls) => self.click(round, walls, cx),
        }
    }

    /// `walls.sort(by distance to gate)[0].interact(op)` (`flaxPocket.ts:89-95`).
    fn click(&mut self, round: u32, mut walls: Vec<SceneRow>, cx: &mut Cx<'_>) -> Phase {
        let gate = self.args.gate;
        // `Tile.distanceTo`: Chebyshev, plus 1_000_000 across planes. The
        // sort is stable, so ties keep discovery order.
        walls.sort_by_key(|loc| {
            let xz = i64::from((loc.x - gate.x).abs().max((loc.z - gate.z).abs()));
            if loc.level == gate.level {
                xz
            } else {
                1_000_000 + xz
            }
        });
        let Some(target) = walls.first() else {
            return Phase::Finished;
        };
        let op = &self.args.op;
        if !target
            .actions
            .iter()
            .any(|have| have.eq_ignore_ascii_case(op))
        {
            return Phase::Refused {
                round,
                ticks: REFUSED_TICKS,
            };
        }
        cx.emit(InteractReq::Loc {
            x: target.x,
            z: target.z,
            level: target.level,
            action: op.clone(),
            id: Some(target.id),
        });
        let tile = WorldTile {
            x: target.x,
            z: target.z,
            level: target.level,
        };
        Phase::Picking {
            round,
            tile,
            bound: self.bound(PICK_WAIT, cx),
        }
    }

    /// The top of one carve round (`flaxPocket.ts:80-88`).
    fn round(&mut self, round: u32, cx: &mut Cx<'_>) -> Phase {
        if round >= CARVE_ROUNDS {
            return Phase::Finished;
        }
        let dialog = observed::with(|scene| scene.since_login().chat_continue() == Some(true));
        if dialog || crate::scene::event_signal::pending() {
            return Phase::Finished;
        }
        let Some(walls) = scene_walls(&self.args.name, &self.args.op) else {
            return Phase::Opened;
        };
        if walls.is_empty() {
            return Phase::Finished;
        }
        let full = observed::with(|scene| {
            backpack(scene).is_some_and(|(rows, size)| {
                size > 0 && i32::try_from(rows.len()).unwrap_or(i32::MAX) >= size
            })
        });
        if full {
            return Phase::Drop {
                left: CARVE_DROP,
                after: AfterDrop::Pick(round, walls),
            };
        }
        self.click(round, walls, cx)
    }
}

impl Family for CarveFlaxPocket {
    const NAME: &'static str = "carve-flax-pocket";
    const CALLBACKS: &'static [&'static str] = &["log"];
    const SYNC_HOOKS: &'static [usize] = &[LOG];
    const KICK_ON_START: bool = true;
    type Args = CarveArgs;
    type Output = Value;

    fn begin(args: CarveArgs, _: &mut Cx<'_>) -> Begin<Self> {
        Begin::Run(Self {
            args,
            phase: Phase::Drop {
                left: CARVE_DROP,
                after: AfterDrop::Round(0),
            },
        })
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        // Settle every transition that needs no new tick; each path ends on
        // a sent op, a back-off tick, or the end.
        loop {
            self.phase = match std::mem::replace(&mut self.phase, Phase::Finished) {
                Phase::Drop { left, after } => self.drop_one(left, after, cx),
                Phase::Dropping {
                    left,
                    after,
                    before,
                    mut bound,
                } => {
                    let dropped = observed::with(|scene| {
                        backpack(scene)
                            .is_some_and(|(rows, _)| count_named(&rows, &self.args.name) < before)
                    });
                    if dropped || Self::expired(&mut bound, cx) {
                        Phase::Drop { left, after }
                    } else {
                        self.phase = Phase::Dropping {
                            left,
                            after,
                            before,
                            bound,
                        };
                        return Step::Wait;
                    }
                }
                Phase::Round(round) => self.round(round, cx),
                Phase::Refused { round, ticks } => {
                    // The refusal tick counts as none: `delayTicks(2)` resumes
                    // on the second tick after it.
                    if ticks <= 1 {
                        Phase::Round(round + 1)
                    } else {
                        self.phase = Phase::Refused {
                            round,
                            ticks: ticks - 1,
                        };
                        return Step::Wait;
                    }
                }
                Phase::Picking {
                    round,
                    tile,
                    mut bound,
                } => {
                    let gone = observed::with(|scene| {
                        flax_row(scene, &self.args.name, &self.args.op, tile).is_none()
                    });
                    if gone || Self::expired(&mut bound, cx) {
                        Phase::Round(round + 1)
                    } else {
                        self.phase = Phase::Picking { round, tile, bound };
                        return Step::Wait;
                    }
                }
                Phase::Opened => {
                    if !cx.has(LOG) {
                        return Step::Fail(Thrown::new("carveFlaxPocket: log is not a function"));
                    }
                    if cx
                        .ask(LOG, &[json!("carved back out to open ground")])
                        .is_err()
                    {
                        return Step::Wait;
                    }
                    return Step::Done(Value::Null);
                }
                Phase::Finished => return Step::Done(Value::Null),
            };
            // A freshly sent op waits for the next tick before its check.
            if matches!(
                self.phase,
                Phase::Dropping { .. } | Phase::Picking { .. } | Phase::Refused { .. }
            ) {
                return Step::Wait;
            }
        }
    }
}
