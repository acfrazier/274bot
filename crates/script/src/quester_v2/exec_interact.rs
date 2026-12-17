//! Interaction executors (`TalkExec`, `InteractExec`, `UseExec`) for Quester v2.

use super::dialogue::{DialogueDrive, DialoguePoll};
use super::emit::PendingEmit;
use super::exec::{idle, latest_chat_seq, StepPoll};
pub(super) use super::exec_approach::{
    close_open_modal, poll_approach, ApproachGoal, ApproachState,
};
use super::exec_lookup::{
    build_closed_container_open_req, build_interact_req, build_talk_req, build_use_on_req,
    chat_is_open, container_already_closed, container_already_open, find_nearest_loc, find_npc,
    has_source_item, op_matches, source_item_count,
};
use super::schema::{resolve_item_id, TargetKind};
use crate::native::{ActionContext, ActionError, NativeActions, WalkOptions};
use crate::reach::saw_cant_reach;
use api::game_data::SelectedGameData;
use api::snapshot::{LocView, SnapshotView};
use api::WorldTile;
use std::sync::Arc;

const MAX_ACTION_RETRIES: u8 = 6;
const MISSING_TARGET_TICKS: u64 = 45;
const MISSING_GATHER_TARGET_TICKS: u64 = 250;

pub struct TalkExec {
    pub npc: Option<String>,
    pub npc_id: Option<i32>,
    pub action: String,
    pub authored_tile: Option<WorldTile>,
    pub tile: Option<WorldTile>,
    pub radius: i32,
    pub(super) approach: ApproachState,
    pub dialogue: Option<DialogueDrive>,
    pub choices: Vec<String>,
    pub continue_only: bool,
    pub clicked_tick: Option<u64>,
    pub arrived_tick: Option<u64>,
    pub retries: u8,
    pub(super) emit: PendingEmit,
}

pub struct InteractExec {
    pub kind: TargetKind,
    pub name: Option<String>,
    pub id: Option<i32>,
    pub action: String,
    pub tile: Option<WorldTile>,
    pub radius: i32,
    pub(super) approach: ApproachState,
    pub dialogue: Option<DialogueDrive>,
    pub choices: Vec<String>,
    pub until_item: Option<String>,
    pub until_qty: i32,
    pub until_chat: Option<String>,
    pub start_chat_seq: Option<i32>,
    pub chat_attempts: u8,
    pub accepted_tick: Option<u64>,
    pub accepted_chat_seq: i32,
    pub last_tile: Option<WorldTile>,
    pub arrived_tick: Option<u64>,
    pub retries: u8,
    pub opening_container: bool,
    pub(super) emit: PendingEmit,
}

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
    pub has_skip_if: bool,
    pub pre_use_count: Option<i32>,
    pub uses_done: u32,
    pub(super) emit: PendingEmit,
}

impl TalkExec {
    pub fn poll(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        selected: &SelectedGameData,
        walk_opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        if self.poll_busy_emit(actions, cx, selected)? {
            return Ok(idle_working());
        }
        if self.dialogue.is_some() {
            return self.poll_dialogue(actions, cx, selected);
        }
        let goal = ApproachGoal {
            tile: self.tile,
            radius: self.radius,
            require_reach: true,
            loc_id: None,
        };
        if !poll_approach(&mut self.approach, goal, actions, cx, walk_opts)? {
            return Ok(idle_working());
        }
        if self.continue_only {
            self.dialogue = Some(DialogueDrive::new(self.choices.clone()));
            return Ok(idle_working());
        }
        self.try_talk_npc(actions, cx, selected)?;
        Ok(idle_working())
    }

    fn poll_busy_emit(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        selected: &SelectedGameData,
    ) -> Result<bool, ActionError> {
        if !self.emit.busy() {
            return Ok(false);
        }
        match self.emit.poll(actions, cx) {
            None => Ok(true),
            Some(true) => {
                self.dialogue = Some(DialogueDrive::new(self.choices.clone()));
                Ok(true)
            }
            Some(false) => {
                self.clicked_tick = None;
                self.dialogue = None;
                self.record_retry_and_tighten(&cx.snapshot(), selected, "talk action rejected")?;
                Ok(true)
            }
        }
    }

    fn poll_dialogue(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        selected: &SelectedGameData,
    ) -> Result<StepPoll, ActionError> {
        let Some(drive) = self.dialogue.as_mut() else {
            return Ok(idle_working());
        };
        match drive.poll(actions, cx) {
            DialoguePoll::Working => Ok(idle_working()),
            DialoguePoll::Done => Ok(StepPoll::Done),
            DialoguePoll::TimedOut => {
                self.dialogue = None;
                self.clicked_tick = None;
                self.record_retry_and_tighten(&cx.snapshot(), selected, "talk dialogue timed out")?;
                Ok(idle_working())
            }
        }
    }

    fn record_retry_and_tighten(
        &mut self,
        snapshot: &SnapshotView<'_>,
        selected: &SelectedGameData,
        reason: &str,
    ) -> Result<(), ActionError> {
        self.retries = self.retries.saturating_add(1);
        if self.retries > MAX_ACTION_RETRIES {
            let label = self.npc.as_deref().unwrap_or("NPC");
            return Err(ActionError::Blocked(Arc::from(format!(
                "{reason} for `{label}` after {MAX_ACTION_RETRIES} retries"
            ))));
        }
        if self.authored_tile.is_none() {
            if let Some(npc) = find_npc(
                snapshot,
                Some(selected),
                self.npc.as_deref().unwrap_or(""),
                self.npc_id,
                self.tile,
            ) {
                self.tile = Some(npc.tile);
            }
        }
        self.approach.reset();
        self.radius = self.radius.min(1);
        Ok(())
    }

    fn try_talk_npc(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        selected: &SelectedGameData,
    ) -> Result<(), ActionError> {
        if close_open_modal(&mut self.emit, actions, cx) {
            return Ok(());
        }
        let tick = cx.evidence().tick;
        let arrived = *self.arrived_tick.get_or_insert(tick);
        if self.clicked_tick == Some(tick) {
            return Ok(());
        }
        let npc_name = self.npc.as_deref().unwrap_or_default();
        let Some(req) = build_talk_req(self, &cx.snapshot(), selected) else {
            if tick.saturating_sub(arrived) >= MISSING_TARGET_TICKS {
                return Err(ActionError::Blocked(Arc::from(format!(
                    "NPC `{npc_name}` not found for talk step"
                ))));
            }
            return Ok(());
        };
        if self.emit.send(actions, cx, req) {
            self.clicked_tick = Some(tick);
        }
        Ok(())
    }
}

impl InteractExec {
    pub fn poll(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        selected: &SelectedGameData,
        walk_opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        if self.poll_busy_emit(actions, cx)? {
            return Ok(idle_working());
        }
        if let Some(poll) = self.poll_active_state(actions, cx, selected)? {
            return Ok(poll);
        }
        let goal = {
            let snap = cx.snapshot();
            let loc = self.preview_loc(selected, &snap);
            let is_door_op = self.kind == TargetKind::Loc
                && (op_matches(&self.action, "Knock-at")
                    || (op_matches(&self.action, "Open")
                        && is_door_or_gate_name(self.name.as_deref())));
            if is_door_op && self.tile.is_some() {
                ApproachGoal {
                    tile: self.tile,
                    radius: self.radius,
                    require_reach: false,
                    loc_id: None,
                }
            } else {
                ApproachGoal {
                    tile: loc.map(|l| l.tile).or(self.tile),
                    radius: self.radius,
                    require_reach: matches!(self.kind, TargetKind::Loc | TargetKind::Ground),
                    loc_id: loc.map(|l| l.id).or(self.id),
                }
            }
        };
        if !poll_approach(&mut self.approach, goal, actions, cx, walk_opts)? {
            return Ok(idle_working());
        }
        self.dispatch_interact(actions, cx, selected)
    }

    fn preview_loc<'a>(
        &self,
        selected: &SelectedGameData,
        snapshot: &'a SnapshotView<'_>,
    ) -> Option<&'a LocView> {
        if self.kind != TargetKind::Loc {
            return None;
        }
        let primary = find_nearest_loc(
            snapshot,
            Some(selected),
            self.id,
            self.name.as_deref(),
            Some(self.action.as_str()),
            self.tile,
        );
        let needs_open =
            op_matches(&self.action, "Search") || op_matches(&self.action, "Climb-down");
        if primary.is_some() || !needs_open {
            return primary;
        }
        find_nearest_loc(
            snapshot,
            Some(selected),
            self.id,
            self.name.as_deref(),
            Some("Open"),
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
                if !self.choices.is_empty() {
                    self.dialogue = Some(DialogueDrive::new(self.choices.clone()));
                }
                Ok(true)
            }
            Some(false) => {
                self.accepted_tick = None;
                self.opening_container = false;
                self.dialogue = None;
                self.approach.reset();
                self.radius = self.radius.min(1);
                self.bump_retry("interact action rejected")?;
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
        if self.kind != TargetKind::Item && saw_cant_reach(cx, self.accepted_chat_seq) {
            self.reset_for_reapproach();
            self.bump_retry("interact target unreachable")?;
            return Ok(Some(idle_working()));
        }
        Ok(Some(self.poll_settle(cx, accepted, selected)))
    }

    fn reset_for_reapproach(&mut self) {
        self.accepted_tick = None;
        self.opening_container = false;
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
            return idle_working();
        }
        let now = cx.evidence().tick;
        let here = snapshot.here().map(|h| h.value);
        if here.is_some() && here != self.last_tile {
            self.last_tile = here;
            self.accepted_tick = Some(now);
            return idle_working();
        }
        let settle = if self.opening_container {
            2
        } else {
            match self.kind {
                TargetKind::Loc | TargetKind::Npc => 5,
                TargetKind::Ground | TargetKind::Item => 3,
            }
        };
        if now.saturating_sub(accepted) < settle {
            return idle_working();
        }
        if self.opening_container {
            self.opening_container = false;
            self.accepted_tick = None;
            self.arrived_tick = None;
            idle_working()
        } else {
            self.after_interact_cycle(selected, &snapshot)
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
            DialoguePoll::Working => Ok(Some(idle_working())),
            DialoguePoll::Done => {
                self.dialogue = None;
                Ok(Some(self.after_interact_cycle(selected, &cx.snapshot())))
            }
            DialoguePoll::TimedOut => {
                self.dialogue = None;
                self.accepted_tick = None;
                self.approach.reset();
                self.radius = self.radius.min(1);
                self.bump_retry("interact dialogue timed out")?;
                Ok(Some(idle_working()))
            }
        }
    }

    fn bump_retry(&mut self, reason: &str) -> Result<(), ActionError> {
        self.retries = self.retries.saturating_add(1);
        if self.retries > MAX_ACTION_RETRIES {
            let label = self.name.as_deref().unwrap_or("target");
            return Err(ActionError::Blocked(Arc::from(format!(
                "{reason} for `{label}` ({}) after {MAX_ACTION_RETRIES} retries",
                self.action
            ))));
        }
        Ok(())
    }

    fn dispatch_interact(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        selected: &SelectedGameData,
    ) -> Result<StepPoll, ActionError> {
        if close_open_modal(&mut self.emit, actions, cx) {
            return Ok(idle_working());
        }
        let now = cx.evidence().tick;
        let arrived = *self.arrived_tick.get_or_insert(now);
        let snapshot = cx.snapshot();
        if self.start_chat_seq.is_none() {
            self.start_chat_seq = Some(latest_chat_seq(&snapshot));
        }
        let (req, opening) = match build_interact_req(self, selected, &snapshot) {
            Some(req) => (req, false),
            None => match build_closed_container_open_req(self, selected, &snapshot) {
                Some(open_req) => (open_req, true),
                None => {
                    if container_already_open(self, selected, &snapshot)
                        || container_already_closed(self, selected, &snapshot)
                    {
                        return Ok(StepPoll::Done);
                    }
                    let miss_budget = if self.until_item.is_some() {
                        MISSING_GATHER_TARGET_TICKS
                    } else {
                        MISSING_TARGET_TICKS
                    };
                    if now.saturating_sub(arrived) >= miss_budget {
                        let label = self.name.as_deref().unwrap_or("target");
                        return Err(ActionError::Blocked(Arc::from(format!(
                            "interact target `{label}` ({}) not found",
                            self.action
                        ))));
                    }
                    return Ok(idle_working());
                }
            },
        };
        self.opening_container = opening;
        self.arrived_tick = None;
        self.accepted_chat_seq = latest_chat_seq(&snapshot);
        self.emit.send(actions, cx, req);
        Ok(idle_working())
    }

    fn after_interact_cycle(
        &mut self,
        selected: &SelectedGameData,
        snapshot: &SnapshotView<'_>,
    ) -> StepPoll {
        if let Some(needle) = self.until_chat.as_deref() {
            let since = self.start_chat_seq.unwrap_or(self.accepted_chat_seq);
            let matched = chat_matches_since(snapshot, needle, since);
            if !matched && self.chat_attempts < 24 {
                self.chat_attempts = self.chat_attempts.saturating_add(1);
                self.accepted_tick = None;
                self.arrived_tick = None;
                return idle_working();
            }
        }
        let Some(item) = self.until_item.as_deref() else {
            return StepPoll::Done;
        };
        let have = resolve_item_id(selected, item)
            .and_then(|id| snapshot.stock().carried(id))
            .unwrap_or(0);
        if have >= self.until_qty {
            StepPoll::Done
        } else {
            self.accepted_tick = None;
            self.arrived_tick = None;
            idle_working()
        }
    }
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
            return Ok(idle_working());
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
            return Ok(idle_working());
        }
        self.dispatch_use(actions, cx, selected)?;
        Ok(idle_working())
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
            self.reset_for_reapproach();
            self.bump_retry("use target unreachable")?;
            return Ok(Some(idle_working()));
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
            return idle_working();
        }
        let now = cx.evidence().tick;
        let here = snapshot.here().map(|h| h.value);
        if here.is_some() && here != self.last_tile {
            self.last_tile = here;
            self.accepted_tick = Some(now);
            return idle_working();
        }
        let settle_ticks = match self.target_kind {
            TargetKind::Loc => 6,
            TargetKind::Item | TargetKind::Npc | TargetKind::Ground => 3,
        };
        if now.saturating_sub(accepted) >= settle_ticks {
            self.after_use_cycle(selected, &snapshot)
        } else {
            idle_working()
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
            DialoguePoll::Working => Ok(Some(idle_working())),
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
                Ok(Some(idle_working()))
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
    ) -> Result<(), ActionError> {
        if close_open_modal(&mut self.emit, actions, cx) {
            return Ok(());
        }
        let now = cx.evidence().tick;
        let arrived = *self.arrived_tick.get_or_insert(now);
        let snapshot = cx.snapshot();
        let Some(req) = build_use_on_req(self, selected, &snapshot) else {
            if now.saturating_sub(arrived) >= MISSING_TARGET_TICKS {
                let target = self.target.as_deref().unwrap_or("target");
                return Err(ActionError::Blocked(Arc::from(format!(
                    "use `{}` on `{target}` target/item not found",
                    self.item
                ))));
            }
            return Ok(());
        };
        self.pre_use_count = Some(source_item_count(selected, &self.item, &snapshot));
        self.accepted_chat_seq = latest_chat_seq(&snapshot);
        self.emit.send(actions, cx, req);
        Ok(())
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
            None | Some(1) => {
                if self.target_kind == TargetKind::Item && self.retries < MAX_ACTION_RETRIES {
                    let held = source_item_count(selected, &self.item, snapshot);
                    let unconsumed = self.pre_use_count.is_some_and(|before| held >= before);
                    if unconsumed && held > 0 {
                        self.retries = self.retries.saturating_add(1);
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            }
            Some(0) => {
                let held = source_item_count(selected, &self.item, snapshot);
                let consumed = self.pre_use_count.is_some_and(|before| held < before);
                held > 0 && (self.has_skip_if || consumed)
            }
            Some(n) => self.uses_done < n && has_source_item(selected, &self.item, snapshot),
        };
        if continue_repeat {
            self.accepted_tick = None;
            self.arrived_tick = None;
            return idle_working();
        }
        StepPoll::Done
    }
}

const fn idle_working() -> StepPoll {
    idle()
}

fn is_door_or_gate_name(name: Option<&str>) -> bool {
    let Some(raw) = name else {
        return false;
    };
    let lower = raw.to_ascii_lowercase();
    lower.contains("door") || lower.contains("gate") || lower.contains("barrier")
}

fn chat_matches_since(snapshot: &SnapshotView<'_>, needle: &str, since_seq: i32) -> bool {
    let Some(lines) = snapshot.chat_lines(since_seq) else {
        return false;
    };
    let parts: Vec<String> = needle
        .split('|')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    for row in lines.value.iter() {
        let lower = row.text.to_ascii_lowercase();
        if parts.iter().any(|p| lower.contains(p)) {
            return true;
        }
    }
    false
}
