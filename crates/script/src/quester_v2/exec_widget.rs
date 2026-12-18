//! `WidgetExec` (`IfButton` / `UseWidgetOn` for spells, make-X, gliders, prayers)
//! and `WaitExec` (cutscene / chat / modal settle) for Quester v2.

use super::dialogue::{DialogueDrive, DialoguePoll};
use super::emit::PendingEmit;
use super::exec::{idle, latest_chat_seq, StepPoll};
use super::exec_interact::{close_open_modal, poll_approach, ApproachGoal, ApproachState};
use super::exec_lookup::{chat_is_open, find_nearest_ground, find_nearest_loc, find_npc};
use super::schema::{resolve_item_id, TargetKind};
use crate::interact::InteractReq;
use crate::native::{ActionContext, ActionError, NativeActions, WalkOptions};
use api::game_data::SelectedGameData;
use api::snapshot::SnapshotView;
use api::WorldTile;
use std::sync::Arc;

const MAX_WIDGET_RETRIES: u8 = 6;
const MAX_WIDGET_CHAT_TRIES: u32 = 12;
const MISSING_TARGET_TICKS: u64 = 45;

pub struct WidgetExec {
    pub component_id: i32,
    pub make_slot: Option<i32>,
    pub make_item_id: Option<i32>,
    pub target_kind: Option<TargetKind>,
    pub target: Option<String>,
    pub target_id: Option<i32>,
    pub tile: Option<WorldTile>,
    pub radius: i32,
    pub(super) approach: ApproachState,
    pub dialogue: Option<DialogueDrive>,
    pub choices: Vec<String>,
    pub repeat: Option<u32>,
    pub until_chat: Option<String>,
    pub start_chat_seq: Option<i32>,
    pub done_count: u32,
    pub accepted_tick: Option<u64>,
    pub arrived_tick: Option<u64>,
    pub retries: u8,
    pub(super) emit: PendingEmit,
}

pub struct WaitExec {
    pub ticks: u16,
    pub until_chat: Option<String>,
    pub close_modal: bool,
    pub start_tick: Option<u64>,
    pub start_chat_seq: Option<i32>,
    pub dialogue: Option<DialogueDrive>,
    pub(super) emit: PendingEmit,
}

impl WidgetExec {
    pub fn poll(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        selected: &SelectedGameData,
        walk_opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        if let Some(poll) = self.poll_emit(actions, cx)? {
            return Ok(poll);
        }
        if let Some(poll) = self.poll_active(actions, cx)? {
            return Ok(poll);
        }
        let goal = ApproachGoal {
            tile: self.tile,
            radius: self.radius,
            require_reach: self.target_kind == Some(TargetKind::Loc),
            loc_id: self.target_id,
        };
        if !poll_approach(&mut self.approach, goal, actions, cx, walk_opts)? {
            return Ok(idle());
        }
        self.dispatch(actions, cx, selected)
    }

    fn poll_emit(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
    ) -> Result<Option<StepPoll>, ActionError> {
        if !self.emit.busy() {
            return Ok(None);
        }
        match self.emit.poll(actions, cx) {
            None => Ok(Some(idle())),
            Some(true) => {
                self.accepted_tick = Some(cx.evidence().tick);
                self.done_count = self.done_count.saturating_add(1);
                if !self.choices.is_empty() {
                    self.dialogue = Some(DialogueDrive::new(self.choices.clone()));
                }
                Ok(Some(idle()))
            }
            Some(false) => {
                self.retries = self.retries.saturating_add(1);
                if self.retries > MAX_WIDGET_RETRIES {
                    return Err(ActionError::Blocked(Arc::from(format!(
                        "widget #{} rejected after {MAX_WIDGET_RETRIES} retries",
                        self.component_id
                    ))));
                }
                self.accepted_tick = None;
                self.dialogue = None;
                self.approach.reset();
                self.radius = self.radius.min(1);
                Ok(Some(idle()))
            }
        }
    }

    fn poll_active(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
    ) -> Result<Option<StepPoll>, ActionError> {
        if self.dialogue.is_some() {
            return self.poll_dialogue(actions, cx);
        }
        let snapshot = cx.snapshot();
        if chat_is_open(&snapshot) {
            self.dialogue = Some(DialogueDrive::new(self.choices.clone()));
            return Ok(Some(idle()));
        }
        let Some(accepted) = self.accepted_tick else {
            return Ok(None);
        };
        Ok(Some(self.poll_accepted(
            &snapshot,
            cx.evidence().tick,
            accepted,
        )))
    }

    fn poll_accepted(&mut self, snapshot: &SnapshotView<'_>, now: u64, accepted: u64) -> StepPoll {
        let elapsed = now.saturating_sub(accepted);
        if let Some(needle) = self.until_chat.as_deref() {
            let since = *self
                .start_chat_seq
                .get_or_insert_with(|| latest_chat_seq(snapshot));
            if chat_seen_since(snapshot, needle, since) {
                return StepPoll::Done;
            }
            return if elapsed >= 6 {
                self.after_chat_retry()
            } else {
                idle()
            };
        }
        if elapsed >= 3 {
            self.after_cycle()
        } else {
            idle()
        }
    }

    fn poll_dialogue(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
    ) -> Result<Option<StepPoll>, ActionError> {
        let Some(drive) = self.dialogue.as_mut() else {
            return Ok(None);
        };
        match drive.poll(actions, cx) {
            DialoguePoll::Working => Ok(Some(idle())),
            DialoguePoll::Done => {
                self.dialogue = None;
                let next = if self.accepted_tick.is_some() {
                    self.after_cycle()
                } else {
                    idle()
                };
                Ok(Some(next))
            }
            DialoguePoll::TimedOut => {
                self.dialogue = None;
                self.accepted_tick = None;
                self.retries = self.retries.saturating_add(1);
                if self.retries > MAX_WIDGET_RETRIES {
                    return Err(ActionError::Blocked(Arc::from(format!(
                        "widget #{} dialogue timed out",
                        self.component_id
                    ))));
                }
                Ok(Some(idle()))
            }
        }
    }

    fn dispatch(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        selected: &SelectedGameData,
    ) -> Result<StepPoll, ActionError> {
        let now = cx.evidence().tick;
        let arrived = *self.arrived_tick.get_or_insert(now);
        let snap = cx.snapshot();
        if self.until_chat.is_some() && self.start_chat_seq.is_none() {
            self.start_chat_seq = Some(latest_chat_seq(&snap));
        }
        let Some(req) = build_widget_req(self, selected, &snap) else {
            if now.saturating_sub(arrived) >= MISSING_TARGET_TICKS {
                return Err(ActionError::Blocked(Arc::from(format!(
                    "widget #{} target not found",
                    self.component_id
                ))));
            }
            return Ok(idle());
        };
        self.emit.send(actions, cx, req);
        Ok(idle())
    }

    fn after_cycle(&mut self) -> StepPoll {
        let target_count = self.repeat.unwrap_or(1).max(1);
        if self.done_count < target_count {
            self.accepted_tick = None;
            idle()
        } else {
            StepPoll::Done
        }
    }

    fn after_chat_retry(&mut self) -> StepPoll {
        if self.done_count >= MAX_WIDGET_CHAT_TRIES {
            StepPoll::Done
        } else {
            self.accepted_tick = None;
            idle()
        }
    }
}

impl WaitExec {
    pub fn poll(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
    ) -> Result<StepPoll, ActionError> {
        if self.emit.busy() {
            self.emit.poll(actions, cx);
            return Ok(idle());
        }
        if self.close_modal && close_open_modal(&mut self.emit, actions, cx) {
            return Ok(idle());
        }
        let now = cx.evidence().tick;
        let start = *self.start_tick.get_or_insert(now);
        let snapshot = cx.snapshot();
        let since_seq = *self
            .start_chat_seq
            .get_or_insert_with(|| latest_chat_seq(&snapshot));
        if self.dialogue.is_some() || chat_is_open(&snapshot) {
            let drive = self
                .dialogue
                .get_or_insert_with(|| DialogueDrive::new(Vec::new()));
            if !matches!(drive.poll(actions, cx), DialoguePoll::Working) {
                self.dialogue = None;
            }
            return Ok(idle());
        }
        if let Some(needle) = self.until_chat.as_deref() {
            if chat_seen_since(&snapshot, needle, since_seq) {
                return Ok(StepPoll::Done);
            }
        }
        if now.saturating_sub(start) >= u64::from(self.ticks) {
            return Ok(StepPoll::Done);
        }
        Ok(idle())
    }
}

fn chat_seen_since(snapshot: &SnapshotView<'_>, needle: &str, since_seq: i32) -> bool {
    let Some(lines) = snapshot.chat_lines(since_seq) else {
        return false;
    };
    let lower = needle.to_ascii_lowercase();
    let found = lines
        .value
        .iter()
        .any(|row| row.text.to_ascii_lowercase().contains(&lower));
    found
}

fn build_widget_req(
    exec: &WidgetExec,
    selected: &SelectedGameData,
    snapshot: &SnapshotView<'_>,
) -> Option<InteractReq> {
    let Some(kind) = exec.target_kind else {
        if let (Some(slot), Some(id)) = (exec.make_slot, exec.make_item_id) {
            return Some(InteractReq::MakePanel {
                id,
                slot,
                component: exec.component_id,
                operation: 1,
            });
        }
        return Some(InteractReq::IfButton {
            component_id: exec.component_id,
        });
    };
    match kind {
        TargetKind::Loc => build_widget_loc(exec, selected, snapshot),
        TargetKind::Npc => build_widget_npc(exec, selected, snapshot),
        TargetKind::Ground => build_widget_ground(exec, selected, snapshot),
        TargetKind::Item => build_widget_item(exec, selected, snapshot),
    }
}

fn build_widget_loc(
    exec: &WidgetExec,
    selected: &SelectedGameData,
    snapshot: &SnapshotView<'_>,
) -> Option<InteractReq> {
    let loc = find_nearest_loc(
        snapshot,
        Some(selected),
        exec.target_id,
        exec.target.as_deref(),
        None,
        exec.tile,
    )?;
    Some(InteractReq::UseWidgetOn {
        component_id: exec.component_id,
        kind: "loc".to_owned(),
        target_name: loc.name.clone(),
        x: loc.tile.x,
        z: loc.tile.z,
        level: loc.tile.level,
        index: None,
        target_id: Some(loc.id),
        target_item_id: Some(loc.id),
        target_item_slot: None,
    })
}

fn build_widget_npc(
    exec: &WidgetExec,
    selected: &SelectedGameData,
    snapshot: &SnapshotView<'_>,
) -> Option<InteractReq> {
    let npc = find_npc(
        snapshot,
        Some(selected),
        exec.target.as_deref().unwrap_or_default(),
        exec.target_id,
        exec.tile,
    )?;
    Some(InteractReq::UseWidgetOn {
        component_id: exec.component_id,
        kind: "npc".to_owned(),
        target_name: npc.name.clone(),
        x: npc.network.x,
        z: npc.network.z,
        level: npc.network.level,
        index: Some(npc.index as i32),
        target_id: npc.r#type.and_then(|t| i32::try_from(t).ok()),
        target_item_id: None,
        target_item_slot: None,
    })
}

fn build_widget_ground(
    exec: &WidgetExec,
    selected: &SelectedGameData,
    snapshot: &SnapshotView<'_>,
) -> Option<InteractReq> {
    let obj = find_nearest_ground(
        snapshot,
        Some(selected),
        exec.target_id,
        exec.target.as_deref(),
        exec.tile,
    )?;
    Some(InteractReq::UseWidgetOn {
        component_id: exec.component_id,
        kind: "obj".to_owned(),
        target_name: obj.def.name.clone(),
        x: obj.tile.x,
        z: obj.tile.z,
        level: obj.tile.level,
        index: None,
        target_id: Some(obj.def.id),
        target_item_id: Some(obj.def.id),
        target_item_slot: None,
    })
}

fn build_widget_item(
    exec: &WidgetExec,
    selected: &SelectedGameData,
    snapshot: &SnapshotView<'_>,
) -> Option<InteractReq> {
    let dst_id = match exec.target_id {
        Some(id) => Some(id),
        None => exec
            .target
            .as_deref()
            .and_then(|t| resolve_item_id(selected, t)),
    }?;
    let rows = snapshot.inventory()?;
    let dst = rows
        .value
        .iter()
        .find(|r| r.def.id == dst_id && r.count > 0)?;
    Some(InteractReq::UseWidgetOn {
        component_id: exec.component_id,
        kind: "held".to_owned(),
        target_name: dst.def.name.clone(),
        x: 0,
        z: 0,
        level: 0,
        index: None,
        target_id: Some(dst.def.id),
        target_item_id: Some(dst.def.id),
        target_item_slot: Some(dst.slot),
    })
}
