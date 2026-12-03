//! Native request, seat cancel and seat batch decoding.

use super::*;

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
    let progress_name = args.progress_name();
    let progress_journal_only = args.progress_journal_only();
    let bank = args.bank();
    let cast_npc = args.cast_npc();
    let shop = args.shop();
    let decoded_args = match kind {
        NativeKind::Gather | NativeKind::Combat => {
            return Err("native gather/combat starts are Luau-only".into())
        }
        NativeKind::QuestProgress => {
            let name =
                progress_name.ok_or_else(|| "QuestProgress start has no typed name".to_string())?;
            if bank.is_some() || cast_npc.is_some() || shop.is_some() {
                return Err("QuestProgress start carries mismatched typed arguments".into());
            }
            if name.len() > MAX_START_CHARGE {
                return Err(format!(
                    "progress start name length {} exceeds cap {MAX_START_CHARGE}",
                    name.len()
                ));
            }
            SeatStartArgs::QuestProgress {
                name: name.to_string(),
                journal_only: progress_journal_only,
            }
        }
        NativeKind::BankPlan | NativeKind::BankNearest => {
            let bank =
                bank.ok_or_else(|| "bank start has no typed banking arguments".to_string())?;
            if progress_name.is_some()
                || progress_journal_only
                || cast_npc.is_some()
                || shop.is_some()
            {
                return Err("bank start carries mismatched typed arguments".into());
            }
            SeatStartArgs::Bank(decode_bank_args(bank, kind)?)
        }
        NativeKind::CastNpc => {
            let cast_npc =
                cast_npc.ok_or_else(|| "CastNpc start has no typed cast arguments".to_string())?;
            if progress_name.is_some() || progress_journal_only || bank.is_some() || shop.is_some()
            {
                return Err("CastNpc start carries mismatched typed arguments".into());
            }
            SeatStartArgs::CastNpc(script::combat::CastNpcRequest {
                component_id: cast_npc.component_id(),
                index: cast_npc.index(),
            })
        }
        NativeKind::Shop => {
            if let Some(shop) = shop {
                if progress_name.is_some()
                    || progress_journal_only
                    || bank.is_some()
                    || cast_npc.is_some()
                {
                    return Err("Shop start carries mismatched typed arguments".into());
                }
                SeatStartArgs::Shop(script::native_shop::ShopBuyByIdArgs {
                    item_id: shop.item_id(),
                    quantity: shop.quantity(),
                })
            } else {
                if progress_name.is_some()
                    || progress_journal_only
                    || bank.is_some()
                    || cast_npc.is_some()
                {
                    return Err("Shop start carries mismatched typed arguments".into());
                }
                SeatStartArgs::Empty
            }
        }
        _ => {
            if progress_name.is_some()
                || progress_journal_only
                || bank.is_some()
                || cast_npc.is_some()
                || shop.is_some()
            {
                return Err("native start carries unsupported typed arguments".into());
            }
            SeatStartArgs::Empty
        }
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

/// Decode a root seat batch after bounded verification and strict lineage checks.
pub fn decode_seat_interact_batch(buf: &[u8]) -> Result<DecodedSeatBatch, String> {
    let batch = InteractBatch::from_bytes(buf)?;
    let starts = batch.starts();
    let decisions = batch.decisions();
    let cancels = batch.cancels();
    let (reserved_reqs, gameplay_reqs) = validate_seat_wire_reqs(batch.reqs())?;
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
    let starts = starts
        .map(|rows| rows.iter().map(decode_native_request).collect())
        .transpose()?
        .unwrap_or_default();
    let decisions = decisions
        .map(|rows| {
            rows.iter()
                .map(|row| {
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
                })
                .collect()
        })
        .transpose()?
        .unwrap_or_default();
    let cancels = cancels
        .map(|rows| {
            rows.iter()
                .map(|row| {
                    Ok::<SeatCancelDecoded, String>(SeatCancelDecoded {
                        of: RequestId::from_raw(row.of()).ok_or_else(|| {
                            "seat cancellation has no positive target id".to_string()
                        })?,
                        reason: decode_seat_cancel_reason(row.reason())?,
                    })
                })
                .collect()
        })
        .transpose()?
        .unwrap_or_default();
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
