//! Item-use executor (`UseExec`) for Quester.

use super::dialogue::{DialogueDrive, DialoguePoll};
use super::emit::PendingEmit;
use super::exec::{idle, latest_chat_seq, StepPoll};
use super::exec_approach::{close_open_modal, poll_approach, ApproachGoal, ApproachState};
use super::exec_lookup::{
    build_use_on_req, chat_is_open, find_nearest_loc, has_source_item, source_item_count,
};
use super::schema::TargetKind;
use crate::native::{ActionContext, ActionError, NativeActions, WalkOptions};
use crate::reach::saw_cant_reach;
use api::game_data::SelectedGameData;
use api::snapshot::{LocView, SnapshotView};
use api::WorldTile;
use std::sync::Arc;

const MAX_ACTION_RETRIES: u8 = 6;
const MISSING_TARGET_TICKS: u64 = 45;
const MISSING_REPEAT_NPC_TICKS: u64 = 150;

pub struct UseExec {
    pub item: String,
    pub target_kind: TargetKind,
    pub target: Option<String>,
    pub target_id: Option<i32>,
    pub tile: Option<WorldTile>,
    pub radius: i32,
    pub(super) approach: ApproachState,
    pub dialogue: Option<DialogueDrive>,
    pub choices: Vec<String>,
    pub accepted_tick: Option<u64>,
    pub accepted_chat_seq: i32,
    pub last_tile: Option<WorldTile>,
    pub arrived_tick: Option<u64>,
    pub retries: u8,
    pub repeat: Option<u32>,
    pub skip_if_missing: bool,
    pub has_skip_if: bool,
    pub pre_use_count: Option<i32>,
    pub pre_target_count: Option<i32>,
    pub uses_done: u32,
    pub last_npc_index: Option<i32>,
    pub unreachable_npcs: Vec<i32>,
    pub(super) emit: PendingEmit,
}

impl UseExec {
    pub fn poll(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        selected: &SelectedGameData,
        walk_opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        if self.poll_busy_emit(actions, cx)? {
            return Ok(idle());
        }
        if let Some(poll) = self.poll_active_state(actions, cx, selected)? {
            return Ok(poll);
        }
        if self.repeat_exhausted(selected, &cx.snapshot()) {
            return Ok(StepPoll::Done);
        }
        let goal = {
            let snap = cx.snapshot();
            let loc = self.preview_loc(selected, &snap);
            ApproachGoal {
                tile: loc.map(|l| l.tile).or(self.tile),
                radius: self.radius,
                require_reach: self.target_kind == TargetKind::Loc && self.radius <= 4,
                loc_id: loc.map(|l| l.id).or(self.target_id),
            }
        };
        if !poll_approach(&mut self.approach, goal, actions, cx, walk_opts)? {
            return Ok(idle());
        }
        self.dispatch_use(actions, cx, selected)
    }

    fn preview_loc<'a>(
        &self,
        selected: &SelectedGameData,
        snapshot: &'a SnapshotView<'_>,
    ) -> Option<&'a LocView> {
        if self.target_kind != TargetKind::Loc {
            return None;
        }
        find_nearest_loc(
            snapshot,
            Some(selected),
            self.target_id,
            self.target.as_deref(),
            None,
            self.tile,
        )
    }

    fn poll_busy_emit(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
    ) -> Result<bool, ActionError> {
        if !self.emit.busy() {
            return Ok(false);
        }
        match self.emit.poll(actions, cx) {
            None => Ok(true),
            Some(true) => {
                let snap = cx.snapshot();
                self.accepted_tick = Some(cx.evidence().tick);
                self.last_tile = snap.here().map(|h| h.value);
                self.uses_done = self.uses_done.saturating_add(1);
                if !self.choices.is_empty() {
                    self.dialogue = Some(DialogueDrive::new(self.choices.clone()));
                }
                Ok(true)
            }
            Some(false) => {
                self.accepted_tick = None;
                self.dialogue = None;
                self.approach.reset();
                self.radius = self.radius.min(1);
                self.bump_retry("use action rejected")?;
                Ok(true)
            }
        }
    }

    fn poll_active_state(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        selected: &SelectedGameData,
    ) -> Result<Option<StepPoll>, ActionError> {
        if self.dialogue.is_some() {
            return self.poll_dialogue_branch(actions, cx, selected);
        }
        let Some(accepted) = self.accepted_tick else {
            return Ok(None);
        };
        if self.target_kind != TargetKind::Item && saw_cant_reach(cx, self.accepted_chat_seq) {
            if self.target_kind == TargetKind::Npc {
                if let Some(index) = self.last_npc_index.take() {
                    if !self.unreachable_npcs.contains(&index) {
                        self.unreachable_npcs.push(index);
                    }
                }
            }
            self.reset_for_reapproach();
            self.bump_retry("use target unreachable")?;
            return Ok(Some(idle()));
        }
        Ok(Some(self.poll_settle(cx, accepted, selected)))
    }

    fn reset_for_reapproach(&mut self) {
        self.accepted_tick = None;
        self.uses_done = self.uses_done.saturating_sub(1);
        self.approach.reset();
        self.radius = self.radius.min(1);
    }

    fn poll_settle(
        &mut self,
        cx: &ActionContext<'_>,
        accepted: u64,
        selected: &SelectedGameData,
    ) -> StepPoll {
        let snapshot = cx.snapshot();
        if chat_is_open(&snapshot) {
            self.dialogue = Some(DialogueDrive::new(self.choices.clone()));
            return idle();
        }
        let now = cx.evidence().tick;
        let here = snapshot.here().map(|h| h.value);
        if here.is_some() && here != self.last_tile {
            self.last_tile = here;
            self.accepted_tick = Some(now);
            return idle();
        }
        let settle_ticks = match self.target_kind {
            TargetKind::Loc => 6,
            TargetKind::Item | TargetKind::Npc | TargetKind::Ground => 3,
        };
        if now.saturating_sub(accepted) >= settle_ticks {
            self.after_use_cycle(selected, &snapshot)
        } else {
            idle()
        }
    }

    fn poll_dialogue_branch(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        selected: &SelectedGameData,
    ) -> Result<Option<StepPoll>, ActionError> {
        let Some(drive) = self.dialogue.as_mut() else {
            return Ok(None);
        };
        match drive.poll(actions, cx) {
            DialoguePoll::Working => Ok(Some(idle())),
            DialoguePoll::Done => {
                self.dialogue = None;
                Ok(Some(self.after_use_cycle(selected, &cx.snapshot())))
            }
            DialoguePoll::TimedOut => {
                self.dialogue = None;
                self.accepted_tick = None;
                self.uses_done = self.uses_done.saturating_sub(1);
                self.approach.reset();
                self.radius = self.radius.min(1);
                self.bump_retry("use dialogue timed out")?;
                Ok(Some(idle()))
            }
        }
    }

    fn bump_retry(&mut self, reason: &str) -> Result<(), ActionError> {
        self.retries = self.retries.saturating_add(1);
        if self.retries > MAX_ACTION_RETRIES {
            return Err(ActionError::Blocked(Arc::from(format!(
                "{reason} for `{}` after {MAX_ACTION_RETRIES} retries",
                self.item
            ))));
        }
        Ok(())
    }

    fn repeat_exhausted(&self, selected: &SelectedGameData, snapshot: &SnapshotView<'_>) -> bool {
        self.repeat == Some(0)
            && self.uses_done > 0
            && !has_source_item(selected, &self.item, snapshot)
    }

    fn dispatch_use(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        selected: &SelectedGameData,
    ) -> Result<StepPoll, ActionError> {
        if close_open_modal(&mut self.emit, actions, cx) {
            return Ok(idle());
        }
        let now = cx.evidence().tick;
        let arrived = *self.arrived_tick.get_or_insert(now);
        let snapshot = cx.snapshot();
        let Some(req) = build_use_on_req(self, selected, &snapshot) else {
            if self.skip_if_missing && now.saturating_sub(arrived) >= 4 {
                return Ok(StepPoll::Done);
            }
            let missing_limit = if self.target_kind == TargetKind::Npc && self.repeat == Some(0) {
                MISSING_REPEAT_NPC_TICKS
            } else {
                MISSING_TARGET_TICKS
            };
            if now.saturating_sub(arrived) >= missing_limit {
                let target = self.target.as_deref().unwrap_or("target");
                let held = source_item_count(selected, &self.item, &snapshot);
                let detail = if held <= 0 {
                    format!("source item `{}` not held in inventory", self.item)
                } else {
                    format!(
                        "use `{}` (held={held}) on `{target}` (id={:?}) target not found in scene",
                        self.item, self.target_id
                    )
                };
                return Err(ActionError::Blocked(Arc::from(detail)));
            }
            return Ok(idle());
        };
        self.pre_use_count = Some(source_item_count(selected, &self.item, &snapshot));
        self.pre_target_count = if self.target_kind == TargetKind::Item {
            self.target
                .as_deref()
                .map(|t| source_item_count(selected, t, &snapshot))
        } else {
            None
        };
        self.last_npc_index = match &req {
            crate::interact::InteractReq::UseOn { kind, index, .. } if kind == "npc" => *index,
            _ => None,
        };
        self.accepted_chat_seq = latest_chat_seq(&snapshot);
        self.emit.send(actions, cx, req);
        Ok(idle())
    }

    #[cfg(test)]
    pub(super) fn after_use_cycle_for_test(
        &mut self,
        selected: &SelectedGameData,
        snapshot: &SnapshotView<'_>,
    ) -> StepPoll {
        self.after_use_cycle(selected, snapshot)
    }

    fn after_use_cycle(
        &mut self,
        selected: &SelectedGameData,
        snapshot: &SnapshotView<'_>,
    ) -> StepPoll {
        let continue_repeat = match self.repeat {
            None | Some(1) => self.should_retry_unconsumed_item_use(selected, snapshot),
            Some(0) => {
                let held = source_item_count(selected, &self.item, snapshot);
                let consumed = self.pre_use_count.is_some_and(|before| held < before);
                let target_ok = self.target_kind != TargetKind::Item
                    || self
                        .target
                        .as_deref()
                        .is_some_and(|t| has_source_item(selected, t, snapshot));
                held > 0 && target_ok && (self.has_skip_if || consumed)
            }
            Some(n) => {
                let target_ok = self.target_kind != TargetKind::Item
                    || self
                        .target
                        .as_deref()
                        .is_some_and(|t| has_source_item(selected, t, snapshot));
                self.uses_done < n && has_source_item(selected, &self.item, snapshot) && target_ok
            }
        };
        if continue_repeat {
            if !matches!(self.repeat, None | Some(1)) {
                self.retries = 0;
                self.unreachable_npcs.clear();
            }
            self.accepted_tick = None;
            self.arrived_tick = None;
            return idle();
        }
        StepPoll::Done
    }

    fn should_retry_unconsumed_item_use(
        &mut self,
        selected: &SelectedGameData,
        snapshot: &SnapshotView<'_>,
    ) -> bool {
        if self.target_kind != TargetKind::Item || self.retries >= MAX_ACTION_RETRIES {
            return false;
        }
        let held = source_item_count(selected, &self.item, snapshot);
        let src_unchanged = self.pre_use_count.is_some_and(|before| held >= before);
        let tgt_held = self
            .target
            .as_deref()
            .map_or(0, |t| source_item_count(selected, t, snapshot));
        let tgt_unchanged = self
            .pre_target_count
            .is_some_and(|before| tgt_held >= before);
        if src_unchanged && tgt_unchanged && held > 0 && tgt_held > 0 {
            self.retries = self.retries.saturating_add(1);
            true
        } else {
            false
        }
    }
}
