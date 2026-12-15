//! Interaction executors (`TalkExec`, `InteractExec`, `UseExec`) for Quester v2.

use super::dialogue::{DialogueDrive, DialoguePoll};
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
    pub sent_tick: Option<u64>,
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
}

impl TalkExec {
    pub fn poll(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        walk_opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        let snapshot = cx.snapshot();
        if self.dialogue.is_some() {
            return Ok(self.poll_dialogue(cx, &snapshot));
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
        self.try_talk_npc(cx, &snapshot);
        Ok(idle_working())
    }

    fn poll_dialogue(
        &mut self,
        cx: &mut ActionContext<'_>,
        snapshot: &SnapshotView<'_>,
    ) -> StepPoll {
        let Some(drive) = self.dialogue.as_mut() else {
            return idle_working();
        };
        match drive.poll(cx, snapshot) {
            DialoguePoll::Working => idle_working(),
            DialoguePoll::Done => StepPoll::Done,
            DialoguePoll::TimedOut => {
                self.dialogue = None;
                self.clicked_tick = None;
                idle_working()
            }
        }
    }

    fn try_talk_npc(&mut self, cx: &mut ActionContext<'_>, snapshot: &SnapshotView<'_>) {
        let npc_name = self.npc.as_deref().unwrap_or_default();
        let tick = cx.evidence().tick;
        if self.clicked_tick == Some(tick) {
            return;
        }
        let Some(npc) = find_npc(snapshot, npc_name, None) else {
            return;
        };
        let _ = cx.emit(InteractReq::Npc {
            name: npc.name.clone().unwrap_or_else(|| npc_name.to_owned()),
            action: "Talk-to".to_owned(),
            index: Some(npc.index as i32),
        });
        self.clicked_tick = Some(tick);
        self.dialogue = Some(DialogueDrive::new(self.choices.clone()));
    }
}

impl InteractExec {
    pub fn poll(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        walk_opts: WalkOptions,
    ) -> Result<StepPoll, ActionError> {
        let snapshot = cx.snapshot();
        if let Some(drive) = self.dialogue.as_mut() {
            return Ok(match drive.poll(cx, &snapshot) {
                DialoguePoll::Working => idle_working(),
                DialoguePoll::Done | DialoguePoll::TimedOut => StepPoll::Done,
            });
        }
        if let Some(sent) = self.sent_tick {
            return Ok(if cx.evidence().tick.saturating_sub(sent) >= 3 {
                StepPoll::Done
            } else {
                idle_working()
            });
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
        if emit_interact(self, cx, &snapshot) {
            self.sent_tick = Some(cx.evidence().tick);
            if !self.choices.is_empty() {
                self.dialogue = Some(DialogueDrive::new(self.choices.clone()));
            }
        }
        Ok(idle_working())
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
        let snapshot = cx.snapshot();
        if let Some(drive) = self.dialogue.as_mut() {
            return Ok(match drive.poll(cx, &snapshot) {
                DialoguePoll::Working => idle_working(),
                DialoguePoll::Done | DialoguePoll::TimedOut => StepPoll::Done,
            });
        }
        if let Some(sent) = self.sent_tick {
            return Ok(if cx.evidence().tick.saturating_sub(sent) >= 3 {
                StepPoll::Done
            } else {
                idle_working()
            });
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
        if emit_use_on(self, selected, cx, &snapshot) {
            self.sent_tick = Some(cx.evidence().tick);
            if !self.choices.is_empty() {
                self.dialogue = Some(DialogueDrive::new(self.choices.clone()));
            }
        }
        Ok(idle_working())
    }
}

fn poll_approach(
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
            Poll::Ready(Ok(_)) => {
                *walk = None;
                Ok(true)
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

fn emit_interact(
    exec: &InteractExec,
    cx: &mut ActionContext<'_>,
    snapshot: &SnapshotView<'_>,
) -> bool {
    match exec.kind {
        TargetKind::Npc => emit_interact_npc(exec, cx, snapshot),
        TargetKind::Loc => emit_interact_loc(exec, cx, snapshot),
        TargetKind::Ground => emit_interact_ground(exec, cx, snapshot),
        TargetKind::Item => emit_interact_item(exec, cx, snapshot),
    }
}

fn emit_interact_npc(
    exec: &InteractExec,
    cx: &mut ActionContext<'_>,
    snapshot: &SnapshotView<'_>,
) -> bool {
    let fallback = exec.name.as_deref().unwrap_or_default();
    let Some(npc) = find_npc(snapshot, fallback, exec.id) else {
        return false;
    };
    let _ = cx.emit(InteractReq::Npc {
        name: npc.name.clone().unwrap_or_else(|| fallback.to_owned()),
        action: exec.action.clone(),
        index: Some(npc.index as i32),
    });
    true
}

fn emit_interact_loc(
    exec: &InteractExec,
    cx: &mut ActionContext<'_>,
    snapshot: &SnapshotView<'_>,
) -> bool {
    let Some(rows) = snapshot.locs() else {
        return false;
    };
    let Some(loc) = rows
        .value
        .iter()
        .find(|l| matches_id_or_name(l.id, l.name.as_deref(), exec.id, exec.name.as_deref()))
    else {
        return false;
    };
    let _ = cx.emit(InteractReq::Loc {
        x: loc.tile.x,
        z: loc.tile.z,
        level: loc.tile.level,
        action: exec.action.clone(),
        id: Some(loc.id),
    });
    true
}

fn emit_interact_ground(
    exec: &InteractExec,
    cx: &mut ActionContext<'_>,
    snapshot: &SnapshotView<'_>,
) -> bool {
    let Some(rows) = snapshot.ground_items() else {
        return false;
    };
    let Some(obj) = rows.value.iter().find(|o| {
        matches_id_or_name(
            o.def.id,
            o.def.name.as_deref(),
            exec.id,
            exec.name.as_deref(),
        )
    }) else {
        return false;
    };
    let _ = cx.emit(InteractReq::Obj {
        x: obj.tile.x,
        z: obj.tile.z,
        level: obj.tile.level,
        name: obj.def.name.clone(),
        action: exec.action.clone(),
        id: Some(obj.def.id),
    });
    true
}

fn emit_interact_item(
    exec: &InteractExec,
    cx: &mut ActionContext<'_>,
    snapshot: &SnapshotView<'_>,
) -> bool {
    let Some(rows) = snapshot.inventory() else {
        return false;
    };
    let Some(item) = rows.value.iter().find(|r| {
        r.count > 0
            && matches_id_or_name(
                r.def.id,
                r.def.name.as_deref(),
                exec.id,
                exec.name.as_deref(),
            )
    }) else {
        return false;
    };
    let fallback = exec.name.as_deref().unwrap_or_default();
    let _ = cx.emit(InteractReq::Held {
        name: item.def.name.clone().unwrap_or_else(|| fallback.to_owned()),
        action: exec.action.clone(),
        slot: Some(item.slot),
        target_item_id: Some(item.def.id),
    });
    true
}

fn emit_use_on(
    exec: &UseExec,
    selected: &SelectedGameData,
    cx: &mut ActionContext<'_>,
    snapshot: &SnapshotView<'_>,
) -> bool {
    let Some(src_id) = resolve_item_id(selected, &exec.item) else {
        return false;
    };
    let Some(rows) = snapshot.inventory() else {
        return false;
    };
    let Some(src) = rows
        .value
        .iter()
        .find(|r| r.def.id == src_id && r.count > 0)
    else {
        return false;
    };
    match exec.target_kind {
        TargetKind::Loc => emit_use_on_loc(exec, src, cx, snapshot),
        TargetKind::Npc => emit_use_on_npc(exec, src, cx, snapshot),
        TargetKind::Item => emit_use_on_item(exec, src, selected, cx, snapshot),
        TargetKind::Ground => false,
    }
}

fn emit_use_on_loc(
    exec: &UseExec,
    src: &ItemView,
    cx: &mut ActionContext<'_>,
    snapshot: &SnapshotView<'_>,
) -> bool {
    let Some(rows) = snapshot.locs() else {
        return false;
    };
    let Some(loc) = rows.value.iter().find(|r| {
        matches_id_or_name(
            r.id,
            r.name.as_deref(),
            exec.target_id,
            exec.target.as_deref(),
        )
    }) else {
        return false;
    };
    let _ = cx.emit(InteractReq::UseOn {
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
    });
    true
}

fn emit_use_on_npc(
    exec: &UseExec,
    src: &ItemView,
    cx: &mut ActionContext<'_>,
    snapshot: &SnapshotView<'_>,
) -> bool {
    let Some(npc) = find_npc(
        snapshot,
        exec.target.as_deref().unwrap_or_default(),
        exec.target_id,
    ) else {
        return false;
    };
    let _ = cx.emit(InteractReq::UseOn {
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
    });
    true
}

fn emit_use_on_item(
    exec: &UseExec,
    src: &ItemView,
    selected: &SelectedGameData,
    cx: &mut ActionContext<'_>,
    snapshot: &SnapshotView<'_>,
) -> bool {
    let dst_id = match exec.target_id {
        Some(id) => Some(id),
        None => exec
            .target
            .as_deref()
            .and_then(|t| resolve_item_id(selected, t)),
    };
    let (Some(id), Some(rows)) = (dst_id, snapshot.inventory()) else {
        return false;
    };
    let Some(dst) = rows
        .value
        .iter()
        .find(|r| r.def.id == id && r.count > 0 && r.slot != src.slot)
    else {
        return false;
    };
    let _ = cx.emit(InteractReq::UseOn {
        name: src.def.name.clone().unwrap_or_else(|| exec.item.clone()),
        kind: "item".to_owned(),
        target_name: dst.def.name.clone(),
        x: 0,
        z: 0,
        level: 0,
        index: None,
        source_item_id: Some(src.def.id),
        source_item_slot: Some(src.slot),
        target_item_id: Some(dst.def.id),
        target_item_slot: Some(dst.slot),
    });
    true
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

const fn idle_working() -> StepPoll {
    StepPoll::Working {
        in_combat: false,
        neural: false,
    }
}
