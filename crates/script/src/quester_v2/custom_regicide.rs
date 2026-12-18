//! Coal-tar distillation still widget solver for Regicide (`custom: "regicide_still"`).
//!
//! Reads live pressure/heat/valve/tar bitfields from varp 331 and progress from
//! varp 330 (`still_progress:118-184`), operating the valve, tar, and coal
//! buttons until naphtha (`3221`) is produced.

use super::emit::PendingEmit;
use super::exec::{idle, StepPoll};
use super::exec_approach::{poll_approach, ApproachGoal, ApproachState};
use super::exec_lookup::find_nearest_loc;
use crate::interact::InteractReq;
use crate::native::{ActionError, NativeTick, WalkOptions};
use api::snapshot::SnapshotView;
use api::WorldTile;

const STILL_MODAL: i32 = 4919;
const STILL_LOC_ID: i32 = 4026;
const STILL_TILE: WorldTile = WorldTile {
    x: 2927,
    z: 3212,
    level: 0,
};
const COAL_ID: i32 = 453;
const BARREL_TAR_ID: i32 = 3220;
const NAPHTHA_ID: i32 = 3221;
const CONFIRM_TIMEOUT_TICKS: u64 = 45;

#[derive(Default)]
pub struct RegicideStillExec {
    emit: PendingEmit,
    approach: ApproachState,
    sent: u64,
    waiting: Option<Change>,
    previous_heat: Option<u32>,
    fired_at: Option<u32>,
    opened: bool,
}

enum Change {
    Fill,
    Valve(u32),
    Tar(u32),
    Coal(i32),
    Close,
}

struct Gauges {
    total: i32,
    pressure: u32,
    heat: u32,
    valve: u32,
    tar: u32,
    coal: i32,
}

impl Gauges {
    fn read(snap: &SnapshotView<'_>) -> Option<Self> {
        let rows = snap.varps()?.value;
        let settings = rows.iter().find(|v| v.index == 331)?.value as u32;
        let total = rows.iter().find(|v| v.index == 330)?.value;
        let needle = |bits: u32| bits.is_power_of_two().then_some(bits.trailing_zeros());
        Some(Self {
            total,
            pressure: needle(settings & 8191)?,
            heat: needle((settings >> 13) & 8191)?,
            valve: needle((settings >> 26) & 7)?,
            tar: needle(settings >> 29)?,
            coal: snap.stock().held(COAL_ID)?,
        })
    }

    fn confirmed(&self, change: &Change) -> bool {
        match *change {
            Change::Fill => true,
            Change::Valve(old) => self.valve != old,
            Change::Tar(old) => self.tar != old,
            Change::Coal(old) => self.coal < old,
            Change::Close => false,
        }
    }
}

impl RegicideStillExec {
    pub fn poll(
        &mut self,
        tick: &mut NativeTick<'_>,
        walk_opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        if self.emit.busy() {
            if self.emit.poll(tick.actions, &mut tick.cx) == Some(false) {
                return Err(blocked("Regicide still action rejected"));
            }
            return Ok(idle());
        }
        let now = tick.cx.evidence().tick;
        if self.waiting.is_some() && now.saturating_sub(self.sent) > CONFIRM_TIMEOUT_TICKS {
            return Err(blocked(
                "Still command unconfirmed: check settings, coal and barrel",
            ));
        }
        let active = tick
            .cx
            .snapshot()
            .main_modal()
            .is_some_and(|m| m.value.root == STILL_MODAL);
        if !active {
            return self.poll_closed(tick, walk_opts);
        }
        self.opened = true;
        self.poll_open(tick)
    }

    fn poll_open(&mut self, tick: &mut NativeTick<'_>) -> Result<StepPoll, ActionError> {
        let snap = tick.cx.snapshot();
        let Some(g) = Gauges::read(&snap).filter(|g| self.is_confirmed(g)) else {
            return Ok(idle());
        };
        self.waiting = None;
        if g.total >= 26 && snap.stock().free_slots() == Some(0) {
            return Err(blocked("Still needs a free slot before closing"));
        }
        if let Some((component_id, change)) = self.next_button(&g)? {
            if self.emit.send(
                tick.actions,
                &mut tick.cx,
                InteractReq::IfButton { component_id },
            ) {
                self.waiting = Some(change);
                self.sent = tick.cx.evidence().tick;
            }
        }
        Ok(idle())
    }

    fn poll_closed(
        &mut self,
        tick: &mut NativeTick<'_>,
        walk_opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        let snap = tick.cx.snapshot();
        if snap.stock().held(NAPHTHA_ID).unwrap_or(0) > 0 {
            return Ok(StepPoll::Done);
        }
        if self.waiting.is_some() {
            return Ok(idle());
        }
        if self.opened || snap.stock().held(BARREL_TAR_ID).unwrap_or(0) <= 0 {
            return Err(blocked(
                "Still closed without naphtha; refill barrel with tar",
            ));
        }
        let goal = ApproachGoal {
            tile: Some(STILL_TILE),
            radius: 1,
            require_reach: true,
            loc_id: Some(STILL_LOC_ID),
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
        let req = build_fill_req(&tick.cx.snapshot())?;
        if self.emit.send(tick.actions, &mut tick.cx, req) {
            self.waiting = Some(Change::Fill);
            self.sent = tick.cx.evidence().tick;
        }
        Ok(idle())
    }

    fn is_confirmed(&self, g: &Gauges) -> bool {
        self.waiting.as_ref().is_none_or(|c| g.confirmed(c))
    }

    fn next_button(&mut self, g: &Gauges) -> Result<Option<(i32, Change)>, ActionError> {
        let cmd = match (g.total, g.valve, g.tar) {
            (26.., _, _) => Some((5030, Change::Close)),
            (_, 0, _) => Some((6174, Change::Valve(0))),
            (_, 2, _) if g.pressure == 0 => Some((6173, Change::Valve(2))),
            (_, _, 0 | 1) => Some((6176, Change::Tar(g.tar))),
            _ if self.needs_coal(g.heat) => Some((5061, Change::Coal(g.coal))),
            _ => None,
        };
        if matches!(cmd, Some((5061, Change::Coal(0)))) {
            return Err(blocked("Still ran out of coal before reaching 26"));
        }
        Ok(cmd)
    }

    fn needs_coal(&mut self, heat: u32) -> bool {
        let previous = self.previous_heat.replace(heat);
        if previous == Some(heat) {
            return false;
        }
        let fired = self.fired_at.take();
        let feed = heat == 0
            || matches!((fired, heat), (Some(0), 1) | (Some(1), 4))
            || (heat <= 6 && previous.is_some_and(|h| h > heat));
        if feed {
            self.fired_at = Some(heat);
        }
        feed
    }
}

fn build_fill_req(snap: &SnapshotView<'_>) -> Result<InteractReq, ActionError> {
    let inv = snap
        .inventory()
        .ok_or_else(|| blocked("Inventory unavailable for Regicide still"))?;
    let barrel = inv
        .value
        .iter()
        .find(|row| row.def.id == BARREL_TAR_ID && row.count > 0)
        .ok_or_else(|| blocked("Barrel of coal tar missing from inventory"))?;
    let loc = find_nearest_loc(snap, None, Some(STILL_LOC_ID), None, None, Some(STILL_TILE))
        .ok_or_else(|| blocked("Fractionalising still not found in scene"))?;
    Ok(InteractReq::UseOn {
        name: barrel
            .def
            .name
            .clone()
            .unwrap_or_else(|| "Barrel of coal tar".to_owned()),
        kind: "loc".to_owned(),
        target_name: loc.name.clone(),
        x: loc.tile.x,
        z: loc.tile.z,
        level: loc.tile.level,
        index: None,
        source_item_id: Some(BARREL_TAR_ID),
        source_item_slot: Some(barrel.slot),
        target_item_id: Some(loc.id),
        target_item_slot: None,
    })
}

fn blocked(message: &'static str) -> ActionError {
    ActionError::Blocked(message.into())
}
