//! Seat-page validation for a decoded root `Snapshot`: caps, live-row
//! identity/prompt checks, and terminal-result ordering and outcome shape.

use super::*;

/// The live and terminal ids seen so far, checked for duplicates once both
/// halves of the seat page are validated.
pub(super) struct SeatIdAudit {
    ids: [u64; MAX_RESULTS],
    count: usize,
}

impl SeatIdAudit {
    pub(super) fn new() -> Self {
        Self {
            ids: [0u64; MAX_RESULTS],
            count: 0,
        }
    }

    fn push(&mut self, id: u64) {
        self.ids[self.count] = id;
        self.count += 1;
    }

    pub(super) fn check_unique(&self) -> Result<(), String> {
        let mut ids = self.ids;
        ids[..self.count].sort_unstable();
        if ids[..self.count].windows(2).any(|pair| pair[0] == pair[1]) {
            return Err("duplicate live/terminal seat id".into());
        }
        Ok(())
    }
}

pub(super) fn validate_seat_page_caps(
    live: flatbuffers::Vector<'_, flatbuffers::ForwardsUOffset<SeatLive<'_>>>,
    results: flatbuffers::Vector<'_, flatbuffers::ForwardsUOffset<SeatResult<'_>>>,
) -> Result<(), String> {
    if live.len() > MAX_SEAT_LIVE {
        return Err(format!(
            "seat live vector length {} exceeds cap {MAX_SEAT_LIVE}",
            live.len()
        ));
    }
    if results.len() > MAX_SEAT_RESULTS {
        return Err(format!(
            "seat result vector length {} exceeds cap {MAX_SEAT_RESULTS}",
            results.len()
        ));
    }
    if live.len() + results.len() > MAX_RESULTS {
        return Err(format!(
            "seat live and result credits exceed cap {MAX_RESULTS}"
        ));
    }
    Ok(())
}

fn validate_seat_live_row(
    index: usize,
    row: SeatLive<'_>,
    audit: &mut SeatIdAudit,
) -> Result<(), String> {
    if RequestId::from_raw(row.id()).is_none() || row.parent() == row.id() {
        return Err(format!("seat live row {index} has invalid identity"));
    }
    audit.push(row.id());
    native_phase_from_wire(row.phase())
        .map_err(|error| format!("seat live row {index} {error}"))?;
    match row.prompt() {
        Some(prompt)
            if prompt.seq() != 0
                && row.decisions_consumed().checked_add(1) == Some(prompt.seq()) =>
        {
            if prompt.point().is_none() {
                return Err(format!("seat live row {index} prompt has no point"));
            }
            let args = prompt
                .args()
                .ok_or_else(|| format!("seat live row {index} prompt has no args vector"))?;
            if args.len() > MAX_SEAT_BINARY_BYTES {
                return Err(format!(
                    "seat prompt args exceed cap {MAX_SEAT_BINARY_BYTES}"
                ));
            }
        }
        None => {}
        Some(_) => return Err(format!("seat live row {index} has invalid prompt sequence")),
    }
    Ok(())
}

pub(super) fn validate_live_seat_rows(
    live: flatbuffers::Vector<'_, flatbuffers::ForwardsUOffset<SeatLive<'_>>>,
    audit: &mut SeatIdAudit,
) -> Result<(), String> {
    for (index, row) in live.iter().enumerate() {
        validate_seat_live_row(index, row, audit)?;
    }
    Ok(())
}

fn validate_refused_reason(id: u64, outcome: SeatOutcome<'_>) -> Result<(), String> {
    match outcome.refusal() {
        SeatRefusal::Busy
        | SeatRefusal::ParentBusy
        | SeatRefusal::ParentNotLive
        | SeatRefusal::LineageDepth
        | SeatRefusal::HistoryExpired
        | SeatRefusal::Unknown
        | SeatRefusal::AwaitingDecision => {}
        SeatRefusal::None => return Err(format!("seat result {id} has no refusal reason")),
        SeatRefusal::ArgsTooLarge => {
            return Err("local ArgsTooLarge refusal appeared on the seat wire".into())
        }
        _ => return Err("seat result has unknown refusal enum".into()),
    }
    Ok(())
}

fn validate_abort_reason(id: u64, outcome: SeatOutcome<'_>) -> Result<(), String> {
    match outcome.abort_reason() {
        SeatAbortReason::Superseded
        | SeatAbortReason::UserInput
        | SeatAbortReason::ParentAborted => {}
        SeatAbortReason::None => return Err(format!("seat result {id} has no abort reason")),
        SeatAbortReason::Reset | SeatAbortReason::Terminated => {
            return Err("local abort reason appeared on the seat wire".into())
        }
        _ => return Err("seat result has unknown abort enum".into()),
    }
    Ok(())
}

fn validate_outcome_shape<'a>(
    id: u64,
    outcome: SeatOutcome<'a>,
    value: Option<flatbuffers::Vector<'a, u8>>,
) -> Result<(), String> {
    match outcome.kind() {
        SeatOutcomeKind::Done | SeatOutcomeKind::Failed
            if outcome.refusal() == SeatRefusal::None
                && outcome.abort_reason() == SeatAbortReason::None => {}
        SeatOutcomeKind::Refused
            if value.is_none() && outcome.abort_reason() == SeatAbortReason::None =>
        {
            validate_refused_reason(id, outcome)?;
        }
        SeatOutcomeKind::Aborted if value.is_none() && outcome.refusal() == SeatRefusal::None => {
            validate_abort_reason(id, outcome)?;
        }
        SeatOutcomeKind::None => return Err(format!("seat result {id} has no outcome kind")),
        _ => return Err(format!("seat result {id} has inconsistent outcome fields",)),
    }
    Ok(())
}

fn validate_seat_result_row(
    row: SeatResult<'_>,
    previous_seq: u64,
    audit: &mut SeatIdAudit,
) -> Result<(), String> {
    if RequestId::from_raw(row.id()).is_none()
        || row.terminal_seq() == 0
        || row.terminal_seq() <= previous_seq
    {
        return Err("seat results are not strictly ordered by terminal sequence".into());
    }
    audit.push(row.id());
    let outcome = row
        .outcome()
        .ok_or_else(|| format!("seat result {} has no outcome", row.id()))?;
    let value = outcome.value();
    if value.is_some_and(|bytes| bytes.len() > MAX_SEAT_BINARY_BYTES) {
        return Err(format!(
            "seat outcome value exceeds cap {MAX_SEAT_BINARY_BYTES}"
        ));
    }
    validate_outcome_shape(row.id(), outcome, value)?;
    Ok(())
}

pub(super) fn validate_seat_result_rows(
    results: flatbuffers::Vector<'_, flatbuffers::ForwardsUOffset<SeatResult<'_>>>,
    audit: &mut SeatIdAudit,
) -> Result<(), String> {
    let mut previous_seq = 0;
    for row in results.iter() {
        validate_seat_result_row(row, previous_seq, audit)?;
        previous_seq = row.terminal_seq();
    }
    Ok(())
}
