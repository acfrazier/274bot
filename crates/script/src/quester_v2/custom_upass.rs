//! Self-contained Underground Pass floor grid puzzle handler (`custom: "upass_grid"`).
//!
//! Learns the per-player 3-column safe lane path (columns at x=2475/2471/2467,
//! 5 lanes spanning z=9673..=9682) by probing safe lanes, climbing out of the
//! spike pit (`upass_grilltrap_hand_holds`) on `"It's a trap!"`, and walking
//! across to `x < 2467` (arrival `[2466, 9677, 0]`) once all 3 lanes are known.

use super::emit::PendingEmit;
use super::exec::{latest_chat_seq, walk_near, StepPoll};
use crate::interact::InteractReq;
use crate::native::walk::Walk;
use crate::native::{ActionError, ActionHandle, NativeTick, WalkOptions};
use api::game_data::SelectedGameData;
use api::WorldTile;
use std::task::Poll;

const PROBE_X: [i32; 3] = [2476, 2472, 2468];
const EXIT_X: i32 = 2466;
const GRID_Z: i32 = 9673;
const FIRST_COL_ORDER: [u8; 5] = [3, 2, 4, 1, 5];
const ENTRY_TILE: WorldTile = WorldTile {
    x: 2477,
    z: 9677,
    level: 0,
};
const PIT_Z_MAX: i32 = 9600;
const OBSERVE_TICKS: u64 = 4;

enum Phase {
    Walk(ActionHandle<Walk>),
    Observe {
        col: usize,
        lane: u8,
        start_tick: u64,
        since_seq: i32,
    },
    ClimbPit {
        last_click_tick: Option<u64>,
    },
}

pub struct UpassGridExec {
    hand_holds_id: Option<i32>,
    known: [Option<u8>; 3],
    tried_mask: [u8; 3],
    active_probe: Option<(usize, u8)>,
    phase: Option<Phase>,
    walk_opts: WalkOptions,
    emit: PendingEmit,
    last_eat_tick: Option<u64>,
}

impl UpassGridExec {
    pub fn new(selected: &SelectedGameData, walk_opts: WalkOptions) -> Self {
        let hand_holds_id = selected
            .loc_by_config("upass_grilltrap_hand_holds")
            .map(|l| l.id);
        Self {
            hand_holds_id,
            known: [None; 3],
            tried_mask: [0; 3],
            active_probe: None,
            phase: None,
            walk_opts,
            emit: PendingEmit::new(),
            last_eat_tick: None,
        }
    }

    pub fn poll(&mut self, tick: &mut NativeTick<'_>) -> Result<StepPoll, ActionError> {
        if self.emit.busy() {
            self.emit.poll(tick.actions, &mut tick.cx);
            return Ok(working());
        }
        let snapshot = tick.cx.snapshot();
        let Some(here) = snapshot.here().map(|h| h.value) else {
            return Ok(working());
        };
        if here.level == 0 && here.x <= EXIT_X && here.z >= GRID_Z && here.z <= GRID_Z + 10 {
            return Ok(StepPoll::Done);
        }
        if here.z <= PIT_Z_MAX {
            if let Some((col, lane)) = self.active_probe.take() {
                self.tried_mask[col] |= 1u8 << lane;
            }
            return self.climb_from_pit(tick);
        }
        if self.maybe_eat_food(tick) {
            return Ok(working());
        }
        match self.phase.take() {
            Some(Phase::Walk(handle)) => self.poll_walk(handle, tick),
            Some(Phase::Observe {
                col,
                lane,
                start_tick,
                since_seq,
            }) => self.poll_observe(col, lane, start_tick, since_seq, tick),
            Some(Phase::ClimbPit { .. }) | None => self.begin_next_move(here, tick),
        }
    }

    fn maybe_eat_food(&mut self, tick: &mut NativeTick<'_>) -> bool {
        let snapshot = tick.cx.snapshot();
        if current_hitpoints(&snapshot) > 25 {
            return false;
        }
        let now = tick.cx.evidence().tick;
        if self
            .last_eat_tick
            .is_some_and(|t| now.saturating_sub(t) < 3)
        {
            return true;
        }
        let req = find_edible_item(&snapshot).map(|food| InteractReq::Held {
            name: food.def.name.clone().unwrap_or_default(),
            action: "Eat".to_owned(),
            slot: Some(food.slot),
            target_item_id: Some(food.def.id),
        });
        let Some(req) = req else {
            return false;
        };
        if self.emit.send(tick.actions, &mut tick.cx, req) {
            self.last_eat_tick = Some(now);
            return true;
        }
        false
    }

    fn poll_walk(
        &mut self,
        handle: ActionHandle<Walk>,
        tick: &mut NativeTick<'_>,
    ) -> Result<StepPoll, ActionError> {
        match tick.actions.poll(&handle, &mut tick.cx) {
            Poll::Pending => {
                self.phase = Some(Phase::Walk(handle));
                Ok(working())
            }
            Poll::Ready(Ok(_)) => Ok(working()),
            Poll::Ready(Err(err)) => Err(err),
        }
    }

    fn poll_observe(
        &mut self,
        col: usize,
        lane: u8,
        start_tick: u64,
        since_seq: i32,
        tick: &mut NativeTick<'_>,
    ) -> Result<StepPoll, ActionError> {
        let now = tick.cx.evidence().tick;
        let trapped = saw_trap_message(&tick.cx.snapshot(), since_seq);
        if trapped {
            self.tried_mask[col] |= 1u8 << lane;
            self.active_probe = None;
            self.phase = Some(Phase::ClimbPit {
                last_click_tick: None,
            });
            return Ok(working());
        }
        if now.saturating_sub(start_tick) >= OBSERVE_TICKS {
            self.known[col] = Some(lane);
            self.active_probe = None;
            return Ok(working());
        }
        self.phase = Some(Phase::Observe {
            col,
            lane,
            start_tick,
            since_seq,
        });
        Ok(working())
    }

    fn climb_from_pit(&mut self, tick: &mut NativeTick<'_>) -> Result<StepPoll, ActionError> {
        let now = tick.cx.evidence().tick;
        let last = match self.phase {
            Some(Phase::ClimbPit { last_click_tick }) => last_click_tick,
            _ => None,
        };
        if last.is_none_or(|t| now.saturating_sub(t) >= 4) {
            let req = {
                let snap = tick.cx.snapshot();
                let here = snap.here().map(|h| h.value);
                find_hand_holds(&snap, self.hand_holds_id, here).map(|loc| InteractReq::Loc {
                    x: loc.tile.x,
                    z: loc.tile.z,
                    level: loc.tile.level,
                    action: "Climb".to_owned(),
                    id: Some(loc.id),
                })
            };
            if let Some(req) = req {
                if self.emit.send(tick.actions, &mut tick.cx, req) {
                    self.phase = Some(Phase::ClimbPit {
                        last_click_tick: Some(now),
                    });
                    return Ok(working());
                }
            }
        }
        self.phase = Some(Phase::ClimbPit {
            last_click_tick: last,
        });
        Ok(working())
    }

    fn start_walk_to(
        &mut self,
        target: WorldTile,
        radius: i32,
        tick: &mut NativeTick<'_>,
    ) -> Result<StepPoll, ActionError> {
        let req = walk_near(target, radius, self.walk_opts, tick.cx.evidence());
        self.phase = Some(Phase::Walk(tick.actions.begin::<Walk>(req, &mut tick.cx)?));
        Ok(working())
    }

    fn begin_next_move(
        &mut self,
        here: WorldTile,
        tick: &mut NativeTick<'_>,
    ) -> Result<StepPoll, ActionError> {
        if here.x > ENTRY_TILE.x + 2 {
            return self.start_walk_to(ENTRY_TILE, 1, tick);
        }
        if let Some(step) = self.next_safe_bridge_tile(here) {
            self.active_probe = None;
            return self.start_walk_to(step, 0, tick);
        }
        if let Some((col, lane)) = self.next_unknown_probe() {
            self.active_probe = Some((col, lane));
            let target = WorldTile {
                x: PROBE_X[col],
                z: lane_z(lane),
                level: 0,
            };
            if here == target {
                self.phase = Some(Phase::Observe {
                    col,
                    lane,
                    start_tick: tick.cx.evidence().tick,
                    since_seq: latest_chat_seq(&tick.cx.snapshot()),
                });
                return Ok(working());
            }
            return self.start_walk_to(target, 0, tick);
        }
        let exit = WorldTile {
            x: EXIT_X,
            z: lane_z(self.known[2].unwrap_or(3)),
            level: 0,
        };
        self.start_walk_to(exit, 0, tick)
    }

    fn next_safe_bridge_tile(&self, here: WorldTile) -> Option<WorldTile> {
        for (&known, &probe_x) in self.known.iter().zip(PROBE_X.iter()) {
            let lane = known?;
            if here.x > probe_x {
                return Some(WorldTile {
                    x: probe_x,
                    z: lane_z(lane),
                    level: 0,
                });
            }
        }
        None
    }

    fn next_unknown_probe(&self) -> Option<(usize, u8)> {
        for col in 0..3 {
            if self.known[col].is_some() {
                continue;
            }
            let lane = self.pick_candidate_lane(col)?;
            return Some((col, lane));
        }
        None
    }

    fn pick_candidate_lane(&self, col: usize) -> Option<u8> {
        let tried = self.tried_mask[col];
        if col == 0 {
            return FIRST_COL_ORDER
                .into_iter()
                .find(|&lane| (tried & (1u8 << lane)) == 0);
        }
        let prev = self.known[col - 1]?;
        let lo = prev.saturating_sub(1).max(1);
        let hi = (prev + 1).min(5);
        (lo..=hi).find(|&lane| (tried & (1u8 << lane)) == 0)
    }
}

const fn lane_z(lane: u8) -> i32 {
    GRID_Z + (lane as i32 - 1) * 2
}

const fn working() -> StepPoll {
    StepPoll::Working {
        in_combat: false,
        neural: false,
    }
}

fn saw_trap_message(snapshot: &api::snapshot::SnapshotView<'_>, since_seq: i32) -> bool {
    let Some(lines) = snapshot.chat_lines(since_seq) else {
        return false;
    };
    let found = lines
        .value
        .iter()
        .any(|row| row.text.contains("It's a trap!"));
    found
}

fn find_edible_item<'a>(
    snapshot: &'a api::snapshot::SnapshotView<'_>,
) -> Option<&'a api::snapshot::ItemView> {
    let rows = snapshot.inventory()?.value;
    rows.iter().find(|row| is_edible_row(row))
}

fn is_edible_row(row: &api::snapshot::ItemView) -> bool {
    row.count > 0
        && row
            .actions
            .iter()
            .flatten()
            .any(|a| a.eq_ignore_ascii_case("Eat"))
}

fn current_hitpoints(snapshot: &api::snapshot::SnapshotView<'_>) -> i32 {
    let Some(stats) = snapshot.stats() else {
        return 99;
    };
    stats
        .value
        .iter()
        .find(|r| r.index == 3)
        .map_or(99, |r| r.effective)
}

fn is_hand_holds(loc: &api::snapshot::LocView, hand_holds_id: Option<i32>) -> bool {
    hand_holds_id == Some(loc.id)
        || loc
            .name
            .as_deref()
            .is_some_and(|n| n.eq_ignore_ascii_case("Hand holds"))
}

fn find_hand_holds<'a>(
    snapshot: &'a api::snapshot::SnapshotView<'_>,
    hand_holds_id: Option<i32>,
    here: Option<WorldTile>,
) -> Option<&'a api::snapshot::LocView> {
    let rows = snapshot.locs()?;
    let mut iter = rows
        .value
        .iter()
        .filter(|loc| is_hand_holds(loc, hand_holds_id));
    match here {
        Some(origin) => {
            iter.min_by_key(|loc| (loc.tile.x - origin.x).abs() + (loc.tile.z - origin.z).abs())
        }
        None => iter.next(),
    }
}
