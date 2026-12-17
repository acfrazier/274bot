//! Digsite panning loop for The Dig Site (`custom: "digsite_pan"`).
//!
//! `area_digsite.rs2` gives a 3/40 chance per pan+search cycle to roll
//! `rock_sample2` (672) from `tray_mud` (679), converting `tray_empty` (677)
//! <-> `tray_mud` (679) on each cycle at `panning_point` (2363).

use super::emit::PendingEmit;
use super::exec::{idle, StepPoll};
use super::exec_approach::{poll_approach, ApproachGoal, ApproachState};
use super::exec_lookup::{chat_is_open, find_nearest_loc};
use crate::interact::InteractReq;
use crate::native::{ActionError, NativeTick, WalkOptions};
use api::snapshot::SnapshotView;
use api::WorldTile;
use std::sync::Arc;

const PANNING_POINT_ID: i32 = 2363;
const PANNING_POINT_TILE: WorldTile = WorldTile {
    x: 3376,
    z: 3372,
    level: 0,
};
const ROCK_SAMPLE2_ID: i32 = 672;
const TRAY_EMPTY_ID: i32 = 677;
const TRAY_MUD_ID: i32 = 679;
const TROWEL_ID: i32 = 676;
const DIG_TALISMAN_ID: i32 = 681;
const LEVEL3_SOIL_ID: i32 = 2376;
const LEVEL3_SOIL_TILE: WorldTile = WorldTile {
    x: 3355,
    z: 3408,
    level: 0,
};
const DIG_JUNK_IDS: &[i32] = &[
    684, 686, 687, 688, 689, 690, 694, 697, 698, 2313, 1237, 526, 1733, 1625, 1984, 1203, 882,
    1931, 1923,
];

#[derive(Default)]
pub struct DigsitePanExec {
    approach: ApproachState,
    emit: PendingEmit,
    cooldown_until: u64,
}

impl DigsitePanExec {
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
        let (done, chat_open, mud_slot, has_empty) = {
            let snap = tick.cx.snapshot();
            (
                has_item_id(&snap, ROCK_SAMPLE2_ID),
                chat_is_open(&snap),
                find_item_slot(&snap, TRAY_MUD_ID),
                has_item_id(&snap, TRAY_EMPTY_ID),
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
        if let Some(slot) = mud_slot {
            self.search_mud(slot, now, tick);
            return Ok(idle());
        }
        self.pan_point(has_empty, now, tick, walk_opts)
    }

    fn search_mud(&mut self, slot: i32, now: u64, tick: &mut NativeTick<'_>) {
        let req = InteractReq::Held {
            name: "Panning tray".to_owned(),
            action: "Search".to_owned(),
            target_item_id: Some(TRAY_MUD_ID),
            slot: Some(slot),
        };
        if self.emit.send(tick.actions, &mut tick.cx, req) {
            self.cooldown_until = now.saturating_add(3);
        }
    }

    fn pan_point(
        &mut self,
        has_empty: bool,
        now: u64,
        tick: &mut NativeTick<'_>,
        walk_opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        if !has_empty {
            return Err(ActionError::Blocked(Arc::from(
                "digsite_pan requires an empty or muddy panning tray",
            )));
        }
        let loc_tile = find_nearest_loc(
            &tick.cx.snapshot(),
            None,
            Some(PANNING_POINT_ID),
            Some("Panning point"),
            Some("Look"),
            Some(PANNING_POINT_TILE),
        )
        .map(|l| l.tile);
        let goal = ApproachGoal {
            tile: loc_tile.or(Some(PANNING_POINT_TILE)),
            radius: 3,
            require_reach: true,
            loc_id: Some(PANNING_POINT_ID),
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
        if let Some(tile) = loc_tile {
            let req = InteractReq::Loc {
                id: Some(PANNING_POINT_ID),
                x: tile.x,
                z: tile.z,
                level: tile.level,
                action: "Look".to_owned(),
            };
            if self.emit.send(tick.actions, &mut tick.cx, req) {
                self.cooldown_until = now.saturating_add(5);
            }
        }
        Ok(idle())
    }
}

fn find_item_slot(snapshot: &SnapshotView<'_>, item_id: i32) -> Option<i32> {
    snapshot
        .inventory()?
        .value
        .iter()
        .find(|r| r.count > 0 && r.def.id == item_id)
        .map(|r| r.slot)
}

fn has_item_id(snapshot: &SnapshotView<'_>, item_id: i32) -> bool {
    find_item_slot(snapshot, item_id).is_some()
}

#[derive(Default)]
pub struct DigsiteDigExec {
    approach: ApproachState,
    emit: PendingEmit,
    cooldown_until: u64,
}

impl DigsiteDigExec {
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
        let (done, chat_open, junk, trowel_slot) = {
            let snap = tick.cx.snapshot();
            (
                has_item_id(&snap, DIG_TALISMAN_ID),
                chat_is_open(&snap),
                find_dig_junk(&snap),
                find_item_slot(&snap, TROWEL_ID),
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
        if let Some((slot, id, name)) = junk {
            let req = InteractReq::Held {
                name,
                action: "Drop".to_owned(),
                target_item_id: Some(id),
                slot: Some(slot),
            };
            if self.emit.send(tick.actions, &mut tick.cx, req) {
                self.cooldown_until = now.saturating_add(2);
            }
            return Ok(idle());
        }
        self.dig_soil(trowel_slot, now, tick, walk_opts)
    }

    fn dig_soil(
        &mut self,
        trowel_slot: Option<i32>,
        now: u64,
        tick: &mut NativeTick<'_>,
        walk_opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        let Some(slot) = trowel_slot else {
            return Err(ActionError::Blocked(Arc::from(
                "digsite_dig requires a Trowel in inventory",
            )));
        };
        let loc_tile = find_nearest_loc(
            &tick.cx.snapshot(),
            None,
            Some(LEVEL3_SOIL_ID),
            Some("Soil"),
            None,
            Some(LEVEL3_SOIL_TILE),
        )
        .map(|l| l.tile);
        let goal = ApproachGoal {
            tile: loc_tile.or(Some(LEVEL3_SOIL_TILE)),
            radius: 3,
            require_reach: true,
            loc_id: Some(LEVEL3_SOIL_ID),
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
        if let Some(tile) = loc_tile {
            let req = InteractReq::UseOn {
                name: "Trowel".to_owned(),
                kind: "loc".to_owned(),
                target_name: Some("Soil".to_owned()),
                x: tile.x,
                z: tile.z,
                level: tile.level,
                index: None,
                source_item_id: Some(TROWEL_ID),
                source_item_slot: Some(slot),
                target_item_id: Some(LEVEL3_SOIL_ID),
                target_item_slot: None,
            };
            if self.emit.send(tick.actions, &mut tick.cx, req) {
                self.cooldown_until = now.saturating_add(5);
            }
        }
        Ok(idle())
    }
}

fn find_dig_junk(snapshot: &SnapshotView<'_>) -> Option<(i32, i32, String)> {
    let inv = snapshot.inventory()?.value;
    let occupied = inv.iter().filter(|r| r.count > 0).count();
    if occupied < 22 {
        return None;
    }
    let row = inv
        .iter()
        .find(|r| r.count > 0 && DIG_JUNK_IDS.contains(&r.def.id))?;
    let name = row.def.name.as_deref().unwrap_or("Item").to_owned();
    Some((row.slot, row.def.id, name))
}
