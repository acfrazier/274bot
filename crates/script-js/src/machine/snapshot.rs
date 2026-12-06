//! Reconcile a changed seat snapshot with the host.

use crate::wire as isolate_fb;
use api::identity::RequestId;
use api::script_contract::DecisionSequence;
use script::native;
use script::native::seat_rows::SeatMachineEventKind;

use super::bank_child::bank_mirror_registered;
use super::family::Outcome;
use super::host::{flush_deferred_bank_cancels, Host, HOST};
use super::seat_result::{seat_phase_from_wire, seat_result_outcome, settle_seat_result};
use super::seat_start::{BankPrompt, PendingSeatDecision, PendingSeatStart};

/// A live bank row: its id, the decisions it has consumed, and its prompt when one is posted.
type BankLiveRow = (RequestId, u32, Option<BankPrompt>);

/// One seat snapshot's rows, read out before the host is borrowed.
struct SeatSnapshot {
    live_rows: Vec<(RequestId, native::NativePhase)>,
    bank_live_rows: Vec<BankLiveRow>,
    results: Vec<(RequestId, u64, Outcome)>,
    results_page: bool,
    mirror_revokes_consumed: Option<u64>,
}

pub(super) fn reconcile_machine_events(
    host: &mut Host,
    live_rows: &[(RequestId, native::NativePhase)],
    result_ids: &[RequestId],
) {
    for event in &mut host.machine_events {
        if live_rows.iter().any(|(id, _)| *id == event.id) {
            event.admitted = true;
        }
    }
    host.machine_events.retain(|event| {
        !result_ids.contains(&event.id)
            && !matches!(
                event.kind,
                SeatMachineEventKind::Phase(phase)
                    if live_rows.iter().any(|(id, live_phase)| {
                        *id == event.id && *live_phase == phase
                    })
            )
    });
}

pub(crate) fn on_snapshot(snapshot: &isolate_fb::Snapshot<'_>) -> Result<(), String> {
    flush_deferred_bank_cancels();
    let live = snapshot.seat_live();
    let results = snapshot.seat_results();
    let mut seat = SeatSnapshot {
        live_rows: Vec::with_capacity(live.as_ref().map_or(0, |rows| rows.len())),
        bank_live_rows: Vec::new(),
        results: Vec::with_capacity(results.as_ref().map_or(0, |rows| rows.len())),
        results_page: results.is_some(),
        mirror_revokes_consumed: snapshot.mirror_revokes_consumed(),
    };
    if let Some(rows) = live.as_ref() {
        for row in rows.iter() {
            read_live_row(row, &mut seat)?;
        }
    }
    if let Some(rows) = results.as_ref() {
        for row in rows.iter() {
            seat.results.push(seat_result_outcome(row)?);
        }
    }
    HOST.with(|host| apply_snapshot(&mut host.borrow_mut(), seat));
    Ok(())
}

/// Read one seat live row: its identity and phase, and its prompt when a bank mirror owns it.
fn read_live_row(row: isolate_fb::SeatLive<'_>, seat: &mut SeatSnapshot) -> Result<(), String> {
    let id = RequestId::from_raw(row.id())
        .ok_or_else(|| format!("seat live row has invalid identity {}", row.id()))?;
    let phase = seat_phase_from_wire(row.phase())?;
    seat.live_rows.push((id, phase));
    if HOST.with(|host| bank_mirror_registered(&host.borrow(), id)) {
        let prompt = row
            .prompt()
            .map(|prompt| read_prompt(id, prompt))
            .transpose()?;
        seat.bank_live_rows
            .push((id, row.decisions_consumed(), prompt));
    }
    Ok(())
}

fn read_prompt(id: RequestId, prompt: isolate_fb::SeatPrompt<'_>) -> Result<BankPrompt, String> {
    let sequence = DecisionSequence::from_raw(prompt.seq())
        .ok_or_else(|| format!("bank prompt for {} has zero sequence", id.get()))?;
    let point = prompt
        .point()
        .ok_or_else(|| format!("bank prompt for {} has no point", id.get()))?;
    let args = prompt
        .args()
        .ok_or_else(|| format!("bank prompt for {} has no arguments", id.get()))?;
    Ok(BankPrompt {
        sequence,
        point: point.to_owned(),
        args: args.bytes().to_vec(),
    })
}

/// Apply one seat snapshot to the host: admit live rows, advance bank mirrors, drop what the
/// snapshot settles, then settle its results.
fn apply_snapshot(host: &mut Host, seat: SeatSnapshot) {
    let SeatSnapshot {
        live_rows,
        bank_live_rows,
        results,
        results_page,
        mirror_revokes_consumed,
    } = seat;
    for (id, phase) in &live_rows {
        admit_live_row(host, *id, *phase);
    }
    for (id, _, prompt) in &bank_live_rows {
        advance_mirror(host, *id, prompt);
    }
    let result_ids: Vec<_> = results.iter().map(|(id, _, _)| *id).collect();
    host.pending_decisions.retain(|decision| {
        !result_ids.contains(&decision.of) && !decision_consumed(decision, &bank_live_rows)
    });
    host.pending_starts
        .retain(|start| !start_settled(start, &live_rows, &result_ids));
    host.pending_cancels
        .retain(|cancel| !result_ids.contains(&cancel.of));
    reconcile_machine_events(host, &live_rows, &result_ids);
    if let Some(consumed) = mirror_revokes_consumed {
        host.mirror_revokes_consumed = host.mirror_revokes_consumed.max(consumed);
        host.mirror_revokes
            .retain(|revoke| revoke.wire.seq > consumed);
    }
    if results_page {
        for (_, seq, _) in &results {
            host.consumed_terminal_seq = host.consumed_terminal_seq.max(*seq);
        }
        host.terminal_ack_pending = results
            .iter()
            .any(|(_, seq, _)| *seq <= host.consumed_terminal_seq);
    }
    for (id, seq, outcome) in results {
        settle_seat_result(host, id, seq, outcome);
    }
}

fn admit_live_row(host: &mut Host, id: RequestId, phase: native::NativePhase) {
    if let Some(row) = host
        .rows
        .iter_mut()
        .find(|row| row.native_kind.is_some() && RequestId::isolate(row.handle).ok() == Some(id))
    {
        row.admitted = true;
        row.phase = phase;
    }
}

/// A bank mirror takes the snapshot's prompt. A prompt above the last one the mirror saw is the
/// next hook call of its owner: only that row steps for it.
fn advance_mirror(host: &mut Host, id: RequestId, prompt: &Option<BankPrompt>) {
    let mut advanced_owner = None;
    if let Some(mirror) = host.bank_mirrors.iter_mut().find(|mirror| mirror.id == id) {
        mirror.admitted = true;
        if let Some(sequence) = prompt.as_ref().map(|prompt| prompt.sequence.get()) {
            if sequence > mirror.prompt_seq_seen {
                mirror.prompt_seq_seen = sequence;
                advanced_owner = Some(mirror.owner);
            }
        }
        mirror.prompt.clone_from(prompt);
    }
    if let Some(owner) = advanced_owner {
        host.mark_seat_changed(owner);
    }
}

/// Whether a bank decision is consumed by its bank row's snapshot.
fn decision_consumed(decision: &PendingSeatDecision, bank_live_rows: &[BankLiveRow]) -> bool {
    bank_live_rows
        .iter()
        .any(|(id, consumed, _)| decision.of == *id && decision.sequence.get() <= *consumed)
}

/// Whether a pending start is live in the snapshot or settled by one of its results.
fn start_settled(
    start: &PendingSeatStart,
    live_rows: &[(RequestId, native::NativePhase)],
    result_ids: &[RequestId],
) -> bool {
    live_rows.iter().any(|(id, _)| *id == start.id) || result_ids.contains(&start.id)
}
