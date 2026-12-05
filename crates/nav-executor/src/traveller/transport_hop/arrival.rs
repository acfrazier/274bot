use super::*;

const WEB_CUT_FAILURE_MESSAGE: &str = "You fail to cut through it.";

/// A cut failure authorizes exactly one retry; the watermark advances on
/// the next successful send so the same chat line cannot arm another.
pub(crate) fn observed_web_cut_failure(snapshot: &GameSnapshot, after: i32) -> bool {
    snapshot
        .chat_lines()
        .iter()
        .any(|line| line.sequence > after && line.text == WEB_CUT_FAILURE_MESSAGE)
}

/// Re-evaluate both packed web actions against the snapshot at the moment
/// the interaction is sent. The route may have been planned with a different
/// loadout while its approach walk was in progress.
pub(crate) fn current_web_action<'a>(
    snapshot: &GameSnapshot,
    edge: &TransportEdge,
    edges: Option<GraphView<'a>>,
    quest_evidence: Option<&nav_planner::quest_gates::QuestEvidence>,
) -> Result<TransportEdge, WebCutFailure> {
    let edges = edges.ok_or(WebCutFailure::PackedTransportEdgesUnavailable)?;
    let mut state = nav_planner::world_state::WorldState::from_snapshot(snapshot);
    state.quest_evidence = quest_evidence.cloned();
    nav_planner::executor_adapter::select_web_action(edges.iter(), edge, |candidate| {
        state.allows(candidate)
    })
    .map(|edge| edge.to_owned())
    .ok_or(WebCutFailure::NoQualifyingSlashTool)
}

pub(crate) fn web_action_failure(
    at: WorldTile,
    leg: usize,
    edge: &TransportEdge,
    reason: WebCutFailure,
) -> TravelOutcome {
    TravelOutcome::Blocked {
        at,
        leg,
        why: BlockedWhy::SlashableWebCannotBeCut {
            loc_id: edge.loc_id,
            reason,
        },
    }
}

/// Build the positional/evidence predicate that proves a transport hop arrived.
pub(crate) fn build_arrived_arm(
    snapshot: &GameSnapshot,
    hop: &TransportHop,
    edge: Box<TransportEdge>,
    close_enough: i32,
    options: &TravelOptions<'_>,
) -> Evidence<'static> {
    crossing_pass_arm(snapshot, hop, &edge, options)
        .or_else(|| takeoff_arm(&edge))
        .or_else(|| door_dir_arm(&edge, close_enough))
        .or_else(|| door_dir_none_arm(&edge, close_enough))
        .or_else(|| essence_entry_arm(&edge))
        .or_else(|| essence_exit_arm(&edge))
        .or_else(|| teleport_arm(&edge))
        .or_else(|| glider_arm(&edge))
        .or_else(|| player_delta_arm(hop, &edge, close_enough))
        .or_else(|| vertical_arm(hop, &edge, close_enough))
        .or_else(|| far_landing_arm(&edge))
        .or_else(|| cellar_arm(&edge, close_enough))
        .unwrap_or_else(|| arrived(edge.to, close_enough))
}

fn crossing_pass_arm(
    snapshot: &GameSnapshot,
    hop: &TransportHop,
    edge: &TransportEdge,
    options: &TravelOptions<'_>,
) -> Option<Evidence<'static>> {
    let pass = crossing_pass(edge, options)?;
    let landing = pass.landing;
    let message = pass.message.clone();
    let pass_message_seen = snapshot
        .chat_lines()
        .iter()
        .any(|line| line.sequence > hop.chat_seq && line.text.contains(message.as_ref()));
    Some(Box::new(
        move |now: &ReadContext<'_>, _before: &ReadContext<'_>| {
            pass_message_seen && now.world_tile() == Some(landing)
        },
    ))
}

fn takeoff_arm(edge: &TransportEdge) -> Option<Evidence<'static>> {
    if edge.takeoff.is_some() {
        Some(arrived(edge.to, 0))
    } else {
        None
    }
}

fn door_dir_arm(edge: &TransportEdge, close_enough: i32) -> Option<Evidence<'static>> {
    if edge.kind != TransportKind::Door || edge.dir.is_none() {
        return None;
    }
    let edge = edge.clone();
    Some(Box::new(
        move |now: &ReadContext<'_>, _before: &ReadContext<'_>| {
            door_dir_arrived(&edge, now, close_enough)
        },
    ))
}

fn door_dir_arrived(edge: &TransportEdge, now: &ReadContext<'_>, close_enough: i32) -> bool {
    let Some(here) = now.world_tile() else {
        return false;
    };
    here.level == edge.to.level
        && door_crossed(edge, here)
        && (here.x - edge.to.x).abs().max((here.z - edge.to.z).abs()) <= close_enough
}

fn door_dir_none_arm(edge: &TransportEdge, close_enough: i32) -> Option<Evidence<'static>> {
    if edge.kind != TransportKind::Door || edge.dir.is_some() {
        return None;
    }
    let edge = edge.clone();
    Some(Box::new(
        move |now: &ReadContext<'_>, _before: &ReadContext<'_>| {
            door_dir_none_tile_arrived(&edge, now, close_enough)
        },
    ))
}

fn door_dir_none_tile_arrived(
    edge: &TransportEdge,
    now: &ReadContext<'_>,
    close_enough: i32,
) -> bool {
    now.world_tile()
        .is_some_and(|here| door_dir_none_arrived(edge, here, close_enough))
}

fn essence_entry_arm(edge: &TransportEdge) -> Option<Evidence<'static>> {
    if !is_essence_entry_edge(edge) {
        return None;
    }
    Some(Box::new(
        |now: &ReadContext<'_>, _before: &ReadContext<'_>| {
            now.world_tile().is_some_and(in_essence_mine)
        },
    ))
}

fn essence_exit_arm(edge: &TransportEdge) -> Option<Evidence<'static>> {
    if edge.kind != TransportKind::EssenceExit {
        return None;
    }
    let to = edge.to;
    Some(Box::new(
        move |now: &ReadContext<'_>, _before: &ReadContext<'_>| essence_exit_arrived(to, now),
    ))
}

fn essence_exit_arrived(to: WorldTile, now: &ReadContext<'_>) -> bool {
    now.world_tile().is_some_and(|t| {
        t.level == to.level
            && (t.x - to.x).abs().max((t.z - to.z).abs()) <= ESSENCE_MINE_EXIT_ARRIVE_RADIUS
    })
}

fn teleport_arm(edge: &TransportEdge) -> Option<Evidence<'static>> {
    if edge.kind != TransportKind::Teleport {
        return None;
    }
    Some(arrived(edge.to, TELEPORT_ARRIVE_RADIUS))
}

fn glider_arm(edge: &TransportEdge) -> Option<Evidence<'static>> {
    if edge.kind != TransportKind::Glider {
        return None;
    }
    Some(arrived(edge.to, GLIDER_ARRIVE_RADIUS))
}

fn player_delta_landing(
    hop: &TransportHop,
    edge: &TransportEdge,
) -> Option<(WorldTile, WorldTile)> {
    let sent = hop.sent_tile?;
    let to = edge.landing_from(sent)?;
    Some((sent, to))
}

fn player_delta_arm(
    hop: &TransportHop,
    edge: &TransportEdge,
    close_enough: i32,
) -> Option<Evidence<'static>> {
    edge.player_delta?;
    let landing = player_delta_landing(hop, edge);
    Some(Box::new(
        move |now: &ReadContext<'_>, _before: &ReadContext<'_>| {
            player_delta_arrived(landing, now, close_enough)
        },
    ))
}

fn player_delta_arrived(
    landing: Option<(WorldTile, WorldTile)>,
    now: &ReadContext<'_>,
    close_enough: i32,
) -> bool {
    let Some((sent, to)) = landing else {
        return false;
    };
    now.world_tile().is_some_and(|here| {
        here != sent
            && here.level == to.level
            && (here.x - to.x).abs().max((here.z - to.z).abs()) <= close_enough
    })
}

fn vertical_arm(
    hop: &TransportHop,
    edge: &TransportEdge,
    close_enough: i32,
) -> Option<Evidence<'static>> {
    let vertical = matches!(edge.kind, TransportKind::Ladder | TransportKind::Stairs)
        && edge.at.level != edge.to.level
        && edge.at.x == edge.to.x
        && edge.at.z == edge.to.z;
    if !vertical {
        return None;
    }
    let (origin, width, length) = hop.arrival_footprint.unwrap_or((edge.at, 1, 1));
    let radius = VERTICAL_ARRIVE_RADIUS.max(close_enough);
    let dest_level = edge.to.level;
    Some(Box::new(
        move |now: &ReadContext<'_>, _before: &ReadContext<'_>| {
            vertical_arrived((origin, width, length), radius, dest_level, now)
        },
    ))
}

fn vertical_arrived(
    footprint: (WorldTile, i32, i32),
    radius: i32,
    dest_level: i32,
    now: &ReadContext<'_>,
) -> bool {
    let (origin, width, length) = footprint;
    now.world_tile().is_some_and(|here| {
        here.level == dest_level
            && (origin.x - radius..=origin.x + width - 1 + radius).contains(&here.x)
            && (origin.z - radius..=origin.z + length - 1 + radius).contains(&here.z)
    })
}

fn far_landing_arm(edge: &TransportEdge) -> Option<Evidence<'static>> {
    let radius = edge.far_landing_arrival_radius()?;
    Some(arrived(edge.to, radius))
}

fn cellar_arm(edge: &TransportEdge, close_enough: i32) -> Option<Evidence<'static>> {
    if (edge.to.z - edge.at.z).abs() != CELLAR_SHIFT || edge.to.level != edge.at.level {
        return None;
    }
    Some(arrived(edge.to, CELLAR_ARRIVE_RADIUS.max(close_enough)))
}

/// The door's own tile: the edge's `at` — in the new edge model `at` IS
/// the loc tile (the interact target), so no midpoint derivation. The
/// door-troll read compares the loc's live id at this tile against the
/// edge's closed id.
pub(crate) fn door_tile(edge: &TransportEdge) -> WorldTile {
    edge.at
}

/// Whether `here` is on the arrival side of the wall. A reverse straight
/// crossing lands on `at` itself, so its boundary is inclusive. Other
/// crossings retain the strict half-plane test; proximity alone must
/// never count a near-side approach as a completed hop.
pub(crate) fn door_crossed(edge: &TransportEdge, here: WorldTile) -> bool {
    let on_loc_side = edge.to == edge.at;
    match edge.dir {
        Some(DoorDir::N) => here.z > edge.at.z || (on_loc_side && here.z == edge.at.z),
        Some(DoorDir::S) => here.z < edge.at.z || (on_loc_side && here.z == edge.at.z),
        Some(DoorDir::E) => here.x > edge.at.x || (on_loc_side && here.x == edge.at.x),
        Some(DoorDir::W) => here.x < edge.at.x || (on_loc_side && here.x == edge.at.x),
        None => true,
    }
}

/// Whether an Open left the player on the door's own tile `at` with `to`
/// one cardinal step away on the crossing side: the post-Open step that
/// finishes the crossing. `open_and_close_door2` doors (Tenzing's 3745)
/// teleport the entering player onto `at` and swap in an inviswall for
/// three ticks, so the loc never reads open; ordinary doors reach the same
/// state when the player opens from `at`.
pub(crate) fn door_step_pending(edge: &TransportEdge, here: WorldTile) -> bool {
    here == edge.at
        && edge.to.level == here.level
        && here.x.abs_diff(edge.to.x) + here.z.abs_diff(edge.to.z) == 1
        && edge.dir.is_some()
        && door_crossed(edge, edge.to)
}

/// Door hops without a cardinal `dir` normally settle with
/// `arrived(to, close_enough)`. When the origin stand sits inside that
/// radius (`Cheb(at, to) <= close_enough` on the same level), the
/// tolerance is geometrically invalid: standing on `at` — including after
/// a script `~forcemove` and before `p_teleport` — looks like arrival.
/// Those short hops require the exact landing. Far dir=None doors
/// (Zanaris, levers, Shantay south) keep the runner's radius. Cardinal
/// `dir=Some` doors stay on [`door_crossed`].
pub(crate) fn door_dir_none_arrived(
    edge: &TransportEdge,
    here: WorldTile,
    close_enough: i32,
) -> bool {
    if here.level != edge.to.level {
        return false;
    }
    let to_gap = (here.x - edge.to.x).abs().max((here.z - edge.to.z).abs());
    let hop_span = if edge.at.level == edge.to.level {
        (edge.at.x - edge.to.x)
            .abs()
            .max((edge.at.z - edge.to.z).abs())
    } else {
        i32::MAX
    };
    if hop_span <= close_enough {
        here == edge.to
    } else {
        to_gap <= close_enough
    }
}

pub(crate) fn conditioned_landing(
    edge: &TransportEdge,
    here: WorldTile,
    close_enough: i32,
) -> bool {
    if edge.takeoff.is_some() {
        return here == edge.to;
    }
    if edge.kind == TransportKind::Door && edge.dir.is_some() {
        return here.level == edge.to.level
            && door_crossed(edge, here)
            && cheb(here, edge.to) <= close_enough;
    }
    if edge.kind == TransportKind::Door {
        return door_dir_none_arrived(edge, here, close_enough);
    }
    here.level == edge.to.level && cheb(here, edge.to) <= close_enough
}

/// The terminal outcome of a transport hop whose budget is spent: the player
/// never left the send tile (`Dropped`) or has not finished the crossing
/// (`Expired`). It carries the real send count and the last refusal.
pub(crate) fn hop_stalled(here: WorldTile, hop: &TransportHop) -> TravelOutcome {
    TravelOutcome::Stalled {
        at: here,
        aiming: hop.to,
        why: if hop.sent_tile == Some(here) {
            HopFailure::Dropped
        } else {
            HopFailure::Expired
        },
        tries: hop.tries.max(1),
        last_refusal: hop.occupied.last_refusal(),
    }
}

fn occupied_message_observed(
    snapshot: &GameSnapshot,
    message: &OccupiedMessage,
    after: i32,
) -> bool {
    if message.boxed {
        snapshot
            .chat_modal_texts()
            .iter()
            .any(|text| text == message.text)
    } else {
        snapshot
            .chat_lines()
            .iter()
            .any(|line| line.sequence > after && line.text == message.text)
    }
}

/// The index in [`OCCUPIED_MESSAGES`] of the refusal text newer than
/// `after` (chat line) or shown now (mesbox page).
pub(crate) fn observed_occupied_refusal(snapshot: &GameSnapshot, after: i32) -> Option<usize> {
    OCCUPIED_MESSAGES
        .iter()
        .position(|message| occupied_message_observed(snapshot, message, after))
}
