//! Plan-building and dispatch mechanics for server-ordered content requests.

use super::super::{ContractKey, ServerOrderedCatalog, ServerOrderedInputSnapshot};
use super::types::{
    CloseModalReason, CountResumeContract, ExactLocOrNpcRef, ExactLocReference, ExactNpcReference,
    ExpectedModalRoot, InventoryItemReference, KnifeArmShape, NpcOperationAdmission, RowDispatch,
    ServerOrderedDispatch, ServerOrderedDispatchContext, ServerOrderedError, ServerOrderedRequest,
    BANK_COUNT_PHASE, MAX_ADVANCED_BYTES, MAX_ROWS,
};
use super::{DispatchPlan, MoveArgs, PlannedRow};
use crate::{
    interact::{Driver, MoveStep, MoveTarget},
    prot::{PacketCategory, PacketMetadata, Send},
    snapshot::{GameSnapshot, ItemContainer, ItemView, NpcView, SceneView, WorldTile},
};
use client::io::ClientRevision;

/// Shared catalog/snapshot/driver/context inputs for the plan builders.
#[derive(Clone, Copy)]
pub(crate) struct PlanEnv<'a, 'x> {
    pub(crate) catalog: &'a ServerOrderedCatalog,
    pub(crate) revision: ClientRevision,
    pub(crate) snapshot: &'a GameSnapshot,
    pub(crate) driver: &'a dyn Driver,
    pub(crate) context: &'a ServerOrderedDispatchContext<'x>,
}

pub(crate) fn build_content_plan(
    env: PlanEnv<'_, '_>,
    request: &ServerOrderedRequest,
    npc_admission: NpcOperationAdmission,
) -> Result<DispatchPlan, (u8, ServerOrderedError)> {
    if npc_admission == NpcOperationAdmission::BuiltinGathererFishing
        && !matches!(request, ServerOrderedRequest::KnifeArm { .. })
    {
        return Err((0, ServerOrderedError::InvalidShape));
    }
    let mut plan = DispatchPlan::new(request.row_count());
    match request {
        ServerOrderedRequest::KnifeArm { .. } => {
            plan_knife_arm(env, request, npc_admission, &mut plan)?;
        }
        ServerOrderedRequest::CountResume { .. } => {
            plan_count_resume(env, request, &mut plan)?;
        }
        ServerOrderedRequest::CloseModal { .. } => {
            plan_close_modal(env, request, &mut plan)?;
        }
    }
    Ok(plan)
}

fn plan_knife_arm(
    env: PlanEnv<'_, '_>,
    request: &ServerOrderedRequest,
    npc_admission: NpcOperationAdmission,
    plan: &mut DispatchPlan,
) -> Result<(), (u8, ServerOrderedError)> {
    let ServerOrderedRequest::KnifeArm { knife, logs, shape } = request else {
        return Err((0, ServerOrderedError::InvalidShape));
    };
    let entry = env
        .catalog
        .entry(ContractKey::KnifeArm)
        .map_err(|error| (0, error.into()))?;
    if !env.snapshot.attached() || !env.snapshot.ingame() {
        return Err((0, ServerOrderedError::StaleOwner));
    }
    if tutorial_modal_open(env.snapshot) {
        return Err((0, ServerOrderedError::StaleModal));
    }
    let knife_view = resolve_inventory_item(env.snapshot, *knife).map_err(|error| (0, error))?;
    let logs_view = resolve_inventory_item(env.snapshot, *logs).map_err(|error| (0, error))?;
    if !knife_roles_match(env.catalog, knife_view, logs_view) {
        return Err((0, ServerOrderedError::StaleTarget));
    }
    let (use_packet, make_packet) = arm_packets(env, logs_view, knife_view)?;
    plan.set(0, PlannedRow::Packet(use_packet));
    plan.set(1, PlannedRow::Packet(make_packet));
    if let KnifeArmShape::Continuing { click } = shape {
        if entry.max_packet_cost() < 4 {
            return Err((2, ServerOrderedError::ContractUnavailable));
        }
        plan.set(2, arm_click(env, *click, npc_admission)?);
    }
    Ok(())
}

fn tutorial_modal_open(snapshot: &GameSnapshot) -> bool {
    let modals = snapshot.modals();
    [modals.main, modals.side, modals.chat, modals.tutorial]
        .into_iter()
        .any(|root| root == 8880)
}

fn knife_roles_match(
    catalog: &ServerOrderedCatalog,
    knife_view: &ItemView,
    logs_view: &ItemView,
) -> bool {
    let item_roles = catalog.knife();
    knife_view.def.id == item_roles.knife().id()
        && item_roles
            .logs()
            .iter()
            .any(|identity| identity.id() == logs_view.def.id)
        && knife_view.count > 0
        && logs_view.count > 0
        && knife_view.slot != logs_view.slot
}

fn arm_packets(
    env: PlanEnv<'_, '_>,
    logs_view: &ItemView,
    knife_view: &ItemView,
) -> Result<(Send, Send), (u8, ServerOrderedError)> {
    let make = env
        .catalog
        .component("skill_multi3:make1_a")
        .map_err(|error| (1, error.into()))?;
    let use_packet = Send::opheldu(
        logs_view.def.id,
        logs_view.slot,
        logs_view.component_id,
        knife_view.def.id,
        knife_view.slot,
        knife_view.component_id,
    )
    .map_err(|error| (0, error.into()))?;
    let make_packet = Send::if_button(make.id()).map_err(|error| (1, error.into()))?;
    use_packet
        .validate_for_revision(env.revision)
        .map_err(|error| (0, error.into()))?;
    make_packet
        .validate_for_revision(env.revision)
        .map_err(|error| (1, error.into()))?;
    Ok((use_packet, make_packet))
}

fn arm_click(
    env: PlanEnv<'_, '_>,
    click: ExactLocOrNpcRef,
    npc_admission: NpcOperationAdmission,
) -> Result<PlannedRow, (u8, ServerOrderedError)> {
    let (movement, packet) =
        build_click(env.catalog, env.snapshot, env.driver, click, npc_admission)
            .map_err(|error| (2, error))?;
    packet
        .validate_for_revision(env.revision)
        .map_err(|error| (2, error.into()))?;
    Ok(PlannedRow::KnifeClick { movement, packet })
}

fn plan_count_resume(
    env: PlanEnv<'_, '_>,
    request: &ServerOrderedRequest,
    plan: &mut DispatchPlan,
) -> Result<(), (u8, ServerOrderedError)> {
    let ServerOrderedRequest::CountResume {
        contract,
        predecessor_request_id,
        run_generation,
        bank_session_generation,
        value,
    } = request
    else {
        return Err((0, ServerOrderedError::InvalidShape));
    };
    let key = contract.key();
    env.catalog.entry(key).map_err(|error| (0, error.into()))?;
    if *value <= 0 || env.snapshot.bank_session_generation() != *bank_session_generation {
        return Err((0, ServerOrderedError::StaleTarget));
    }
    if !env.snapshot.bank_loaded() {
        return Err((0, ServerOrderedError::StaleTarget));
    }
    check_bank_mode(env, contract).map_err(|error| (0, error))?;
    let tick = u32::try_from(env.context.dispatch_tick)
        .map_err(|_| (0, ServerOrderedError::ExpiredExpectation))?;
    env.context
        .input
        .require_expectation(
            *run_generation,
            key,
            BANK_COUNT_PHASE,
            *predecessor_request_id,
            tick,
        )
        .map_err(|error| (0, error.into()))?;
    let packet = Send::count_dialog(*value);
    packet
        .validate_for_revision(env.revision)
        .map_err(|error| (0, error.into()))?;
    plan.set(0, PlannedRow::Packet(packet));
    Ok(())
}

fn check_bank_mode(
    env: PlanEnv<'_, '_>,
    contract: &CountResumeContract,
) -> Result<(), ServerOrderedError> {
    let CountResumeContract::BankWithdrawX { expected_mode } = contract else {
        return Ok(());
    };
    let mode_varp = env.catalog.bank().mode_varp().id();
    let observed_mode = env
        .snapshot
        .varps()
        .iter()
        .find(|varp| varp.index == mode_varp)
        .map(|varp| varp.value);
    if env.catalog.bank().observed_mode(observed_mode) != Some(*expected_mode) {
        return Err(ServerOrderedError::InvalidatedExpectation);
    }
    Ok(())
}

fn plan_close_modal(
    env: PlanEnv<'_, '_>,
    request: &ServerOrderedRequest,
    plan: &mut DispatchPlan,
) -> Result<(), (u8, ServerOrderedError)> {
    let ServerOrderedRequest::CloseModal {
        expected_root,
        reason,
    } = request
    else {
        return Err((0, ServerOrderedError::InvalidShape));
    };
    if *expected_root != ExpectedModalRoot::Bank || *reason != CloseModalReason::TerminalBankExit {
        return Err((0, ServerOrderedError::InvalidShape));
    }
    env.catalog
        .entry(ContractKey::BankCloseTerminal)
        .map_err(|error| (0, error.into()))?;
    let bank_root = env
        .catalog
        .component("bank_main:inv")
        .map_err(|error| (0, error.into()))?
        .root_id();
    let side_root = env
        .catalog
        .component("bank_side:inv")
        .map_err(|error| (0, error.into()))?
        .root_id();
    let modals = env.snapshot.modals();
    if [modals.main, modals.side, modals.chat, modals.tutorial]
        .into_iter()
        .any(|root| root != -1 && root != bank_root && root != side_root)
    {
        return Err((0, ServerOrderedError::ConflictingPrompt));
    }
    let packet = Send::close_modal();
    packet
        .validate_for_revision(env.revision)
        .map_err(|error| (0, error.into()))?;
    plan.set(0, PlannedRow::Packet(packet));
    Ok(())
}

fn resolve_inventory_item(
    snapshot: &GameSnapshot,
    reference: InventoryItemReference,
) -> Result<&ItemView, ServerOrderedError> {
    if snapshot.inventory_packet_generation() != Some(reference.inventory_generation) {
        return Err(ServerOrderedError::StaleTarget);
    }
    snapshot
        .inventory()
        .iter()
        .find(|item| {
            item.container == ItemContainer::Inventory
                && item.def.id == reference.item_id
                && item.slot == reference.slot
                && item.component_id == reference.component_id
        })
        .ok_or(ServerOrderedError::StaleTarget)
}

/// Click target geometry shared by the Loc and Npc arms.
struct ClickGeom {
    width: i32,
    length: i32,
    angle: i32,
    shape: i32,
    force_approach: i32,
}

fn npc_type_id(npc: &NpcView) -> Option<i32> {
    npc.r#type.and_then(|id| i32::try_from(id).ok())
}

fn loc_target(
    snapshot: &GameSnapshot,
    reference: ExactLocReference,
) -> Result<(WorldTile, ClickGeom, Send), ServerOrderedError> {
    if reference.scene_generation != snapshot.scene_generation()
        || reference.loc_static_generation != snapshot.loc_static_generation()
    {
        return Err(ServerOrderedError::StaleTarget);
    }
    let loc = snapshot
        .locs()
        .iter()
        .find(|loc| {
            loc.id == reference.id
                && loc.typecode == reference.typecode
                && loc.tile == reference.tile
                && loc.active
                && loc
                    .actions
                    .get(usize::from(reference.operation - 1))
                    .is_some_and(Option::is_some)
        })
        .ok_or(ServerOrderedError::StaleTarget)?;
    let packet = loc_packet(reference.operation, loc.tile.x, loc.tile.z, loc.id)?;
    Ok((
        loc.tile,
        ClickGeom {
            width: loc.width,
            length: loc.length,
            angle: loc.angle,
            shape: loc.shape,
            force_approach: loc.force_approach,
        },
        packet,
    ))
}

fn npc_target(
    snapshot: &GameSnapshot,
    catalog: &ServerOrderedCatalog,
    reference: ExactNpcReference,
    npc_admission: NpcOperationAdmission,
) -> Result<(WorldTile, ClickGeom, Send), ServerOrderedError> {
    if snapshot.gens().npc_info != reference.npc_info_generation {
        return Err(ServerOrderedError::StaleTarget);
    }
    let npc = snapshot
        .npcs()
        .iter()
        .find(|npc| {
            npc.index == reference.index
                && npc_type_id(npc) == Some(reference.type_id)
                && npc.network == reference.tile
                && npc
                    .actions
                    .get(usize::from(reference.operation - 1))
                    .is_some_and(Option::is_some)
        })
        .ok_or(ServerOrderedError::StaleTarget)?;
    let admitted = match npc_admission {
        NpcOperationAdmission::CompleteTransformClosure => catalog
            .npc_operation(reference.type_id, reference.operation)
            .is_some(),
        NpcOperationAdmission::BuiltinGathererFishing => catalog
            .builtin_gatherer_fishing_operation(reference.type_id, reference.operation)
            .is_some(),
    };
    if !admitted {
        return Err(ServerOrderedError::ContractUnavailable);
    }
    let index = i32::try_from(npc.index).map_err(|_| ServerOrderedError::StaleTarget)?;
    Ok((
        npc.network,
        ClickGeom {
            width: npc.size,
            length: npc.size,
            angle: 0,
            shape: 0,
            force_approach: 0,
        },
        npc_packet(reference.operation, index)?,
    ))
}

fn in_scene(scene: &SceneView, x: i32, z: i32) -> bool {
    (0..scene.width).contains(&x) && (0..scene.height).contains(&z)
}

fn build_click(
    catalog: &ServerOrderedCatalog,
    snapshot: &GameSnapshot,
    driver: &dyn Driver,
    click: ExactLocOrNpcRef,
    npc_admission: NpcOperationAdmission,
) -> Result<(MoveArgs, Send), ServerOrderedError> {
    let (tile, geom, packet) = match click {
        ExactLocOrNpcRef::Loc(reference) => loc_target(snapshot, reference)?,
        ExactLocOrNpcRef::Npc(reference) => {
            npc_target(snapshot, catalog, reference, npc_admission)?
        }
    };
    let scene = snapshot.scene();
    if !scene.available || tile.level != scene.level {
        return Err(ServerOrderedError::StaleTarget);
    }
    let (target_x, target_z) = scene_coords(driver, tile);
    let (src_x, src_z) = driver
        .local_route()
        .ok_or(ServerOrderedError::StaleTarget)?;
    if !in_scene(scene, target_x, target_z) || !in_scene(scene, src_x, src_z) {
        return Err(ServerOrderedError::StaleTarget);
    }
    Ok((
        MoveArgs {
            src_x,
            src_z,
            target_x,
            target_z,
            width: geom.width,
            length: geom.length,
            angle: geom.angle,
            shape: geom.shape,
            force_approach: geom.force_approach,
        },
        packet,
    ))
}

fn scene_coords(driver: &dyn Driver, tile: WorldTile) -> (i32, i32) {
    let (base_x, base_z) = driver.build_base();
    (tile.x - base_x, tile.z - base_z)
}

pub(crate) fn loc_packet(
    operation: u8,
    x: i32,
    z: i32,
    loc_id: i32,
) -> Result<Send, ServerOrderedError> {
    let packet = match operation {
        1 => Send::oploc1(x, z, loc_id),
        2 => Send::oploc2(x, z, loc_id),
        3 => Send::oploc3(x, z, loc_id),
        4 => Send::oploc4(x, z, loc_id),
        5 => Send::oploc5(x, z, loc_id),
        _ => return Err(ServerOrderedError::InvalidShape),
    };
    packet.map_err(Into::into)
}

pub(crate) fn npc_packet(operation: u8, index: i32) -> Result<Send, ServerOrderedError> {
    let packet = match operation {
        1 => Send::opnpc1(index),
        2 => Send::opnpc2(index),
        3 => Send::opnpc3(index),
        4 => Send::opnpc4(index),
        5 => Send::opnpc5(index),
        _ => return Err(ServerOrderedError::InvalidShape),
    };
    packet.map_err(Into::into)
}

struct EmitFailure {
    reason: ServerOrderedError,
    wire_events: u8,
}

pub(crate) fn dispatch_plan(
    plan: DispatchPlan,
    revision: ClientRevision,
    driver: &mut dyn Driver,
    mut context: ServerOrderedDispatchContext<'_>,
) -> ServerOrderedDispatch {
    let mut receipt = ServerOrderedDispatch {
        request_id: context.request_id,
        dispatch_tick: context.dispatch_tick,
        rows: [RowDispatch::NotAttempted; MAX_ROWS],
        row_count: plan.row_count,
        dispatched_prefix: 0,
        wire_events: 0,
        terminal: None,
    };
    for index in 0..usize::from(plan.row_count) {
        let Some(row) = plan.rows[index].as_ref() else {
            receipt.rows[index] = RowDispatch::Refused {
                reason: ServerOrderedError::InvalidShape,
            };
            receipt.terminal = Some(ServerOrderedError::InvalidShape);
            mark_dependencies_skipped(&mut receipt, index + 1);
            break;
        };
        let result = match row {
            PlannedRow::Packet(packet) => emit_packet(driver, packet, revision, &mut context),
            PlannedRow::KnifeClick { movement, packet } => {
                emit_knife_click(driver, *movement, packet, revision, &mut context)
            }
        };
        let (wire_events, result) = match result {
            Ok(wire_events) => (wire_events, Ok(())),
            Err(failure) => (failure.wire_events, Err(failure.reason)),
        };
        receipt.wire_events = receipt.wire_events.saturating_add(wire_events);
        match result {
            Ok(()) => {
                receipt.rows[index] = RowDispatch::HostQueued { wire_events };
                receipt.dispatched_prefix = receipt.dispatched_prefix.saturating_add(1);
            }
            Err(reason) => {
                receipt.rows[index] = RowDispatch::Refused { reason };
                receipt.terminal = Some(reason);
                mark_dependencies_skipped(&mut receipt, index + 1);
                break;
            }
        }
    }
    receipt
}

pub(crate) fn dispatch_advanced_rows(
    operations: &[Send],
    revision: ClientRevision,
    driver: &mut dyn Driver,
    mut context: ServerOrderedDispatchContext<'_>,
) -> ServerOrderedDispatch {
    let mut receipt = ServerOrderedDispatch {
        request_id: context.request_id,
        dispatch_tick: context.dispatch_tick,
        rows: [RowDispatch::NotAttempted; MAX_ROWS],
        row_count: operations.len() as u8,
        dispatched_prefix: 0,
        wire_events: 0,
        terminal: None,
    };
    for (index, packet) in operations.iter().enumerate() {
        match emit_packet(driver, packet, revision, &mut context) {
            Ok(wire_events) => {
                receipt.rows[index] = RowDispatch::HostQueued { wire_events };
                receipt.wire_events = receipt.wire_events.saturating_add(wire_events);
                receipt.dispatched_prefix = receipt.dispatched_prefix.saturating_add(1);
            }
            Err(failure) => {
                receipt.rows[index] = RowDispatch::Refused {
                    reason: failure.reason,
                };
                receipt.wire_events = receipt.wire_events.saturating_add(failure.wire_events);
                receipt.terminal = Some(failure.reason);
                mark_dependencies_skipped(&mut receipt, index + 1);
                break;
            }
        }
    }
    receipt
}

fn emit_packet(
    driver: &mut dyn Driver,
    packet: &Send,
    revision: ClientRevision,
    context: &mut ServerOrderedDispatchContext<'_>,
) -> Result<u8, EmitFailure> {
    let metadata = packet
        .validate_for_revision(revision)
        .map_err(|error| EmitFailure {
            reason: error.into(),
            wire_events: 0,
        })?;
    driver.finish_pending_packet();
    (context.authority)().map_err(|reason| EmitFailure {
        reason,
        wire_events: 0,
    })?;
    let before = driver.packet_commit_count().ok_or(EmitFailure {
        reason: ServerOrderedError::TransportUnavailable,
        wire_events: 0,
    })?;
    let result = driver.send_packet(packet);
    let after = driver.packet_commit_count().ok_or(EmitFailure {
        reason: ServerOrderedError::TransportUnavailable,
        wire_events: 0,
    })?;
    let committed = after.checked_sub(before).ok_or(EmitFailure {
        reason: ServerOrderedError::TransportUnavailable,
        wire_events: 0,
    })?;
    if committed > 1 {
        return Err(EmitFailure {
            reason: ServerOrderedError::TransportUnavailable,
            wire_events: committed.min(u64::from(u8::MAX)) as u8,
        });
    }
    if committed == 1 && metadata.category == PacketCategory::UserEvent {
        driver.note_input_activity();
    }
    match result {
        Ok(()) if committed == 1 => Ok(1),
        Ok(()) => Err(EmitFailure {
            reason: ServerOrderedError::TransportUnavailable,
            wire_events: 0,
        }),
        Err(error) => Err(EmitFailure {
            reason: error.into(),
            wire_events: committed as u8,
        }),
    }
}

fn emit_knife_click(
    driver: &mut dyn Driver,
    movement: MoveArgs,
    packet: &Send,
    revision: ClientRevision,
    context: &mut ServerOrderedDispatchContext<'_>,
) -> Result<u8, EmitFailure> {
    driver.finish_pending_packet();
    (context.authority)().map_err(|reason| EmitFailure {
        reason,
        wire_events: 0,
    })?;
    let before = driver.packet_commit_count().ok_or(EmitFailure {
        reason: ServerOrderedError::TransportUnavailable,
        wire_events: 0,
    })?;
    let routed = driver.try_move(
        MoveStep {
            src_x: movement.src_x,
            src_z: movement.src_z,
            dx: movement.target_x,
            dz: movement.target_z,
            try_nearest: false,
        },
        MoveTarget {
            loc_width: movement.width,
            loc_length: movement.length,
            loc_angle: movement.angle,
            loc_shape: movement.shape,
            forceapproach: movement.force_approach,
            r#type: 2,
        },
    );
    let after = driver.packet_commit_count().ok_or(EmitFailure {
        reason: ServerOrderedError::TransportUnavailable,
        wire_events: 0,
    })?;
    let committed = after.checked_sub(before).ok_or(EmitFailure {
        reason: ServerOrderedError::TransportUnavailable,
        wire_events: 0,
    })?;
    if committed > 1 {
        return Err(EmitFailure {
            reason: ServerOrderedError::TransportUnavailable,
            wire_events: committed.min(u64::from(u8::MAX)) as u8,
        });
    }
    if committed == 1 {
        driver.note_input_activity();
    }
    if !routed {
        return Err(EmitFailure {
            reason: ServerOrderedError::StaleTarget,
            wire_events: committed as u8,
        });
    }
    match emit_packet(driver, packet, revision, context) {
        Ok(operation_events) => Ok((committed as u8).saturating_add(operation_events)),
        Err(mut failure) => {
            failure.wire_events = (committed as u8).saturating_add(failure.wire_events);
            Err(failure)
        }
    }
}

fn mark_dependencies_skipped(receipt: &mut ServerOrderedDispatch, first: usize) {
    for row in receipt
        .rows
        .iter_mut()
        .take(usize::from(receipt.row_count))
        .skip(first)
    {
        *row = RowDispatch::SkippedDependency;
    }
}

/// Require one raw `PLAYER_INFO` generation in the snapshot, context and input
/// observer. Session-relative snapshot time and native completion time are not
/// dispatch authority; the separate live-owner callback enforces that fence.
pub(crate) fn validate_dispatch_context(
    snapshot: &GameSnapshot,
    driver: &dyn Driver,
    input: ServerOrderedInputSnapshot,
    dispatch_tick: u64,
) -> Result<(), ServerOrderedError> {
    if snapshot.gens().player_info != dispatch_tick || u32::try_from(dispatch_tick).is_err() {
        return Err(ServerOrderedError::StaleOwner);
    }
    if input.observed_tick() != u32::try_from(dispatch_tick).ok() {
        return Err(ServerOrderedError::StaleOwner);
    }
    if driver.packet_commit_count().is_none() {
        return Err(ServerOrderedError::ObservationUnavailable);
    }
    Ok(())
}

fn encoded_packet_len(packet: &Send, metadata: PacketMetadata) -> usize {
    let prefix = match metadata.length {
        -1 => 1,
        -2 => 2,
        _ => 0,
    };
    1usize
        .saturating_add(prefix)
        .saturating_add(packet.body().len())
}
pub(crate) fn validate_advanced_rows(
    revision: ClientRevision,
    operations: &[Send],
) -> Result<(), (u8, ServerOrderedError)> {
    if operations.is_empty() || operations.len() > MAX_ROWS {
        return Err((0, ServerOrderedError::InvalidShape));
    }
    let mut encoded_bytes = 0usize;
    for (row, packet) in operations.iter().enumerate() {
        let metadata = packet
            .validate_for_revision(revision)
            .map_err(|error| (row as u8, error.into()))?;
        encoded_bytes = encoded_bytes.saturating_add(encoded_packet_len(packet, metadata));
        if encoded_bytes > MAX_ADVANCED_BYTES {
            return Err((row as u8, ServerOrderedError::RequestTooLarge));
        }
    }
    Ok(())
}
