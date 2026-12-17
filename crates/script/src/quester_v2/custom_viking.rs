//! Draugen talisman tracker and hunt handler for Fremennik Trials (`custom: "viking_draugen"`).
//!
//! Clicks `Locate` on `viking_draugen_talisman_uncharged`, parses the cardinal
//! guidance message from `viking_sigil.rs2`, walks in that direction until the
//! Draugen spawns, then defeats it via [`CombatStepRunner`] until the charged
//! `viking_draugen_talisman` is in inventory.

use super::combat::{CombatStepArgs, CombatStepPoll, CombatStepRunner};
use super::emit::PendingEmit;
use super::exec::{idle, latest_chat_seq, StepPoll};
use super::exec_interact::{poll_approach, ApproachGoal, ApproachState};
use super::schema::resolve_item_id;
use crate::interact::InteractReq;
use crate::native::{ActionError, NativeTick, WalkOptions};
use api::game_data::SelectedGameData;
use api::snapshot::SnapshotView;
use api::WorldTile;
use std::sync::Arc;

const HOP_TILES: i32 = 14;

pub struct VikingDraugenExec {
    uncharged_id: i32,
    charged_id: i32,
    walk_target: Option<WorldTile>,
    approach: ApproachState,
    combat: Option<CombatStepRunner>,
    emit: PendingEmit,
    chat_seq: i32,
    await_locate_tick: Option<u64>,
}

impl VikingDraugenExec {
    pub fn new(selected: &SelectedGameData) -> Result<Self, ActionError> {
        let uncharged_id = resolve_item_id(selected, "viking_draugen_talisman_uncharged")
            .ok_or_else(|| ActionError::Blocked("uncharged draugen talisman missing".into()))?;
        let charged_id = resolve_item_id(selected, "viking_draugen_talisman")
            .ok_or_else(|| ActionError::Blocked("charged draugen talisman missing".into()))?;
        Ok(Self {
            uncharged_id,
            charged_id,
            walk_target: None,
            approach: ApproachState::default(),
            combat: None,
            emit: PendingEmit::new(),
            chat_seq: 0,
            await_locate_tick: None,
        })
    }

    pub fn poll(
        &mut self,
        tick: &mut NativeTick<'_>,
        selected: &Arc<SelectedGameData>,
        walk_opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        if self.emit.busy() {
            self.emit.poll(tick.actions, &mut tick.cx);
            return Ok(idle());
        }
        let snapshot = tick.cx.snapshot();
        if snapshot.stock().carried(self.charged_id).unwrap_or(0) > 0 {
            return Ok(StepPoll::Done);
        }
        if let Some(poll) = self.poll_combat_if_active(tick, selected, walk_opts)? {
            return Ok(poll);
        }
        if has_live_draugen(&snapshot) {
            self.start_draugen_combat(&snapshot);
            return Ok(idle());
        }
        if let Some(target) = self.walk_target {
            return self.poll_hop(target, tick, walk_opts);
        }
        self.poll_locate(tick, &snapshot)
    }

    fn poll_combat_if_active(
        &mut self,
        tick: &mut NativeTick<'_>,
        selected: &Arc<SelectedGameData>,
        walk_opts: WalkOptions,
    ) -> Result<Option<StepPoll>, ActionError> {
        let Some(runner) = self.combat.as_mut() else {
            return Ok(None);
        };
        match runner.poll(tick.actions, &mut tick.cx, selected, walk_opts)? {
            CombatStepPoll::Working { in_combat, neural } => {
                Ok(Some(StepPoll::Working { in_combat, neural }))
            }
            CombatStepPoll::Done | CombatStepPoll::Failed(_) => {
                self.combat = None;
                Ok(Some(idle()))
            }
        }
    }

    fn start_draugen_combat(&mut self, snapshot: &SnapshotView<'_>) {
        let tile = snapshot
            .here()
            .map(|h| [h.value.x, h.value.z, h.value.level]);
        self.walk_target = None;
        self.await_locate_tick = None;
        self.combat = Some(CombatStepRunner::new(CombatStepArgs {
            npc_name: Some("The Draugen".to_owned()),
            npc_id: None,
            tile,
            radius: 12,
            use_neural: false,
            loot_item: None,
            kill_count: 1,
            budget_ticks: 600,
        }));
    }

    fn poll_hop(
        &mut self,
        target: WorldTile,
        tick: &mut NativeTick<'_>,
        walk_opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        let goal = ApproachGoal {
            tile: Some(target),
            radius: 6,
            require_reach: false,
            loc_id: None,
        };
        match poll_approach(
            &mut self.approach,
            goal,
            tick.actions,
            &mut tick.cx,
            walk_opts,
        ) {
            Ok(true) | Err(_) => {
                self.walk_target = None;
                self.approach.reset();
            }
            Ok(false) => {}
        }
        Ok(idle())
    }

    fn poll_locate(
        &mut self,
        tick: &mut NativeTick<'_>,
        snapshot: &SnapshotView<'_>,
    ) -> Result<StepPoll, ActionError> {
        let now = tick.cx.evidence().tick;
        if let Some(sent) = self.await_locate_tick {
            if let Some((dx, dz)) = parse_locate_direction(snapshot, self.chat_seq) {
                self.await_locate_tick = None;
                if let Some(here) = snapshot.here().map(|h| h.value) {
                    self.walk_target = Some(clamped_hop(here, dx, dz));
                }
                return Ok(idle());
            }
            if now.saturating_sub(sent) < 4 {
                return Ok(idle());
            }
            self.await_locate_tick = None;
        }
        let Some(req) = build_locate_req(snapshot, self.uncharged_id) else {
            return Err(ActionError::Blocked(
                "viking_draugen_talisman_uncharged not in inventory".into(),
            ));
        };
        self.chat_seq = latest_chat_seq(snapshot);
        if self.emit.send(tick.actions, &mut tick.cx, req) {
            self.await_locate_tick = Some(now);
        }
        Ok(idle())
    }
}

fn has_live_draugen(snapshot: &SnapshotView<'_>) -> bool {
    let Some(npcs) = snapshot.npcs() else {
        return false;
    };
    for npc in npcs.value {
        if npc.r#type == Some(1279) {
            return true;
        }
    }
    false
}

fn build_locate_req(snapshot: &SnapshotView<'_>, item_id: i32) -> Option<InteractReq> {
    let rows = snapshot.inventory()?;
    let row = rows
        .value
        .iter()
        .find(|r| r.def.id == item_id && r.count > 0)?;
    Some(InteractReq::Held {
        name: row
            .def
            .name
            .clone()
            .unwrap_or_else(|| "Hunter's talisman".to_owned()),
        action: "Locate".to_owned(),
        slot: Some(row.slot),
        target_item_id: Some(row.def.id),
    })
}

fn parse_locate_direction(snapshot: &SnapshotView<'_>, since_seq: i32) -> Option<(i32, i32)> {
    let lines = snapshot.chat_lines(since_seq)?;
    let mut latest = None;
    for row in lines.value.iter() {
        let lower = row.text.to_ascii_lowercase();
        if !lower.contains("talisman guides you") {
            continue;
        }
        if let Some(dir) = direction_from_text(&lower) {
            latest = Some(dir);
        }
    }
    latest
}

fn direction_from_text(lower: &str) -> Option<(i32, i32)> {
    const DIRS: &[(&str, (i32, i32))] = &[
        ("north-west", (-1, 1)),
        ("south-west", (-1, -1)),
        ("north-east", (1, 1)),
        ("south-east", (1, -1)),
        ("north", (0, 1)),
        ("south", (0, -1)),
        ("east", (1, 0)),
        ("west", (-1, 0)),
    ];
    DIRS.iter()
        .find(|(word, _)| lower.contains(word))
        .map(|(_, dir)| *dir)
}

fn clamped_hop(here: WorldTile, dx: i32, dz: i32) -> WorldTile {
    WorldTile {
        x: (here.x + dx * HOP_TILES).clamp(2620, 2745),
        z: (here.z + dz * HOP_TILES).clamp(3545, 3725),
        level: here.level,
    }
}
