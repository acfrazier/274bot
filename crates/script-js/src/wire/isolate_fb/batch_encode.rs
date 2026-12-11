//! Interact/seat batch encoders, seat batch validation, bank args and paint caps.

use super::*;

/// Encode the tick's shim interact queue as a root-`InteractBatch`
/// FlatBuffer. Tests and one-shot callers; the live path uses
/// [`IsolateBuf`].
pub fn encode_interact_batch(reqs: &[script::interact::InteractReq]) -> Vec<u8> {
    IsolateBuf::new().encode_interact_batch(reqs)
}
/// Encode a typed seat batch, enforcing its reserved-control and gameplay caps.
pub fn encode_seat_interact_batch(input: &SeatInteractBatchInput<'_>) -> Result<Vec<u8>, String> {
    IsolateBuf::new().encode_seat_interact_batch(input)
}

pub(super) fn encode_interact_batch_into(
    b: &mut FlatBufferBuilder<'_>,
    reqs: &[script::interact::InteractReq],
) {
    let offs = reqs
        .iter()
        .map(|req| interact_off(b, req, None, None))
        .collect::<Vec<_>>();
    let reqs_off = b.create_vector(&offs);
    let mut table = InteractBatchBuilder::new(b);
    table.add_reqs(reqs_off);
    let root = table.finish();
    b.finish(root, None);
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SeatInteractClass {
    WalkRelease,
    RunPolicy,
    Gameplay,
}

pub(super) fn seat_interact_class(
    request: &script::interact::InteractReq,
) -> Result<SeatInteractClass, String> {
    use script::interact::InteractReq;
    match request {
        InteractReq::AbortWalk { .. } => Ok(SeatInteractClass::WalkRelease),
        InteractReq::GatherRun { .. }
        | InteractReq::GatherStop { .. }
        | InteractReq::CombatFight { .. }
        | InteractReq::CombatStop { .. }
        | InteractReq::Team(_) => Err("native gather/combat/team families are Luau-only".into()),
        InteractReq::RunPolicyOverride { .. } => Ok(SeatInteractClass::RunPolicy),
        InteractReq::ProgressRead { .. } | InteractReq::CastNpc { .. } => {
            Err("native family starts must use typed seat starts".into())
        }
        InteractReq::HeldOp { .. } => Err("native held-op is Luau-only".into()),
        _ => Ok(SeatInteractClass::Gameplay),
    }
}

fn validate_seat_start(start: &SeatStartRef<'_>) -> Result<(), String> {
    match (start.kind, &start.args) {
        (NativeKind::QuestProgress, SeatStartArgsRef::QuestProgress { name, .. }) => {
            if name.len() > MAX_START_CHARGE {
                return Err(format!(
                    "progress start name length {} exceeds cap {MAX_START_CHARGE}",
                    name.len()
                ));
            }
        }
        (NativeKind::BankPlan | NativeKind::BankNearest, SeatStartArgsRef::Bank(args)) => {
            args.validate(start.kind)
                .map_err(|error| error.to_string())?;
        }
        (NativeKind::CastNpc, SeatStartArgsRef::CastNpc(_)) => {}
        (NativeKind::Shop, SeatStartArgsRef::Shop(_)) => {}
        (NativeKind::Gather | NativeKind::Combat, _) => {
            return Err("native gather/combat starts are Luau-only".into())
        }
        (kind, args) => validate_seat_start_mismatch(kind, args)?,
    }
    Ok(())
}

fn validate_seat_start_mismatch(
    kind: NativeKind,
    args: &SeatStartArgsRef<'_>,
) -> Result<(), String> {
    match (kind, args) {
        (NativeKind::BankPlan | NativeKind::BankNearest, _) => {
            Err("bank native starts must use typed bank arguments".into())
        }
        (NativeKind::CastNpc, _) => Err("CastNpc start must use typed cast arguments".into()),
        (NativeKind::QuestProgress, _) => {
            Err("native start arguments do not match the family kind".into())
        }
        (_, SeatStartArgsRef::Empty) => Ok(()),
        _ => Err("unsupported typed arguments for native start kind".into()),
    }
}

struct SeatBatchTally {
    reserved_rows: usize,
    gameplay_rows: usize,
    walk_releases: [u64; MAX_WALK_RELEASES],
    walk_release_count: usize,
    run_policy_rows: usize,
}

fn validate_seat_batch(input: &SeatInteractBatchInput<'_>) -> Result<(), String> {
    validate_seat_vector_caps(input)?;
    for start in input.starts {
        validate_seat_start(start)?;
    }
    validate_seat_decision_answers(input)?;
    let mut tally = SeatBatchTally {
        reserved_rows: input.starts.len() + input.decisions.len() + input.cancels.len(),
        gameplay_rows: 0,
        walk_releases: [0u64; MAX_WALK_RELEASES],
        walk_release_count: 0,
        run_policy_rows: 0,
    };
    for row in input.reqs {
        tally_seat_row(row, &mut tally)?;
    }
    validate_seat_tally(&tally)?;
    validate_seat_mirror_revokes(input.mirror_revokes)?;
    Ok(())
}

fn validate_seat_vector_caps(input: &SeatInteractBatchInput<'_>) -> Result<(), String> {
    for (name, len, cap) in [
        ("starts", input.starts.len(), MAX_SEAT_STARTS),
        ("decisions", input.decisions.len(), MAX_SEAT_DECISIONS),
        ("cancels", input.cancels.len(), MAX_SEAT_CANCELS),
    ] {
        if len > cap {
            return Err(format!("seat {name} vector length {len} exceeds cap {cap}"));
        }
    }
    Ok(())
}

fn validate_seat_decision_answers(input: &SeatInteractBatchInput<'_>) -> Result<(), String> {
    for decision in input.decisions {
        if decision.answer.len() > MAX_SEAT_BINARY_BYTES {
            return Err(format!(
                "seat decision answer length {} exceeds cap {MAX_SEAT_BINARY_BYTES}",
                decision.answer.len()
            ));
        }
    }
    Ok(())
}

fn tally_seat_row(row: &SeatInteractRequest<'_>, tally: &mut SeatBatchTally) -> Result<(), String> {
    if row.lineage.is_some() && row.lineage == row.mirror_owner {
        return Err("interact mirror owner collides with captured seat lineage".into());
    }
    match seat_interact_class(row.request)? {
        SeatInteractClass::WalkRelease => tally_walk_release(row.request, tally)?,
        SeatInteractClass::RunPolicy => tally_run_policy(tally)?,
        SeatInteractClass::Gameplay => tally_gameplay(tally)?,
    }
    Ok(())
}

fn tally_walk_release(
    request: &script::interact::InteractReq,
    tally: &mut SeatBatchTally,
) -> Result<(), String> {
    let script::interact::InteractReq::AbortWalk { request_id } = request else {
        unreachable!("walk release class comes only from AbortWalk")
    };
    if *request_id == 0 {
        return Err("AbortWalk release has no positive handle".into());
    }
    if tally.walk_releases[..tally.walk_release_count].contains(request_id) {
        return Err(format!("duplicate AbortWalk release handle {request_id}"));
    }
    if tally.walk_release_count == MAX_WALK_RELEASES {
        return Err(format!(
            "AbortWalk release count exceeds cap {MAX_WALK_RELEASES}"
        ));
    }
    tally.walk_releases[tally.walk_release_count] = *request_id;
    tally.walk_release_count += 1;
    tally.reserved_rows += 1;
    Ok(())
}

fn tally_run_policy(tally: &mut SeatBatchTally) -> Result<(), String> {
    tally.run_policy_rows += 1;
    if tally.run_policy_rows > 1 {
        return Err(format!(
            "run-policy row count exceeds cap {}",
            api::script_contract::MAX_RUN_POLICY
        ));
    }
    tally.reserved_rows += 1;
    Ok(())
}

fn tally_gameplay(tally: &mut SeatBatchTally) -> Result<(), String> {
    tally.gameplay_rows += 1;
    if tally.gameplay_rows > MAX_SEAT_GAMEPLAY_ROWS {
        return Err(format!(
            "seat gameplay row count {} exceeds cap {MAX_SEAT_GAMEPLAY_ROWS}",
            tally.gameplay_rows
        ));
    }
    Ok(())
}

fn validate_seat_tally(tally: &SeatBatchTally) -> Result<(), String> {
    if tally.reserved_rows > MAX_SEAT_RESERVED_ROWS {
        return Err(format!(
            "seat reserved row count {} exceeds cap {MAX_SEAT_RESERVED_ROWS}",
            tally.reserved_rows
        ));
    }
    if tally.reserved_rows + tally.gameplay_rows > CONTRACT_MAX_INTERACT_REQS {
        return Err(format!(
            "seat batch row count {} exceeds cap {CONTRACT_MAX_INTERACT_REQS}",
            tally.reserved_rows + tally.gameplay_rows
        ));
    }
    Ok(())
}
pub(super) fn validate_seat_mirror_revokes(revokes: &[SeatMirrorRevoke]) -> Result<(), String> {
    if revokes.len() > MAX_SEAT_MIRROR_REVOKES {
        return Err(format!(
            "seat mirror revoke vector length {} exceeds cap {MAX_SEAT_MIRROR_REVOKES}",
            revokes.len()
        ));
    }
    let mut owners = [0u64; MAX_SEAT_MIRROR_REVOKES];
    let mut previous_seq = None;
    for (index, revoke) in revokes.iter().enumerate() {
        if revoke.seq == 0 {
            return Err("seat mirror revoke has zero sequence".into());
        }
        if previous_seq.is_some_and(|previous: u64| previous.checked_add(1) != Some(revoke.seq)) {
            return Err("seat mirror revoke sequences are not contiguous".into());
        }
        owners[index] = revoke.owner.get();
        previous_seq = Some(revoke.seq);
    }
    owners[..revokes.len()].sort_unstable();
    if owners[..revokes.len()]
        .windows(2)
        .any(|pair| pair[0] == pair[1])
    {
        return Err("duplicate seat mirror revoke owner".into());
    }
    Ok(())
}

fn native_request_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    start: &SeatStartRef<'_>,
) -> Result<WIPOffset<NativeRequest<'b>>, String> {
    let children = native_request_child_offs(b, &start.args);
    let args = seat_args_off(
        b,
        children.progress_name,
        children.progress_journal_only,
        children.bank,
        children.cast_npc,
        children.shop,
    );
    let run = start.stamp.run();
    let mut table = NativeRequestBuilder::new(b);
    table.add_id(start.stamp.id().get());
    table.add_parent(start.stamp.parent().map_or(0, RequestId::get));
    table.add_run(run.run);
    table.add_session(run.session);
    table.add_kind(seat_kind_wire(start.kind)?);
    table.add_args(args);
    Ok(table.finish())
}

struct NativeRequestChildOffs<'b> {
    progress_name: Option<WIPOffset<&'b str>>,
    progress_journal_only: bool,
    bank: Option<WIPOffset<BankSeatArgs<'b>>>,
    cast_npc: Option<WIPOffset<CastNpcArgs<'b>>>,
    shop: Option<WIPOffset<ShopBuyByIdArgs<'b>>>,
}

fn native_request_child_offs<'b>(
    b: &mut FlatBufferBuilder<'b>,
    args: &SeatStartArgsRef<'_>,
) -> NativeRequestChildOffs<'b> {
    let progress = if let SeatStartArgsRef::QuestProgress { name, .. } = args {
        Some(b.create_string(name))
    } else {
        None
    };
    let progress_journal_only = match args {
        SeatStartArgsRef::QuestProgress { journal_only, .. } => *journal_only,
        _ => false,
    };
    let bank = if let SeatStartArgsRef::Bank(bank) = args {
        Some(bank_args_off(b, bank))
    } else {
        None
    };
    let cast_npc = if let SeatStartArgsRef::CastNpc(request) = args {
        let mut table = CastNpcArgsBuilder::new(b);
        table.add_component_id(request.component_id);
        table.add_index(request.index);
        Some(table.finish())
    } else {
        None
    };
    let shop = if let SeatStartArgsRef::Shop(request) = args {
        let mut table = ShopBuyByIdArgsBuilder::new(b);
        table.add_item_id(request.item_id);
        table.add_quantity(request.quantity);
        Some(table.finish())
    } else {
        None
    };
    NativeRequestChildOffs {
        progress_name: progress,
        progress_journal_only,
        bank,
        cast_npc,
        shop,
    }
}

fn seat_args_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    progress_name: Option<WIPOffset<&'b str>>,
    progress_journal_only: bool,
    bank: Option<WIPOffset<BankSeatArgs<'b>>>,
    cast_npc: Option<WIPOffset<CastNpcArgs<'b>>>,
    shop: Option<WIPOffset<ShopBuyByIdArgs<'b>>>,
) -> WIPOffset<SeatArgs<'b>> {
    let mut args = SeatArgsBuilder::new(b);
    if let Some(progress_name) = progress_name {
        args.add_progress_name(progress_name);
    }
    if let Some(bank) = bank {
        args.add_bank(bank);
    }
    args.add_progress_journal_only(progress_journal_only);
    if let Some(cast_npc) = cast_npc {
        args.add_cast_npc(cast_npc);
    }
    if let Some(shop) = shop {
        args.add_shop(shop);
    }
    args.finish()
}

fn seat_decide_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    decision: &SeatDecisionRef<'_>,
) -> WIPOffset<SeatDecide<'b>> {
    let answer = b.create_vector(decision.answer);
    let mut table = SeatDecideBuilder::new(b);
    table.add_of(decision.of.get());
    table.add_decision_seq(decision.sequence.get());
    table.add_answer(answer);
    table.finish()
}

pub(super) fn seat_cancel_reason_wire(reason: CallbackCancelReason) -> SeatCancelReason {
    match reason {
        CallbackCancelReason::HookThrew => SeatCancelReason::HookThrew,
        CallbackCancelReason::ParentAborted => SeatCancelReason::ParentAborted,
    }
}

fn seat_cancel_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    cancel: SeatCancelInput,
) -> WIPOffset<SeatCancel<'b>> {
    let mut table = SeatCancelBuilder::new(b);
    table.add_of(cancel.of.get());
    table.add_reason(seat_cancel_reason_wire(cancel.reason));
    table.finish()
}

fn seat_mirror_revoke_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    revoke: SeatMirrorRevoke,
) -> WIPOffset<MirrorRevoke<'b>> {
    let mut table = MirrorRevokeBuilder::new(b);
    table.add_owner(revoke.owner.get());
    table.add_seq(revoke.seq);
    table.finish()
}
pub(super) fn encode_seat_interact_batch_into(
    b: &mut FlatBufferBuilder<'_>,
    input: &SeatInteractBatchInput<'_>,
) -> Result<(), String> {
    validate_seat_batch(input)?;
    let starts = seat_start_vector_off(b, input.starts)?;
    let decisions = seat_decision_vector_off(b, input.decisions);
    let cancels = seat_cancel_vector_off(b, input.cancels);
    let mirror_revokes = seat_mirror_revoke_vector_off(b, input.mirror_revokes);
    let reqs = seat_req_vector_off(b, input.reqs)?;
    let mut table = InteractBatchBuilder::new(b);
    table.add_reqs(reqs);
    table.add_consumed_terminal_seq(input.consumed_terminal_seq);
    table.add_starts(starts);
    table.add_decisions(decisions);
    table.add_cancels(cancels);
    table.add_mirror_revokes(mirror_revokes);
    let root = table.finish();
    b.finish(root, None);
    Ok(())
}

fn seat_start_vector_off<'a, 's>(
    b: &mut FlatBufferBuilder<'a>,
    starts: &'s [SeatStartRef<'s>],
) -> Result<
    WIPOffset<flatbuffers::Vector<'a, flatbuffers::ForwardsUOffset<NativeRequest<'a>>>>,
    String,
> {
    let mut buf = [WIPOffset::new(0); MAX_SEAT_STARTS];
    for (index, start) in starts.iter().enumerate() {
        buf[index] = native_request_off(b, start)?;
    }
    Ok(b.create_vector(&buf[..starts.len()]))
}

fn seat_decision_vector_off<'a, 'd>(
    b: &mut FlatBufferBuilder<'a>,
    decisions: &'d [SeatDecisionRef<'d>],
) -> WIPOffset<flatbuffers::Vector<'a, flatbuffers::ForwardsUOffset<SeatDecide<'a>>>> {
    let mut buf = [WIPOffset::new(0); MAX_SEAT_DECISIONS];
    for (index, decision) in decisions.iter().enumerate() {
        buf[index] = seat_decide_off(b, decision);
    }
    b.create_vector(&buf[..decisions.len()])
}

fn seat_cancel_vector_off<'a>(
    b: &mut FlatBufferBuilder<'a>,
    cancels: &[SeatCancelInput],
) -> WIPOffset<flatbuffers::Vector<'a, flatbuffers::ForwardsUOffset<SeatCancel<'a>>>> {
    let mut buf = [WIPOffset::new(0); MAX_SEAT_CANCELS];
    for (index, cancel) in cancels.iter().enumerate() {
        buf[index] = seat_cancel_off(b, *cancel);
    }
    b.create_vector(&buf[..cancels.len()])
}

fn seat_mirror_revoke_vector_off<'a>(
    b: &mut FlatBufferBuilder<'a>,
    revokes: &[SeatMirrorRevoke],
) -> WIPOffset<flatbuffers::Vector<'a, flatbuffers::ForwardsUOffset<MirrorRevoke<'a>>>> {
    let mut buf = [WIPOffset::new(0); MAX_SEAT_MIRROR_REVOKES];
    for (index, revoke) in revokes.iter().enumerate() {
        buf[index] = seat_mirror_revoke_off(b, *revoke);
    }
    b.create_vector(&buf[..revokes.len()])
}

fn seat_req_vector_off<'a, 'q>(
    b: &mut FlatBufferBuilder<'a>,
    reqs: &'q [SeatInteractRequest<'q>],
) -> Result<WIPOffset<flatbuffers::Vector<'a, flatbuffers::ForwardsUOffset<Interact<'a>>>>, String>
{
    let mut buf = [WIPOffset::new(0); CONTRACT_MAX_INTERACT_REQS];
    let mut count = 0usize;
    for row in reqs {
        if seat_interact_class(row.request)? != SeatInteractClass::Gameplay {
            buf[count] = interact_off(
                b,
                row.request,
                Some(row.lineage.map_or(0, RequestId::get)),
                row.mirror_owner.map(RequestId::get),
            );
            count += 1;
        }
    }
    for row in reqs {
        if seat_interact_class(row.request)? == SeatInteractClass::Gameplay {
            buf[count] = interact_off(
                b,
                row.request,
                Some(row.lineage.map_or(0, RequestId::get)),
                row.mirror_owner.map(RequestId::get),
            );
            count += 1;
        }
    }
    Ok(b.create_vector(&buf[..count]))
}

/// The isolate→host paint limits for the structured half of a frame: rows,
/// buttons, tab bands and the names on one chrome band. The frame comes from
/// the JS-writable `__rs2b0t_host.paint`, so the caps apply where the frame is
/// built; a frame over a cap is dropped and logged, never forwarded. Their
/// first failure was the wire decoder's, and this is that check in its new
/// place. The canvas half is capped by the recorder itself.
pub fn cap_paint(paint: &script::paint::ScriptPaint) -> Result<(), String> {
    if paint.lines.len() > MAX_PAINT_LINES {
        return Err(format!(
            "vector length {} exceeds cap {MAX_PAINT_LINES}",
            paint.lines.len()
        ));
    }
    if paint.buttons.len() > MAX_PAINT_BUTTONS {
        return Err(format!(
            "vector length {} exceeds cap {MAX_PAINT_BUTTONS}",
            paint.buttons.len()
        ));
    }
    if paint.tabs.len() > MAX_PAINT_TABS {
        return Err(format!(
            "vector length {} exceeds cap {MAX_PAINT_TABS}",
            paint.tabs.len()
        ));
    }
    for band in paint
        .strip
        .iter()
        .chain(paint.rail.iter())
        .chain(paint.tabs.iter())
    {
        if band.names.len() > MAX_CHROME_NAMES {
            return Err(format!(
                "vector length {} exceeds cap {MAX_CHROME_NAMES}",
                band.names.len()
            ));
        }
    }
    Ok(())
}
