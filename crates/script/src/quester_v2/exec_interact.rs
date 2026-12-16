//! Interaction executors (`TalkExec`, `InteractExec`, `UseExec`) for Quester v2.

use super::dialogue::{DialogueDrive, DialoguePoll};
use super::emit::PendingEmit;
use super::exec::{walk_near, StepPoll};
use super::schema::{resolve_item_id, TargetKind};
use crate::interact::InteractReq;
use crate::native::walk::Walk;
use crate::native::{ActionContext, ActionError, ActionHandle, NativeActions, WalkOptions};
use api::game_data::SelectedGameData;
use api::snapshot::{ItemView, NpcView, SnapshotView};
use api::WorldTile;
use std::task::Poll;

pub struct TalkExec {
    pub npc: Option<String>,
    pub tile: Option<WorldTile>,
    pub radius: i32,
    pub walk: Option<ActionHandle<Walk>>,
    pub dialogue: Option<DialogueDrive>,
    pub choices: Vec<String>,
    pub continue_only: bool,
    pub clicked_tick: Option<u64>,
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
    pub sent_tick: Option<u64>,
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
    pub sent_tick: Option<u64>,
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
        if self.emit.busy() {
            if self.emit.poll(actions, cx) == Some(false) {
                self.clicked_tick = None;
                self.dialogue = None;
                self.tighten_to_npc(&cx.snapshot());
            }
            return Ok(idle_working());
        }
        if self.dialogue.is_some() {
            return Ok(self.poll_dialogue(actions, cx));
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
        self.try_talk_npc(actions, cx);
        Ok(idle_working())
    }

    fn poll_dialogue(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
    ) -> StepPoll {
        let Some(drive) = self.dialogue.as_mut() else {
            return idle_working();
        };
        match drive.poll(actions, cx) {
            DialoguePoll::Working => idle_working(),
            DialoguePoll::Done => StepPoll::Done,
            DialoguePoll::TimedOut => {
                self.dialogue = None;
                self.clicked_tick = None;
                self.tighten_to_npc(&cx.snapshot());
                idle_working()
            }
        }
    }

    fn tighten_to_npc(&mut self, snapshot: &SnapshotView<'_>) {
        if let Some(npc_name) = self.npc.as_deref() {
            if let Some(npc) = find_npc(snapshot, npc_name, None) {
                self.tile = Some(npc.tile);
            }
        }
        self.radius = self.radius.min(1);
    }

    fn try_talk_npc(&mut self, actions: &mut NativeActions, cx: &mut ActionContext<'_>) {
        if close_open_modal(&mut self.emit, actions, cx) {
            return;
        }
        let npc_name = self.npc.as_deref().unwrap_or_default();
        let tick = cx.evidence().tick;
        if self.clicked_tick == Some(tick) {
            return;
        }
        let Some(req) = build_talk_req(&cx.snapshot(), npc_name) else {
            return;
        };
        if self.emit.send(actions, cx, req) {
            self.clicked_tick = Some(tick);
            self.dialogue = Some(DialogueDrive::new(self.choices.clone()));
        }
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
        if self.poll_busy_emit(actions, cx) {
            return Ok(idle_working());
        }
        if let Some(poll) = self.poll_active_state(actions, cx, selected) {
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
        self.dispatch_interact(actions, cx);
        Ok(idle_working())
    }

    fn poll_busy_emit(&mut self, actions: &mut NativeActions, cx: &mut ActionContext<'_>) -> bool {
        if !self.emit.busy() {
            return false;
        }
        if self.emit.poll(actions, cx) == Some(false) {
            self.sent_tick = None;
            self.dialogue = None;
            self.radius = self.radius.min(1);
        }
        true
    }

    fn poll_active_state(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        selected: &SelectedGameData,
    ) -> Option<StepPoll> {
        if let Some(drive) = self.dialogue.as_mut() {
            return Some(match drive.poll(actions, cx) {
                DialoguePoll::Working => idle_working(),
                DialoguePoll::Done | DialoguePoll::TimedOut => {
                    self.dialogue = None;
                    self.after_interact_cycle(selected, &cx.snapshot())
                }
            });
        }
        let sent = self.sent_tick?;
        let snapshot = cx.snapshot();
        if chat_is_open(&snapshot) {
            self.dialogue = Some(DialogueDrive::new(self.choices.clone()));
            return Some(idle_working());
        }
        let settle = match self.kind {
            TargetKind::Loc => 5,
            TargetKind::Npc | TargetKind::Ground | TargetKind::Item => 3,
        };
        if cx.evidence().tick.saturating_sub(sent) >= settle {
            return Some(self.after_interact_cycle(selected, &snapshot));
        }
        Some(idle_working())
    }

    fn dispatch_interact(&mut self, actions: &mut NativeActions, cx: &mut ActionContext<'_>) {
        if close_open_modal(&mut self.emit, actions, cx) {
            return;
        }
        let Some(req) = build_interact_req(self, &cx.snapshot()) else {
            return;
        };
        if self.emit.send(actions, cx, req) {
            self.sent_tick = Some(cx.evidence().tick);
            if !self.choices.is_empty() {
                self.dialogue = Some(DialogueDrive::new(self.choices.clone()));
            }
        }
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
            self.sent_tick = None;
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
        if self.poll_busy_emit(actions, cx) {
            return Ok(idle_working());
        }
        if let Some(poll) = self.poll_active_state(actions, cx, selected) {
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
        self.dispatch_use(actions, cx, selected);
        Ok(idle_working())
    }

    fn poll_busy_emit(&mut self, actions: &mut NativeActions, cx: &mut ActionContext<'_>) -> bool {
        if !self.emit.busy() {
            return false;
        }
        if self.emit.poll(actions, cx) == Some(false) {
            self.sent_tick = None;
            self.dialogue = None;
            self.uses_done = self.uses_done.saturating_sub(1);
            if self.target_kind == TargetKind::Npc {
                let name = self.target.as_deref().unwrap_or_default();
                if let Some(npc) = find_npc(&cx.snapshot(), name, self.target_id) {
                    self.tile = Some(npc.tile);
                }
            }
            self.radius = self.radius.min(1);
        }
        true
    }

    fn poll_active_state(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        selected: &SelectedGameData,
    ) -> Option<StepPoll> {
        if let Some(drive) = self.dialogue.as_mut() {
            return Some(match drive.poll(actions, cx) {
                DialoguePoll::Working => idle_working(),
                DialoguePoll::Done | DialoguePoll::TimedOut => {
                    self.dialogue = None;
                    self.after_use_cycle(selected, &cx.snapshot())
                }
            });
        }
        let sent = self.sent_tick?;
        let snapshot = cx.snapshot();
        if chat_is_open(&snapshot) {
            self.dialogue = Some(DialogueDrive::new(self.choices.clone()));
            return Some(idle_working());
        }
        let settle_ticks = match self.target_kind {
            TargetKind::Loc => 6,
            TargetKind::Item | TargetKind::Npc | TargetKind::Ground => 3,
        };
        if cx.evidence().tick.saturating_sub(sent) >= settle_ticks {
            return Some(self.after_use_cycle(selected, &snapshot));
        }
        Some(idle_working())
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
    ) {
        if close_open_modal(&mut self.emit, actions, cx) {
            return;
        }
        let Some(req) = build_use_on_req(self, selected, &cx.snapshot()) else {
            return;
        };
        if self.emit.send(actions, cx, req) {
            self.sent_tick = Some(cx.evidence().tick);
            self.uses_done = self.uses_done.saturating_add(1);
            if !self.choices.is_empty() {
                self.dialogue = Some(DialogueDrive::new(self.choices.clone()));
            }
        }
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
            self.sent_tick = None;
            return idle_working();
        }
        StepPoll::Done
    }
}

fn close_open_modal(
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

pub(super) fn find_npc<'a>(
    snapshot: &'a SnapshotView<'_>,
    name: &str,
    id: Option<i32>,
) -> Option<&'a NpcView> {
    let npcs = snapshot.npcs()?.value;
    let here = snapshot.here().map(|h| h.value);
    let mut best: Option<(&NpcView, i32)> = None;
    for npc in npcs {
        if !npc_matches(npc, name, id) {
            continue;
        }
        let dist = here.map_or(0, |h| {
            (h.x - npc.tile.x).abs().max((h.z - npc.tile.z).abs())
        });
        if best.is_none_or(|(_, prev)| dist < prev) {
            best = Some((npc, dist));
        }
    }
    best.map(|(n, _)| n)
}

fn npc_matches(npc: &NpcView, name: &str, id: Option<i32>) -> bool {
    if let Some(want) = id {
        return npc.r#type.and_then(|t| i32::try_from(t).ok()) == Some(want);
    }
    npc.name
        .as_deref()
        .is_some_and(|n| n.eq_ignore_ascii_case(name))
}

fn build_interact_req(exec: &InteractExec, snapshot: &SnapshotView<'_>) -> Option<InteractReq> {
    match exec.kind {
        TargetKind::Npc => build_interact_npc(exec, snapshot),
        TargetKind::Loc => build_interact_loc(exec, snapshot),
        TargetKind::Ground => build_interact_ground(exec, snapshot),
        TargetKind::Item => build_interact_item(exec, snapshot),
    }
}

fn build_interact_npc(exec: &InteractExec, snapshot: &SnapshotView<'_>) -> Option<InteractReq> {
    let fallback = exec.name.as_deref().unwrap_or_default();
    let npc = find_npc(snapshot, fallback, exec.id)?;
    Some(InteractReq::Npc {
        name: npc.name.clone().unwrap_or_else(|| fallback.to_owned()),
        action: exec.action.clone(),
        index: Some(npc.index as i32),
    })
}

fn build_interact_loc(exec: &InteractExec, snapshot: &SnapshotView<'_>) -> Option<InteractReq> {
    let loc = find_nearest_loc(
        snapshot,
        exec.id,
        exec.name.as_deref(),
        Some(exec.action.as_str()),
        exec.tile,
    )?;
    Some(InteractReq::Loc {
        x: loc.tile.x,
        z: loc.tile.z,
        level: loc.tile.level,
        action: exec.action.clone(),
        id: Some(loc.id),
    })
}

fn build_interact_ground(exec: &InteractExec, snapshot: &SnapshotView<'_>) -> Option<InteractReq> {
    let rows = snapshot.ground_items()?;
    let obj = rows.value.iter().find(|o| {
        matches_id_or_name(
            o.def.id,
            o.def.name.as_deref(),
            exec.id,
            exec.name.as_deref(),
        )
    })?;
    Some(InteractReq::Obj {
        x: obj.tile.x,
        z: obj.tile.z,
        level: obj.tile.level,
        name: obj.def.name.clone(),
        action: exec.action.clone(),
        id: Some(obj.def.id),
    })
}

fn build_interact_item(exec: &InteractExec, snapshot: &SnapshotView<'_>) -> Option<InteractReq> {
    let rows = snapshot.inventory()?;
    let item = rows.value.iter().find(|r| {
        r.count > 0
            && matches_id_or_name(
                r.def.id,
                r.def.name.as_deref(),
                exec.id,
                exec.name.as_deref(),
            )
    })?;
    let fallback = exec.name.as_deref().unwrap_or_default();
    Some(InteractReq::Held {
        name: item.def.name.clone().unwrap_or_else(|| fallback.to_owned()),
        action: exec.action.clone(),
        slot: Some(item.slot),
        target_item_id: Some(item.def.id),
    })
}

fn build_use_on_req(
    exec: &UseExec,
    selected: &SelectedGameData,
    snapshot: &SnapshotView<'_>,
) -> Option<InteractReq> {
    let src_id = resolve_item_id(selected, &exec.item)?;
    let rows = snapshot.inventory()?;
    let src = rows
        .value
        .iter()
        .find(|r| r.def.id == src_id && r.count > 0)?;
    match exec.target_kind {
        TargetKind::Loc => build_use_on_loc(exec, src, snapshot),
        TargetKind::Npc => build_use_on_npc(exec, src, snapshot),
        TargetKind::Item => build_use_on_item(exec, src, selected, snapshot),
        TargetKind::Ground => None,
    }
}

fn build_use_on_loc(
    exec: &UseExec,
    src: &ItemView,
    snapshot: &SnapshotView<'_>,
) -> Option<InteractReq> {
    let loc = find_nearest_loc(
        snapshot,
        exec.target_id,
        exec.target.as_deref(),
        None,
        exec.tile,
    )?;
    Some(InteractReq::UseOn {
        name: src.def.name.clone().unwrap_or_else(|| exec.item.clone()),
        kind: "loc".to_owned(),
        target_name: loc.name.clone(),
        x: loc.tile.x,
        z: loc.tile.z,
        level: loc.tile.level,
        index: None,
        source_item_id: Some(src.def.id),
        source_item_slot: Some(src.slot),
        target_item_id: Some(loc.id),
        target_item_slot: None,
    })
}

fn build_use_on_npc(
    exec: &UseExec,
    src: &ItemView,
    snapshot: &SnapshotView<'_>,
) -> Option<InteractReq> {
    let npc = find_npc(
        snapshot,
        exec.target.as_deref().unwrap_or_default(),
        exec.target_id,
    )?;
    Some(InteractReq::UseOn {
        name: src.def.name.clone().unwrap_or_else(|| exec.item.clone()),
        kind: "npc".to_owned(),
        target_name: npc.name.clone(),
        x: npc.tile.x,
        z: npc.tile.z,
        level: npc.tile.level,
        index: Some(npc.index as i32),
        source_item_id: Some(src.def.id),
        source_item_slot: Some(src.slot),
        target_item_id: npc.r#type.and_then(|t| i32::try_from(t).ok()),
        target_item_slot: None,
    })
}

fn build_use_on_item(
    exec: &UseExec,
    src: &ItemView,
    selected: &SelectedGameData,
    snapshot: &SnapshotView<'_>,
) -> Option<InteractReq> {
    let dst_id = match exec.target_id {
        Some(id) => Some(id),
        None => exec
            .target
            .as_deref()
            .and_then(|t| resolve_item_id(selected, t)),
    };
    let (id, rows) = (dst_id?, snapshot.inventory()?);
    let dst = rows
        .value
        .iter()
        .find(|r| r.def.id == id && r.count > 0 && r.slot != src.slot)?;
    Some(InteractReq::UseOn {
        name: src.def.name.clone().unwrap_or_else(|| exec.item.clone()),
        kind: "held".to_owned(),
        target_name: dst.def.name.clone(),
        x: 0,
        z: 0,
        level: 0,
        index: None,
        source_item_id: Some(src.def.id),
        source_item_slot: Some(src.slot),
        target_item_id: Some(dst.def.id),
        target_item_slot: Some(dst.slot),
    })
}

fn matches_id_or_name(
    row_id: i32,
    row_name: Option<&str>,
    want_id: Option<i32>,
    want_name: Option<&str>,
) -> bool {
    if want_id == Some(row_id) {
        return true;
    }
    match (want_name, row_name) {
        (Some(want), Some(have)) => have.eq_ignore_ascii_case(want),
        _ => false,
    }
}

fn build_talk_req(snapshot: &SnapshotView<'_>, npc_name: &str) -> Option<InteractReq> {
    let npc = find_npc(snapshot, npc_name, None)?;
    Some(InteractReq::Npc {
        name: npc.name.clone().unwrap_or_else(|| npc_name.to_owned()),
        action: "Talk-to".to_owned(),
        index: Some(npc.index as i32),
    })
}

fn find_nearest_loc<'a>(
    snapshot: &'a SnapshotView<'_>,
    want_id: Option<i32>,
    want_name: Option<&str>,
    want_action: Option<&str>,
    anchor: Option<WorldTile>,
) -> Option<&'a api::snapshot::LocView> {
    let rows = snapshot.locs()?.value;
    let origin = match anchor {
        Some(tile) => Some(tile),
        None => snapshot.here().map(|h| h.value),
    };
    let mut best: Option<(&api::snapshot::LocView, i32)> = None;
    for loc in rows {
        if !matches_id_or_name(loc.id, loc.name.as_deref(), want_id, want_name) {
            continue;
        }
        if let Some(act) = want_action.filter(|a| !a.is_empty()) {
            if !loc_has_action(loc, act) {
                continue;
            }
        }
        let dist = origin.map_or(0, |o| loc_dist(loc.tile, o));
        if best.is_none_or(|(_, prev)| dist < prev) {
            best = Some((loc, dist));
        }
    }
    best.map(|(l, _)| l)
}

fn loc_has_action(loc: &api::snapshot::LocView, act: &str) -> bool {
    loc.actions
        .iter()
        .flatten()
        .any(|a| a.eq_ignore_ascii_case(act))
}

const fn loc_dist(a: WorldTile, b: WorldTile) -> i32 {
    if a.level != b.level {
        i32::MAX
    } else {
        (a.x - b.x).abs() + (a.z - b.z).abs()
    }
}

fn chat_is_open(snapshot: &SnapshotView<'_>) -> bool {
    snapshot.chat_options().is_some_and(|o| !o.value.is_empty())
        || snapshot.chat_continue().is_some_and(|c| c.value >= 0)
        || snapshot.chat_modal().is_some_and(|m| m.value.root >= 0)
}

fn has_source_item(selected: &SelectedGameData, item: &str, snapshot: &SnapshotView<'_>) -> bool {
    resolve_item_id(selected, item).is_some_and(|id| snapshot.stock().held(id).unwrap_or(0) > 0)
}

const fn idle_working() -> StepPoll {
    StepPoll::Working {
        in_combat: false,
        neural: false,
    }
}
