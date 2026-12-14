//! Interact-row decoding for host-bound interact batches.

use super::*;

/// Decode a root-`InteractBatch` into the shim's request type. A row with
/// a missing/unknown `op` (or a request missing a required field) fails
/// the whole batch — the host logs it and drops the batch, never fatal,
/// exactly like the old JSON parse.
fn decoded_avoid_rect(rect: AvoidRect<'_>) -> script::interact::InspectAvoidWire {
    match rect.catalog_id() {
        Some("") => script::interact::InspectAvoidWire::Unsupported,
        Some(id) => script::interact::InspectAvoidWire::Catalog(id.to_string()),
        None => script::interact::InspectAvoidWire::Rect {
            min_x: rect.min_x(),
            max_x: rect.max_x(),
            min_z: rect.min_z(),
            max_z: rect.max_z(),
            level: (rect.level() >= 0).then(|| rect.level()),
        },
    }
}

/// A row's typed avoid rectangles (inspect route and world walks).
pub(super) fn decoded_avoid(row: &Interact<'_>) -> Vec<script::interact::InspectAvoidWire> {
    let Some(rects) = row.avoid() else {
        return Vec::new();
    };
    rects.iter().map(decoded_avoid_rect).collect()
}

fn decoded_run_policy(
    row: &Interact<'_>,
) -> Result<Option<api::run_policy::RunPolicyOverride>, String> {
    use api::run_policy::{RunEnergyMin, RunPolicyOverride};

    let run_auto = match row.run_auto_kind() {
        RUN_OPTION_ABSENT => None,
        RUN_OPTION_FALSE_OR_FLOOR => Some(false),
        RUN_OPTION_TRUE_OR_NAN => Some(true),
        kind => return Err(format!("run-policy has unknown run_auto kind {kind}")),
    };
    let energy_min = match row.run_energy_kind() {
        RUN_OPTION_ABSENT => None,
        RUN_OPTION_FALSE_OR_FLOOR => Some(RunEnergyMin::Floor(row.run_energy_min())),
        RUN_OPTION_TRUE_OR_NAN => Some(RunEnergyMin::NotANumber),
        kind => return Err(format!("run-policy has unknown energy kind {kind}")),
    };
    if row.run_policy_clear() {
        if run_auto.is_some() || energy_min.is_some() {
            return Err("run-policy clear carries fields".to_string());
        }
        Ok(None)
    } else {
        Ok(Some(RunPolicyOverride {
            run_auto,
            energy_min,
        }))
    }
}

struct InteractDecodeOutput {
    rows: Vec<SeatInteractDecoded>,
    lineage: Option<RequestId>,
    mirror_owner: Option<RequestId>,
}

impl InteractDecodeOutput {
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            rows: Vec::with_capacity(capacity),
            lineage: None,
            mirror_owner: None,
        }
    }

    pub(super) fn push(&mut self, request: script::interact::InteractReq) {
        self.rows.push(SeatInteractDecoded {
            lineage: self.lineage,
            mirror_owner: self.mirror_owner,
            request,
        });
    }
}

pub fn decode_interact_batch(buf: &[u8]) -> Result<Vec<script::interact::InteractReq>, String> {
    let batch = InteractBatch::from_bytes(buf)?;
    let decoded = decode_interact_rows(batch.reqs(), false)?;
    Ok(decoded.into_iter().map(|row| row.request).collect())
}

pub(super) fn decode_interact_rows<'a>(
    rows: Option<flatbuffers::Vector<'a, flatbuffers::ForwardsUOffset<Interact<'a>>>>,
    require_lineage: bool,
) -> Result<Vec<SeatInteractDecoded>, String> {
    let Some(rows) = rows else {
        return Ok(Vec::new());
    };
    if rows.len() > MAX_INTERACT_REQS {
        return Err(format!(
            "vector length {} exceeds cap {MAX_INTERACT_REQS}",
            rows.len()
        ));
    }
    let mut out = InteractDecodeOutput::new(rows.len());
    for row in rows.iter() {
        out.lineage = if require_lineage {
            if row._tab.vtable().get(Interact::VT_LINEAGE) == 0 {
                return Err("interact row is missing captured lineage".into());
            }
            RequestId::from_raw(row.lineage())
        } else {
            None
        };
        out.mirror_owner = RequestId::from_raw(row.mirror_owner());
        let op = row
            .op()
            .ok_or_else(|| "interact row has no op".to_string())?;
        out.push(decoded_interact_op(&row, op)?);
    }
    Ok(out.rows)
}

/// Route one interact row's op string to its domain decoder.
fn decoded_interact_op(
    row: &Interact<'_>,
    op: &str,
) -> Result<script::interact::InteractReq, String> {
    if let Some(decoded) = decoded_interact_stand_walk(row, op) {
        return decoded;
    }
    decoded_interact_entity_dialog(row, op)
}

fn decoded_interact_stand_walk(
    row: &Interact<'_>,
    op: &str,
) -> Option<Result<script::interact::InteractReq, String>> {
    Some(match op {
        "open-booth" | "open-stand" | "close" | "close-modal" | "flush-out" | "side-tab" => {
            decode_open_op(row, op)
        }
        "walk" | "walk-near" | "walk-nearest-bank" | "walk-to" | "abort-walk" => {
            decode_locomotion_op(row, op)
        }
        "gather-run" | "gather-stop" | "combat-fight" | "combat-stop" | "progress-read" => {
            decode_native_op(row, op)
        }
        "inspect-route" | "inspect-ack" => decode_inspect_op(row, op),
        "deposit" | "withdraw" | "withdraw-x" | "held" | "bank-drag" => decode_bank_op(row, op),
        "inv-button" | "puzzle-move" | "make-panel" | "shop-button" | "wear" | "unequip" => {
            decode_inventory_op(row, op)
        }
        _ => return None,
    })
}

fn decoded_interact_entity_dialog(
    row: &Interact<'_>,
    op: &str,
) -> Result<script::interact::InteractReq, String> {
    match op {
        "npc" | "loc" | "obj" | "player" | "use-on" | "use-widget-on" | "woodcut-batch" => {
            decode_entity_op(row, op)
        }
        "continue" | "answer" | "answer-count" | "if-button" | "duel-accept" | "say-public" => {
            decode_dialog_op(row, op)
        }
        "set-run" | "set-retaliate" | "set-note-mode" | "set-camera-yaw" | "run-policy" => {
            decode_settings_op(row, op)
        }
        "note-progress"
        | "loop-settled"
        | "wait-enqueued"
        | "wait-settled"
        | "recovery-anchor"
        | "recovery-anchor-none" => decode_lifecycle_op(row, op),
        "channel-open" | "channel-post" | "channel-close" | "channel-message"
        | "channel-status" | "key" | "key-gesture" | "mouse" => decode_input_channel_op(row, op),
        other => Err(format!("unknown interact op: {other}")),
    }
}

fn decode_native_op(row: &Interact<'_>, op: &str) -> Result<script::interact::InteractReq, String> {
    match op {
        "gather-run" | "gather-stop" | "combat-fight" | "combat-stop" => {
            Err(format!("{op} is Luau-only"))
        }
        "progress-read" => {
            let request_id = row.request_id();
            if request_id == 0 {
                return Err("progress-read has no request_id".into());
            }
            let name = row
                .name()
                .ok_or_else(|| "progress-read has no quest id".to_string())?;
            Ok(script::interact::InteractReq::ProgressRead {
                request_id,
                name: name.to_string(),
                journal_only: row.progress_journal_only(),
            })
        }
        _ => unreachable!("native ops are routed by decoded_interact_op"),
    }
}

fn decode_inspect_op(
    row: &Interact<'_>,
    op: &str,
) -> Result<script::interact::InteractReq, String> {
    match op {
        "inspect-route" => Ok(script::interact::InteractReq::InspectRoute {
            x: row.x(),
            z: row.z(),
            level: row.level(),
            from_x: row.from_x(),
            from_z: row.from_z(),
            from_level: row.from_level(),
            allow_teleports: row.allow_teleports(),
            allow_wilderness: row.allow_wilderness(),
            allow_bank_fetch: row.allow_bank_fetch(),
            avoid: decoded_avoid(row),
            cross: row
                .cross()
                .map(|names| names.iter().map(str::to_string).collect())
                .unwrap_or_default(),
            request_id: row.request_id(),
            max_expansions: row.max_expansions(),
        }),
        "inspect-ack" => Ok(script::interact::InteractReq::InspectAck {
            seq: row.inspect_ack_seq(),
            generation: row.inspect_ack_generation(),
        }),
        _ => unreachable!("inspect ops are routed by decoded_interact_op"),
    }
}

fn decode_dialog_op(row: &Interact<'_>, op: &str) -> Result<script::interact::InteractReq, String> {
    match op {
        "continue" => Ok(script::interact::InteractReq::ContinueDialog {
            component_id: row.component_id(),
        }),
        "answer" => Ok(script::interact::InteractReq::Answer {
            option: row
                .stand_op()
                .ok_or_else(|| "answer has no option".to_string())?,
        }),
        "answer-count" => Ok(script::interact::InteractReq::AnswerCount { value: row.x() }),
        "if-button" => Ok(script::interact::InteractReq::IfButton {
            component_id: row
                .component_id()
                .ok_or_else(|| "if-button has no component_id".to_string())?,
        }),
        "duel-accept" => decode_duel_accept_req(row),
        "say-public" => decode_say_public_req(row),
        _ => unreachable!("dialog ops are routed by decoded_interact_op"),
    }
}

fn decode_settings_op(
    row: &Interact<'_>,
    op: &str,
) -> Result<script::interact::InteractReq, String> {
    match op {
        "set-run" => Ok(script::interact::InteractReq::SetRun {
            on: row.action().is_some_and(|a| a == "on" || a == "true"),
        }),
        "set-retaliate" => Ok(script::interact::InteractReq::SetRetaliate {
            on: row.action().is_some_and(|a| a == "on" || a == "true"),
        }),
        "set-note-mode" => Ok(script::interact::InteractReq::SetNoteMode {
            on: row.action().is_some_and(|a| a == "on" || a == "true"),
        }),
        "set-camera-yaw" => Ok(script::interact::InteractReq::SetCameraYaw { yaw: row.x() }),
        "run-policy" => Ok(script::interact::InteractReq::RunPolicyOverride {
            policy: decoded_run_policy(row)?,
        }),
        _ => unreachable!("settings ops are routed by decoded_interact_op"),
    }
}

fn decode_lifecycle_op(
    row: &Interact<'_>,
    op: &str,
) -> Result<script::interact::InteractReq, String> {
    match op {
        "note-progress" => Ok(script::interact::InteractReq::NoteProgress),
        "loop-settled" => Ok(script::interact::InteractReq::LoopSettled),
        "wait-enqueued" => Ok(script::interact::InteractReq::WaitEnqueued),
        "wait-settled" => Ok(script::interact::InteractReq::WaitSettled),
        "recovery-anchor" => Ok(script::interact::InteractReq::RecoveryAnchor {
            x: row.x(),
            z: row.z(),
            level: row.level(),
        }),
        "recovery-anchor-none" => Ok(script::interact::InteractReq::RecoveryAnchorNone),
        _ => unreachable!("lifecycle ops are routed by decoded_interact_op"),
    }
}

/// Running tally of reserved vs gameplay rows in a seat wire batch.
struct SeatWireTally {
    reserved: usize,
    gameplay: usize,
    walk_ids: [u64; MAX_WALK_RELEASES],
    walk_count: usize,
    policy_count: usize,
    gameplay_seen: bool,
}

impl SeatWireTally {
    fn new() -> Self {
        Self {
            reserved: 0,
            gameplay: 0,
            walk_ids: [0u64; MAX_WALK_RELEASES],
            walk_count: 0,
            policy_count: 0,
            gameplay_seen: false,
        }
    }

    fn note_walk_release(&mut self, row: &Interact<'_>) -> Result<(), String> {
        let id = row.request_id();
        if id == 0 {
            return Err("AbortWalk release has no positive handle".into());
        }
        if self.walk_ids[..self.walk_count].contains(&id) {
            return Err(format!("duplicate AbortWalk release handle {id}"));
        }
        if self.walk_count == MAX_WALK_RELEASES {
            return Err(format!(
                "AbortWalk release count exceeds cap {MAX_WALK_RELEASES}"
            ));
        }
        self.walk_ids[self.walk_count] = id;
        self.walk_count += 1;
        self.reserved += 1;
        Ok(())
    }

    fn note_run_policy(&mut self) -> Result<(), String> {
        self.policy_count += 1;
        if self.policy_count > api::script_contract::MAX_RUN_POLICY {
            return Err("run-policy row count exceeds cap".into());
        }
        self.reserved += 1;
        Ok(())
    }

    fn note_gameplay(&mut self) -> Result<(), String> {
        self.gameplay_seen = true;
        self.gameplay += 1;
        if self.gameplay > MAX_SEAT_GAMEPLAY_ROWS {
            return Err(format!(
                "seat gameplay row count {} exceeds cap {MAX_SEAT_GAMEPLAY_ROWS}",
                self.gameplay
            ));
        }
        Ok(())
    }

    fn note_row(&mut self, op: &str, row: &Interact<'_>) -> Result<(), String> {
        match op {
            "abort-walk" => self.note_walk_release(row)?,
            "gather-stop" | "combat-stop" => return Err(format!("{op} is Luau-only")),
            "run-policy" => self.note_run_policy()?,
            "gather-run" | "combat-fight" | "progress-read" | "cast-npc" => {
                return Err("native family starts must use typed seat starts".into())
            }
            _ => {
                self.note_gameplay()?;
                return Ok(());
            }
        }
        if self.gameplay_seen {
            return Err("reserved interact rows must precede gameplay rows".into());
        }
        Ok(())
    }
}

pub(super) fn validate_seat_wire_reqs<'a>(
    rows: Option<flatbuffers::Vector<'a, flatbuffers::ForwardsUOffset<Interact<'a>>>>,
) -> Result<(usize, usize), String> {
    let Some(rows) = rows else {
        return Ok((0, 0));
    };
    if rows.len() > MAX_INTERACT_REQS {
        return Err(format!(
            "vector length {} exceeds cap {MAX_INTERACT_REQS}",
            rows.len()
        ));
    }
    let mut tally = SeatWireTally::new();
    for row in rows.iter() {
        if row._tab.vtable().get(Interact::VT_LINEAGE) == 0 {
            return Err("interact row is missing captured lineage".into());
        }
        if row.mirror_owner() != 0 && row.mirror_owner() == row.lineage() {
            return Err("interact mirror owner collides with captured seat lineage".into());
        }
        let op = row
            .op()
            .ok_or_else(|| "interact row has no op".to_string())?;
        tally.note_row(op, &row)?;
    }
    Ok((tally.reserved, tally.gameplay))
}
