//! The planned-table Stop: join each admitted Start's execution to its idle
//! retirement, one card at a time, under the plan's stop authorization.

use super::*;

#[cfg(any(
    test,
    feature = "live-harness",
    feature = "test-support",
    feature = "memory-profile"
))]
pub(super) fn planned_stop_pending(
    pending: &mut [PendingCatalogStart],
    handle: &ScriptStartHandle,
    arming: &StartArming,
) -> StartScriptPump {
    if arming.table_step_ordinal == 0 || arming.table_stop_ordinal == 0 {
        return StartScriptPump::Failed("table Stop has no planned step authorization".into());
    }
    let authorization = script::StopAuthorization {
        plan_id: arming.table_plan_id,
        step_ordinal: arming.table_step_ordinal,
        stop_ordinal: arming.table_stop_ordinal,
    };
    let mut joined = true;
    for card in pending.iter_mut() {
        match planned_stop_card(card, handle, authorization) {
            Ok(card_joined) => joined &= card_joined,
            Err(pump) => return pump,
        }
    }
    if joined {
        StartScriptPump::Continue
    } else {
        StartScriptPump::Hold
    }
}

/// One card's planned Stop: `Ok(true)` once its execution is idle, `Ok(false)`
/// while the Stop is still joining, `Err` on a refusal the runner must see.
#[cfg(any(
    test,
    feature = "live-harness",
    feature = "test-support",
    feature = "memory-profile"
))]
fn planned_stop_card(
    card: &mut PendingCatalogStart,
    handle: &ScriptStartHandle,
    authorization: script::StopAuthorization,
) -> Result<bool, StartScriptPump> {
    let Some(trace) = card.table_executions.last_mut() else {
        return Err(StartScriptPump::Failed(format!(
            "{}: planned Stop has no admitted Start execution",
            card.slot
        )));
    };
    if trace.plan_id != authorization.plan_id {
        return Err(StartScriptPump::Failed(format!(
            "{}: planned Stop belongs to a different table plan",
            card.slot
        )));
    }
    let ended = match trace.retirement.as_mut() {
        Some(retirement) => {
            if retirement.ticket.execution != trace.execution
                || retirement.ticket.authorization != authorization
            {
                return Err(StartScriptPump::Failed(format!(
                    "{}: execution already has a different Stop authorization",
                    card.slot
                )));
            }
            retirement
                .end
                .as_ref()
                .is_some_and(|end| retirement.ticket.matches_idle(end))
        }
        None => planned_execution_ended(&card.slot, handle, trace.execution)?,
    };
    if ended {
        clear_started(card);
        return Ok(true);
    }
    let idle = await_stop(&card.slot, trace, handle, authorization)?;
    if idle {
        clear_started(card);
    }
    Ok(idle)
}

/// Ask the slot to retire the planned execution, and record its retirement
/// ticket. `Ok(true)` once the retirement is idle; `Ok(false)` while it joins.
#[cfg(any(
    test,
    feature = "live-harness",
    feature = "test-support",
    feature = "memory-profile"
))]
fn await_stop(
    slot: &str,
    trace: &mut TableExecutionTrace,
    handle: &ScriptStartHandle,
    authorization: script::StopAuthorization,
) -> Result<bool, StartScriptPump> {
    let observation = handle
        .stop_expected_execution(slot, trace.execution, authorization)
        .map_err(StartScriptPump::Failed)?;
    let Some(ticket) = observation.execution.retirement_ticket else {
        return Err(StartScriptPump::Failed(format!(
            "{slot}: expected Stop did not publish a retirement ticket"
        )));
    };
    if ticket.execution != trace.execution || ticket.authorization != authorization {
        return Err(StartScriptPump::Failed(format!(
            "{slot}: slot returned a different retirement ticket"
        )));
    }
    let retirement = trace.retirement.get_or_insert(TableRetirement {
        ticket,
        end: None,
        lifecycle: None,
    });
    if retirement.ticket != ticket {
        return Err(StartScriptPump::Failed(format!(
            "{slot}: retirement ticket changed while Stop was joining"
        )));
    }
    let idle = ticket.matches_idle(&observation.execution);
    if idle {
        retirement.end = Some(observation.execution);
        retirement.lifecycle = observation.lifecycle;
    }
    Ok(idle)
}

/// Whether a planned Stop finds its Start's execution already ended by a
/// natural completion (`Ok(true)`), or still running (`Ok(false)`).
#[cfg(any(
    test,
    feature = "live-harness",
    feature = "test-support",
    feature = "memory-profile"
))]
fn planned_execution_ended(
    slot: &str,
    handle: &ScriptStartHandle,
    execution: script::SlotExecutionRef,
) -> Result<bool, StartScriptPump> {
    let Some(current) = handle.table_slot_observation(slot) else {
        return Err(StartScriptPump::Failed(format!(
            "{slot}: script slot execution is unavailable"
        )));
    };
    let observed = &current.execution;
    if observed.state == script::RunState::Idle && observed.execution.is_none() {
        if observed.matches_natural_completion(execution, current.lifecycle.as_ref(), None) {
            return Ok(true);
        }
        return Err(StartScriptPump::Failed(format!(
            "{slot}: planned Stop found an idle slot without a natural completion receipt"
        )));
    }
    if observed.execution != Some(execution) {
        return Err(StartScriptPump::Failed(format!(
            "{slot}: planned Stop execution identity changed"
        )));
    }
    Ok(false)
}
