//! Apply seat results to host rows and settlements.

use crate::wire as isolate_fb;
use api::identity::RequestId;
use script::native;
use serde_json::Value;

use super::bank_child::sort_outcome;
use super::family::{AbortReason, Handle, Outcome, Thrown};
use super::host::Host;
use super::row::{Row, Settled};

pub(super) fn seat_phase_from_wire(
    phase: isolate_fb::SeatPhase,
) -> Result<native::NativePhase, String> {
    match phase {
        isolate_fb::SeatPhase::Preparing => Ok(native::NativePhase::Preparing),
        isolate_fb::SeatPhase::Working => Ok(native::NativePhase::Working),
        isolate_fb::SeatPhase::Waiting => Ok(native::NativePhase::Waiting),
        isolate_fb::SeatPhase::Blocked => Ok(native::NativePhase::Blocked),
        isolate_fb::SeatPhase::Complete => Ok(native::NativePhase::Complete),
        isolate_fb::SeatPhase::None => Err("seat live row has no phase".into()),
        _ => Err("seat live row has unknown phase enum".into()),
    }
}

pub(super) fn seat_result_outcome(
    row: isolate_fb::SeatResult<'_>,
) -> Result<(RequestId, u64, Outcome), String> {
    let id = RequestId::from_raw(row.id())
        .ok_or_else(|| format!("seat result has invalid identity {}", row.id()))?;
    let outcome = row
        .outcome()
        .ok_or_else(|| format!("seat result {} has no outcome", id.get()))?;
    let result = match outcome.kind() {
        isolate_fb::SeatOutcomeKind::Done => Outcome::Done(done_value(id, &outcome)?),
        isolate_fb::SeatOutcomeKind::Failed => {
            Outcome::Failed(Thrown::new(failure_message(id, &outcome)?))
        }
        isolate_fb::SeatOutcomeKind::Refused => {
            Outcome::Refused(refusal_name(id, outcome.refusal())?.into())
        }
        isolate_fb::SeatOutcomeKind::Aborted => {
            Outcome::Aborted(abort_reason(id, outcome.abort_reason())?)
        }
        isolate_fb::SeatOutcomeKind::None => {
            return Err(format!("seat result {} has no outcome kind", id.get()));
        }
        _ => return Err(format!("seat result {} has unknown outcome kind", id.get())),
    };
    Ok((id, row.terminal_seq(), result))
}

/// The value a done seat outcome settles with; no value is `null`.
fn done_value(id: RequestId, outcome: &isolate_fb::SeatOutcome<'_>) -> Result<Value, String> {
    Ok(outcome
        .value()
        .map(|bytes| script::channel::decode(bytes.bytes()))
        .transpose()
        .map_err(|error| format!("seat result {} value: {error}", id.get()))?
        .unwrap_or(Value::Null))
}

/// The message a failed seat outcome settles with: a string value as it is, any other value as its
/// text.
fn failure_message(id: RequestId, outcome: &isolate_fb::SeatOutcome<'_>) -> Result<String, String> {
    Ok(outcome
        .value()
        .map(|bytes| script::channel::decode(bytes.bytes()))
        .transpose()
        .map_err(|error| format!("seat result {} failure value: {error}", id.get()))?
        .map(|value| match value {
            Value::String(message) => message,
            value => value.to_string(),
        })
        .unwrap_or_else(|| "native seat failed".into()))
}

/// The name a refused seat result settles with.
fn refusal_name(id: RequestId, refusal: isolate_fb::SeatRefusal) -> Result<&'static str, String> {
    match refusal {
        isolate_fb::SeatRefusal::Busy => Ok("busy"),
        isolate_fb::SeatRefusal::ParentBusy => Ok("parent-busy"),
        isolate_fb::SeatRefusal::ParentNotLive => Ok("parent-not-live"),
        isolate_fb::SeatRefusal::LineageDepth => Ok("lineage-depth"),
        isolate_fb::SeatRefusal::HistoryExpired => Ok("history-expired"),
        isolate_fb::SeatRefusal::Unknown => Ok("unknown"),
        isolate_fb::SeatRefusal::AwaitingDecision => Ok("awaiting-decision"),
        isolate_fb::SeatRefusal::None | isolate_fb::SeatRefusal::ArgsTooLarge => {
            Err(format!("seat result {} has invalid refusal", id.get()))
        }
        _ => Err(format!("seat result {} has unknown refusal", id.get())),
    }
}

/// The local abort a seat result's abort reason settles with.
fn abort_reason(id: RequestId, reason: isolate_fb::SeatAbortReason) -> Result<AbortReason, String> {
    match reason {
        isolate_fb::SeatAbortReason::Superseded => Ok(AbortReason::Superseded),
        isolate_fb::SeatAbortReason::UserInput => Ok(AbortReason::UserInput),
        isolate_fb::SeatAbortReason::ParentAborted => Ok(AbortReason::ParentAborted),
        isolate_fb::SeatAbortReason::None
        | isolate_fb::SeatAbortReason::Reset
        | isolate_fb::SeatAbortReason::Terminated => {
            Err(format!("seat result {} has invalid abort reason", id.get()))
        }
        _ => Err(format!("seat result {} has unknown abort reason", id.get())),
    }
}

/// Apply one seat result; `terminal_seq` (never 0) stamps the request's `host.settled` entry on both
/// outcome routes, and a dispatch releases an entry only when its stamp is above the floor.
pub(super) fn settle_seat_result(
    host: &mut Host,
    id: RequestId,
    terminal_seq: u64,
    outcome: Outcome,
) {
    let Ok(handle) = RequestId::isolate(id.get()) else {
        return;
    };
    let handle = handle.get();
    let outcome = if mirror_sorts(host, id) {
        sort_outcome(outcome)
    } else {
        outcome
    };
    let (orphaned, owner) = record_mirror_terminal(host, id, &outcome);
    if orphaned {
        forget_mirror(host, id);
        host.stamp_settled(handle, terminal_seq);
        return;
    }
    // An embedded child's terminal is consumed by the step of the row that
    // owns it, so that row steps once more.
    if let Some(owner) = owner.filter(|owner| *owner != handle) {
        host.mark_seat_changed(owner);
    }
    let Some(position) = host
        .rows
        .iter()
        .position(|row| row.handle == handle && row.native_kind.is_some())
    else {
        host.stamp_settled(handle, terminal_seq);
        return;
    };
    let native_kind = host.rows[position].native_kind;
    // The seat's Done/Failed is an authority receipt, not the product family's result; keep the row
    // pending until QuestProgress receives its detailed family page.
    let product_result = if matches!(&outcome, Outcome::Done(_) | Outcome::Failed(_)) {
        native_product_result(native_kind, id)
    } else {
        None
    };
    let mut row = host.rows.remove(position);
    forget_mirror(host, id);
    let outcome = product_result.map_or(outcome, Outcome::Done);
    revoke_refused_or_aborted(host, &mut row, &outcome);
    row.machine
        .abort(abort_reason_of(&outcome).unwrap_or(AbortReason::Reset));
    host.ops
        .retain(|op| op.lineage.lineage != Some(id) && op.lineage.mirror_owner != Some(id));
    host.free_completed_walk(row.handle);
    host.settled.push(Settled {
        handle: row.handle,
        outcome,
        seat_seq: terminal_seq,
    });
}

/// A refused or aborted native row revokes its authority and the rows below it.
fn revoke_refused_or_aborted(host: &mut Host, row: &mut Row, outcome: &Outcome) {
    if abort_reason_of(outcome).is_some() || matches!(outcome, Outcome::Refused(_)) {
        row.authority_revoked = true;
        host.remember_revoked(row);
        host.revoke_descendants(row.handle, 0);
    }
}

fn abort_reason_of(outcome: &Outcome) -> Option<AbortReason> {
    match outcome {
        Outcome::Aborted(reason) => Some(*reason),
        _ => None,
    }
}

fn mirror_sorts(host: &Host, id: RequestId) -> bool {
    host.bank_mirrors
        .iter()
        .any(|mirror| mirror.id == id && mirror.sort)
}

/// Record the terminal on the bank mirror of `id`: whether that mirror is orphaned, and the row
/// that owns it.
fn record_mirror_terminal(
    host: &mut Host,
    id: RequestId,
    outcome: &Outcome,
) -> (bool, Option<Handle>) {
    if let Some(mirror) = host.bank_mirrors.iter_mut().find(|row| row.id == id) {
        mirror.prompt = None;
        mirror.terminal = Some(outcome.clone());
        (mirror.orphaned, Some(mirror.owner))
    } else {
        (false, None)
    }
}

/// Drop the bank mirror and its pending decisions for `id`.
fn forget_mirror(host: &mut Host, id: RequestId) {
    host.bank_mirrors.retain(|mirror| mirror.id != id);
    host.pending_decisions.retain(|decision| decision.of != id);
}

/// The product family's own result for a seat terminal, when it has one.
fn native_product_result(
    native_kind: Option<native::request::NativeKind>,
    id: RequestId,
) -> Option<Value> {
    crate::scene::observed::with(|scene| quest_progress_value(scene.since_login(), native_kind, id))
}

/// The quest progress page that answers seat request `id`, once it is no longer reading.
fn quest_progress_value(
    page: crate::scene::observed::Lens<'_>,
    native_kind: Option<native::request::NativeKind>,
    id: RequestId,
) -> Option<Value> {
    match native_kind {
        Some(native::request::NativeKind::QuestProgress) => page
            .api_progress()
            .filter(|terminal| {
                terminal.token() == id.get()
                    && !matches!(terminal, script::api_progress::ProgressPage::Reading { .. })
            })
            .cloned()
            .map(Into::into),
        _ => None,
    }
}
