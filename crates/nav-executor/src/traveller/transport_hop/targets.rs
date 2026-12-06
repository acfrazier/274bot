use super::*;

/// The snapshot target for a loc-backed transport edge.
pub(crate) fn find_transport_target<'s>(
    snapshot: &'s GameSnapshot,
    edge: &TransportEdge,
) -> Option<TransportTarget<'s>> {
    find_transport_loc(snapshot, edge).map(TransportTarget::Loc)
}

/// Re-find the current NPC slot by identity and type. Before interaction,
/// recovery may explicitly select a reachable same-type replacement.
pub(crate) fn find_transport_target_instance<'s>(
    snapshot: &'s GameSnapshot,
    edge: &TransportEdge,
    npc_index: Option<usize>,
) -> Option<TransportTarget<'s>> {
    if !npc_backed(edge) {
        return find_transport_target(snapshot, edge);
    }
    let index = npc_index?;
    snapshot
        .npcs()
        .iter()
        .find(|npc| {
            npc.index == index
                && npc.r#type == Some(edge.loc_id as usize)
                && npc.network.level == edge.at.level
        })
        .map(TransportTarget::Npc)
}

/// Knife-on-web: `option` 0 + an `item_req` means `oplocu`, not `oploc1`.
pub(crate) fn uses_held_on_loc(edge: &TransportEdge) -> bool {
    edge.option == 0 && !edge.item_req.is_empty()
}

/// Whether this transport kind resolves its target through an NPC.
pub(crate) fn is_npc_backed_kind(kind: TransportKind) -> bool {
    matches!(
        kind,
        TransportKind::Npc | TransportKind::Boat | TransportKind::Glider
    )
}

/// Dock sailors / cart drivers: `loc_id` is the npc.pack type. Boat was
/// packed as `TransportKind::Boat` with that id; looking it up as a loc
/// (Port Sarim seaman 378) is why live Follow died on the pier.
pub(crate) fn npc_backed(edge: &TransportEdge) -> bool {
    is_npc_backed_kind(edge.kind)
}

/// The edge's closed loc or packed open leaf within chebyshev 3 of
/// `edge.at` (live Catherby open 1531 sits a tile off the derived `at`).
/// With no `open_loc_id`, only the closed `loc_id` belongs to this family;
/// a displaced temporary leaf is never mistaken for an open loc.
pub(crate) fn find_door_loc<'s>(
    snapshot: &'s GameSnapshot,
    edge: &TransportEdge,
) -> Option<&'s LocView> {
    find_transport_loc(snapshot, edge)
}

/// The edge's loc-view identity: the packed NPC type (or -1) and the
/// target's live tile, reported with a [`TravelEvent::TransportAttempt`].
fn attempt_identity(target: &TransportTarget<'_>) -> (i32, WorldTile) {
    match target {
        TransportTarget::Loc(loc) => (loc.id, loc.tile),
        TransportTarget::Npc(npc) => (npc.r#type.map(|id| id as i32).unwrap_or(-1), npc.network),
    }
}

/// The observed loc/npc identity of one transport attempt, reported with
/// [`TravelEvent::TransportAttempt`].
struct ObservedAttempt {
    actual_id: i32,
    tile: WorldTile,
}

/// The door operation's identity: the edge's closed loc id and the option
/// to send, shared by door crossings and leaf closes.
#[derive(Clone, Copy)]
pub(crate) struct DoorOp {
    pub(crate) expected_id: i32,
    pub(crate) option: i32,
}

/// Send the transport hop's interact for the edge's target kind: an
/// `op_loc` for loc edges or an `op_npc` for NPC-backed edges, both with the
/// edge's `option`. `option` 0 on a loc hop uses the first `item_req` obj on
/// the loc (`oplocu` — unequippable knife on a web).
pub(crate) fn interact_transport<'t, 'o>(
    snapshot: &'t GameSnapshot,
    ix: &mut Interactions<'t>,
    target: TransportTarget<'t>,
    edge: &TransportEdge,
    on_event: &mut Option<Box<dyn FnMut(TravelEvent) + 'o>>,
) -> SendResult<'t> {
    let (actual_id, tile) = attempt_identity(&target);
    let result = match target {
        TransportTarget::Loc(loc) if uses_held_on_loc(edge) => {
            held_item_send(snapshot, ix, loc, edge)
        }
        TransportTarget::Loc(loc) if edge.kind == TransportKind::Door => {
            return interact_door(
                snapshot,
                ix,
                loc,
                DoorOp {
                    expected_id: edge.loc_id,
                    option: edge.option,
                },
                on_event,
            );
        }
        TransportTarget::Loc(loc) => {
            ix.interact(OpTarget::Loc(loc), ActionSpec::Operation(edge.option))
        }
        TransportTarget::Npc(npc) => {
            ix.interact(OpTarget::Npc(npc), ActionSpec::Operation(edge.option))
        }
    };
    emit_transport_attempt(
        snapshot,
        edge,
        ObservedAttempt { actual_id, tile },
        &result,
        on_event,
    );
    result
}

/// Send the held item (`item_req[0]`) on `loc`; a missing item refuses
/// with [`SendReason::StaleTarget`].
fn held_item_send<'t>(
    snapshot: &'t GameSnapshot,
    ix: &mut Interactions<'t>,
    loc: &'t LocView,
    edge: &TransportEdge,
) -> SendResult<'t> {
    let id = edge.item_req[0].0;
    match snapshot.inventory().iter().find(|it| it.def.id == id) {
        Some(item) => ix.use_item_on(item, OpTarget::Loc(loc)),
        None => SendResult::Refused {
            tick: snapshot.tick() as u64,
            reason: SendReason::StaleTarget,
        },
    }
}

/// Report one transport interact attempt with its refusal (if any).
fn emit_transport_attempt<'o>(
    snapshot: &GameSnapshot,
    edge: &TransportEdge,
    observed: ObservedAttempt,
    result: &SendResult<'_>,
    on_event: &mut Option<Box<dyn FnMut(TravelEvent) + 'o>>,
) {
    let Some(cb) = on_event.as_mut() else {
        return;
    };
    let refusal = match result {
        SendResult::Sent { .. } => None,
        SendResult::Refused { reason, .. } => Some(*reason),
    };
    cb(TravelEvent::TransportAttempt {
        tick: snapshot.tick(),
        kind: edge.kind,
        expected_id: edge.loc_id,
        actual_id: observed.actual_id,
        target: observed.tile,
        option: edge.option,
        refusal,
    });
}

/// Door crossings and leaf closes share the same live operation and event
/// evidence.
fn interact_door<'t, 'o>(
    snapshot: &'t GameSnapshot,
    ix: &mut Interactions<'t>,
    loc: &'t LocView,
    op: DoorOp,
    on_event: &mut Option<Box<dyn FnMut(TravelEvent) + 'o>>,
) -> SendResult<'t> {
    let result = ix.interact(OpTarget::Loc(loc), ActionSpec::Operation(op.option));
    if let Some(cb) = on_event.as_mut() {
        cb(TravelEvent::TransportAttempt {
            tick: snapshot.tick(),
            kind: TransportKind::Door,
            expected_id: op.expected_id,
            actual_id: loc.id,
            target: loc.tile,
            option: op.option,
            refusal: match &result {
                SendResult::Sent { .. } => None,
                SendResult::Refused { reason, .. } => Some(*reason),
            },
        });
    }
    result
}

/// The two tiles of one blocked departure step: `here` and the adjacent
/// `next` the door leaf blocks.
pub(crate) struct DoorStep {
    pub(crate) here: WorldTile,
    pub(crate) next: WorldTile,
}

/// The live swing-door leaf angle as a tile delta: 0 west, 1 south,
/// 2 east, 3 north; any other angle is not a straight leaf.
fn door_angle_delta(angle: i32) -> Option<(i32, i32)> {
    match angle {
        0 => Some((-1, 0)),
        1 => Some((0, 1)),
        2 => Some((1, 0)),
        3 => Some((0, -1)),
        _ => None,
    }
}

fn action_opens_door(action: &Option<String>) -> bool {
    action
        .as_deref()
        .is_some_and(|action| api::query::door_is_open([action]))
}

fn blocking_door_leaf(loc: &LocView, here: WorldTile, next: WorldTile) -> Option<(&LocView, i32)> {
    if loc.tile != here
        || loc.layer != api::snapshot::LocLayer::Wall
        || loc.shape != 0
        || !loc.block_walk
    {
        return None;
    }
    let (dx, dz) = door_angle_delta(loc.angle)?;
    if (here.x + dx, here.z + dz) != (next.x, next.z) {
        return None;
    }
    let index = loc.actions.iter().position(action_opens_door)?;
    Some((loc, index as i32 + 1))
}

/// The live straight swing leaf on `here` that blocks the step to `next`:
/// a wall-layer loc on the stand tile whose open action faces `next`.
fn find_blocking_door_leaf(
    snapshot: &GameSnapshot,
    here: WorldTile,
    next: WorldTile,
) -> Option<(&LocView, i32)> {
    snapshot
        .locs()
        .iter()
        .find_map(|loc| blocking_door_leaf(loc, here, next))
}

/// Log the leaf-close send outcome with its loc evidence.
fn log_door_leaf_close(step: &DoorStep, loc: &LocView, result: &SendResult<'_>) {
    match result {
        SendResult::Sent { .. } => api::host_log!(
            Category::NavEvent,
            Level::Info,
            "door leaf close at={:?} next={:?} loc_id={} loc_tile={:?} result=sent",
            step.here,
            step.next,
            loc.id,
            loc.tile
        ),
        SendResult::Refused { reason, .. } => api::host_log!(
            Category::NavEvent,
            Level::Info,
            "door leaf close at={:?} next={:?} loc_id={} loc_tile={:?} result=refused reason={:?}",
            step.here,
            step.next,
            loc.id,
            loc.tile,
            reason
        ),
    }
}

/// Close only the live straight swing leaf on this exact blocked departure
/// step. The content swaps it back immediately; the walk hop's budget and
/// one-close latch bound recovery if the step remains blocked.
pub(crate) fn close_blocking_door_step<D: Driver>(
    d: &mut D,
    snapshot: &GameSnapshot,
    step: DoorStep,
    closed_leaf: &mut Option<(i32, WorldTile)>,
    options: &mut TravelOptions<'_>,
) -> Result<(), SendReason> {
    if step.here.level != step.next.level
        || step.here.x.abs_diff(step.next.x) + step.here.z.abs_diff(step.next.z) != 1
        || closed_leaf.is_some()
        || SceneQuery::new(snapshot.scene(), None).can_step(step.here, step.next)
    {
        return Ok(());
    }
    let Some((loc, option)) = find_blocking_door_leaf(snapshot, step.here, step.next) else {
        return Ok(());
    };
    *closed_leaf = Some((loc.id, loc.tile));
    let mut ix = Interactions::new(snapshot, d);
    let result = interact_door(
        snapshot,
        &mut ix,
        loc,
        DoorOp {
            expected_id: loc.id,
            option,
        },
        &mut options.on_event,
    );
    log_door_leaf_close(&step, loc, &result);
    match result {
        SendResult::Sent { .. } => Ok(()),
        SendResult::Refused { reason, .. } => Err(reason),
    }
}

/// Whether the live loc family already reads **open**. Packed closed/open
/// ids are resolved by [`find_door_loc`] within chebyshev 3 of `at` (the
/// Catherby open leaf at (2816,3439) while `at` is (2816,3438)). When
/// that misses, an unpacked swing door with no `open_loc_id` may still
/// read open if a loc **on `edge.at`** offers Close — never a nearby
/// displaced or unrelated Close loc (sealed `dir=None` stand hops such as
/// ranging 2514 sit a tile off the door loc).
pub(crate) fn edge_loc_open(snapshot: &GameSnapshot, edge: &TransportEdge) -> bool {
    if let Some(loc) = find_door_loc(snapshot, edge) {
        return loc.id != edge.loc_id;
    }
    snapshot.locs().iter().any(|loc| {
        loc.tile == edge.at
            && api::query::door_is_open(loc.actions.iter().flatten().map(String::as_str))
    })
}
