use super::super::{
    dispatch_observed_bank_op, dispatch_script_interact_cached_scoped, script_slot,
};
use super::frame::{ObserveFrame, ObservePassState, SnapshotArgument};
use api::interact::Driver;
use api::snapshot::GameSnapshot;
use script::SlotScript;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

#[cfg(all(
    feature = "scenario-luau",
    any(feature = "live-harness", feature = "test-support")
))]
/// `None` refuses the request. `Some(None)` admits a walk root.
/// `Some(Some(id))` admits a non-walk action root that the caller must
/// dispatch alone and report through `note_action_send`.
fn admit_file_interact(
    frame: &ObserveFrame<'_>,
    snapshot: &GameSnapshot,
    file: crate::scenario_luau::FileDispatch<'_>,
    request: &script::interact::InteractReq,
) -> Option<Option<u64>> {
    use script::interact::InteractReq;
    if file.role.fenced() {
        return None;
    }
    let radius = match request {
        InteractReq::WalkNear { radius, .. } => u16::try_from(*radius).ok(),
        _ => Some(0),
    };
    let (id, target) = match request {
        InteractReq::Walk {
            x,
            z,
            level,
            allow_teleports,
            allow_wilderness,
            allow_bank_fetch,
            allow_prereq_dialogue,
            allow_quest_start,
            request_id,
            track_door_crossing,
            avoid,
            cross,
            allow_danger_zones,
        }
        | InteractReq::WalkNear {
            x,
            z,
            level,
            allow_teleports,
            allow_wilderness,
            allow_bank_fetch,
            allow_prereq_dialogue,
            allow_quest_start,
            request_id,
            track_door_crossing,
            avoid,
            cross,
            allow_danger_zones,
            ..
        } if !allow_teleports
            && !allow_wilderness
            && !allow_bank_fetch
            && !track_door_crossing
            && !allow_danger_zones
            && *allow_prereq_dialogue != Some(true)
            && *allow_quest_start != Some(true)
            && avoid.is_empty()
            && cross.is_empty() =>
        {
            (
                *request_id,
                api::snapshot::WorldTile {
                    x: *x,
                    z: *z,
                    level: *level,
                },
            )
        }
        InteractReq::Walk { .. } | InteractReq::WalkNear { .. } => {
            file.role
                .reject_effect(file.run, "walk outside the File walk contract");
            return None;
        }
        _ => {
            return file
                .role
                .admit_action(file.run, snapshot, request)
                .map(Some)
        }
    };
    let Some(radius) = radius else {
        file.role
            .reject_effect(file.run, "walk without a contracted radius");
        return None;
    };
    if !file.role.admit_walk(file.run, snapshot, target, radius, id) {
        return None;
    }
    let mut navs = frame.navs.lock().expect("script navs lock poisoned");
    let bot = navs.entry(frame.name.to_owned()).or_default();
    **bot.file_walk.get_or_insert_default() = crate::scenario_luau::WalkTrace {
        request: id,
        ..Default::default()
    };
    Some(None)
}

/// What one queued batch admits: the requests sent now, the pending bank ops it
/// arms, and the requests refused at admission.
#[derive(Default)]
struct QueuedAdmission {
    dispatchable: Vec<script::interact::InteractReq>,
    armed: Option<script::slot::PendingWithdrawX>,
    armed_bank_op: Option<script::slot::PendingBankOp>,
    rejected_withdraw_x: usize,
    rejected_bank_op: usize,
}

pub(super) fn dispatch_queued_interacts(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: &GameSnapshot,
    slot: &mut SlotScript,
    compatibility_work_scope: Option<api::identity::Scope>,
    pass: &mut ObservePassState,
) {
    let interact = std::mem::take(&mut pass.interact);
    let mut admission = QueuedAdmission {
        dispatchable: Vec::with_capacity(interact.len()),
        ..Default::default()
    };
    for queued in interact {
        if queued.req.is_automatic_walk()
            && frame
                .navs
                .lock()
                .expect("navs mutex poisoned")
                .get(frame.name)
                .is_some_and(|bot| {
                    !bot.walking_decision_is_current(queued.observed_walk_outcome_seq)
                })
        {
            continue;
        }
        let req = queued.req;
        #[cfg(all(
            feature = "scenario-luau",
            any(feature = "live-harness", feature = "test-support")
        ))]
        if let Some(file) = frame.file {
            match admit_file_interact(frame, snapshot, file, &req) {
                None => return,
                Some(None) => {}
                Some(Some(id)) => {
                    let wrote = dispatch_script_interact_cached_scoped(
                        driver,
                        &frame.interact_context(snapshot, compatibility_work_scope),
                        Some(slot),
                        vec![req],
                    );
                    pass.wrote |= wrote;
                    file.role.note_action_send(file.run, snapshot, id, wrote);
                    continue;
                }
            }
        }
        #[cfg(test)]
        crate::combat_proof::record_shim_interactions(
            frame.name,
            frame.tick,
            std::slice::from_ref(&req),
            snapshot,
        );
        match req {
            req @ (script::interact::InteractReq::Deposit { .. }
            | script::interact::InteractReq::Withdraw { .. }) => {
                admit_bank_request(frame, driver, snapshot, pass, &mut admission, req);
            }
            req @ script::interact::InteractReq::WithdrawX { .. } => {
                admit_withdraw_x_request(frame, driver, snapshot, pass, &mut admission, req);
            }
            req => admission.dispatchable.push(req),
        }
    }
    pass.wrote |= dispatch_script_interact_cached_scoped(
        driver,
        &frame.interact_context(snapshot, compatibility_work_scope),
        Some(slot),
        std::mem::take(&mut admission.dispatchable),
    );
    settle_queued_admission(slot, pass, admission);
}

/// Admit one bank deposit or withdraw: it arms the slot's pending bank op, or is
/// refused when another op is pending or the request does not dispatch.
fn admit_bank_request(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: &GameSnapshot,
    pass: &mut ObservePassState,
    admission: &mut QueuedAdmission,
    req: script::interact::InteractReq,
) {
    if pass.pending_bank_op_active || admission.armed_bank_op.is_some() {
        admission.rejected_bank_op += 1;
    } else if let Some(pending) =
        dispatch_observed_bank_op(driver, snapshot, frame.obj_names, frame.inv, &req)
    {
        admission.armed_bank_op = Some(pending);
        pass.pending_bank_op_active = true;
        pass.wrote = true;
    } else {
        admission.rejected_bank_op += 1;
    }
}

/// Admit one withdraw-x request: it arms the slot's pending withdraw-x, or is
/// refused when one is already armed or the request does not dispatch.
fn admit_withdraw_x_request(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: &GameSnapshot,
    pass: &mut ObservePassState,
    admission: &mut QueuedAdmission,
    req: script::interact::InteractReq,
) {
    let pending = (admission.armed.is_none() && !pass.pending_withdraw_x_active)
        .then(|| {
            super::super::bank::dispatch_observed_withdraw_x(
                driver,
                snapshot,
                frame.obj_names,
                frame.inv,
                &req,
            )
        })
        .flatten();
    if let Some(pending) = pending {
        admission.armed = Some(pending);
        pass.pending_withdraw_x_active = true;
        pass.wrote = true;
    } else {
        admission.rejected_withdraw_x += 1;
    }
}

/// Settle a batch's refusals and its armed pending ops on the slot, while the
/// slot still belongs to this pass.
fn settle_queued_admission(
    slot: &mut SlotScript,
    pass: &ObservePassState,
    admission: QueuedAdmission,
) {
    if (admission.armed.is_some()
        || admission.armed_bank_op.is_some()
        || admission.rejected_withdraw_x != 0
        || admission.rejected_bank_op != 0)
        && Some(slot.work_epoch()) == pass.slot_work_epoch
    {
        for _ in 0..admission.rejected_withdraw_x {
            slot.complete_withdraw_x(false);
        }
        for _ in 0..admission.rejected_bank_op {
            slot.complete_bank_op(false);
        }
        if let Some(pending) = admission.armed_bank_op {
            if matches!(
                slot.state(),
                script::RunState::Running | script::RunState::Paused
            ) {
                slot.set_pending_bank_op(Some(pending));
                if slot.state() == script::RunState::Paused {
                    slot.freeze_pending_bank_op();
                }
            }
        }
        if let Some(pending) = admission.armed {
            if matches!(
                slot.state(),
                script::RunState::Running | script::RunState::Paused
            ) {
                slot.set_pending_withdraw_x(Some(pending));
                if slot.state() == script::RunState::Paused {
                    slot.freeze_pending_withdraw_x();
                }
            }
        }
    }
}

/// Completes any unhandled bank requests as rejected when the frame cannot
/// dispatch interactions. Returns `false` if the slot lock is poisoned.
pub(super) fn reject_unhandled_bank_reqs(
    frame: &ObserveFrame<'_>,
    observed_slot: Option<&crate::script_runtime::ScriptSlot>,
    interact: &[script::interact::QueuedInteract],
    slot_work_epoch: Option<u64>,
) -> bool {
    let rejected_x = interact
        .iter()
        .filter(|queued| matches!(queued.req, script::interact::InteractReq::WithdrawX { .. }))
        .count();
    let rejected_bank = interact
        .iter()
        .filter(|queued| {
            matches!(
                queued.req,
                script::interact::InteractReq::Deposit { .. }
                    | script::interact::InteractReq::Withdraw { .. }
            )
        })
        .count();
    if rejected_x == 0 && rejected_bank == 0 {
        return true;
    }
    if let Some(slot) = script_slot(frame.scripts, frame.name) {
        let same_lifetime = observed_slot.is_some_and(|observed| Arc::ptr_eq(observed, &slot));
        let Ok(mut slot) = slot.lock() else {
            return false;
        };
        if same_lifetime && Some(slot.work_epoch()) == slot_work_epoch {
            for _ in 0..rejected_x {
                slot.complete_withdraw_x(false);
            }
            for _ in 0..rejected_bank {
                slot.complete_bank_op(false);
            }
        }
    }
    true
}

pub(super) fn dispatch_queued_cheats(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: &SnapshotArgument<'_>,
    cheats: &Arc<Mutex<HashMap<String, VecDeque<String>>>>,
    mut debug_replies: Option<&mut super::super::debug_replies::DebugReplies>,
    wrote: &mut bool,
) {
    let cmds = {
        let mut all = cheats.lock().expect("cheats mutex poisoned");
        all.get_mut(frame.name)
            .map(std::mem::take)
            .unwrap_or_default()
    };
    for queued in cmds.into_iter().filter(|_| frame.up) {
        let (cmd, observe_replies) = match queued.strip_prefix(crate::Play::INTERNAL_CHEAT_PREFIX) {
            Some(cmd) => (cmd.to_string(), false),
            None => (queued, true),
        };
        if api::interact::cheat(driver, &cmd) == client::CheatSend::Sent {
            #[cfg(test)]
            if let Some(snapshot) = snapshot.read() {
                crate::combat_proof::record_other_request(
                    frame.name,
                    Some(frame.tick),
                    snapshot,
                    "cheat",
                    &cmd,
                );
            } else {
                crate::combat_proof::mark_invalid(
                    frame.name,
                    "cheat emitted without a capture snapshot",
                );
            }
            *wrote = true;
            if observe_replies {
                if let (Some(replies), Some(snapshot)) =
                    (debug_replies.as_deref_mut(), snapshot.read())
                {
                    replies.sent(frame.name, cmd, snapshot);
                }
            }
        } else {
            api::host_log!(
                api::hostlog::Category::Lifecycle,
                api::hostlog::Level::Warn,
                slot = frame.name,
                "debug ::{cmd}: refused by client cheat admission"
            );
        }
    }
}
