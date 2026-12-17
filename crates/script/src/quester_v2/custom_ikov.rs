//! Ice arrow chest-cycling handler for Temple of Ikov (`custom: "ikov_ice_arrows"`).
//!
//! Each chest starts as `ikov_chestclosed` (103, `Open`) and flips to
//! `ikov_chestopen` (104, `Search`). Only one randomized chest holds arrows at a
//! time (`ikov_dungeon.rs2:115-130`); cycling all 6 chests collects 20+ arrows.

use super::emit::PendingEmit;
use super::exec::{idle, StepPoll};
use super::exec_approach::{poll_approach, ApproachGoal, ApproachState};
use super::exec_lookup::{chat_is_open, find_nearest_loc};
use crate::interact::InteractReq;
use crate::native::{ActionError, NativeTick, WalkOptions};
use api::snapshot::SnapshotView;
use api::WorldTile;

const ICE_ARROW_ID: i32 = 78;
const WANT_ARROWS: i32 = 20;
const CHEST_CLOSED_ID: i32 = 103;
const CHEST_OPEN_ID: i32 = 104;

const CHEST_TILES: &[WorldTile] = &[
    WorldTile {
        x: 2710,
        z: 9850,
        level: 0,
    },
    WorldTile {
        x: 2719,
        z: 9838,
        level: 0,
    },
    WorldTile {
        x: 2729,
        z: 9850,
        level: 0,
    },
    WorldTile {
        x: 2747,
        z: 9848,
        level: 0,
    },
    WorldTile {
        x: 2738,
        z: 9835,
        level: 0,
    },
    WorldTile {
        x: 2745,
        z: 9821,
        level: 0,
    },
];

pub struct IkovArrowsExec {
    chest_idx: usize,
    approach: ApproachState,
    emit: PendingEmit,
    cooldown_until: u64,
    searched_here: bool,
}

impl IkovArrowsExec {
    pub fn new() -> Self {
        Self {
            chest_idx: 0,
            approach: ApproachState::default(),
            emit: PendingEmit::new(),
            cooldown_until: 0,
            searched_here: false,
        }
    }

    pub fn poll(
        &mut self,
        tick: &mut NativeTick<'_>,
        walk_opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        if self.emit.busy() {
            self.emit.poll(tick.actions, &mut tick.cx);
            return Ok(idle());
        }
        let now = tick.cx.evidence().tick;
        let (done, chat_open) = {
            let snap = tick.cx.snapshot();
            (arrow_count(&snap) >= WANT_ARROWS, chat_is_open(&snap))
        };
        if done {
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
        if now < self.cooldown_until {
            return Ok(idle());
        }
        self.visit_chest(now, tick, walk_opts)
    }

    fn visit_chest(
        &mut self,
        now: u64,
        tick: &mut NativeTick<'_>,
        walk_opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        let target = CHEST_TILES[self.chest_idx % CHEST_TILES.len()];
        let goal = ApproachGoal {
            tile: Some(target),
            radius: 3,
            require_reach: false,
            loc_id: None,
        };
        if !poll_approach(
            &mut self.approach,
            goal,
            tick.actions,
            &mut tick.cx,
            walk_opts,
        )? {
            return Ok(idle());
        }
        let next_req = {
            let snap = tick.cx.snapshot();
            chest_action(&snap, target)
        };
        match next_req {
            Some((req, is_search)) => {
                if self.emit.send(tick.actions, &mut tick.cx, req) {
                    self.cooldown_until = now.saturating_add(4);
                    if is_search {
                        self.advance_chest();
                    }
                }
            }
            None => self.advance_chest(),
        }
        Ok(idle())
    }

    fn advance_chest(&mut self) {
        self.chest_idx = (self.chest_idx + 1) % CHEST_TILES.len();
        self.approach.reset();
        self.searched_here = false;
    }
}

fn chest_action(snap: &SnapshotView<'_>, target: WorldTile) -> Option<(InteractReq, bool)> {
    if let Some(open) = find_nearest_loc(
        snap,
        None,
        Some(CHEST_OPEN_ID),
        None,
        Some("Search"),
        Some(target),
    ) {
        if (open.tile.x - target.x).abs() <= 2 && (open.tile.z - target.z).abs() <= 2 {
            return Some((
                InteractReq::Loc {
                    id: Some(CHEST_OPEN_ID),
                    x: open.tile.x,
                    z: open.tile.z,
                    level: open.tile.level,
                    action: "Search".to_owned(),
                },
                true,
            ));
        }
    }
    let closed = find_nearest_loc(
        snap,
        None,
        Some(CHEST_CLOSED_ID),
        None,
        Some("Open"),
        Some(target),
    )?;
    if (closed.tile.x - target.x).abs() <= 2 && (closed.tile.z - target.z).abs() <= 2 {
        return Some((
            InteractReq::Loc {
                id: Some(CHEST_CLOSED_ID),
                x: closed.tile.x,
                z: closed.tile.z,
                level: closed.tile.level,
                action: "Open".to_owned(),
            },
            false,
        ));
    }
    None
}

fn arrow_count(snapshot: &SnapshotView<'_>) -> i32 {
    snapshot.stock().carried(ICE_ARROW_ID).unwrap_or(0)
}
