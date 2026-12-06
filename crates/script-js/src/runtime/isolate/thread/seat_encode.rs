use super::*;

/// What the tick's JS queued on the host handle, read and cleared by one
/// call (`__rs2b0t_take_tick_output`, no user code runs in it).
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TickOutput {
    /// Each row read on its own, so no row can cost its siblings or the
    /// wait facts beside them.
    pub(super) interact: Vec<crate::shim::QueuedRow>,
    /// `typeof` a non-array queue the script left in place of the array.
    pub(super) queue: Option<String>,
    pub(super) wait_enqueues: u32,
    pub(super) wait_settles: u32,
}

/// The tick's taken interact queue and wait facts.
#[derive(Default)]
pub(super) struct TickRows {
    pub(super) rows: Vec<crate::shim::MaybeInteractReq>,
    /// `typeof` a non-array queue the script left in place of the array.
    pub(super) queue: Option<String>,
    pub(super) enqueued: u32,
    pub(super) settled: u32,
}

impl TickRows {
    /// Name, under the tick, every row that will not reach the host
    /// because it is malformed — never dropped silently.
    pub(super) fn log_rejected(&self, out: &Sender<ThreadMsg>, n: u64, generation: u64) {
        if let Some(kind) = &self.queue {
            let _ = out.send(ThreadMsg::TickError {
                tick: n,
                generation,
                message: format!("interact queue: dropped a {kind}, not an array"),
            });
        }
        for row in &self.rows {
            if let crate::shim::MaybeInteractReq::Skip(rejected) = row {
                let _ = out.send(ThreadMsg::TickError {
                    tick: n,
                    generation,
                    message: format!("dropped malformed interact row: {}", rejected.message()),
                });
            }
        }
    }
}

/// Take and clear this tick's shim interact queue, and with `facts` its Execution wait counters; an
/// unreadable queue is logged under the tick.
pub(super) fn take_tick_output(
    runtime: &mut Runtime,
    out: &Sender<ThreadMsg>,
    n: u64,
    generation: u64,
    facts: bool,
    teardown: &Mutex<Teardown>,
) -> TickRows {
    match call_interruptible(runtime, teardown, |runtime| {
        runtime.call_global::<TickOutput>("__rs2b0t_take_tick_output", (facts,))
    }) {
        Ok(output) => TickRows {
            rows: output
                .interact
                .into_iter()
                .map(crate::shim::QueuedRow::into_inner)
                .collect(),
            queue: output.queue,
            enqueued: output.wait_enqueues,
            settled: output.wait_settles,
        },
        Err(e) => {
            tick_error(runtime, out, n, generation, format!("interact queue: {e}"));
            TickRows::default()
        }
    }
}

pub(super) fn append_wait_facts(
    reqs: &mut Vec<script::interact::InteractReq>,
    enqueued: u32,
    settled: u32,
) {
    for _ in 0..enqueued {
        reqs.push(script::interact::InteractReq::WaitEnqueued);
    }
    for _ in 0..settled {
        reqs.push(script::interact::InteractReq::WaitSettled);
    }
}

pub(super) fn seat_interact_is_reserved(request: &script::interact::InteractReq) -> bool {
    matches!(
        request,
        script::interact::InteractReq::AbortWalk { .. }
            | script::interact::InteractReq::RunPolicyOverride { .. }
    )
}

pub(super) fn append_seat_wait_facts(
    rows: &mut Vec<(
        script::interact::InteractReq,
        crate::machine::CapturedLineage,
    )>,
    enqueued: u32,
    settled: u32,
) -> usize {
    let gameplay_rows = rows
        .iter()
        .filter(|(request, _)| !seat_interact_is_reserved(request))
        .count();
    let available = MAX_SEAT_GAMEPLAY_ROWS.saturating_sub(gameplay_rows);
    let enqueue_rows = (enqueued as usize).min(available);
    let settle_rows = (settled as usize).min(available - enqueue_rows);
    rows.reserve(enqueue_rows + settle_rows);
    for _ in 0..enqueue_rows {
        rows.push((
            script::interact::InteractReq::WaitEnqueued,
            crate::machine::CapturedLineage::default(),
        ));
    }
    for _ in 0..settle_rows {
        rows.push((
            script::interact::InteractReq::WaitSettled,
            crate::machine::CapturedLineage::default(),
        ));
    }
    (enqueued as usize)
        .saturating_sub(enqueue_rows)
        .saturating_add((settled as usize).saturating_sub(settle_rows))
}

pub(super) type EncodedSeatBatch = (Vec<u8>, Vec<script::native::seat_rows::SeatMachineEvent>);

pub(super) fn encode_seat_batch(
    ipc: &mut crate::wire::IsolateBuf,
    rows: &[(
        script::interact::InteractReq,
        crate::machine::CapturedLineage,
    )],
    dropped: &mut usize,
) -> Result<Option<EncodedSeatBatch>, String> {
    if !crate::machine::has_pending_seat_batch() && rows.is_empty() {
        return Ok(None);
    }
    crate::machine::with_seat_batch(|carry| {
        let Some(carry) = carry else {
            return Ok(None);
        };
        let has_control_work = carry.has_work();
        let starts = carry.starts?;
        let decisions = &carry.decisions;
        let max_rows = MAX_SEAT_RESERVED_ROWS.saturating_add(MAX_SEAT_GAMEPLAY_ROWS);
        let mut requests = Vec::with_capacity(rows.len().min(max_rows));
        push_reserved_rows(rows, dropped, &mut requests);
        push_gameplay_rows(rows, dropped, &mut requests);
        if !has_control_work && requests.is_empty() {
            return Ok(None);
        }
        let input = crate::wire::SeatInteractBatchInput {
            consumed_terminal_seq: carry.consumed_terminal_seq,
            starts: &starts,
            decisions,
            cancels: &carry.cancels,
            mirror_revokes: &carry.mirror_revokes,
            reqs: &requests,
        };
        let bytes = ipc.encode_seat_interact_batch(&input)?;
        Ok(Some((bytes, carry.machine_events)))
    })
}

/// The control rows of a seat batch, which precede gameplay in the physical batch: AbortWalk
/// releases (each id once, up to the release table's size) and the first RunPolicyOverride. A row
/// that cannot fit is counted as dropped.
fn push_reserved_rows<'a>(
    rows: &'a [(
        script::interact::InteractReq,
        crate::machine::CapturedLineage,
    )],
    dropped: &mut usize,
    requests: &mut Vec<crate::wire::SeatInteractRequest<'a>>,
) {
    let mut walk_releases = [0u64; api::script_contract::MAX_WALK_RELEASES];
    let mut walk_release_count = 0;
    let mut run_policy = false;
    for (request, lineage) in rows {
        if !seat_interact_is_reserved(request) {
            continue;
        }
        let keep = match request {
            script::interact::InteractReq::AbortWalk { request_id } => {
                if walk_releases[..walk_release_count].contains(request_id) {
                    false
                } else if walk_release_count < walk_releases.len() {
                    walk_releases[walk_release_count] = *request_id;
                    walk_release_count += 1;
                    true
                } else {
                    *dropped = dropped.saturating_add(1);
                    false
                }
            }
            script::interact::InteractReq::RunPolicyOverride { .. } if run_policy => false,
            script::interact::InteractReq::RunPolicyOverride { .. } => {
                run_policy = true;
                true
            }
            _ => unreachable!("reserved seat row has a non-reserved request"),
        };
        if keep {
            requests.push(crate::wire::SeatInteractRequest {
                lineage: lineage.lineage,
                mirror_owner: lineage.mirror_owner,
                request,
            });
        }
    }
}

/// The gameplay rows of a seat batch, up to the gameplay cap; the rest are dropped.
fn push_gameplay_rows<'a>(
    rows: &'a [(
        script::interact::InteractReq,
        crate::machine::CapturedLineage,
    )],
    dropped: &mut usize,
    requests: &mut Vec<crate::wire::SeatInteractRequest<'a>>,
) {
    let mut gameplay_rows = 0;
    for (request, lineage) in rows {
        if seat_interact_is_reserved(request) || lineage.dropped {
            continue;
        }
        if gameplay_rows < MAX_SEAT_GAMEPLAY_ROWS {
            gameplay_rows += 1;
            requests.push(crate::wire::SeatInteractRequest {
                lineage: lineage.lineage,
                mirror_owner: lineage.mirror_owner,
                request,
            });
        } else {
            *dropped = dropped.saturating_add(1);
        }
    }
}

pub(super) fn take_seat_interact_overflow(
    runtime: &mut Runtime,
    out: &Sender<ThreadMsg>,
    tick: u64,
    generation: u64,
) -> usize {
    match crate::materialize::lineage_v8::take_interact_overflow(runtime) {
        Ok(dropped) => dropped,
        Err(error) => {
            let _ = out.send(ThreadMsg::TickError {
                tick,
                generation,
                message: format!("interact overflow: {error}"),
            });
            0
        }
    }
}

pub(super) fn log_seat_interact_drops(out: &Sender<ThreadMsg>, dropped: usize) {
    if dropped > 0 {
        let _ = out.send(ThreadMsg::Log(format!(
            "[rs2b0t] dropped {dropped} over-cap seat interact rows"
        )));
    }
}
