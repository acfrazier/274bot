use super::super::{dispatch_script_interact_cached_scoped, script_slot};
#[cfg(feature = "test-support")]
use super::frame::SnapshotSource;
use super::frame::{NativeInteractionMeta, ObserveFrame, ObservePassState, SnapshotArgument};
use super::native_effects::dispatch_native_interaction_effect;
use super::queued::{dispatch_queued_interacts, reject_unhandled_bank_reqs};
#[cfg(test)]
use super::test_hooks::{run_ordered_dispatch_hook, wait_dispatch_barrier};
use super::watchdog::sync_nav_bot_slot_state;
#[cfg(feature = "test-support")]
use crate::tick_engine_test_support::TickEngineTestHook;
use api::interact::Driver;
use api::snapshot::GameSnapshot;
use script::SlotScript;
use std::sync::{Arc, Mutex};

/// Returns `false` when the slot lock is poisoned and the observer should
/// return immediately before dispatching queued cheats.
pub(super) fn dispatch_observed_slot_actions(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: &mut SnapshotArgument<'_>,
    observed_slot: Option<&Arc<Mutex<SlotScript>>>,
    pass: &mut ObservePassState,
) -> bool {
    // Dispatch the shim's interact requests through the slot's own Driver
    // (open/deposit/withdraw) and the shared walk arm (bank-stand walks
    // with default FindOptions, so wilderness/quest gates fail closed).
    // The guardian's hold drops them: the script's parked wait stays
    // frozen, and a later retry re-queues what still matters.
    // The card's own work goes out outside every hold. The Guardian's Fight
    // child goes out under the Guardian's hold, and only its rows do.
    // An armed approach watch needs each pass's snapshot to see the silent
    // wait after its click went out, so it opens the gate with no queued row.
    let ordinary_gate = frame.up
        && !frame.hold
        && (!pass.interact.is_empty() || pass.has_native_actions || pass.has_approach_watch);
    let child_gate = frame.up && pass.child_rows;
    if !(ordinary_gate || child_gate) {
        if !pass.interact.is_empty() {
            return reject_unhandled_bank_reqs(
                frame,
                observed_slot,
                &pass.interact,
                pass.slot_work_epoch,
            );
        }
        return true;
    }
    if snapshot.read().is_none() {
        return reject_unhandled_bank_reqs(
            frame,
            observed_slot,
            &pass.interact,
            pass.slot_work_epoch,
        );
    }
    #[cfg(test)]
    wait_dispatch_barrier();
    let Some(dispatch_slot) = script_slot(frame.scripts, frame.name) else {
        return true;
    };
    let same_lifetime = observed_slot.is_some_and(|observed| Arc::ptr_eq(observed, &dispatch_slot));
    let Ok(mut slot) = dispatch_slot.lock() else {
        return false;
    };
    let card_open = ordinary_gate
        && (slot.state() == script::RunState::Running || slot.completed_seat_dispatch_open());
    if same_lifetime && (card_open || child_gate) && Some(slot.work_epoch()) == pass.slot_work_epoch
    {
        dispatch_admitted_slot(frame, driver, snapshot, &mut slot, card_open, pass);
    } else {
        settle_unadmitted_slot(observed_slot, same_lifetime, &mut slot, pass);
    }
    true
}

/// Dispatch an admitted slot's work: the walk releases first when the card is
/// open, then the native actions, then the queued interacts.
fn dispatch_admitted_slot(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: &mut SnapshotArgument<'_>,
    slot: &mut SlotScript,
    card_open: bool,
    pass: &mut ObservePassState,
) {
    let compatibility_work_scope = slot.work_scope();
    sync_nav_bot_slot_state(frame, slot, true);
    // The native seat encodes release rows ahead of gameplay,
    // but its two host consumers drain separately. Deliver JS
    // Walk releases before the native action loop as well, so
    // a fresh native drive cannot overtake a reserved stop.
    if card_open
        && pass
            .interact
            .iter()
            .any(|queued| matches!(queued.req, script::interact::InteractReq::AbortWalk { .. }))
    {
        let (releases, remaining): (Vec<_>, Vec<_>) = std::mem::take(&mut pass.interact)
            .into_iter()
            .partition(|queued| {
                matches!(queued.req, script::interact::InteractReq::AbortWalk { .. })
            });
        pass.interact = remaining;
        let release_reqs: Vec<_> = releases.into_iter().map(|queued| queued.req).collect();
        pass.wrote |= dispatch_script_interact_cached_scoped(
            driver,
            &frame.interact_context(snapshot, compatibility_work_scope),
            Some(slot),
            release_reqs,
        );
    }
    // Count observed server ticks of an armed approach watch
    // from this pass's snapshot before the pass dispatches.
    slot.observe_native_approach(snapshot, frame.tick);
    dispatch_native_actions(
        frame,
        driver,
        snapshot,
        slot,
        NativeActionGate {
            card_open,
            work_scope: compatibility_work_scope,
        },
        pass,
    );
    if !card_open {
        refuse_held_card_requests(slot, pass);
    }
    dispatch_queued_interacts(
        frame,
        driver,
        snapshot,
        slot,
        compatibility_work_scope,
        pass,
    );
}

/// Under the Guardian's hold the card's own requests are not sent. The ones
/// that wait for an answer get their refusal, as the held path gives them.
fn refuse_held_card_requests(slot: &mut SlotScript, pass: &mut ObservePassState) {
    for queued in std::mem::take(&mut pass.interact) {
        match queued.req {
            script::interact::InteractReq::WithdrawX { .. } => {
                slot.complete_withdraw_x(false);
            }
            script::interact::InteractReq::Deposit { .. }
            | script::interact::InteractReq::Withdraw { .. } => {
                slot.complete_bank_op(false);
            }
            _ => {}
        }
    }
}

/// Settle a locked slot the pass did not admit: revoke a stale batch, or
/// restore a paused slot's host interacts.
fn settle_unadmitted_slot(
    observed_slot: Option<&Arc<Mutex<SlotScript>>>,
    same_lifetime: bool,
    slot: &mut SlotScript,
    pass: &mut ObservePassState,
) {
    if same_lifetime && Some(slot.work_epoch()) != pass.slot_work_epoch && pass.has_native_actions {
        // The existing session-work revocation owns stale
        // outbox cleanup. Do not leave an admitted batch to be
        // dispatched against a later observation key.
        slot.reset_session_work();
    } else if !same_lifetime && pass.has_native_actions {
        // A replacement slot must not inherit the old object's
        // admitted batch rows; revoke through its lifecycle path.
        if let Some(stale_slot) = observed_slot {
            if let Ok(mut stale_slot) = stale_slot.lock() {
                stale_slot.reset_session_work();
            }
        }
    } else if same_lifetime
        && slot.state() == script::RunState::Paused
        && Some(slot.work_epoch()) == pass.slot_work_epoch
    {
        slot.restore_host_interacts(std::mem::take(&mut pass.interact));
    }
}

/// What one native dispatch pass may send: whether the card is open, and the
/// work scope its requests carry.
#[derive(Clone, Copy)]
struct NativeActionGate {
    card_open: bool,
    work_scope: Option<api::identity::Scope>,
}

/// A host action's authority with its typed request.
struct NativeRequest<R> {
    authority: script::native::HostAuthority,
    request: R,
}
/// One admitted native action, ready for its effect: the authority and batch that
/// admitted it, its bank trace and walk assessment, and the work scope it carries.
struct NativeAction {
    authority: script::native::HostAuthority,
    #[cfg(test)]
    batch: u64,
    bank_deposit: Option<std::sync::Arc<script::native::BankDepositTrace>>,
    bank_pick: Option<std::sync::Arc<script::combat::risk::RouteAssessment>>,
    work_scope: Option<api::identity::Scope>,
    effect: script::native::HostEffect,
}

fn dispatch_native_actions(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: &mut SnapshotArgument<'_>,
    slot: &mut SlotScript,
    gate: NativeActionGate,
    pass: &mut ObservePassState,
) {
    let mut refused_batch = None;
    while let Some(mut action) = slot.take_dispatch_action(!gate.card_open) {
        let batch = action.batch();
        let authority = action.authority();
        let bank_deposit = action.take_bank_deposit();
        let bank_pick = action.bank_walk_assessment().cloned();
        if !authority.live() {
            continue;
        }
        pass.exclusive |= batch != 0;
        if batch != 0 && refused_batch == Some(batch) {
            refuse_batch_member(frame, snapshot, slot, &authority);
            continue;
        }
        if !native_action_is_current(frame, &action) {
            continue;
        }
        #[cfg(all(
            feature = "scenario-luau",
            any(feature = "live-harness", feature = "test-support")
        ))]
        if reject_fenced_scenario(frame, &action.effect) {
            break;
        }
        let refused = dispatch_native_effect(
            frame,
            driver,
            snapshot,
            slot,
            pass,
            NativeAction {
                authority,
                #[cfg(test)]
                batch,
                bank_deposit,
                bank_pick,
                work_scope: gate.work_scope,
                effect: action.effect,
            },
        );
        if refused && batch != 0 {
            refused_batch = Some(batch);
        }
    }
}

/// Send one admitted native action to its effect. Returns whether an interaction
/// was refused, so its batch admits no later member.
fn dispatch_native_effect(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: &mut SnapshotArgument<'_>,
    slot: &mut SlotScript,
    pass: &mut ObservePassState,
    action: NativeAction,
) -> bool {
    let NativeAction {
        authority,
        #[cfg(test)]
        batch,
        bank_deposit,
        bank_pick,
        work_scope,
        effect,
    } = action;
    match effect {
        script::native::HostEffect::ServerOrdered(envelope) => {
            pass.wrote |= dispatch_native_server_ordered_effect(
                frame, driver, snapshot, slot, &authority, &envelope,
            );
            false
        }
        script::native::HostEffect::Interaction(request) => {
            let meta = NativeInteractionMeta {
                authority,
                request,
                #[cfg(test)]
                batch,
                bank_deposit,
                compatibility_work_scope: work_scope,
            };
            !dispatch_native_interaction_effect(frame, driver, snapshot, slot, meta, pass)
        }
        script::native::HostEffect::Walk(request) => {
            dispatch_native_walk(
                frame,
                snapshot,
                slot,
                NativeRequest { authority, request },
                bank_pick,
                pass,
            );
            false
        }
        script::native::HostEffect::AssessWalk(request) => {
            dispatch_native_assess(
                frame,
                snapshot,
                slot,
                NativeRequest { authority, request },
                pass,
            );
            false
        }
        script::native::HostEffect::BankPick(request) => {
            dispatch_native_bank_pick(
                frame,
                snapshot,
                slot,
                NativeRequest { authority, request },
                work_scope,
                pass,
            );
            false
        }
        script::native::HostEffect::ServicePick(request) => {
            dispatch_native_service_pick(
                frame,
                snapshot,
                slot,
                NativeRequest { authority, request },
                work_scope,
            );
            false
        }
    }
}

/// A refused batch's later members settle as refused, with the chat cursor.
fn refuse_batch_member(
    frame: &ObserveFrame<'_>,
    snapshot: &SnapshotArgument<'_>,
    slot: &mut SlotScript,
    authority: &script::native::HostAuthority,
) {
    slot.complete_native_interaction(
        authority,
        script::native::InteractionReceipt {
            request_id: authority.request_id().get(),
            evidence: api::quest_progress::EvidenceStamp {
                run: authority.run(),
                tick: frame.tick,
                sequence: frame.tick,
            },
            accepted: false,
            chat_since: snapshot
                .chat_lines()
                .first()
                .map_or(0, |line| line.sequence),
        },
    );
}

/// Whether an action still applies: a walk or walk-to request is dropped once
/// its observed walk decision is no longer current.
fn native_action_is_current(frame: &ObserveFrame<'_>, action: &script::native::HostAction) -> bool {
    let current = frame
        .navs
        .lock()
        .expect("navs mutex poisoned")
        .get(frame.name)
        .is_none_or(|bot| bot.walking_decision_is_current(action.observed_walk_outcome_seq));
    current
        || !matches!(
            &action.effect,
            script::native::HostEffect::Walk(_)
                | script::native::HostEffect::Interaction(
                    script::interact::InteractReq::WalkTo { .. }
                )
        )
}

/// A fenced scenario file refuses the effect it was handed; the caller stops.
#[cfg(all(
    feature = "scenario-luau",
    any(feature = "live-harness", feature = "test-support")
))]
fn reject_fenced_scenario(frame: &ObserveFrame<'_>, effect: &script::native::HostEffect) -> bool {
    let Some(file) = frame.file else {
        return false;
    };
    if !file.role.fenced() {
        file.role.reject_effect(
            file.run,
            match effect {
                script::native::HostEffect::Interaction(_) => "native interaction effect",
                script::native::HostEffect::Walk(_) => "native walk effect",
                script::native::HostEffect::BankPick(_) => "native bank-pick effect",
                script::native::HostEffect::ServicePick(_) => "native service-pick effect",
                script::native::HostEffect::AssessWalk(_) => "native walk-assess effect",
                script::native::HostEffect::ServerOrdered(_) => "native server-ordered effect",
            },
        );
    }
    true
}

/// Queue a native walk for its owner's route, after its prerequisite gate.
fn dispatch_native_walk(
    frame: &ObserveFrame<'_>,
    snapshot: &mut SnapshotArgument<'_>,
    slot: &mut SlotScript,
    req: NativeRequest<script::native::WalkRequest>,
    bank_pick: Option<std::sync::Arc<script::combat::risk::RouteAssessment>>,
    pass: &mut ObservePassState,
) {
    let NativeRequest { authority, request } = req;
    #[cfg(test)]
    crate::combat_proof::record_walk(
        frame.name,
        frame.tick,
        authority.run(),
        authority.request_id().get(),
        authority.action_id().get(),
        &request,
        snapshot,
    );
    api::host_log!(
        api::hostlog::Category::NavTrace,
        api::hostlog::Level::Debug,
        "native-walk-request tick={} request_id={}",
        frame.tick,
        authority.request_id().get()
    );
    let prereq_allow = super::super::walk_permissions::native_prereq_allow(
        frame.navs,
        frame.name,
        request.options,
        pass.walk_permissions,
    );
    slot.capture_native_walk_prereq_allow(&authority, prereq_allow);
    // A refusal reaches the owner as a typed `Refused` receipt on
    // the next observation.
    frame.walk_arm().queue_native_route(
        snapshot,
        request,
        authority,
        pass.walk_permissions,
        slot.manual_route_bank_fetch(),
        bank_pick.as_ref(),
    );
}

/// Queue a native walk assessment for its owner, with the evidence stamp of
/// this tick.
fn dispatch_native_assess(
    frame: &ObserveFrame<'_>,
    snapshot: &mut SnapshotArgument<'_>,
    slot: &mut SlotScript,
    req: NativeRequest<script::native::WalkRequest>,
    pass: &mut ObservePassState,
) {
    let NativeRequest { authority, request } = req;
    frame.walk_arm().queue_native_assess(
        snapshot,
        request,
        authority.clone(),
        api::quest_progress::EvidenceStamp {
            run: authority.run(),
            tick: frame.tick,
            sequence: frame.tick,
        },
        pass.walk_permissions,
        slot.manual_route_bank_fetch(),
    );
}

/// Queue a native bank pick under the frame's work scope; without one, the pick
/// is refused on the owner's receipt.
fn dispatch_native_bank_pick(
    frame: &ObserveFrame<'_>,
    snapshot: &mut SnapshotArgument<'_>,
    slot: &mut SlotScript,
    req: NativeRequest<script::native_bank::BankPickRequest>,
    work_scope: Option<api::identity::Scope>,
    pass: &mut ObservePassState,
) {
    let NativeRequest { authority, request } = req;
    let evidence = api::quest_progress::EvidenceStamp {
        run: authority.run(),
        tick: frame.tick,
        sequence: frame.tick,
    };
    let Some(scope) = work_scope else {
        slot.complete_native_bank_pick(
            &authority,
            script::native_bank::BankPickReceipt {
                request_id: authority.request_id().get(),
                evidence,
                outcome: script::native_bank::BankPickOutcome::Refused {
                    denial: script::native::WalkDenial {
                        reason: script::native::WalkRefusal::SearchIncomplete {
                            nodes_settled: None,
                        },
                        detail: Some(Arc::from("bank selection has no current work scope")),
                    },
                    assessment: None,
                },
            },
        );
        return;
    };
    super::super::bank::queue_native_bank_pick_scoped(
        super::super::bank::BankSlot {
            navs: frame.navs,
            name: frame.name,
            scope,
            world: frame.world,
            state: frame.state.as_ref(),
            snapshot: snapshot
                .read()
                .expect("snapshot access requires a published snapshot"),
        },
        super::super::bank::NativeBankPickInput {
            request,
            authority,
            evidence,
        },
        pass.walk_permissions,
    );
}

/// Queue a native service pick under the frame's work scope; without one, the
/// pick settles as not settled.
fn dispatch_native_service_pick(
    frame: &ObserveFrame<'_>,
    snapshot: &mut SnapshotArgument<'_>,
    slot: &mut SlotScript,
    req: NativeRequest<script::native_bank::ServicePickRequest>,
    work_scope: Option<api::identity::Scope>,
) {
    let NativeRequest { authority, request } = req;
    let evidence = api::quest_progress::EvidenceStamp {
        run: authority.run(),
        tick: frame.tick,
        sequence: frame.tick,
    };
    let Some(scope) = work_scope else {
        slot.complete_native_service_pick(
            &authority,
            script::native_bank::ServicePickReceipt {
                request_id: authority.request_id().get(),
                evidence,
                outcome: script::native_bank::ServicePickOutcome::NotSettled,
            },
        );
        return;
    };
    super::super::bank::queue_native_service_pick_scoped(
        super::super::bank::BankSlot {
            navs: frame.navs,
            name: frame.name,
            scope,
            world: frame.world,
            state: frame.state.as_ref(),
            snapshot: snapshot
                .read()
                .expect("snapshot access requires a published snapshot"),
        },
        super::super::bank::NativeServicePickInput {
            request,
            authority,
            evidence,
            session_permissions: slot.api_gather_walk_permissions(),
        },
    );
}
fn dispatch_native_server_ordered_effect(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: &mut SnapshotArgument<'_>,
    slot: &mut SlotScript,
    authority: &script::native::HostAuthority,
    envelope: &script::surface::ServerOrderedEnvelope,
) -> bool {
    #[cfg(test)]
    run_ordered_dispatch_hook(authority);
    let selected = slot.compiled_game_data();
    let builtin_gatherer_knife = slot.is_builtin_gatherer_run(authority.run());
    let dispatch = {
        let mut dispatch_with_snapshot = |dispatch_snapshot: &GameSnapshot| {
            super::super::dispatch_native_server_ordered(
                driver,
                super::super::OrderedDispatchContext {
                    snapshot: dispatch_snapshot,
                    selected: selected.as_deref(),
                    input: frame.slot_input,
                    builtin_gatherer_knife,
                },
                authority,
                envelope,
            )
        };
        #[cfg(feature = "test-support")]
        let dispatch = if let Some(hook) = TickEngineTestHook::current() {
            match &mut snapshot.source {
                SnapshotSource::Mutable(snapshot) => {
                    let guard = hook.begin_dispatch(
                        Some(&mut **snapshot),
                        frame.tick as u32,
                        authority,
                        envelope,
                    );
                    let dispatch = dispatch_with_snapshot(
                        guard.snapshot().expect("mutable dispatch snapshot exists"),
                    );
                    hook.record_dispatch(
                        dispatch,
                        frame.tick,
                        guard.request_debug(),
                        guard.mutation_applied(),
                    );
                    dispatch
                }
                SnapshotSource::ReadOnly(snapshot) => {
                    let guard = hook.begin_dispatch(None, frame.tick as u32, authority, envelope);
                    let dispatch = dispatch_with_snapshot(
                        snapshot.as_deref().expect("dispatch snapshot is published"),
                    );
                    hook.record_dispatch(
                        dispatch,
                        frame.tick,
                        guard.request_debug(),
                        guard.mutation_applied(),
                    );
                    dispatch
                }
            }
        } else {
            dispatch_with_snapshot(snapshot)
        };
        #[cfg(not(feature = "test-support"))]
        let dispatch = dispatch_with_snapshot(snapshot);
        dispatch
    };
    let wired = dispatch.wire_events != 0;
    slot.complete_native_server_ordered(
        authority,
        script::native::ServerOrderedCompletion {
            evidence: api::quest_progress::EvidenceStamp {
                run: authority.run(),
                tick: frame.tick,
                sequence: frame.tick,
            },
            dispatch,
        },
    );
    wired
}
