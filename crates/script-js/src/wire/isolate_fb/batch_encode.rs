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
        | InteractReq::CombatStop { .. } => {
            Err("native gather/combat families are Luau-only".into())
        }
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
        (NativeKind::BankPlan | NativeKind::BankNearest, _) => {
            return Err("bank native starts must use typed bank arguments".into())
        }
        (NativeKind::CastNpc, SeatStartArgsRef::CastNpc(_)) => {}
        (NativeKind::CastNpc, _) => {
            return Err("CastNpc start must use typed cast arguments".into())
        }
        (NativeKind::Shop, SeatStartArgsRef::Shop(_)) => {}
        (NativeKind::Gather | NativeKind::Combat, _) => {
            return Err("native gather/combat starts are Luau-only".into())
        }
        (NativeKind::QuestProgress, _) => {
            return Err("native start arguments do not match the family kind".into())
        }
        (_, SeatStartArgsRef::Empty) => {}
        _ => return Err("unsupported typed arguments for native start kind".into()),
    }
    Ok(())
}

fn validate_seat_batch(input: &SeatInteractBatchInput<'_>) -> Result<(), String> {
    for (name, len, cap) in [
        ("starts", input.starts.len(), MAX_SEAT_STARTS),
        ("decisions", input.decisions.len(), MAX_SEAT_DECISIONS),
        ("cancels", input.cancels.len(), MAX_SEAT_CANCELS),
    ] {
        if len > cap {
            return Err(format!("seat {name} vector length {len} exceeds cap {cap}"));
        }
    }
    let mut reserved_rows = input.starts.len() + input.decisions.len() + input.cancels.len();
    let mut gameplay_rows = 0usize;
    let mut walk_releases = [0u64; MAX_WALK_RELEASES];
    let mut walk_release_count = 0;
    let mut run_policy_rows = 0;
    for start in input.starts {
        validate_seat_start(start)?;
    }
    for decision in input.decisions {
        if decision.answer.len() > MAX_SEAT_BINARY_BYTES {
            return Err(format!(
                "seat decision answer length {} exceeds cap {MAX_SEAT_BINARY_BYTES}",
                decision.answer.len()
            ));
        }
    }
    for row in input.reqs {
        if row.lineage.is_some() && row.lineage == row.mirror_owner {
            return Err("interact mirror owner collides with captured seat lineage".into());
        }
        match seat_interact_class(row.request)? {
            SeatInteractClass::WalkRelease => {
                let script::interact::InteractReq::AbortWalk { request_id } = row.request else {
                    unreachable!("walk release class comes only from AbortWalk")
                };
                if *request_id == 0 {
                    return Err("AbortWalk release has no positive handle".into());
                }
                if walk_releases[..walk_release_count].contains(request_id) {
                    return Err(format!("duplicate AbortWalk release handle {request_id}"));
                }
                if walk_release_count == MAX_WALK_RELEASES {
                    return Err(format!(
                        "AbortWalk release count exceeds cap {MAX_WALK_RELEASES}"
                    ));
                }
                walk_releases[walk_release_count] = *request_id;
                walk_release_count += 1;
                reserved_rows += 1;
            }
            SeatInteractClass::RunPolicy => {
                run_policy_rows += 1;
                if run_policy_rows > 1 {
                    return Err(format!(
                        "run-policy row count exceeds cap {}",
                        api::script_contract::MAX_RUN_POLICY
                    ));
                }
                reserved_rows += 1;
            }
            SeatInteractClass::Gameplay => {
                gameplay_rows += 1;
                if gameplay_rows > MAX_SEAT_GAMEPLAY_ROWS {
                    return Err(format!(
                        "seat gameplay row count {} exceeds cap {MAX_SEAT_GAMEPLAY_ROWS}",
                        gameplay_rows
                    ));
                }
            }
        }
    }
    if reserved_rows > MAX_SEAT_RESERVED_ROWS {
        return Err(format!(
            "seat reserved row count {reserved_rows} exceeds cap {MAX_SEAT_RESERVED_ROWS}"
        ));
    }
    validate_seat_mirror_revokes(input.mirror_revokes)?;
    if reserved_rows + gameplay_rows > CONTRACT_MAX_INTERACT_REQS {
        return Err(format!(
            "seat batch row count {} exceeds cap {CONTRACT_MAX_INTERACT_REQS}",
            reserved_rows + gameplay_rows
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

pub(super) fn seat_kind_wire(kind: NativeKind) -> Result<SeatKind, String> {
    Ok(match kind {
        NativeKind::Gather | NativeKind::Combat => {
            return Err("native gather/combat starts are Luau-only".into())
        }
        NativeKind::Hunt => SeatKind::Hunt,
        NativeKind::Quester => SeatKind::Quester,
        NativeKind::DeathRecovery => SeatKind::DeathRecovery,
        NativeKind::QuestProgress => SeatKind::QuestProgress,
        NativeKind::Walk => SeatKind::Walk,
        NativeKind::BankPlan => SeatKind::BankPlan,
        NativeKind::BankNearest => SeatKind::BankNearest,
        NativeKind::PeriodicBank => SeatKind::PeriodicBank,
        NativeKind::Dialogue => SeatKind::Dialogue,
        NativeKind::MakeX => SeatKind::MakeX,
        NativeKind::Shop => SeatKind::Shop,
        NativeKind::Trade => SeatKind::Trade,
        NativeKind::PartnerTrade => SeatKind::PartnerTrade,
        NativeKind::Teleport => SeatKind::Teleport,
        NativeKind::Reach => SeatKind::Reach,
        NativeKind::Prayer => SeatKind::Prayer,
        NativeKind::Autocast => SeatKind::Autocast,
        NativeKind::Special => SeatKind::Special,
        NativeKind::Modals => SeatKind::Modals,
        NativeKind::Fire => SeatKind::Fire,
        NativeKind::Clue => SeatKind::Clue,
        NativeKind::Duel => SeatKind::Duel,
        NativeKind::CakeStall => SeatKind::CakeStall,
        NativeKind::CastNpc => SeatKind::CastNpc,
    })
}

pub(super) fn native_kind_from_wire(kind: SeatKind) -> Result<NativeKind, String> {
    match kind {
        SeatKind::Gather | SeatKind::Combat => {
            Err("native gather/combat starts are Luau-only".into())
        }
        SeatKind::Hunt => Ok(NativeKind::Hunt),
        SeatKind::Quester => Ok(NativeKind::Quester),
        SeatKind::DeathRecovery => Ok(NativeKind::DeathRecovery),
        SeatKind::QuestProgress => Ok(NativeKind::QuestProgress),
        SeatKind::Walk => Ok(NativeKind::Walk),
        SeatKind::BankPlan => Ok(NativeKind::BankPlan),
        SeatKind::BankNearest => Ok(NativeKind::BankNearest),
        SeatKind::PeriodicBank => Ok(NativeKind::PeriodicBank),
        SeatKind::Dialogue => Ok(NativeKind::Dialogue),
        SeatKind::MakeX => Ok(NativeKind::MakeX),
        SeatKind::Shop => Ok(NativeKind::Shop),
        SeatKind::Trade => Ok(NativeKind::Trade),
        SeatKind::PartnerTrade => Ok(NativeKind::PartnerTrade),
        SeatKind::Teleport => Ok(NativeKind::Teleport),
        SeatKind::Reach => Ok(NativeKind::Reach),
        SeatKind::Prayer => Ok(NativeKind::Prayer),
        SeatKind::Autocast => Ok(NativeKind::Autocast),
        SeatKind::Special => Ok(NativeKind::Special),
        SeatKind::Modals => Ok(NativeKind::Modals),
        SeatKind::Fire => Ok(NativeKind::Fire),
        SeatKind::Clue => Ok(NativeKind::Clue),
        SeatKind::Duel => Ok(NativeKind::Duel),
        SeatKind::CakeStall => Ok(NativeKind::CakeStall),
        SeatKind::CastNpc => Ok(NativeKind::CastNpc),
        SeatKind::None => Err("native start has no family kind".into()),
        _ => Err(format!("native start has unknown family kind {kind:?}")),
    }
}

fn bank_operation_wire(operation: script::bank::request::BankSeatOperation) -> BankSeatOperation {
    use script::bank::request::BankSeatOperation as Operation;
    match operation {
        Operation::None => BankSeatOperation::None,
        Operation::OpenBooth => BankSeatOperation::OpenBooth,
        Operation::OpenNearest => BankSeatOperation::OpenNearest,
        Operation::OpenNearestWorld => BankSeatOperation::OpenNearestWorld,
        Operation::OpenObject => BankSeatOperation::OpenObject,
        Operation::OpenNpc => BankSeatOperation::OpenNpc,
        Operation::OpenAccess => BankSeatOperation::OpenAccess,
        Operation::Open => BankSeatOperation::Open,
        Operation::Select => BankSeatOperation::Select,
        Operation::DepositLabel => BankSeatOperation::DepositLabel,
        Operation::WithdrawLabel => BankSeatOperation::WithdrawLabel,
        Operation::WithdrawDelta => BankSeatOperation::WithdrawDelta,
        Operation::WithdrawLoad => BankSeatOperation::WithdrawLoad,
        Operation::DepositAll => BankSeatOperation::DepositAll,
        Operation::DepositKeep => BankSeatOperation::DepositKeep,
        Operation::DepositMatch => BankSeatOperation::DepositMatch,
        Operation::SetNoteMode => BankSeatOperation::SetNoteMode,
        Operation::Close => BankSeatOperation::Close,
        Operation::WaitReady => BankSeatOperation::WaitReady,
        Operation::WaitSnapshotAfter => BankSeatOperation::WaitSnapshotAfter,
        Operation::BankNearest => BankSeatOperation::BankNearest,
        Operation::PurgePack => BankSeatOperation::PurgePack,
        Operation::WithdrawCoins => BankSeatOperation::WithdrawCoins,
        Operation::Pace => BankSeatOperation::Pace,
        Operation::BackpackReady => BankSeatOperation::BackpackReady,
        Operation::Sort => BankSeatOperation::Sort,
    }
}

fn bank_tile_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    tile: api::snapshot::WorldTile,
) -> WIPOffset<Tile<'b>> {
    tile_off(
        b,
        TileInput {
            x: tile.x,
            z: tile.z,
            level: tile.level,
        },
    )
}

fn bank_string_vector_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    values: &[String],
) -> WIPOffset<flatbuffers::Vector<'b, flatbuffers::ForwardsUOffset<&'b str>>> {
    let mut offsets: [WIPOffset<&str>; MAX_START_CHARGE / 16] =
        [WIPOffset::new(0); MAX_START_CHARGE / 16];
    for (index, value) in values.iter().enumerate() {
        offsets[index] = b.create_string(value);
    }
    b.create_vector(&offsets[..values.len()])
}

fn bank_object_access_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    access: &script::bank::request::BankSeatObjectAccess,
) -> WIPOffset<BankSeatObjectAccess<'b>> {
    let name = b.create_string(access.name());
    let op = b.create_string(access.op());
    let open_first_name = access.open_first_name().map(|name| b.create_string(name));
    let open_first_op = access.open_first_op().map(|op| b.create_string(op));
    let mut table = BankSeatObjectAccessBuilder::new(b);
    table.add_name(name);
    table.add_op(op);
    if let Some(name) = open_first_name {
        table.add_open_first_name(name);
    }
    if let Some(op) = open_first_op {
        table.add_open_first_op(op);
    }
    table.finish()
}

fn bank_npc_access_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    access: &script::bank::request::BankSeatNpcAccess,
) -> WIPOffset<BankSeatNpcAccess<'b>> {
    let name = b.create_string(access.name());
    let op = b.create_string(access.op());
    let choose = access.choose().map(|choice| b.create_string(choice));
    let mut table = BankSeatNpcAccessBuilder::new(b);
    table.add_name(name);
    table.add_op(op);
    if let Some(choose) = choose {
        table.add_choose(choose);
    }
    table.finish()
}

fn bank_destination_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    destination: &script::bank::request::BankSeatDestination,
) -> WIPOffset<BankSeatDestination<'b>> {
    let tile = bank_tile_off(b, destination.tile());
    let object_access = destination
        .object_access()
        .map(|access| bank_object_access_off(b, access));
    let npc_access = destination
        .npc_access()
        .map(|access| bank_npc_access_off(b, access));
    let mut table = BankSeatDestinationBuilder::new(b);
    table.add_tile(tile);
    if let Some(access) = object_access {
        table.add_object_access(access);
    }
    if let Some(access) = npc_access {
        table.add_npc_access(access);
    }
    table.finish()
}

fn bank_args_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    bank: &script::bank::request::BankSeatArgs,
) -> WIPOffset<BankSeatArgs<'b>> {
    let operation = bank.operation();
    let (item_id, item_name) =
        if operation == script::bank::request::BankSeatOperation::WithdrawLoad {
            match bank.withdraw_load_selector() {
                Some(script::bank::request::WithdrawLoadSelector::Id(id)) => (Some(*id), None),
                Some(script::bank::request::WithdrawLoadSelector::Name(name)) => {
                    (None, Some(name.as_str()))
                }
                None => (None, None),
            }
        } else {
            (bank.item_id(), bank.item_name())
        };
    let item_name = item_name.map(|name| b.create_string(name));
    let menu_op = bank.menu_op().map(|op| b.create_string(op));
    let stand = bank.stand().map(|tile| bank_tile_off(b, tile));
    let destination = bank
        .destination()
        .map(|destination| bank_destination_off(b, destination));
    let object_access = bank
        .object_access()
        .map(|access| bank_object_access_off(b, access));
    let npc_access = bank
        .npc_access()
        .map(|access| bank_npc_access_off(b, access));
    let fallback_access = bank
        .fallback_access()
        .map(|access| bank_object_access_off(b, access));
    let return_to = bank.return_to().map(|tile| bank_tile_off(b, tile));
    let keep_names = if bank.keep_names().is_empty() {
        None
    } else {
        Some(bank_string_vector_off(b, bank.keep_names()))
    };
    let obstacles = if bank.obstacles().is_empty() {
        None
    } else {
        Some(bank_string_vector_off(b, bank.obstacles()))
    };
    let expected_pack = bank.expected_pack().map(|rows| {
        let mut packed = [BankPackRow::new(0, 0, 0); script::bank::request::MAX_EXPECTED_PACK_ROWS];
        for (out, row) in packed.iter_mut().zip(rows) {
            *out = BankPackRow::new(row.slot, row.id, row.count);
        }
        b.create_vector(&packed[..rows.len().min(packed.len())])
    });
    let category_overrides = if bank.category_overrides().is_empty() {
        None
    } else {
        let mut packed =
            [BankCategoryOverride::new(0, 0); script::bank::request::MAX_SORT_OVERRIDES];
        for (out, row) in packed.iter_mut().zip(bank.category_overrides()) {
            *out = BankCategoryOverride::new(row.id, row.category);
        }
        let len = bank.category_overrides().len().min(packed.len());
        Some(b.create_vector(&packed[..len]))
    };
    let mut table = BankSeatArgsBuilder::new(b);
    table.add_operation(bank_operation_wire(operation));
    if let Some(item_id) = item_id {
        table.add_item_id(item_id);
    }
    if let Some(item_name) = item_name {
        table.add_item_name(item_name);
    }
    if let Some(menu_op) = menu_op {
        table.add_menu_op(menu_op);
    }
    if let Some(quantity) = bank.quantity() {
        table.add_quantity(quantity);
    }
    if let Some(lands_as_id) = bank.lands_as_id() {
        table.add_lands_as_id(lands_as_id);
    }
    if let Some(stand) = stand {
        table.add_stand(stand);
    }
    if let Some(destination) = destination {
        table.add_destination(destination);
    }
    if let Some(access) = object_access {
        table.add_object_access(access);
    }
    if let Some(access) = npc_access {
        table.add_npc_access(access);
    }
    if let Some(access) = fallback_access {
        table.add_fallback_access(access);
    }
    if let Some(return_to) = return_to {
        table.add_return_to(return_to);
    }
    if let Some(names) = keep_names {
        table.add_keep_names(names);
    }
    if let Some(timeout_ms) = bank.timeout_ms() {
        table.add_timeout_ms(timeout_ms);
    }
    if let Some(baseline_generation) = bank.baseline_generation() {
        table.add_baseline_generation(baseline_generation);
    }
    if let Some(prefer_nearby) = bank.prefer_nearby() {
        table.add_prefer_nearby(prefer_nearby);
    }
    if let Some(nearby_radius) = bank.nearby_radius() {
        table.add_nearby_radius(nearby_radius);
    }
    if let Some(obstacles) = obstacles {
        table.add_obstacles(obstacles);
    }
    if let Some(allow_wilderness) = bank.allow_wilderness() {
        table.add_allow_wilderness(allow_wilderness);
    }
    if let Some(use_mage_bank) = bank.use_mage_bank() {
        table.add_use_mage_bank(use_mage_bank);
    }
    if let Some(use_zanaris_bank) = bank.use_zanaris_bank() {
        table.add_use_zanaris_bank(use_zanaris_bank);
    }
    table.add_note_mode(bank.note_mode());
    table.add_deposit_all(bank.deposit_all());
    table.add_common_junk(bank.common_junk());
    table.add_hooks_present(bank.hooks_present());
    if let Some(rows) = expected_pack {
        table.add_expected_pack(rows);
    }
    if let Some(rows) = category_overrides {
        table.add_category_overrides(rows);
    }
    table.finish()
}

fn native_request_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    start: &SeatStartRef<'_>,
) -> Result<WIPOffset<NativeRequest<'b>>, String> {
    let progress = if let SeatStartArgsRef::QuestProgress { name, .. } = &start.args {
        Some(b.create_string(name))
    } else {
        None
    };
    let progress_journal_only = match &start.args {
        SeatStartArgsRef::QuestProgress { journal_only, .. } => *journal_only,
        _ => false,
    };
    let bank = if let SeatStartArgsRef::Bank(bank) = &start.args {
        Some(bank_args_off(b, bank))
    } else {
        None
    };
    let cast_npc = if let SeatStartArgsRef::CastNpc(request) = &start.args {
        let mut table = CastNpcArgsBuilder::new(b);
        table.add_component_id(request.component_id);
        table.add_index(request.index);
        Some(table.finish())
    } else {
        None
    };
    let shop = if let SeatStartArgsRef::Shop(request) = &start.args {
        let mut table = ShopBuyByIdArgsBuilder::new(b);
        table.add_item_id(request.item_id);
        table.add_quantity(request.quantity);
        Some(table.finish())
    } else {
        None
    };
    let mut args = SeatArgsBuilder::new(b);
    if let Some(progress) = progress {
        args.add_progress_name(progress);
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
    let args = args.finish();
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
    let mut starts = [WIPOffset::new(0); MAX_SEAT_STARTS];
    for (index, start) in input.starts.iter().enumerate() {
        starts[index] = native_request_off(b, start)?;
    }
    let starts = b.create_vector(&starts[..input.starts.len()]);
    let mut decisions = [WIPOffset::new(0); MAX_SEAT_DECISIONS];
    for (index, decision) in input.decisions.iter().enumerate() {
        decisions[index] = seat_decide_off(b, decision);
    }
    let decisions = b.create_vector(&decisions[..input.decisions.len()]);
    let mut cancels = [WIPOffset::new(0); MAX_SEAT_CANCELS];
    for (index, cancel) in input.cancels.iter().enumerate() {
        cancels[index] = seat_cancel_off(b, *cancel);
    }
    let cancels = b.create_vector(&cancels[..input.cancels.len()]);
    let mut mirror_revokes = [WIPOffset::new(0); MAX_SEAT_MIRROR_REVOKES];
    for (index, revoke) in input.mirror_revokes.iter().enumerate() {
        mirror_revokes[index] = seat_mirror_revoke_off(b, *revoke);
    }
    let mirror_revokes = b.create_vector(&mirror_revokes[..input.mirror_revokes.len()]);
    let mut reqs = [WIPOffset::new(0); CONTRACT_MAX_INTERACT_REQS];
    let mut req_count = 0usize;
    for row in input.reqs {
        if seat_interact_class(row.request)? != SeatInteractClass::Gameplay {
            reqs[req_count] = interact_off(
                b,
                row.request,
                Some(row.lineage.map_or(0, RequestId::get)),
                row.mirror_owner.map(RequestId::get),
            );
            req_count += 1;
        }
    }
    for row in input.reqs {
        if seat_interact_class(row.request)? == SeatInteractClass::Gameplay {
            reqs[req_count] = interact_off(
                b,
                row.request,
                Some(row.lineage.map_or(0, RequestId::get)),
                row.mirror_owner.map(RequestId::get),
            );
            req_count += 1;
        }
    }
    let reqs = b.create_vector(&reqs[..req_count]);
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
