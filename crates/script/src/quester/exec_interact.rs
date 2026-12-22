//! Interaction executors (`TalkExec`, `InteractExec`, `UseExec`) for Quester.

use super::dialogue::{DialogueDrive, DialoguePoll};
use super::emit::PendingEmit;
use super::exec::{idle, latest_chat_seq, StepPoll};
pub(super) use super::exec_approach::{
    close_open_modal, poll_approach, ApproachGoal, ApproachState,
};
use super::exec_lookup::{
    build_closed_container_open_req, build_interact_req, build_talk_req, chat_is_open,
    container_already_closed, container_already_open, find_nearest_loc, find_npc, op_matches,
};
use super::exec_skip::in_box;
pub use super::exec_use::UseExec;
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
    pub until_dialog: Option<String>,
    pub until_item: Option<String>,
    pub item_attempts: u8,
    pub clicked_tick: Option<TalkClick>,
    pub arrived_tick: Option<u64>,
    pub retries: u8,
    pub(super) emit: PendingEmit,
}

#[derive(Clone, Copy)]
pub struct TalkClick {
    pub tick: u64,
    pub chat_seq: i32,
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
    pub until_in_area: Option<[i32; 5]>,
    pub until_not_in_area: Option<[i32; 5]>,
    pub drop_items: Vec<String>,
    pub start_chat_seq: Option<i32>,
    pub chat_attempts: u8,
    pub area_attempts: u8,
    pub accepted_tick: Option<u64>,
    pub accepted_chat_seq: i32,
    pub last_tile: Option<WorldTile>,
    pub arrived_tick: Option<u64>,
    pub retries: u8,
    pub opening_container: bool,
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
        if self.poll_busy_emit(actions, cx, selected)?
            && (self.emit.busy() || self.dialogue.is_none() || !cx.may_continue_this_tick())
        {
            return Ok(idle_working());
        }
        if self.recover_cant_reach(cx, selected)? {
            return Ok(idle_working());
        }
        if self.dialogue.is_some() {
            return self.poll_dialogue(actions, cx, selected);
        }
        let goal = ApproachGoal {
            tile: self.tile,
            radius: self.radius.min(1),
            require_reach: true,
            loc_id: None,
        };
        if !poll_approach(&mut self.approach, goal, actions, cx, walk_opts)? {
            return Ok(idle_working());
        }
        if self.continue_only {
            self.dialogue = Some(
                DialogueDrive::new(self.choices.clone())
                    .with_until_dialog(self.until_dialog.clone()),
            );
            if cx.may_continue_this_tick() {
                self.poll_dialogue(actions, cx, selected)
            } else {
                Ok(idle_working())
            }
        } else {
            self.try_talk_npc(actions, cx, selected)?;
            Ok(idle_working())
        }
    }

    fn recover_cant_reach(
        &mut self,
        cx: &ActionContext<'_>,
        selected: &SelectedGameData,
    ) -> Result<bool, ActionError> {
        let Some(click) = self.clicked_tick else {
            return Ok(false);
        };
        if !saw_cant_reach(cx, click.chat_seq) {
            return Ok(false);
        }
        self.clicked_tick = None;
        self.dialogue = None;
        let snap = cx.snapshot();
        if let Some(npc) = find_npc(
            &snap,
            Some(selected),
            self.npc.as_deref().unwrap_or(""),
            self.npc_id,
            self.tile,
        ) {
            self.tile = Some(npc.tile);
        }
        self.approach.reset();
        self.radius = self.radius.min(1);
        self.record_retry_and_tighten(&snap, selected, "talk target unreachable")?;
        Ok(true)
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
                self.dialogue = Some(
                    DialogueDrive::new(self.choices.clone())
                        .with_until_dialog(self.until_dialog.clone()),
                );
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
            DialoguePoll::Done => {
                if let Some(item) = self.until_item.as_deref() {
                    let have = resolve_item_id(selected, item)
                        .and_then(|id| cx.snapshot().stock().carried(id))
                        .unwrap_or(0);
                    if have < 1 {
                        self.dialogue = None;
                        self.clicked_tick = None;
                        self.item_attempts = self.item_attempts.saturating_add(1);
                        if self.item_attempts < 40 {
                            return Ok(idle_working());
                        }
                    }
                }
                Ok(StepPoll::Done)
            }
            DialoguePoll::TimedOut => {
                let never_opened = !drive.saw_open();
                self.dialogue = None;
                self.clicked_tick = None;
                if self.continue_only && never_opened {
                    return Ok(StepPoll::Done);
                }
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
        if self.clicked_tick.is_some_and(|click| click.tick == tick) {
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
            self.clicked_tick = Some(TalkClick {
                tick,
                chat_seq: latest_chat_seq(&cx.snapshot()),
            });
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
        if self.poll_busy_emit(actions, cx)?
            && (self.emit.busy() || self.dialogue.is_none() || !cx.may_continue_this_tick())
        {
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
        let needs_open = op_matches(&self.action, "Search")
            || op_matches(&self.action, "Climb-down")
            || op_matches(&self.action, "Enter");
        if primary.is_some() || !needs_open {
            return primary;
        }
        if self.id.is_some() && self.name.is_some() {
            if let Some(open_variant) = find_nearest_loc(
                snapshot,
                Some(selected),
                None,
                self.name.as_deref(),
                Some(self.action.as_str()),
                self.tile,
            ) {
                return Some(open_variant);
            }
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
                if !self.choices.is_empty() && self.until_chat.is_none() {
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
                TargetKind::Loc | TargetKind::Npc if !self.choices.is_empty() => 10,
                TargetKind::Loc | TargetKind::Npc => 5,
                TargetKind::Item if self.until_chat.is_some() => 12,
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
        if let Some(drop_req) = drop_junk_req(&self.drop_items, selected, &snapshot) {
            self.emit.send(actions, cx, drop_req);
            return Ok(idle_working());
        }
        let (req, opening) = match build_interact_req(self, selected, &snapshot) {
            Some(req) => (req, false),
            None => match build_closed_container_open_req(self, selected, &snapshot) {
                Some(open_req) => (open_req, true),
                None => return self.handle_missing_target(selected, &snapshot, now, arrived),
            },
        };
        self.opening_container = opening;
        self.arrived_tick = None;
        self.accepted_chat_seq = latest_chat_seq(&snapshot);
        self.emit.send(actions, cx, req);
        Ok(idle_working())
    }

    fn handle_missing_target(
        &self,
        selected: &SelectedGameData,
        snapshot: &SnapshotView<'_>,
        now: u64,
        arrived: u64,
    ) -> Result<StepPoll, ActionError> {
        if container_already_open(self, selected, snapshot)
            || container_already_closed(self, selected, snapshot)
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
        Ok(idle_working())
    }

    fn after_interact_cycle(
        &mut self,
        selected: &SelectedGameData,
        snapshot: &SnapshotView<'_>,
    ) -> StepPoll {
        if self.area_needs_retry(snapshot) {
            self.area_attempts = self.area_attempts.saturating_add(1);
            self.accepted_tick = None;
            self.arrived_tick = None;
            self.approach.reset();
            return idle_working();
        }
        if let Some(needle) = self.until_chat.as_deref() {
            let since = self.start_chat_seq.unwrap_or(self.accepted_chat_seq);
            let matched = chat_matches_since(snapshot, needle, since);
            if !matched && self.chat_attempts < 80 {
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

    fn area_needs_retry(&self, snapshot: &SnapshotView<'_>) -> bool {
        if self.area_attempts >= 40 {
            return false;
        }
        let Some(here) = snapshot.here().map(|h| h.value) else {
            return false;
        };
        if let Some(area) = self.until_in_area {
            if !in_box(here, area) {
                return true;
            }
        }
        if let Some(area) = self.until_not_in_area {
            if in_box(here, area) {
                return true;
            }
        }
        false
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

fn drop_junk_req(
    drop_items: &[String],
    selected: &SelectedGameData,
    snapshot: &SnapshotView<'_>,
) -> Option<crate::interact::InteractReq> {
    if drop_items.is_empty() {
        return None;
    }
    let inv = snapshot.inventory()?.value;
    if inv.len() < 26 {
        return None;
    }
    let ids: Vec<i32> = drop_items
        .iter()
        .filter_map(|name| resolve_item_id(selected, name))
        .collect();
    let item = inv.iter().find(|it| ids.contains(&it.def.id))?;
    Some(crate::interact::InteractReq::Held {
        name: item.def.name.clone().unwrap_or_default(),
        action: "Drop".to_owned(),
        slot: Some(item.slot),
        target_item_id: Some(item.def.id),
    })
}

#[cfg(test)]
#[path = "exec_interact_tests.rs"]
mod tests;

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
