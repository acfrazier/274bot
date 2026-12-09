use super::super::{
    dispatch_native_bank_deposit, dispatch_script_interact_outcome, BankDepositDispatch, NavBot,
};
use super::frame::{NativeInteractionMeta, ObserveFrame, ObservePassState};
use api::host_log;
use api::hostlog::{Category, Level};
use api::interact::Driver;
use api::snapshot::GameSnapshot;
use script::SlotScript;
use std::sync::Arc;

pub(super) fn dispatch_native_interaction_effect(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: &GameSnapshot,
    slot: &mut SlotScript,
    meta: NativeInteractionMeta,
    pass: &mut ObservePassState,
) -> bool {
    let request = meta.request;
    let authority = &meta.authority;
    let bank_deposit = &meta.bank_deposit;
    #[cfg(test)]
    let proof_capture = crate::combat_proof::capture_enabled(frame.name);
    #[cfg(test)]
    let packet_trace_enabled =
        bank_deposit.is_some() || api::hostlog::enabled(Category::InteractTrace) || proof_capture;
    #[cfg(not(test))]
    let packet_trace_enabled =
        bank_deposit.is_some() || api::hostlog::enabled(Category::InteractTrace);
    let packet_trace = packet_trace_enabled
        .then(|| driver.packet_checkpoint())
        .flatten();
    #[cfg(test)]
    let proof_request = proof_capture.then(|| request.clone());
    #[cfg(test)]
    let mut proof_wire_opcodes = proof_capture.then(Vec::new);
    #[cfg(test)]
    let mut proof_decoded = false;
    #[cfg(all(windows, test, feature = "journal-paint-proof"))]
    let proof_close = matches!(&request, script::interact::InteractReq::CloseModal);
    let bank_dispatch = bank_deposit
        .as_ref()
        .map(|trace| bank_deposit_dispatch(frame, driver, snapshot, &request, trace, authority));
    let (accepted, approach_reach, mut approach_watch) = match bank_dispatch.as_ref() {
        Some(dispatch) => (dispatch.accepted, None, None),
        None => send_native_request(
            frame,
            driver,
            snapshot,
            slot,
            pass,
            (request, meta.compatibility_work_scope),
        ),
    };
    let mut emitted_packets = 0;
    let mut opcode = None;
    if let Some(checkpoint) = packet_trace {
        let decoded = driver.trace_packets(*checkpoint, &mut |packet_opcode| {
            emitted_packets += 1;
            opcode.get_or_insert(packet_opcode);
            #[cfg(test)]
            if let Some(opcodes) = proof_wire_opcodes.as_mut() {
                opcodes.push(packet_opcode);
            }
            host_log!(
                Category::InteractTrace,
                Level::Debug,
                "native-packet account={} run={:?} tick={} request={} opcode={packet_opcode}",
                frame.name,
                authority.run(),
                frame.tick,
                authority.request_id(),
            );
        });
        #[cfg(test)]
        {
            proof_decoded = decoded;
        }
        host_log!(
            Category::InteractTrace,
            Level::Debug,
            "native-packets account={} run={:?} tick={} request={} count={emitted_packets} decoded={decoded} accepted={accepted}",
            frame.name,
            authority.run(),
            frame.tick,
            authority.request_id(),
        );
    }
    if let (Some(trace), Some(dispatch)) = (bank_deposit.as_ref(), bank_dispatch.as_ref()) {
        host_log!(
            Category::BankOp,
            Level::Debug,
            "bank-deposit-dispatch run={:?} bank_generation={} transfer={} request={} click_tick={} tick={} id={} slot={} component={} option={} operation={} accepted={} refusal={:?} emitted_packets={} opcode={:?}",
            authority.run(),
            trace.generation,
            trace.transfer,
            authority.request_id(),
            trace.click_tick,
            frame.tick,
            trace.id,
            trace.slot,
            trace.component,
            trace.option,
            trace.operation,
            dispatch.accepted,
            dispatch.refusal.as_deref(),
            emitted_packets,
            opcode,
        );
    }
    #[cfg(test)]
    if let Some(request) = proof_request.as_ref() {
        crate::combat_proof::record_interaction(
            frame.name,
            frame.tick,
            (authority.request_id().get(), meta.batch),
            authority,
            request,
            (
                accepted,
                proof_decoded,
                proof_wire_opcodes.as_deref().unwrap_or_default(),
            ),
            snapshot,
        );
    }
    pass.wrote |= accepted;
    #[cfg(all(windows, test, feature = "journal-paint-proof"))]
    if proof_close {
        eprintln!(
            "journal-proof-close origin=host-native effect=CloseModal accepted={accepted} run={:?} request={} tick={} snapshot_root={:?} unix_ns={}",
            authority.run(),
            authority.request_id().get(),
            frame.tick,
            snapshot.modals().main,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("journal proof clock")
                .as_nanos(),
        );
    }
    complete_native_receipt(frame, snapshot, slot, authority, accepted);
    finish_native_approach(
        frame,
        slot,
        authority,
        approach_reach,
        approach_watch.take(),
        accepted,
    );
    accepted
}

/// Send a native interaction that carries no bank deposit: a withdraw-x arms the
/// slot's pending withdraw, and every other request goes out as its own outcome.
fn send_native_request(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: &GameSnapshot,
    slot: &mut SlotScript,
    pass: &mut ObservePassState,
    (request, compatibility_work_scope): (
        script::interact::InteractReq,
        Option<api::identity::Scope>,
    ),
) -> (
    bool,
    Option<api::interact::OpReach>,
    Option<api::interact::ApproachWatch>,
) {
    if matches!(request, script::interact::InteractReq::WithdrawX { .. }) {
        let accepted = if pass.pending_withdraw_x_active {
            false
        } else if let Some(pending) = super::super::bank::dispatch_observed_withdraw_x(
            driver,
            snapshot,
            frame.obj_names,
            frame.inv,
            &request,
        ) {
            slot.set_pending_withdraw_x(Some(pending));
            pass.pending_withdraw_x_active = true;
            true
        } else {
            false
        };
        (accepted, None, None)
    } else {
        let outcome = dispatch_script_interact_outcome(
            driver,
            &frame.interact_context(snapshot, compatibility_work_scope),
            Some(slot),
            [request],
        );
        (outcome.wrote, outcome.reach, outcome.watch)
    }
}

/// The deposit dispatch of a native interaction that carries a bank trace: the
/// request must match the trace's exact menu metadata before it is sent.
fn bank_deposit_dispatch(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: &GameSnapshot,
    request: &script::interact::InteractReq,
    trace: &script::native::BankDepositTrace,
    authority: &script::native::HostAuthority,
) -> BankDepositDispatch {
    let matches = matches!(
        request,
        script::interact::InteractReq::InvButton {
            id,
            slot,
            component,
            operation,
            bank_generation,
        } if *id == trace.id
            && *slot == trace.slot
            && *component == trace.component
            && *operation == trace.operation
            && *bank_generation == trace.generation
    );
    if !matches {
        return BankDepositDispatch {
            accepted: false,
            refusal: Some("metadata-mismatch".to_owned()),
        };
    }
    #[cfg(test)]
    if super::super::gatherer_recovery_live::refuse_deposit_once(
        frame.name, authority, trace, frame.tick,
    ) {
        return BankDepositDispatch {
            accepted: false,
            refusal: Some("bank deposit dispatch was refused".to_owned()),
        };
    }
    #[cfg(not(test))]
    let _ = (frame, authority);
    dispatch_native_bank_deposit(driver, snapshot, trace)
}

/// Record the receipt of a native interaction: accepted or refused, with the chat cursor.
fn complete_native_receipt(
    frame: &ObserveFrame<'_>,
    snapshot: &GameSnapshot,
    slot: &mut SlotScript,
    authority: &script::native::HostAuthority,
    accepted: bool,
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
            accepted,
            chat_since: snapshot
                .chat_lines()
                .first()
                .map_or(0, |line| line.sequence),
        },
    );
}

/// Arm or end a native approach from the interaction's reach and watch.
fn finish_native_approach(
    frame: &ObserveFrame<'_>,
    slot: &mut SlotScript,
    authority: &script::native::HostAuthority,
    reach: Option<api::interact::OpReach>,
    watch: Option<api::interact::ApproachWatch>,
    accepted: bool,
) {
    match (reach, watch) {
        (Some(api::interact::OpReach::Unreachable), _) => {
            slot.complete_native_approach(
                authority,
                script::native::ApproachEnd::Unreachable,
                api::quest_progress::EvidenceStamp {
                    run: authority.run(),
                    tick: frame.tick,
                    sequence: frame.tick,
                },
            );
        }
        (_, Some(watch)) if accepted => {
            slot.arm_native_approach(authority, watch);
        }
        _ => {}
    }
}

/// Post the enforced clock a route follower started: progress for the walk the
/// host is routing, moving the owner's deadline to this tick.
fn post_native_clock_progress(slot: &mut script::SlotScript, bot: &mut NavBot, tick: u64) {
    let clock = match (
        bot.traveller.take_clock_progress(),
        bot.bank_fetch_clock_progress.take(),
    ) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    };
    if let Some(clock) = clock {
        if let Some(owner) = bot
            .native_walk
            .as_ref()
            .filter(|owner| owner.live() && owner.request_id().get() == bot.walk_request_id)
        {
            api::host_log!(
                api::hostlog::Category::NavTrace,
                api::hostlog::Level::Debug,
                "native-walk-progress tick={tick} request_id={} clock={clock}",
                owner.request_id().get()
            );
            slot.post_native_walk_progress(owner, clock, tick);
        }
    }
}

/// Deliver the terminal a native walk's owner still holds, then clear its detail.
fn deliver_terminal_walk_end(slot: &mut script::SlotScript, bot: &mut NavBot, tick: u64) {
    if let Some((owner, end)) = bot.native_end.take() {
        let request_id = owner.request_id().get();
        let detail =
            if bot.walk_outcome_request_id == 0 || bot.walk_outcome_request_id == request_id {
                bot.walk_outcome_detail.take()
            } else {
                None
            };
        let (assessment, refusal, blocked) = bot
            .native_end_risk
            .take()
            .map_or((None, None, None), |risk| {
                (risk.assessment, risk.refusal, risk.blocked)
            });
        if let script::native::WalkEnd::GateRefused(observation) = &end {
            slot.record_gate_refusal(observation.fact.observed.run, observation);
        }
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "native-walk-deliver tick={tick} request_id={request_id} source=terminal end={end:?}"
        );
        slot.complete_native_walk(
            &owner,
            script::native::WalkReceipt {
                goal: None,
                request_id: owner.request_id().get(),
                evidence: api::quest_progress::EvidenceStamp {
                    run: owner.run(),
                    tick,
                    sequence: tick,
                },
                end,
                blocked,
                detail,
                assessment,
                refusal,
                prereq_allow: None,
            },
        );
        if bot.walk_outcome_request_id == request_id {
            bot.walk_outcome_detail = None;
        }
    }
}

/// The end a walk outcome settles with: the typed failure for this request when
/// one was recorded, else the end the outcome's own flags name.
fn outcome_end(bot: &NavBot, request_id: u64) -> script::native::WalkEnd {
    let typed_failure = bot
        .native_walk_failure
        .as_ref()
        .filter(|(request, _)| *request == request_id)
        .map(|(_, end)| end.clone());
    typed_failure.unwrap_or({
        if bot.walk_outcome_no_path {
            script::native::WalkEnd::NoPath
        } else if bot.walk_outcome_blocked {
            script::native::WalkEnd::Blocked
        } else if bot.walk_outcome_failed {
            script::native::WalkEnd::Failed
        } else {
            script::native::WalkEnd::RouteEnded
        }
    })
}

/// The goal a walk outcome settles with: the chosen exact Area, for an arrival
/// or a route end. Other walk modes keep their original target settlement.
fn outcome_goal(bot: &NavBot, end: &script::native::WalkEnd) -> Option<api::snapshot::WorldTile> {
    (matches!(
        end,
        script::native::WalkEnd::Arrived | script::native::WalkEnd::RouteEnded
    ) && bot.route_arrival == nav_planner::contract::ArrivalKind::Area
        && bot.route_loc_id.is_none()
        && bot.walk_outcome_radius == 0)
        .then_some(api::snapshot::WorldTile {
            x: bot.walk_outcome_x,
            z: bot.walk_outcome_z,
            level: bot.walk_outcome_level,
        })
}

/// Hand a native walk's terminal to its owner's ledger. Two sources: a
/// terminal no walk outcome carries (host refusal, or a Pause, displacement
/// or abort that ended the follow), and the published outcome of the route
/// the owner still holds. A revoked owner receives neither.
pub(super) fn deliver_native_walk_end(slot: &mut script::SlotScript, bot: &mut NavBot, tick: u64) {
    post_native_clock_progress(slot, bot, tick);
    for (owner, event) in bot.walk_guard_events.drain(..) {
        slot.notify_native_walk(&owner, event);
    }
    deliver_terminal_walk_end(slot, bot, tick);
    let Some(owner) = bot.native_walk.as_ref() else {
        return;
    };
    if !owner.live()
        || bot.walk_outcome_seq == 0
        || bot.native_receipt_seq == bot.walk_outcome_seq
        || bot.walk_outcome_request_id != owner.request_id().get()
        || bot.walk_outcome_generation != bot.route_generation
    {
        return;
    }
    let request_id = owner.request_id().get();
    let end = outcome_end(bot, request_id);
    let blocked = bot
        .native_walk_blocked
        .as_ref()
        .filter(|(request, _)| *request == request_id)
        .map(|(_, keys)| Arc::clone(keys));
    let detail = (bot.walk_outcome_request_id == request_id)
        .then(|| bot.walk_outcome_detail.clone())
        .flatten();
    let refusal = bot
        .risk_refusal
        .as_deref()
        .filter(|(request, _)| *request == request_id)
        .map(|(_, refusal)| refusal.clone());
    let assessment = bot.assessment.clone();
    let goal = outcome_goal(bot, &end);
    api::host_log!(
        api::hostlog::Category::NavTrace,
        api::hostlog::Level::Debug,
        "native-walk-deliver tick={tick} request_id={request_id} source=outcome end={end:?}"
    );
    if let script::native::WalkEnd::GateRefused(observation) = &end {
        slot.record_gate_refusal(observation.fact.observed.run, observation);
    }
    slot.complete_native_walk(
        owner,
        script::native::WalkReceipt {
            goal,
            request_id: owner.request_id().get(),
            evidence: api::quest_progress::EvidenceStamp {
                run: owner.run(),
                tick,
                sequence: tick,
            },
            end,
            blocked,
            detail,
            assessment,
            refusal,
            prereq_allow: None,
        },
    );
    bot.native_receipt_seq = bot.walk_outcome_seq;
    bot.native_walk_blocked = None;
    bot.walk_outcome_detail = None;
}

pub(super) fn deliver_native_advice(
    slot: &mut script::SlotScript,
    bot: &mut NavBot,
    tick: u64,
) -> bool {
    let mut completed = false;
    if let Some((authority, receipt)) = bot.bank_pick.take_native_receipt() {
        slot.complete_native_bank_pick(&authority, receipt);
        completed = true;
    }
    if let Some((authority, receipt)) = bot.bank_pick.take_service_receipt() {
        slot.complete_native_service_pick(&authority, receipt);
        completed = true;
    }
    if let Some(result) = bot.assess_result.take() {
        let (authority, receipt) = *result;
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "assess-deliver tick={tick} request_id={} live={} route_ticks={} refusal={:?} detail={:?}",
            receipt.request_id,
            authority.live(),
            receipt.route_ticks,
            receipt.refusal,
            receipt.detail
        );
        slot.complete_native_assess_walk(&authority, receipt);
        completed = true;
    }
    completed
}

/// Compare only completion identities against the snapshot already retained
/// by the slot. Route progress does not allocate a posted route on clean frames.
pub(super) fn host_completion_changed(
    slot: &script::SlotScript,
    bot: &NavBot,
    bank_selection: script::native::snapshot_source::BankSelectionInput,
) -> bool {
    let Some(last) = slot.posted_snapshot_facts() else {
        return false;
    };
    let inspect = &bot.inspect;
    let route = last.route_inspect;
    last.bank_selection != bank_selection
        || last.walk_outcome_seq != bot.walk_outcome_seq
        || route.latest
            != inspect
                .latest
                .as_ref()
                .map_or((0, 0, 0), |end| (end.seq, end.generation, end.request_id))
        || route.prev
            != inspect
                .prev
                .as_ref()
                .map_or((0, 0, 0), |end| (end.seq, end.generation, end.request_id))
        || route.replaced_id != inspect.replaced_id
        || route.replaced_prev_id != inspect.replaced_prev_id
        || route.refused != inspect.refused
}
