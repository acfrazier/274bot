//! Seat walk ids, held-lifecycle folding and live-seat detail helpers.

use super::*;
use crate::native::seat_rows::{
    SeatCancelDecoded, SeatDecisionInput, SeatMirrorRevoke, SeatStartInput,
};

/// Native ledger request tokens start at one and are scoped to the current
/// run. Keep their seat release handles in the lower half of the host range;
/// the slot's compiled owner minter starts in the upper half.
pub(super) fn native_walk_id(raw: u64) -> Option<RequestId> {
    (raw > 0 && raw < RequestId::HOST_FIRST)
        .then(|| RequestId::from_raw(RequestId::HOST_FIRST + raw))
        .flatten()
}

pub(super) fn seat_walk_id(
    req: &crate::interact::InteractReq,
    owner: Option<RequestId>,
) -> Option<RequestId> {
    match req {
        crate::interact::InteractReq::Walk { request_id, .. }
        | crate::interact::InteractReq::WalkNear { request_id, .. } => {
            RequestId::from_raw(*request_id).or(owner)
        }
        _ => None,
    }
}

/// One guardian hold's capacity: lane rows plus one row per replacement key.
/// Resume pages the fold into the seat, so `take` drops none of them.
pub(super) const HELD_LIFECYCLE_ROWS: usize = api::script_contract::MAX_ENCODED_GAMEPLAY;

/// Lifecycle rows of which the host applies only the latest value. The fold
/// keeps one row for each key, the newest, and appends these rows after the
/// ordered lane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HeldReplacement {
    /// `script_interact.rs` writes the last `SetCameraYaw` of a drain.
    CameraYaw,
    /// `feed_watchdog` keeps the last anchor reply of a drain.
    RecoveryAnchor,
    /// The host keeps the highest acknowledged inspect sequence. The
    /// isolate acknowledges only an advanced sequence, so the last is highest.
    InspectAck,
    /// The host ignores an isolate-sent `ChannelMessage`.
    ChannelMessage,
    /// The host ignores an isolate-sent `ChannelStatus`.
    ChannelStatus,
    /// Stamps both watchdog clocks with the host frame time.
    NoteProgress,
    /// Stamps the scheduler clock with the host frame time.
    LoopSettled,
}

impl HeldReplacement {
    pub(super) const KEYS: usize = 7;

    pub(super) fn of(req: &crate::interact::InteractReq) -> Option<Self> {
        use crate::interact::InteractReq;
        Some(match req {
            InteractReq::SetCameraYaw { .. } => Self::CameraYaw,
            InteractReq::RecoveryAnchor { .. } | InteractReq::RecoveryAnchorNone => {
                Self::RecoveryAnchor
            }
            InteractReq::InspectAck { .. } => Self::InspectAck,
            InteractReq::ChannelMessage { .. } => Self::ChannelMessage,
            InteractReq::ChannelStatus { .. } => Self::ChannelStatus,
            InteractReq::NoteProgress => Self::NoteProgress,
            InteractReq::LoopSettled => Self::LoopSettled,
            _ => return None,
        })
    }
}

/// Status sent to a script whose BroadcastChannel post the hold refused.
pub(super) const HELD_CHANNEL_POST_REFUSED: &str =
    "BroadcastChannel post dropped while the session was held";

pub(super) fn seat_interact_class(
    req: &crate::interact::InteractReq,
    owner: Option<RequestId>,
) -> (
    api::script_contract::EmissionClass,
    Option<api::script_contract::Release>,
) {
    use api::script_contract::{EmissionClass, Release};
    match req {
        crate::interact::InteractReq::AbortWalk { request_id } => (
            EmissionClass::Release,
            RequestId::from_raw(*request_id)
                .or(owner)
                .map(Release::AbortWalk),
        ),
        crate::interact::InteractReq::GatherStop { .. } => {
            (EmissionClass::Release, Some(Release::GatherStop))
        }
        crate::interact::InteractReq::CombatStop { .. } => {
            (EmissionClass::Release, Some(Release::CombatStop))
        }
        _ if req.is_game() => (EmissionClass::Gameplay, None),
        _ => (EmissionClass::Lifecycle, None),
    }
}

/// Rows `GameplaySeat::take` moves before its other rows: the releases and the
/// one run-policy control. A held tick keeps them (aborts are never dropped).
pub(super) fn seat_reserved_row(req: &crate::interact::InteractReq) -> bool {
    matches!(
        req,
        crate::interact::InteractReq::AbortWalk { .. }
            | crate::interact::InteractReq::GatherStop { .. }
            | crate::interact::InteractReq::CombatStop { .. }
            | crate::interact::InteractReq::RunPolicyOverride { .. }
    )
}

/// Keep a waiting batch's controls ahead of a newer batch's, in order.
///
/// The isolate repeats every unacknowledged control, so a newer row repeating a
/// kept one is carried once: starts by id, decisions by request and sequence,
/// cancels by target, mirror revokes by owner, machine phases against their
/// id's last kept phase, and terminal events by id and kind. The watermark is
/// the higher of the two. Accepted limit: order is kept inside each class, not
/// between classes, so a start may be tried before an older terminal applies
/// and the seat then refuses it `Busy`.
pub(super) fn carry_waiting_controls(
    waiting: &mut crate::native::seat_rows::QueuedSeatBatch,
    newer: &mut crate::native::seat_rows::QueuedSeatBatch,
) {
    use crate::native::seat_rows::{
        SeatMachineEvent as MachineEvent, SeatMachineEventKind as MachineEventKind,
    };
    fn ahead<T>(newer: &mut Vec<T>, waiting: &mut Vec<T>, repeats: impl Fn(&[T], &T) -> bool) {
        let later = std::mem::replace(newer, std::mem::take(waiting));
        for control in later {
            if !repeats(newer, &control) {
                newer.push(control);
            }
        }
    }
    fn event_repeats(kept: &[MachineEvent], event: &MachineEvent) -> bool {
        match event.kind {
            MachineEventKind::Phase(_) => kept
                .iter()
                .rev()
                .find(|kept| kept.id == event.id && matches!(kept.kind, MachineEventKind::Phase(_)))
                .is_some_and(|kept| kept.kind == event.kind),
            kind => kept
                .iter()
                .any(|kept| kept.id == event.id && kept.kind == kind),
        }
    }
    newer.batch.consumed_terminal_seq = newer
        .batch
        .consumed_terminal_seq
        .max(waiting.batch.consumed_terminal_seq);
    ahead(
        &mut newer.batch.starts,
        &mut waiting.batch.starts,
        starts_repeat,
    );
    ahead(
        &mut newer.batch.decisions,
        &mut waiting.batch.decisions,
        decisions_repeat,
    );
    ahead(
        &mut newer.batch.cancels,
        &mut waiting.batch.cancels,
        cancels_repeat,
    );
    ahead(
        &mut newer.batch.mirror_revokes,
        &mut waiting.batch.mirror_revokes,
        revokes_repeat,
    );
    ahead(
        &mut newer.machine_events,
        &mut waiting.machine_events,
        event_repeats,
    );
}

fn starts_repeat(kept: &[SeatStartInput], start: &SeatStartInput) -> bool {
    kept.iter().any(|kept| kept.id == start.id)
}

fn decisions_repeat(kept: &[SeatDecisionInput], decision: &SeatDecisionInput) -> bool {
    kept.iter()
        .any(|kept| kept.of == decision.of && kept.sequence == decision.sequence)
}

fn cancels_repeat(kept: &[SeatCancelDecoded], cancel: &SeatCancelDecoded) -> bool {
    kept.iter().any(|kept| kept.of == cancel.of)
}

fn revokes_repeat(kept: &[SeatMirrorRevoke], revoke: &SeatMirrorRevoke) -> bool {
    kept.iter().any(|kept| kept.owner == revoke.owner)
}

pub(super) fn seat_live_details<'a>(
    seat: &'a GameplaySeat<SeatEffect>,
    api: Option<&api_seat::ApiSeat>,
    compiled: Option<&CompiledRun>,
    compiled_owner: Option<RequestId>,
) -> [crate::native::seat_rows::SeatLiveDetails<'a>; api::script_contract::MAX_LIVE] {
    use crate::native::seat_rows::{SeatLiveDetails, SeatPromptInput};
    use crate::native::NativePhase;
    let unused_id = seat.live().first().map_or_else(
        || RequestId::isolate(1).expect("isolate namespace"),
        |entry| entry.id,
    );
    let mut details = [SeatLiveDetails {
        id: unused_id,
        phase: NativePhase::Working,
        prompt: None,
    }; api::script_contract::MAX_LIVE];
    for (detail, entry) in details.iter_mut().zip(seat.live()) {
        detail.id = entry.id;
        let prompt = seat.prompt_payload(entry.id);
        detail.prompt = prompt.map(|prompt| SeatPromptInput {
            sequence: prompt.seq,
            point: prompt.point.member(),
            args: &prompt.args,
        });
        detail.phase = if prompt.is_some() {
            NativePhase::Waiting
        } else {
            live_phase(seat, api, compiled, compiled_owner, entry.id)
        };
    }
    details
}

/// The status phase of a live row that no prompt holds: the machine's own
/// phase, then the API seat's, then the compiled run's for its owner.
fn live_phase(
    seat: &GameplaySeat<SeatEffect>,
    api: Option<&api_seat::ApiSeat>,
    compiled: Option<&CompiledRun>,
    compiled_owner: Option<RequestId>,
    id: RequestId,
) -> crate::native::NativePhase {
    use crate::native::NativePhase;
    if let Some(phase) = seat.machine_phase(id) {
        return phase;
    }
    if let Some(phase) = api.and_then(|api| api.phase_for(id)) {
        return phase;
    }
    if compiled_owner == Some(id) {
        return compiled_phase(compiled);
    }
    NativePhase::Working
}

/// The phase the compiled run's status reports, `Working` when it reports none.
fn compiled_phase(compiled: Option<&CompiledRun>) -> crate::native::NativePhase {
    let Some(run) = compiled else {
        return crate::native::NativePhase::Working;
    };
    let Some(status) = run.output.status.as_ref() else {
        return crate::native::NativePhase::Working;
    };
    status.phase
}

/// Best-effort panic payload to string. Downcasts the usual `&str` and
/// `String` payloads; also unwraps a re-boxed `Box<dyn Any + Send>` payload,
/// the shape `catch_unwind` can re-arm in some unwind runtimes.
pub(super) fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        return (*s).to_string();
    }
    if let Some(s) = payload.downcast_ref::<String>() {
        return s.clone();
    }
    if let Some(inner) = payload.downcast_ref::<Box<dyn std::any::Any + Send>>() {
        if let Some(s) = inner.downcast_ref::<&str>() {
            return (*s).to_string();
        }
        if let Some(s) = inner.downcast_ref::<String>() {
            return s.clone();
        }
    }
    "(no message)".to_string()
}

pub(super) fn settings_fp(bag: &serde_json::Map<String, serde_json::Value>) -> String {
    serde_json::to_string(bag).unwrap_or_default()
}

/// Whether `results` carries a Done terminal for request `id`.
pub(super) fn done_seat_result(results: &[crate::native::seat::SeatResult], id: RequestId) -> bool {
    results.iter().any(|result| {
        result.id == id && matches!(result.outcome, crate::native::seat::SeatTerminal::Done)
    })
}

/// Copies the values of every Done request into `output`.
pub(super) fn write_done_result_values<'a>(
    values: &'a [(RequestId, Vec<u8>)],
    results: &[crate::native::seat::SeatResult],
    output: &mut [crate::native::seat_rows::SeatResultValue<'a>],
) -> usize {
    let mut written = 0;
    for (id, value) in values {
        if !done_seat_result(results, *id) {
            continue;
        }
        let Some(out) = output.get_mut(written) else {
            break;
        };
        *out = crate::native::seat_rows::SeatResultValue { id: *id, value };
        written += 1;
    }
    written
}

/// A seat whose values are exposed only once their request reports Done.
pub(super) trait DoneSeatValues {
    /// The request/result pairs to expose.
    fn values(&self) -> &[(RequestId, Vec<u8>)];

    /// Copies the Done values into `output`.
    fn result_values<'a>(
        &'a self,
        results: &[crate::native::seat::SeatResult],
        output: &mut [crate::native::seat_rows::SeatResultValue<'a>],
    ) -> usize {
        write_done_result_values(self.values(), results, output)
    }
}
