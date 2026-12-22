//! Flamtaer Temple wall rebuild loop for Shades of Mort'ton (`custom: "mortton_temple_repair"`).
//!
//! Cycles through the 15 temple wall sections around `[3506, 3316, 0]`, repairing
//! any wall below stage 10 until the broken altar (`4092`) transforms into the
//! unlit or lit Fire altar (`4091` / `4090`).

use super::emit::PendingEmit;
use super::exec::{idle, StepPoll};
use super::exec_approach::{poll_approach, ApproachGoal, ApproachState};
use super::exec_lookup::chat_is_open;
use crate::interact::InteractReq;
use crate::native::{ActionError, NativeTick, WalkOptions};
use api::snapshot::SnapshotView;
use api::WorldTile;

const TEMPLE_CENTER: WorldTile = WorldTile {
    x: 3506,
    z: 3316,
    level: 0,
};
const ALTAR_READY_IDS: [i32; 2] = [4091, 4090];
const MAX_TICKS: u64 = 2500;
const RECLICK_TICKS: u64 = 25;

pub struct MorttonTempleExec {
    start_tick: Option<u64>,
    last_click_tick: Option<u64>,
    last_target: Option<(WorldTile, i32)>,
    approach: ApproachState,
    emit: PendingEmit,
}

impl MorttonTempleExec {
    pub fn new() -> Self {
        Self {
            start_tick: None,
            last_click_tick: None,
            last_target: None,
            approach: ApproachState::default(),
            emit: PendingEmit::new(),
        }
    }

    pub fn poll(
        &mut self,
        tick: &mut NativeTick<'_>,
        walk_opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        if self.poll_emit(tick) {
            return Ok(idle());
        }
        let now = tick.cx.evidence().tick;
        let start = *self.start_tick.get_or_insert(now);
        if now.saturating_sub(start) >= MAX_TICKS {
            return Err(ActionError::Blocked(
                "Flamtaer temple repair timed out before altar appeared".into(),
            ));
        }
        let (ready, chat_open, next) = {
            let snapshot = tick.cx.snapshot();
            (
                altar_ready(&snapshot),
                chat_is_open(&snapshot),
                pick_wall(&snapshot),
            )
        };
        if ready {
            return Ok(StepPoll::Done);
        }
        if chat_open {
            self.emit.send(
                tick.actions,
                &mut tick.cx,
                InteractReq::ContinueDialog { component_id: None },
            );
            return Ok(idle());
        }
        self.repair_wall(tick, walk_opts, now, next)?;
        Ok(idle())
    }

    fn poll_emit(&mut self, tick: &mut NativeTick<'_>) -> bool {
        if !self.emit.busy() {
            return false;
        }
        if let Some(true) = self.emit.poll(tick.actions, &mut tick.cx) {
            self.last_click_tick = Some(tick.cx.evidence().tick);
        }
        true
    }

    fn repair_wall(
        &mut self,
        tick: &mut NativeTick<'_>,
        walk_opts: WalkOptions,
        now: u64,
        wall: Option<(WorldTile, i32, &'static str)>,
    ) -> Result<(), ActionError> {
        let Some((tile, loc_id, action)) = wall else {
            let goal = ApproachGoal {
                tile: Some(TEMPLE_CENTER),
                radius: 5,
                require_reach: false,
                loc_id: None,
            };
            poll_approach(
                &mut self.approach,
                goal,
                tick.actions,
                &mut tick.cx,
                walk_opts,
            )?;
            return Ok(());
        };
        if self.last_target == Some((tile, loc_id))
            && self
                .last_click_tick
                .is_some_and(|t| now.saturating_sub(t) < RECLICK_TICKS)
        {
            return Ok(());
        }
        let goal = ApproachGoal {
            tile: Some(tile),
            radius: 2,
            require_reach: false,
            loc_id: Some(loc_id),
        };
        if !poll_approach(
            &mut self.approach,
            goal,
            tick.actions,
            &mut tick.cx,
            walk_opts,
        )? {
            return Ok(());
        }
        self.last_target = Some((tile, loc_id));
        self.emit.send(
            tick.actions,
            &mut tick.cx,
            InteractReq::Loc {
                x: tile.x,
                z: tile.z,
                level: tile.level,
                action: action.to_owned(),
                id: Some(loc_id),
            },
        );
        Ok(())
    }
}

fn altar_ready(snapshot: &SnapshotView<'_>) -> bool {
    let Some(locs) = snapshot.locs() else {
        return false;
    };
    locs.value
        .iter()
        .any(|loc| ALTAR_READY_IDS.contains(&loc.id) && loc.tile == TEMPLE_CENTER)
}

fn wall_stage(loc_id: i32) -> Option<i32> {
    if (4068..=4078).contains(&loc_id) {
        Some(loc_id - 4068)
    } else if (4079..=4089).contains(&loc_id) {
        Some(loc_id - 4079)
    } else {
        None
    }
}

fn pick_wall(snapshot: &SnapshotView<'_>) -> Option<(WorldTile, i32, &'static str)> {
    let locs = snapshot.locs()?.value;
    let here = snapshot.here().map(|h| h.value);
    let mut best: Option<(i32, i32, WorldTile, i32)> = None;
    for loc in locs {
        let Some(stage) = wall_stage(loc.id) else {
            continue;
        };
        if loc.tile.level != 0
            || !(3504..=3508).contains(&loc.tile.x)
            || !(3314..=3318).contains(&loc.tile.z)
        {
            continue;
        }
        let dist = here.map_or(0, |h| (h.x - loc.tile.x).abs() + (h.z - loc.tile.z).abs());
        let key = (stage, dist);
        if best.is_none_or(|(bs, bd, _, _)| key < (bs, bd)) {
            best = Some((stage, dist, loc.tile, loc.id));
        }
    }
    best.map(|(stage, _, tile, id)| {
        let action = if stage >= 10 { "Reinforce" } else { "Repair" };
        (tile, id, action)
    })
}
