//! Interact-row decoding for host-bound interact batches.

use super::*;

/// Decode a root-`InteractBatch` into the shim's request type. A row with
/// a missing/unknown `op` (or a request missing a required field) fails
/// the whole batch — the host logs it and drops the batch, never fatal,
/// exactly like the old JSON parse.
/// A row's typed avoid rectangles (inspect route and world walks).
fn decoded_avoid(row: &Interact<'_>) -> Vec<script::interact::InspectAvoidWire> {
    let Some(rects) = row.avoid() else {
        return Vec::new();
    };
    rects
        .iter()
        .map(|rect| match rect.catalog_id() {
            Some("") => script::interact::InspectAvoidWire::Unsupported,
            Some(id) => script::interact::InspectAvoidWire::Catalog(id.to_string()),
            None => script::interact::InspectAvoidWire::Rect {
                min_x: rect.min_x(),
                max_x: rect.max_x(),
                min_z: rect.min_z(),
                max_z: rect.max_z(),
                level: (rect.level() >= 0).then(|| rect.level()),
            },
        })
        .collect()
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
        match op {
            "open-booth" => out.push(script::interact::InteractReq::OpenBooth {
                x: row
                    .has_x()
                    .then(|| row.x())
                    .ok_or_else(|| "open-booth has no x".to_string())?,
                z: row
                    .has_z()
                    .then(|| row.z())
                    .ok_or_else(|| "open-booth has no z".to_string())?,
                level: row
                    .has_level()
                    .then(|| row.level())
                    .ok_or_else(|| "open-booth has no level".to_string())?,
                id: row
                    .index()
                    .ok_or_else(|| "open-booth has no id".to_string())?,
                name: row.name().map(str::to_string),
                action: row.action().map(str::to_string),
            }),
            "open-stand" => out.push(script::interact::InteractReq::OpenStand {
                x: row.x(),
                z: row.z(),
                level: row.level(),
                kind: row.kind().unwrap_or("").to_string(),
                name: row.name().map(str::to_string),
                stand_op: row.stand_op(),
                choose: row.choose().map(str::to_string),
            }),
            "walk" => out.push(script::interact::InteractReq::Walk {
                x: row.x(),
                z: row.z(),
                level: row.level(),
                allow_teleports: row.action().is_some_and(|a| a == "tele" || a == "on"),
                allow_wilderness: row.allow_wilderness(),
                allow_bank_fetch: row.allow_bank_fetch(),
                allow_prereq_dialogue: row.allow_prereq_dialogue(),
                allow_quest_start: row.allow_quest_start(),
                request_id: row.request_id(),
                track_door_crossing: row.track_door_crossing(),
                avoid: decoded_avoid(&row),
                cross: row
                    .cross()
                    .map(|names| names.iter().map(str::to_string).collect())
                    .unwrap_or_default(),
            }),
            "walk-near" => out.push(script::interact::InteractReq::WalkNear {
                x: row.x(),
                z: row.z(),
                level: row.level(),
                radius: row.index().unwrap_or(0),
                compat_tile_intent: row.compat_tile_intent(),
                allow_teleports: row.action().is_some_and(|a| a == "tele" || a == "on"),
                allow_wilderness: row.allow_wilderness(),
                allow_bank_fetch: row.allow_bank_fetch(),
                allow_prereq_dialogue: row.allow_prereq_dialogue(),
                allow_quest_start: row.allow_quest_start(),
                request_id: row.request_id(),
                track_door_crossing: row.track_door_crossing(),
                avoid: decoded_avoid(&row),
                cross: row
                    .cross()
                    .map(|names| names.iter().map(str::to_string).collect())
                    .unwrap_or_default(),
            }),
            "walk-nearest-bank" => out.push(script::interact::InteractReq::WalkNearestBank),
            "gather-run" | "gather-stop" | "combat-fight" | "combat-stop" => {
                return Err(format!("{op} is Luau-only"))
            }
            "progress-read" => {
                let request_id = row.request_id();
                if request_id == 0 {
                    return Err("progress-read has no request_id".into());
                }
                let name = row
                    .name()
                    .ok_or_else(|| "progress-read has no quest id".to_string())?;
                out.push(script::interact::InteractReq::ProgressRead {
                    request_id,
                    name: name.to_string(),
                    journal_only: row.progress_journal_only(),
                });
            }
            "abort-walk" => out.push(script::interact::InteractReq::AbortWalk {
                request_id: row.request_id(),
            }),
            "inspect-route" => out.push(script::interact::InteractReq::InspectRoute {
                x: row.x(),
                z: row.z(),
                level: row.level(),
                from_x: row.from_x(),
                from_z: row.from_z(),
                from_level: row.from_level(),
                allow_teleports: row.allow_teleports(),
                allow_wilderness: row.allow_wilderness(),
                allow_bank_fetch: row.allow_bank_fetch(),
                avoid: decoded_avoid(&row),
                cross: row
                    .cross()
                    .map(|names| names.iter().map(str::to_string).collect())
                    .unwrap_or_default(),
                request_id: row.request_id(),
                max_expansions: row.max_expansions(),
            }),
            "inspect-ack" => out.push(script::interact::InteractReq::InspectAck {
                seq: row.inspect_ack_seq(),
                generation: row.inspect_ack_generation(),
            }),
            "walk-to" => out.push(script::interact::InteractReq::WalkTo {
                x: row.x(),
                z: row.z(),
                level: row.level(),
            }),
            "deposit" => out.push(script::interact::InteractReq::Deposit {
                name: row
                    .name()
                    .ok_or_else(|| "deposit has no name".to_string())?
                    .to_string(),
                id: row.bank_item_id(),
            }),
            "withdraw" => out.push(script::interact::InteractReq::Withdraw {
                name: row
                    .name()
                    .ok_or_else(|| "withdraw has no name".to_string())?
                    .to_string(),
                action: row
                    .action()
                    .ok_or_else(|| "withdraw has no action".to_string())?
                    .to_string(),
            }),
            "withdraw-x" => out.push(script::interact::InteractReq::WithdrawX {
                name: row
                    .name()
                    .ok_or_else(|| "withdraw-x has no name".to_string())?
                    .to_string(),
                count: row.x(),
                bank_item_id: row
                    .bank_item_id()
                    .ok_or_else(|| "withdraw-x has no bank_item_id".to_string())?,
                lands_as_id: row
                    .lands_as_id()
                    .ok_or_else(|| "withdraw-x has no lands_as_id".to_string())?,
                action: row
                    .action()
                    .ok_or_else(|| "withdraw-x has no action".to_string())?
                    .to_string(),
                bank_generation: row
                    .bank_generation()
                    .ok_or_else(|| "withdraw-x has no bank_generation".to_string())?,
            }),
            "held" => out.push(script::interact::InteractReq::Held {
                name: row
                    .name()
                    .ok_or_else(|| "held has no name".to_string())?
                    .to_string(),
                action: row
                    .action()
                    .ok_or_else(|| "held has no action".to_string())?
                    .to_string(),
                slot: None,
                target_item_id: None,
            }),
            "inv-button" => out.push(script::interact::InteractReq::InvButton {
                id: row
                    .bank_item_id()
                    .ok_or_else(|| "inv-button has no id".to_string())?,
                slot: row
                    .source_item_slot()
                    .ok_or_else(|| "inv-button has no slot".to_string())?,
                component: row
                    .component_id()
                    .ok_or_else(|| "inv-button has no component".to_string())?,
                operation: row
                    .stand_op()
                    .ok_or_else(|| "inv-button has no operation".to_string())?,
                bank_generation: row.bank_generation().unwrap_or(0),
            }),
            "puzzle-move" => out.push(script::interact::InteractReq::PuzzleMove {
                id: row
                    .bank_item_id()
                    .ok_or_else(|| "puzzle-move has no id".to_string())?,
                slot: row
                    .source_item_slot()
                    .ok_or_else(|| "puzzle-move has no slot".to_string())?,
                component: row
                    .component_id()
                    .ok_or_else(|| "puzzle-move has no component".to_string())?,
                generation: row
                    .bank_generation()
                    .ok_or_else(|| "puzzle-move has no generation".to_string())?,
            }),
            "bank-drag" => out.push(script::interact::InteractReq::BankDrag {
                id: row
                    .bank_item_id()
                    .ok_or_else(|| "bank-drag has no id".to_string())?,
                slot: row
                    .source_item_slot()
                    .ok_or_else(|| "bank-drag has no slot".to_string())?,
                component: row
                    .component_id()
                    .ok_or_else(|| "bank-drag has no component".to_string())?,
                target_slot: row
                    .target_item_slot()
                    .ok_or_else(|| "bank-drag has no target slot".to_string())?,
                insert: match row.stand_op() {
                    Some(0) => false,
                    Some(1) => true,
                    _ => return Err("bank-drag has no insert mode".to_string()),
                },
                bank_generation: row
                    .bank_generation()
                    .ok_or_else(|| "bank-drag has no generation".to_string())?,
            }),
            "shop-button" => out.push(script::interact::InteractReq::ShopButton {
                kind: row
                    .kind()
                    .ok_or_else(|| "shop-button has no kind".to_string())?
                    .to_string(),
                name: row
                    .name()
                    .ok_or_else(|| "shop-button has no name".to_string())?
                    .to_string(),
                id: row
                    .bank_item_id()
                    .ok_or_else(|| "shop-button has no id".to_string())?,
                slot: row
                    .index()
                    .ok_or_else(|| "shop-button has no slot".to_string())?,
                component: row
                    .component_id()
                    .ok_or_else(|| "shop-button has no component".to_string())?,
                chunk: row
                    .stand_op()
                    .ok_or_else(|| "shop-button has no chunk".to_string())?,
            }),
            "make-panel" => out.push(script::interact::InteractReq::MakePanel {
                id: row
                    .bank_item_id()
                    .ok_or_else(|| "make-panel has no id".to_string())?,
                slot: row
                    .source_item_slot()
                    .ok_or_else(|| "make-panel has no slot".to_string())?,
                component: row
                    .component_id()
                    .ok_or_else(|| "make-panel has no component".to_string())?,
                operation: row
                    .stand_op()
                    .ok_or_else(|| "make-panel has no operation".to_string())?,
            }),
            "close" => out.push(script::interact::InteractReq::Close),
            "npc" => out.push(script::interact::InteractReq::Npc {
                name: row
                    .name()
                    .ok_or_else(|| "npc has no name".to_string())?
                    .to_string(),
                action: row
                    .action()
                    .ok_or_else(|| "npc has no action".to_string())?
                    .to_string(),
                index: row.index(),
            }),
            "loc" => out.push(script::interact::InteractReq::Loc {
                x: row.x(),
                z: row.z(),
                level: row.level(),
                action: row
                    .action()
                    .ok_or_else(|| "loc has no action".to_string())?
                    .to_string(),
                id: row.index(),
            }),
            "obj" => out.push(script::interact::InteractReq::Obj {
                x: row.x(),
                z: row.z(),
                level: row.level(),
                name: row.name().map(str::to_string),
                action: row
                    .action()
                    .ok_or_else(|| "obj has no action".to_string())?
                    .to_string(),
                id: row.index(),
            }),
            "player" => out.push(script::interact::InteractReq::Player {
                name: row
                    .name()
                    .ok_or_else(|| "player has no name".to_string())?
                    .to_string(),
                action: row
                    .action()
                    .ok_or_else(|| "player has no action".to_string())?
                    .to_string(),
            }),
            "use-on" => out.push(script::interact::InteractReq::UseOn {
                name: row
                    .name()
                    .ok_or_else(|| "use-on has no name".to_string())?
                    .to_string(),
                kind: row.kind().unwrap_or("").to_string(),
                target_name: row.choose().map(str::to_string),
                x: row.x(),
                z: row.z(),
                level: row.level(),
                index: row.index(),
                source_item_id: row.source_item_id(),
                source_item_slot: row.source_item_slot(),
                target_item_id: row.target_item_id(),
                target_item_slot: row.target_item_slot(),
            }),
            "use-widget-on" => out.push(script::interact::InteractReq::UseWidgetOn {
                component_id: row
                    .component_id()
                    .ok_or_else(|| "use-widget-on has no component_id".to_string())?,
                kind: row.kind().unwrap_or("").to_string(),
                target_name: row.choose().map(str::to_string),
                x: row.x(),
                z: row.z(),
                level: row.level(),
                index: row.index(),
                target_id: row.target_id(),
                target_item_id: row.target_item_id(),
                target_item_slot: row.target_item_slot(),
            }),
            "continue" => out.push(script::interact::InteractReq::ContinueDialog {
                component_id: row.component_id(),
            }),
            "answer" => out.push(script::interact::InteractReq::Answer {
                option: row
                    .stand_op()
                    .ok_or_else(|| "answer has no option".to_string())?,
            }),
            "answer-count" => {
                out.push(script::interact::InteractReq::AnswerCount { value: row.x() })
            }
            "if-button" => out.push(script::interact::InteractReq::IfButton {
                component_id: row
                    .component_id()
                    .ok_or_else(|| "if-button has no component_id".to_string())?,
            }),
            "duel-accept" => out.push(script::interact::InteractReq::DuelAccept {
                screen: row
                    .action()
                    .ok_or_else(|| "duel-accept has no screen".to_string())?
                    .to_string(),
                partner: row
                    .name()
                    .ok_or_else(|| "duel-accept has no partner".to_string())?
                    .to_string(),
                rules: row.x(),
            }),
            "close-modal" => out.push(script::interact::InteractReq::CloseModal),
            "side-tab" => out.push(script::interact::InteractReq::SideTab {
                tab: row
                    .stand_op()
                    .ok_or_else(|| "side-tab has no tab".to_string())?,
            }),
            "wear" => out.push(script::interact::InteractReq::Wear {
                name: row
                    .name()
                    .ok_or_else(|| "wear has no name".to_string())?
                    .to_string(),
                id: row.target_item_id(),
                slot: row.target_item_slot(),
            }),
            "unequip" => out.push(script::interact::InteractReq::Unequip {
                name: row
                    .name()
                    .ok_or_else(|| "unequip has no name".to_string())?
                    .to_string(),
            }),
            "set-run" => out.push(script::interact::InteractReq::SetRun {
                on: row.action().is_some_and(|a| a == "on" || a == "true"),
            }),
            "set-retaliate" => out.push(script::interact::InteractReq::SetRetaliate {
                on: row.action().is_some_and(|a| a == "on" || a == "true"),
            }),
            "set-note-mode" => out.push(script::interact::InteractReq::SetNoteMode {
                on: row.action().is_some_and(|a| a == "on" || a == "true"),
            }),
            "set-camera-yaw" => {
                out.push(script::interact::InteractReq::SetCameraYaw { yaw: row.x() })
            }
            "say-public" => out.push(script::interact::InteractReq::SayPublic {
                text: row
                    .name()
                    .ok_or_else(|| "say-public has no text".to_string())?
                    .to_string(),
            }),
            "note-progress" => out.push(script::interact::InteractReq::NoteProgress),
            "loop-settled" => out.push(script::interact::InteractReq::LoopSettled),
            "wait-enqueued" => out.push(script::interact::InteractReq::WaitEnqueued),
            "wait-settled" => out.push(script::interact::InteractReq::WaitSettled),
            "recovery-anchor" => out.push(script::interact::InteractReq::RecoveryAnchor {
                x: row.x(),
                z: row.z(),
                level: row.level(),
            }),
            "recovery-anchor-none" => out.push(script::interact::InteractReq::RecoveryAnchorNone),
            "channel-open" => out.push(script::interact::InteractReq::ChannelOpen {
                channel_id: row.channel_id(),
                name: row
                    .name()
                    .ok_or_else(|| "channel-open has no name".to_string())?
                    .to_string(),
            }),
            "channel-post" => {
                let data = row.data();
                if data.as_ref().map_or(0, |bytes| bytes.len()) > script::channel::MAX_CHANNEL_BYTES
                {
                    return Err("channel-post data exceeds cap".into());
                }
                let data = data.map(|bytes| bytes.iter().collect()).unwrap_or_default();
                out.push(script::interact::InteractReq::ChannelPost {
                    channel_id: row.channel_id(),
                    name: row
                        .name()
                        .ok_or_else(|| "channel-post has no name".to_string())?
                        .to_string(),
                    data,
                });
            }
            "channel-close" => out.push(script::interact::InteractReq::ChannelClose {
                channel_id: row.channel_id(),
                name: row
                    .name()
                    .ok_or_else(|| "channel-close has no name".to_string())?
                    .to_string(),
            }),
            "channel-message" => {
                let data = row.data();
                if data.as_ref().map_or(0, |bytes| bytes.len()) > script::channel::MAX_CHANNEL_BYTES
                {
                    return Err("channel-message data exceeds cap".into());
                }
                let data = data.map(|bytes| bytes.iter().collect()).unwrap_or_default();
                out.push(script::interact::InteractReq::ChannelMessage {
                    channel_id: row.channel_id(),
                    sender: row
                        .name()
                        .ok_or_else(|| "channel-message has no sender".to_string())?
                        .to_string(),
                    seq: row.seq(),
                    data,
                });
            }
            "channel-status" => out.push(script::interact::InteractReq::ChannelStatus {
                channel_id: row.channel_id(),
                message: row
                    .action()
                    .ok_or_else(|| "channel-status has no message".to_string())?
                    .to_string(),
            }),
            "key" => out.push(script::interact::InteractReq::Key {
                down: row.index() == Some(1),
                key: row
                    .action()
                    .ok_or_else(|| "key has no key".to_string())?
                    .to_string(),
                code: row.kind().unwrap_or("").to_string(),
            }),
            "key-gesture" => {
                let key = row
                    .action()
                    .ok_or_else(|| "key-gesture has no key".to_string())?;
                let admitted =
                    api::native_input::GestureKey::parse(key).map_err(|error| error.to_string())?;
                let duration_ms = u32::try_from(
                    row.index()
                        .ok_or_else(|| "key-gesture has no duration".to_string())?,
                )
                .map_err(|_| "invalid key duration".to_string())?;
                api::native_input::KeyGesture::new(admitted, duration_ms)
                    .map_err(|error| error.to_string())?;
                out.push(script::interact::InteractReq::KeyGesture {
                    key: key.to_string(),
                    duration_ms,
                    identity: row.input_identity(),
                });
            }
            "mouse" => out.push(script::interact::InteractReq::Mouse {
                down: row.index() == Some(1),
                x: row.xf().unwrap_or(f64::NAN),
                y: row.yf().unwrap_or(f64::NAN),
                button: row.level(),
                identity: row.input_identity(),
            }),
            "run-policy" => out.push(script::interact::InteractReq::RunPolicyOverride {
                policy: decoded_run_policy(&row)?,
            }),
            other => return Err(format!("unknown interact op: {other}")),
        }
    }
    Ok(out.rows)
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
    let mut reserved = 0usize;
    let mut gameplay = 0usize;
    let mut walk_ids = [0u64; MAX_WALK_RELEASES];
    let mut walk_count = 0usize;
    let mut policy_count = 0usize;
    let mut gameplay_seen = false;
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
        let class = match op {
            "abort-walk" => {
                let id = row.request_id();
                if id == 0 {
                    return Err("AbortWalk release has no positive handle".into());
                }
                if walk_ids[..walk_count].contains(&id) {
                    return Err(format!("duplicate AbortWalk release handle {id}"));
                }
                if walk_count == MAX_WALK_RELEASES {
                    return Err(format!(
                        "AbortWalk release count exceeds cap {MAX_WALK_RELEASES}"
                    ));
                }
                walk_ids[walk_count] = id;
                walk_count += 1;
                reserved += 1;
                SeatInteractClass::WalkRelease
            }
            "gather-stop" | "combat-stop" => return Err(format!("{op} is Luau-only")),
            "run-policy" => {
                policy_count += 1;
                if policy_count > api::script_contract::MAX_RUN_POLICY {
                    return Err("run-policy row count exceeds cap".into());
                }
                reserved += 1;
                SeatInteractClass::RunPolicy
            }
            "gather-run" | "combat-fight" | "progress-read" | "cast-npc" => {
                return Err("native family starts must use typed seat starts".into())
            }
            _ => SeatInteractClass::Gameplay,
        };
        if class == SeatInteractClass::Gameplay {
            gameplay_seen = true;
            gameplay += 1;
            if gameplay > MAX_SEAT_GAMEPLAY_ROWS {
                return Err(format!(
                    "seat gameplay row count {gameplay} exceeds cap {MAX_SEAT_GAMEPLAY_ROWS}"
                ));
            }
        } else if gameplay_seen {
            return Err("reserved interact rows must precede gameplay rows".into());
        }
    }
    Ok((reserved, gameplay))
}
