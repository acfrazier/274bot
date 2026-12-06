use super::super::NavBot;
use super::*;
use api::interact::{ActionSpec, Driver, Interactions, OpTarget};
use api::quest_progress::EvidenceStamp;
use api::snapshot::{GameSnapshot, ReadContext, SnapshotView, WorldTile};
use nav_planner::arrival::ArrivalKind;
use script::combat::{GuardFailure, GuardOp, GuardProtect};
use std::collections::HashMap;
use std::sync::Arc;

pub(crate) fn abort_script_walk(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
) {
    if let Some(bot) = navs.lock().expect("navs mutex poisoned").get_mut(name) {
        abort_walk_on_bot(bot);
    }
}

/// Fold a compatibility transfer before the observer reports a Load terminal.
/// A true result consumes that Load terminal, not an inner native terminal.
pub(crate) fn observe_compat_walk(
    slot: &mut script::SlotScript,
    bot: &mut NavBot,
    here: Option<WorldTile>,
    name: &str,
) -> bool {
    let consumed = settle_compat_walk_terminal(slot, bot);
    let Some(request_id) = bot.compat_walk_request_id() else {
        return consumed;
    };
    if !bot.compat_walk_context_current() {
        bot.retire_compat_walk(request_id);
        return consumed;
    }
    if bot.compat_walk_handed_over() {
        return true;
    }
    if !bot.compat_walk_direct_terminal() {
        return consumed;
    }

    // This is the terminal's first owner decision, including denied or failed
    // handovers. Keep the matched page's stamp, not this observer's tick.
    if let Some(observation) = bot.compat_walk_refusal() {
        if slot.record_gate_refusal(observation.fact.observed.run, observation) {
            api::host_log!(
                api::hostlog::Category::NavEvent,
                api::hostlog::Level::Info,
                slot = name,
                "prereq refusal-record owner=compat request={} run={:?} tick={} sequence={}",
                request_id,
                observation.fact.observed.run,
                observation.fact.observed.tick,
                observation.fact.observed.sequence,
            );
        }
    }
    let run = bot.compat_walk_run().expect("retained compatibility run");
    if let Some(handover) = here.and_then(|here| bot.take_compat_walk_handover(here)) {
        return accept_compat_handover(slot, bot, name, request_id, run, handover);
    }

    // An ordinary direct terminal keeps the existing observer/seat path.
    bot.retire_compat_walk(request_id);
    consumed
}

/// Settles the compatibility terminal the slot holds for this bot, if any.
fn settle_compat_walk_terminal(slot: &mut script::SlotScript, bot: &mut NavBot) -> bool {
    use script::native::{ActionError, WalkEnd};

    let mut consumed = false;
    if let Some((run, request_id, result)) = slot.take_compat_walk_terminal() {
        let request_id = request_id.get();
        if bot.compat_walk_run() == Some(run)
            && bot.compat_walk_request_id() == Some(request_id)
            && bot.compat_walk_context_current()
            && bot.compat_walk_handed_over()
        {
            let (end, detail) = match result {
                Ok(receipt) => {
                    let detail = receipt.failure_detail();
                    (receipt.end, detail)
                }
                Err(error) => {
                    let end = match error {
                        ActionError::Cancelled => WalkEnd::Cancelled,
                        ActionError::UserInput => WalkEnd::UserInput,
                        _ => WalkEnd::Failed,
                    };
                    (end, Some(Arc::from(error.to_string())))
                }
            };
            consumed = bot.complete_compat_walk(request_id, end, detail);
            if consumed {
                slot.finish_compat_walk(request_id);
            }
        }
    }
    consumed
}

/// Hands an accepted compatibility walk to the slot, or retires it when refused.
fn accept_compat_handover(
    slot: &mut script::SlotScript,
    bot: &mut NavBot,
    name: &str,
    request_id: u64,
    run: api::selected::RunKey,
    handover: script::native::WalkHandover,
) -> bool {
    use script::native::WalkEnd;

    let entry = match &handover.entry {
        script::native::HandoverEntry::NeedsStep(_) => "NeedsStep",
        script::native::HandoverEntry::GateRefused(_) => "GateRefused",
    };
    api::host_log!(
        api::hostlog::Category::NavEvent,
        api::hostlog::Level::Info,
        slot = name,
        "prereq handover owner=compat entry={} request={} run={:?}",
        entry,
        request_id,
        run,
    );
    if let Err(error) = slot.accept_compat_walk_handover(run, handover) {
        bot.complete_compat_walk(
            request_id,
            WalkEnd::Refused,
            Some(Arc::from(format!(
                "walk prerequisite handover was refused: {error:?}"
            ))),
        );
        // No runner owns this terminal. Let the ordinary observer retire
        // the admitted physical walk's release reservation.
        return false;
    }
    true
}

/// End the uid's walk follow and everything that shares its ownership. A
/// still-live native owner receives `Cancelled`; a revoked one nothing.
pub(in super::super) fn abort_walk_on_bot(bot: &mut NavBot) {
    abort_walk_on_bot_with_end(bot, script::native::WalkEnd::Cancelled);
}

pub(in super::super) fn abort_walk_on_bot_with_end(bot: &mut NavBot, end: script::native::WalkEnd) {
    let manual = end == script::native::WalkEnd::UserInput;
    if bot.bank_pick.walking(bot.route_generation) {
        bot.bank_pick.reset();
    }
    bot.route_generation = bot.route_generation.wrapping_add(1);
    bot.clear_route();
    // Only the walk's own route work ends here. A live advisory assessment has
    // its own owner, answers its own request, and outlives the walk.
    bot.supersede_walk_route_work();
    bot.requested_route = None;
    bot.end_native_walk(end);
    bot.route_loc_id = None;
    bot.route_loc_geometry = (false, false);
    bot.route_arrival = ArrivalKind::Reach;
    bot.route_quest_evidence = None;
    bot.walk_no_progress.reset();
    bot.walk_request_id = 0;
    if !manual {
        bot.clear_walk_outcome();
    }
    bot.traveller.clear();
    // Bank work and carried routes share the revoked walk's ownership.
    bot.bank_fetch = None;
    bot.carried_walk = None;
    owe_walk_guard_off(bot);
}

pub(super) fn guard_view(snapshot: &GameSnapshot) -> SnapshotView<'_> {
    SnapshotView::new(
        Some(snapshot),
        EvidenceStamp {
            run: api::selected::RunKey {
                slot: 0,
                run: 0,
                session: 0,
            },
            tick: u64::from(snapshot.tick()),
            sequence: 0,
        },
    )
}

pub(super) fn unprotectable_detail(protect: GuardProtect, reason: GuardFailure) -> Arc<str> {
    let (level, name) = match protect {
        GuardProtect::Magic => (37, "Protect from Magic"),
        GuardProtect::Missiles => (40, "Protect from Missiles"),
        GuardProtect::Melee => (43, "Protect from Melee"),
    };
    Arc::from(match reason {
        GuardFailure::PrayerLevel => format!("Prayer {level} needed for {name}"),
        GuardFailure::NoPrayerPoints => {
            format!("No Prayer points or prayer potion available for {name}")
        }
    })
}

pub(crate) fn apply_guard_op(
    driver: &mut dyn Driver,
    snapshot: &GameSnapshot,
    op: &GuardOp,
    account: Option<&str>,
) -> bool {
    let _ = account;
    let (sent, kind, component) = match op {
        GuardOp::IfButton { component } if *component > 0 => {
            let ctx = ReadContext::new(snapshot);
            let sent = ctx.component(*component).is_some_and(|widget| {
                matches!(
                    Interactions::new(snapshot, driver).if_button(widget),
                    api::interact::SendResult::Sent { .. }
                )
            });
            (sent, "if-button", Some(*component))
        }
        GuardOp::Drink { name, .. } => {
            let sent = snapshot
                .inventory()
                .iter()
                .find(|row| {
                    matches!(row.def.name.as_deref(), Some(got) if got.eq_ignore_ascii_case(name.as_ref()))
                })
                .is_some_and(|item| {
                    matches!(
                        Interactions::new(snapshot, driver)
                            .interact(OpTarget::Item(item), ActionSpec::Label("Drink".into())),
                        api::interact::SendResult::Sent { .. }
                    )
                });
            (sent, "drink", None)
        }
        GuardOp::Eat { name } => {
            let sent = snapshot
                .inventory()
                .iter()
                .find(|row| {
                    matches!(row.def.name.as_deref(), Some(got) if got.eq_ignore_ascii_case(name.as_ref()))
                })
                .is_some_and(|item| {
                    matches!(
                        Interactions::new(snapshot, driver)
                            .interact(OpTarget::Item(item), ActionSpec::Label("Eat".into())),
                        api::interact::SendResult::Sent { .. }
                    )
                });
            (sent, "eat", None)
        }
        _ => return false,
    };
    #[cfg(test)]
    if sent {
        if let Some(account) = account {
            let item = match op {
                GuardOp::Eat { name } | GuardOp::Drink { name, .. } => Some(name.as_ref()),
                _ => None,
            };
            crate::combat_proof::record_guard(account, snapshot, kind, component, item);
        }
    }
    #[cfg(feature = "test-support")]
    if sent {
        if let Some(account) = account {
            crate::play_scripts::notify_guard_action_for_test(account, snapshot, op);
        }
    }
    let _ = (kind, component);
    sent
}
