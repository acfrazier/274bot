//! Miscellania approval mining loop for Throne of Miscellania (`custom: "misc_approval"`).
//!
//! `mining.rs2` intercepts coal mined on Miscellania (`~magnus_intercept_ore`) so
//! coal never enters inventory; instead each ore increments varbit `misc_approval`
//! (varp 361 bits 18..=24) toward `^MISC_APPROVAL_75_PERCENT` (96).

use super::emit::PendingEmit;
use super::exec::{idle, StepPoll};
use super::exec_approach::{poll_approach, ApproachGoal, ApproachState};
use super::exec_lookup::{chat_is_open, find_nearest_loc};
use crate::interact::InteractReq;
use crate::native::{ActionError, NativeTick, WalkOptions};
use api::snapshot::SnapshotView;
use api::WorldTile;

const MISC_VARBIT_1_VARP: i32 = 361;
const APPROVAL_TARGET: i32 = 96;
const COAL_ANCHOR: WorldTile = WorldTile {
    x: 2526,
    z: 3895,
    level: 0,
};

#[derive(Default)]
pub struct MiscApprovalExec {
    approach: ApproachState,
    emit: PendingEmit,
    cooldown_until: u64,
}

impl MiscApprovalExec {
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
            (
                approval_value(&snap) >= APPROVAL_TARGET,
                chat_is_open(&snap),
            )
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
        self.mine_coal(now, tick, walk_opts)
    }

    fn mine_coal(
        &mut self,
        now: u64,
        tick: &mut NativeTick<'_>,
        walk_opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        let loc = {
            let snap = tick.cx.snapshot();
            find_nearest_loc(
                &snap,
                None,
                None,
                Some("Rocks"),
                Some("Mine"),
                Some(COAL_ANCHOR),
            )
            .map(|l| (l.id, l.tile))
        };
        let goal = ApproachGoal {
            tile: loc.map(|(_, t)| t).or(Some(COAL_ANCHOR)),
            radius: 3,
            require_reach: true,
            loc_id: loc.map(|(id, _)| id),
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
        if let Some((id, tile)) = loc {
            let req = InteractReq::Loc {
                id: Some(id),
                x: tile.x,
                z: tile.z,
                level: tile.level,
                action: "Mine".to_owned(),
            };
            if self.emit.send(tick.actions, &mut tick.cx, req) {
                self.cooldown_until = now.saturating_add(6);
            }
        }
        Ok(idle())
    }
}

fn approval_value(snapshot: &SnapshotView<'_>) -> i32 {
    let Some(rows) = snapshot.varps() else {
        return 0;
    };
    for v in rows.value {
        if v.index == MISC_VARBIT_1_VARP {
            return (v.value >> 18) & 0x7f;
        }
    }
    0
}
