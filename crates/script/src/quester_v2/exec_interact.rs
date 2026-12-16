//! Interaction executors (`TalkExec`, `InteractExec`, `UseExec`) for Quester v2.

use super::dialogue::{DialogueDrive, DialoguePoll};
use super::emit::PendingEmit;
use super::exec::{idle, walk_near, StepPoll};
use super::exec_lookup::{
    build_interact_req, build_talk_req, build_use_on_req, chat_is_open, find_npc, has_source_item,
};
use super::schema::{resolve_item_id, TargetKind};
use crate::interact::InteractReq;
use crate::native::walk::Walk;
use crate::native::{ActionContext, ActionError, ActionHandle, NativeActions, WalkOptions};
use api::game_data::SelectedGameData;
use api::snapshot::SnapshotView;
use api::WorldTile;
use std::sync::Arc;
use std::task::Poll;

const MAX_ACTION_RETRIES: u8 = 6;
const MISSING_TARGET_TICKS: u64 = 45;

pub struct TalkExec {
    pub npc: Option<String>,
    pub npc_id: Option<i32>,
    pub action: String,
    pub authored_tile: Option<WorldTile>,
    pub tile: Option<WorldTile>,
    pub radius: i32,
    pub walk: Option<ActionHandle<Walk>>,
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
    pub walk: Option<ActionHandle<Walk>>,
    pub dialogue: Option<DialogueDrive>,
    pub choices: Vec<String>,
    pub until_item: Option<String>,
    pub until_qty: i32,
    pub accepted_tick: Option<u64>,
    pub last_tile: Option<WorldTile>,
    pub arrived_tick: Option<u64>,
    pub retries: u8,
    pub(super) emit: PendingEmit,
}

pub struct UseExec {
    pub item: String,
    pub target_kind: TargetKind,
    pub target: Option<String>,
    pub target_id: Option<i32>,
    pub tile: Option<WorldTile>,
    pub radius: i32,
    pub walk: Option<ActionHandle<Walk>>,
    pub dialogue: Option<DialogueDrive>,
    pub choices: Vec<String>,
    pub accepted_tick: Option<u64>,
    pub last_tile: Option<WorldTile>,
    pub arrived_tick: Option<u64>,
    pub retries: u8,
    pub repeat: Option<u32>,
    pub uses_done: u32,
    pub(super) emit: PendingEmit,
}

impl TalkExec {
    pub fn poll(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        walk_opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        if self.poll_busy_emit(actions, cx)? {
            return Ok(idle_working());
        }
        if self.dialogue.is_some() {
            return self.poll_dialogue(actions, cx);
        }
        if !poll_approach(
            &mut self.walk,
            self.tile,
            self.radius,
            actions,
            cx,
            walk_opts,
        )? {
            return Ok(idle_working());
        }
        if self.continue_only {
            self.dialogue = Some(DialogueDrive::new(self.choices.clone()));
            return Ok(idle_working());
        }
        self.try_talk_npc(actions, cx)?;
        Ok(idle_working())
    }

    fn poll_busy_emit(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
    ) -> Result<bool, ActionError> {
        let Self {
            emit,
            dialogue,
            clicked_tick,
            choices,
            retries,
            authored_tile,
            tile,
            radius,
            npc,
            npc_id,
            ..
        } = self;
        poll_busy_emit(emit, actions, cx, |accepted, cx| match accepted {
            true => {
                *dialogue = Some(DialogueDrive::new(choices.clone()));
                Ok(())
            }
            false => {
                *clicked_tick = None;
                *dialogue = None;
                *retries = retries.saturating_add(1);
                if *retries > MAX_ACTION_RETRIES {
                    let label = npc.as_deref().unwrap_or("NPC");
                    return Err(ActionError::Blocked(Arc::from(format!(
                        "talk action rejected for `{label}` after {MAX_ACTION_RETRIES} retries"
                    ))));
                }
                if authored_tile.is_none() {
                    if let Some(found) =
                        find_npc(&cx.snapshot(), npc.as_deref().unwrap_or(""), *npc_id)
                    {
                        *tile = Some(found.tile);
                    }
                }
                *radius = (*radius).min(1);
                Ok(())
            }
        })
    }

    fn poll_dialogue(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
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
                self.record_retry_and_tighten(&cx.snapshot(), "talk dialogue timed out")?;
                Ok(idle_working())
            }
        }
    }

    fn record_retry_and_tighten(
        &mut self,
        snapshot: &SnapshotView<'_>,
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
            if let Some(npc) = find_npc(snapshot, self.npc.as_deref().unwrap_or(""), self.npc_id) {
                self.tile = Some(npc.tile);
            }
        }
        self.radius = self.radius.min(1);
        Ok(())
    }

    fn try_talk_npc(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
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
        let Some(req) = build_talk_req(&cx.snapshot(), npc_name, self.npc_id, &self.action) else {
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
        if !poll_approach(
            &mut self.walk,
            self.tile,
            self.radius,
            actions,
            cx,
            walk_opts,
        )? {
            return Ok(idle_working());
        }
        self.dispatch_interact(actions, cx)?;
        Ok(idle_working())
    }

    fn poll_busy_emit(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
    ) -> Result<bool, ActionError> {
        let Self {
            emit,
            accepted_tick,
            last_tile,
            choices,
            dialogue,
            radius,
            retries,
            name,
            action,
            ..
        } = self;
        poll_busy_emit(emit, actions, cx, |accepted, cx| match accepted {
            true => {
                *accepted_tick = Some(cx.evidence().tick);
                *last_tile = here_tile(&cx.snapshot());
                if !choices.is_empty() {
                    *dialogue = Some(DialogueDrive::new(choices.clone()));
                }
                Ok(())
            }
            false => {
                *accepted_tick = None;
                *dialogue = None;
                *radius = (*radius).min(1);
                *retries = retries.saturating_add(1);
                if *retries > MAX_ACTION_RETRIES {
                    let label = name.as_deref().unwrap_or("target");
                    return Err(ActionError::Blocked(Arc::from(format!(
                        "interact action rejected for `{label}` ({}) after \
                         {MAX_ACTION_RETRIES} retries",
                        action
                    ))));
                }
                Ok(())
            }
        })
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
        let snapshot = cx.snapshot();
        if chat_is_open(&snapshot) {
            self.dialogue = Some(DialogueDrive::new(self.choices.clone()));
            return Ok(Some(idle_working()));
        }
        let now = cx.evidence().tick;
        let here = snapshot.here().map(|h| h.value);
        if here.is_some() && here != self.last_tile {
            self.last_tile = here;
            self.accepted_tick = Some(now);
            return Ok(Some(idle_working()));
        }
        let settle = match self.kind {
            TargetKind::Loc => 5,
            TargetKind::Npc | TargetKind::Ground | TargetKind::Item => 3,
        };
        if now.saturating_sub(accepted) >= settle {
            return Ok(Some(self.after_interact_cycle(selected, &snapshot)));
        }
        Ok(Some(idle_working()))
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
    ) -> Result<(), ActionError> {
        if close_open_modal(&mut self.emit, actions, cx) {
            return Ok(());
        }
        let now = cx.evidence().tick;
        let arrived = *self.arrived_tick.get_or_insert(now);
        let Some(req) = build_interact_req(self, &cx.snapshot()) else {
            if now.saturating_sub(arrived) >= MISSING_TARGET_TICKS {
                let label = self.name.as_deref().unwrap_or("target");
                return Err(ActionError::Blocked(Arc::from(format!(
                    "interact target `{label}` ({}) not found",
                    self.action
                ))));
            }
            return Ok(());
        };
        self.emit.send(actions, cx, req);
        Ok(())
    }

    fn after_interact_cycle(
        &mut self,
        selected: &SelectedGameData,
        snapshot: &SnapshotView<'_>,
    ) -> StepPoll {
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
        if !poll_approach(
            &mut self.walk,
            self.tile,
            self.radius,
            actions,
            cx,
            walk_opts,
        )? {
            return Ok(idle_working());
        }
        self.dispatch_use(actions, cx, selected)?;
        Ok(idle_working())
    }

    fn poll_busy_emit(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
    ) -> Result<bool, ActionError> {
        let Self {
            emit,
            accepted_tick,
            last_tile,
            choices,
            dialogue,
            radius,
            uses_done,
            retries,
            item,
            ..
        } = self;
        poll_busy_emit(emit, actions, cx, |accepted, cx| match accepted {
            true => {
                *accepted_tick = Some(cx.evidence().tick);
                *last_tile = here_tile(&cx.snapshot());
                *uses_done = uses_done.saturating_add(1);
                if !choices.is_empty() {
                    *dialogue = Some(DialogueDrive::new(choices.clone()));
                }
                Ok(())
            }
            false => {
                *accepted_tick = None;
                *dialogue = None;
                *radius = (*radius).min(1);
                *retries = retries.saturating_add(1);
                if *retries > MAX_ACTION_RETRIES {
                    return Err(ActionError::Blocked(Arc::from(format!(
                        "use action rejected for `{}` after {MAX_ACTION_RETRIES} retries",
                        item
                    ))));
                }
                Ok(())
            }
        })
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
        let snapshot = cx.snapshot();
        if chat_is_open(&snapshot) {
            self.dialogue = Some(DialogueDrive::new(self.choices.clone()));
            return Ok(Some(idle_working()));
        }
        let now = cx.evidence().tick;
        let here = snapshot.here().map(|h| h.value);
        if here.is_some() && here != self.last_tile {
            self.last_tile = here;
            self.accepted_tick = Some(now);
            return Ok(Some(idle_working()));
        }
        let settle_ticks = match self.target_kind {
            TargetKind::Loc => 6,
            TargetKind::Item | TargetKind::Npc | TargetKind::Ground => 3,
        };
        if now.saturating_sub(accepted) >= settle_ticks {
            return Ok(Some(self.after_use_cycle(selected, &snapshot)));
        }
        Ok(Some(idle_working()))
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
        let Some(req) = build_use_on_req(self, selected, &cx.snapshot()) else {
            if now.saturating_sub(arrived) >= MISSING_TARGET_TICKS {
                let target = self.target.as_deref().unwrap_or("target");
                return Err(ActionError::Blocked(Arc::from(format!(
                    "use `{}` on `{target}` target/item not found",
                    self.item
                ))));
            }
            return Ok(());
        };
        self.emit.send(actions, cx, req);
        Ok(())
    }

    fn after_use_cycle(
        &mut self,
        selected: &SelectedGameData,
        snapshot: &SnapshotView<'_>,
    ) -> StepPoll {
        let continue_repeat = match self.repeat {
            None | Some(1) => false,
            Some(0) => has_source_item(selected, &self.item, snapshot),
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

fn here_tile(snapshot: &SnapshotView<'_>) -> Option<WorldTile> {
    snapshot.here().map(|observed| observed.value)
}

/// Poll a pending `PendingEmit` to its receipt. `on_result` runs with the
/// host's accept flag once the interaction settles.
fn poll_busy_emit(
    emit: &mut PendingEmit,
    actions: &mut NativeActions,
    cx: &mut ActionContext<'_>,
    on_result: impl FnOnce(bool, &mut ActionContext<'_>) -> Result<(), ActionError>,
) -> Result<bool, ActionError> {
    if !emit.busy() {
        return Ok(false);
    }
    match emit.poll(actions, cx) {
        None => Ok(true),
        Some(accepted) => on_result(accepted, cx).map(|()| true),
    }
}

pub(super) fn close_open_modal(
    emit: &mut PendingEmit,
    actions: &mut NativeActions,
    cx: &mut ActionContext<'_>,
) -> bool {
    let open = cx
        .snapshot()
        .main_modal()
        .is_some_and(|m| m.value.root >= 0);
    if open {
        emit.send(actions, cx, InteractReq::CloseModal);
    }
    open
}

pub(super) fn poll_approach(
    walk: &mut Option<ActionHandle<Walk>>,
    tile: Option<WorldTile>,
    radius: i32,
    actions: &mut NativeActions,
    cx: &mut ActionContext<'_>,
    walk_opts: WalkOptions,
) -> Result<bool, ActionError> {
    if let Some(handle) = walk.as_ref() {
        return match actions.poll(handle, cx) {
            Poll::Pending => Ok(false),
            Poll::Ready(Ok(receipt)) => {
                *walk = None;
                Ok(receipt.end == crate::native::WalkEnd::Arrived)
            }
            Poll::Ready(Err(err)) => {
                *walk = None;
                Err(err)
            }
        };
    }
    let Some(dest) = tile else {
        return Ok(true);
    };
    let arrived = cx.snapshot().here().is_some_and(|h| {
        h.value.level == dest.level
            && (h.value.x - dest.x).abs().max((h.value.z - dest.z).abs()) <= radius
    });
    if arrived {
        return Ok(true);
    }
    let req = walk_near(dest, radius, walk_opts, cx.evidence());
    *walk = Some(actions.begin::<Walk>(req, cx)?);
    Ok(false)
}

const fn idle_working() -> StepPoll {
    idle()
}
