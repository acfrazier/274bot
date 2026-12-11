//! Native request, seat cancel and seat batch decoding.

use super::*;

fn decode_quest_progress_start(args: SeatArgs<'_>) -> Result<SeatStartArgs, String> {
    let name = args
        .progress_name()
        .ok_or_else(|| "QuestProgress start has no typed name".to_string())?;
    if args.bank().is_some() || args.cast_npc().is_some() || args.shop().is_some() {
        return Err("QuestProgress start carries mismatched typed arguments".into());
    }
    if name.len() > MAX_START_CHARGE {
        return Err(format!(
            "progress start name length {} exceeds cap {MAX_START_CHARGE}",
            name.len()
        ));
    }
    Ok(SeatStartArgs::QuestProgress {
        name: name.to_string(),
        journal_only: args.progress_journal_only(),
    })
}

fn decode_bank_start_args(args: SeatArgs<'_>, kind: NativeKind) -> Result<SeatStartArgs, String> {
    let bank = args
        .bank()
        .ok_or_else(|| "bank start has no typed banking arguments".to_string())?;
    if args.progress_name().is_some()
        || args.progress_journal_only()
        || args.cast_npc().is_some()
        || args.shop().is_some()
    {
        return Err("bank start carries mismatched typed arguments".into());
    }
    Ok(SeatStartArgs::Bank(decode_bank_args(bank, kind)?))
}

fn decode_cast_npc_start(args: SeatArgs<'_>) -> Result<SeatStartArgs, String> {
    let cast_npc = args
        .cast_npc()
        .ok_or_else(|| "CastNpc start has no typed cast arguments".to_string())?;
    if args.progress_name().is_some()
        || args.progress_journal_only()
        || args.bank().is_some()
        || args.shop().is_some()
    {
        return Err("CastNpc start carries mismatched typed arguments".into());
    }
    Ok(SeatStartArgs::CastNpc(script::combat::CastNpcRequest {
        component_id: cast_npc.component_id(),
        index: cast_npc.index(),
    }))
}

fn decode_shop_start_args(args: SeatArgs<'_>) -> Result<SeatStartArgs, String> {
    if args.progress_name().is_some()
        || args.progress_journal_only()
        || args.bank().is_some()
        || args.cast_npc().is_some()
    {
        return Err("Shop start carries mismatched typed arguments".into());
    }
    if let Some(shop) = args.shop() {
        return Ok(SeatStartArgs::Shop(
            script::native_shop::ShopSeatArgs::ById(script::native_shop::ShopBuyByIdArgs {
                item_id: shop.item_id(),
                quantity: shop.quantity(),
            }),
        ));
    }
    Ok(SeatStartArgs::Empty)
}

fn decode_empty_start_args(args: SeatArgs<'_>) -> Result<SeatStartArgs, String> {
    if args.progress_name().is_some()
        || args.progress_journal_only()
        || args.bank().is_some()
        || args.cast_npc().is_some()
        || args.shop().is_some()
    {
        return Err("native start carries unsupported typed arguments".into());
    }
    Ok(SeatStartArgs::Empty)
}

fn decode_native_request(row: NativeRequest<'_>) -> Result<SeatStartInput, String> {
    let id = RequestId::from_raw(row.id())
        .ok_or_else(|| "native start has no positive request id".to_string())?;
    let parent = RequestId::from_raw(row.parent());
    if parent == Some(id) {
        return Err(format!("native start {} is its own parent", id.get()));
    }
    let kind = native_kind_from_wire(row.kind())?;
    let args = row
        .args()
        .ok_or_else(|| format!("native start {} has no argument table", id.get()))?;
    let decoded_args = match kind {
        NativeKind::Gather | NativeKind::Combat => {
            return Err("native gather/combat starts are Luau-only".into())
        }
        NativeKind::QuestProgress => decode_quest_progress_start(args)?,
        NativeKind::BankPlan | NativeKind::BankNearest => decode_bank_start_args(args, kind)?,
        NativeKind::CastNpc => decode_cast_npc_start(args)?,
        NativeKind::Shop => decode_shop_start_args(args)?,
        _ => decode_empty_start_args(args)?,
    };
    Ok(SeatStartInput {
        id,
        parent,
        run: row.run(),
        session: row.session(),
        kind,
        args: decoded_args,
    })
}

pub(super) fn decode_seat_cancel_reason(
    reason: SeatCancelReason,
) -> Result<CallbackCancelReason, String> {
    match reason {
        SeatCancelReason::HookThrew => Ok(CallbackCancelReason::HookThrew),
        SeatCancelReason::ParentAborted => Ok(CallbackCancelReason::ParentAborted),
        SeatCancelReason::None => Err("seat cancellation has no reason".into()),
        _ => Err("seat cancellation has unknown reason enum".into()),
    }
}

fn decode_seat_mirror_revokes(
    rows: Option<flatbuffers::Vector<'_, flatbuffers::ForwardsUOffset<MirrorRevoke<'_>>>>,
) -> Result<Vec<SeatMirrorRevoke>, String> {
    let Some(rows) = rows else {
        return Ok(Vec::new());
    };
    if rows.len() > MAX_SEAT_MIRROR_REVOKES {
        return Err(format!(
            "seat mirror revoke vector length {} exceeds cap {MAX_SEAT_MIRROR_REVOKES}",
            rows.len()
        ));
    }
    let mut revokes = Vec::with_capacity(rows.len());
    for row in rows.iter() {
        revokes.push(SeatMirrorRevoke {
            owner: RequestId::from_raw(row.owner())
                .ok_or_else(|| "seat mirror revoke has no positive owner".to_string())?,
            seq: row.seq(),
        });
    }
    validate_seat_mirror_revokes(&revokes)?;
    Ok(revokes)
}

fn validate_seat_batch_row_caps(
    starts: Option<flatbuffers::Vector<'_, flatbuffers::ForwardsUOffset<NativeRequest<'_>>>>,
    decisions: Option<flatbuffers::Vector<'_, flatbuffers::ForwardsUOffset<SeatDecide<'_>>>>,
    cancels: Option<flatbuffers::Vector<'_, flatbuffers::ForwardsUOffset<SeatCancel<'_>>>>,
    reserved_reqs: usize,
    gameplay_reqs: usize,
) -> Result<(), String> {
    let start_count = starts.map_or(0, |rows| rows.len());
    let decision_count = decisions.map_or(0, |rows| rows.len());
    let cancel_count = cancels.map_or(0, |rows| rows.len());
    for (name, len, cap) in [
        ("starts", start_count, MAX_SEAT_STARTS),
        ("decisions", decision_count, MAX_SEAT_DECISIONS),
        ("cancels", cancel_count, MAX_SEAT_CANCELS),
    ] {
        if len > cap {
            return Err(format!("seat {name} vector length {len} exceeds cap {cap}"));
        }
    }
    let reserved_rows = start_count + decision_count + cancel_count + reserved_reqs;
    if reserved_rows > MAX_SEAT_RESERVED_ROWS {
        return Err(format!(
            "seat reserved row count {reserved_rows} exceeds cap {MAX_SEAT_RESERVED_ROWS}"
        ));
    }
    if reserved_rows + gameplay_reqs > CONTRACT_MAX_INTERACT_REQS {
        return Err(format!(
            "seat batch row count {} exceeds cap {CONTRACT_MAX_INTERACT_REQS}",
            reserved_rows + gameplay_reqs
        ));
    }
    Ok(())
}

fn decode_seat_decision_row(row: SeatDecide<'_>) -> Result<SeatDecisionInput, String> {
    let of = RequestId::from_raw(row.of())
        .ok_or_else(|| "seat decision has no positive target id".to_string())?;
    let sequence = DecisionSequence::from_raw(row.decision_seq())
        .ok_or_else(|| "seat decision has zero sequence".to_string())?;
    let answer = row
        .answer()
        .ok_or_else(|| "seat decision has no answer vector".to_string())?;
    if answer.len() > MAX_SEAT_BINARY_BYTES {
        return Err(format!(
            "seat decision answer length {} exceeds cap {MAX_SEAT_BINARY_BYTES}",
            answer.len()
        ));
    }
    Ok(SeatDecisionInput {
        of,
        sequence,
        answer: answer.iter().collect(),
    })
}

fn decode_seat_decisions(
    decisions: Option<flatbuffers::Vector<'_, flatbuffers::ForwardsUOffset<SeatDecide<'_>>>>,
) -> Result<Vec<SeatDecisionInput>, String> {
    Ok(decisions
        .map(|rows| rows.iter().map(decode_seat_decision_row).collect())
        .transpose()?
        .unwrap_or_default())
}

fn decode_seat_cancel_row(row: SeatCancel<'_>) -> Result<SeatCancelDecoded, String> {
    Ok(SeatCancelDecoded {
        of: RequestId::from_raw(row.of())
            .ok_or_else(|| "seat cancellation has no positive target id".to_string())?,
        reason: decode_seat_cancel_reason(row.reason())?,
    })
}

fn decode_seat_cancels(
    cancels: Option<flatbuffers::Vector<'_, flatbuffers::ForwardsUOffset<SeatCancel<'_>>>>,
) -> Result<Vec<SeatCancelDecoded>, String> {
    Ok(cancels
        .map(|rows| rows.iter().map(decode_seat_cancel_row).collect())
        .transpose()?
        .unwrap_or_default())
}

/// Decode a root seat batch after bounded verification and strict lineage checks.
pub fn decode_seat_interact_batch(buf: &[u8]) -> Result<DecodedSeatBatch, String> {
    let batch = InteractBatch::from_bytes(buf)?;
    let starts = batch.starts();
    let decisions = batch.decisions();
    let cancels = batch.cancels();
    let (reserved_reqs, gameplay_reqs) = validate_seat_wire_reqs(batch.reqs())?;
    validate_seat_batch_row_caps(starts, decisions, cancels, reserved_reqs, gameplay_reqs)?;
    let starts = starts
        .map(|rows| rows.iter().map(decode_native_request).collect())
        .transpose()?
        .unwrap_or_default();
    let decisions = decode_seat_decisions(decisions)?;
    let cancels = decode_seat_cancels(cancels)?;
    let mirror_revokes = decode_seat_mirror_revokes(batch.mirror_revokes())?;
    let reqs = decode_interact_rows(batch.reqs(), true)?;
    Ok(DecodedSeatBatch {
        consumed_terminal_seq: batch.consumed_terminal_seq(),
        starts,
        decisions,
        cancels,
        mirror_revokes,
        reqs,
    })
}
