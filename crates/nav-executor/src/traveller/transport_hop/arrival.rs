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
    edges
        .web_action(edge, |candidate| state.allows(candidate))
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

/// The positional/evidence predicate that proves a transport hop arrived,
/// copied onto the stack as the fields each branch reads.
pub(crate) enum ArrivedArm {
    CrossingPass {
        seen: bool,
        landing: WorldTile,
    },
    Radius {
        to: WorldTile,
        radius: i32,
    },
    DoorDir {
        at: WorldTile,
        to: WorldTile,
        dir: Option<DoorDir>,
        close_enough: i32,
    },
    DoorDirNone {
        at: WorldTile,
        to: WorldTile,
        close_enough: i32,
    },
    EssenceEntry,
    EssenceExit {
        to: WorldTile,
    },
    PlayerDelta {
        landing: Option<(WorldTile, WorldTile)>,
        close_enough: i32,
    },
    Vertical {
        footprint: (WorldTile, i32, i32),
        radius: i32,
        dest_level: i32,
    },
}

impl ArrivedArm {
    pub(crate) fn eval(&self, now: &ReadContext<'_>) -> bool {
        match *self {
            Self::CrossingPass { seen, landing } => seen && now.world_tile() == Some(landing),
            Self::Radius { to, radius } => now.world_tile().is_some_and(|here| {
                here.level == to.level && (here.x - to.x).abs().max((here.z - to.z).abs()) <= radius
            }),
            Self::DoorDir {
                at,
                to,
                dir,
                close_enough,
            } => now.world_tile().is_some_and(|here| {
                here.level == to.level
                    && door_crossed_tiles(at, to, dir, here)
                    && (here.x - to.x).abs().max((here.z - to.z).abs()) <= close_enough
            }),
            Self::DoorDirNone {
                at,
                to,
                close_enough,
            } => now
                .world_tile()
                .is_some_and(|here| door_dir_none_arrived_tiles(at, to, here, close_enough)),
            Self::EssenceEntry => now.world_tile().is_some_and(in_essence_mine),
            Self::EssenceExit { to } => now.world_tile().is_some_and(|here| {
                here.level == to.level
                    && (here.x - to.x).abs().max((here.z - to.z).abs())
                        <= ESSENCE_MINE_EXIT_ARRIVE_RADIUS
            }),
            Self::PlayerDelta {
                landing,
                close_enough,
            } => {
                let Some((sent, to)) = landing else {
                    return false;
                };
                now.world_tile().is_some_and(|here| {
                    here != sent
                        && here.level == to.level
                        && (here.x - to.x).abs().max((here.z - to.z).abs()) <= close_enough
                })
            }
            Self::Vertical {
                footprint,
                radius,
                dest_level,
            } => {
                let (origin, width, length) = footprint;
                now.world_tile().is_some_and(|here| {
                    here.level == dest_level
                        && (origin.x - radius..=origin.x + width - 1 + radius).contains(&here.x)
                        && (origin.z - radius..=origin.z + length - 1 + radius).contains(&here.z)
                })
            }
        }
    }
}

pub(crate) fn build_arrived_arm(
    snapshot: &GameSnapshot,
    hop: &TransportHop,
    edge: &TransportEdge,
    close_enough: i32,
    options: &TravelOptions<'_>,
) -> ArrivedArm {
    if let Some((seen, landing)) = crossing_pass_fact(snapshot, hop, edge, options) {
        return ArrivedArm::CrossingPass { seen, landing };
    }
    if edge.takeoff.is_some() {
        return ArrivedArm::Radius {
            to: edge.to,
            radius: 0,
        };
    }
    if edge.kind == TransportKind::Door && edge.dir.is_some() {
        return ArrivedArm::DoorDir {
            at: edge.at,
            to: edge.to,
            dir: edge.dir,
            close_enough,
        };
    }
    if edge.kind == TransportKind::Door {
        return ArrivedArm::DoorDirNone {
            at: edge.at,
            to: edge.to,
            close_enough,
        };
    }
    if is_essence_entry_edge(edge) {
        return ArrivedArm::EssenceEntry;
    }
    if edge.kind == TransportKind::EssenceExit {
        return ArrivedArm::EssenceExit { to: edge.to };
    }
    if edge.kind == TransportKind::Teleport {
        return ArrivedArm::Radius {
            to: edge.to,
            radius: TELEPORT_ARRIVE_RADIUS,
        };
    }
    if edge.kind == TransportKind::Glider {
        return ArrivedArm::Radius {
            to: edge.to,
            radius: GLIDER_ARRIVE_RADIUS,
        };
    }
    if edge.player_delta.is_some() {
        return ArrivedArm::PlayerDelta {
            landing: player_delta_landing(hop, edge),
            close_enough,
        };
    }
    if let Some(arm) = vertical_fact(hop, edge, close_enough) {
        return arm;
    }
    if let Some(radius) = edge.far_landing_arrival_radius() {
        return ArrivedArm::Radius {
            to: edge.to,
            radius,
        };
    }
    if (edge.to.z - edge.at.z).abs() == CELLAR_SHIFT && edge.to.level == edge.at.level {
        return ArrivedArm::Radius {
            to: edge.to,
            radius: CELLAR_ARRIVE_RADIUS.max(close_enough),
        };
    }
    ArrivedArm::Radius {
        to: edge.to,
        radius: close_enough,
    }
}

fn crossing_pass_fact(
    snapshot: &GameSnapshot,
    hop: &TransportHop,
    edge: &TransportEdge,
    options: &TravelOptions<'_>,
) -> Option<(bool, WorldTile)> {
    let pass = crossing_pass(edge, options)?;
    let seen = snapshot
        .chat_lines()
        .iter()
        .any(|line| line.sequence > hop.chat_seq && line.text.contains(pass.message.as_ref()));
    Some((seen, pass.landing))
}

fn vertical_fact(
    hop: &TransportHop,
    edge: &TransportEdge,
    close_enough: i32,
) -> Option<ArrivedArm> {
    let vertical = matches!(edge.kind, TransportKind::Ladder | TransportKind::Stairs)
        && edge.at.level != edge.to.level
        && edge.at.x == edge.to.x
        && edge.at.z == edge.to.z;
    if !vertical {
        return None;
    }
    Some(ArrivedArm::Vertical {
        footprint: hop.arrival_footprint.unwrap_or((edge.at, 1, 1)),
        radius: VERTICAL_ARRIVE_RADIUS.max(close_enough),
        dest_level: edge.to.level,
    })
}

fn player_delta_landing(
    hop: &TransportHop,
    edge: &TransportEdge,
) -> Option<(WorldTile, WorldTile)> {
    let sent = hop.sent_tile?;
    let to = edge.landing_from(sent)?;
    Some((sent, to))
}

fn door_crossed_tiles(at: WorldTile, to: WorldTile, dir: Option<DoorDir>, here: WorldTile) -> bool {
    let on_loc_side = to == at;
    match dir {
        Some(DoorDir::N) => here.z > at.z || (on_loc_side && here.z == at.z),
        Some(DoorDir::S) => here.z < at.z || (on_loc_side && here.z == at.z),
        Some(DoorDir::E) => here.x > at.x || (on_loc_side && here.x == at.x),
        Some(DoorDir::W) => here.x < at.x || (on_loc_side && here.x == at.x),
        None => true,
    }
}

fn door_dir_none_arrived_tiles(
    at: WorldTile,
    to: WorldTile,
    here: WorldTile,
    close_enough: i32,
) -> bool {
    if here.level != to.level {
        return false;
    }
    let to_gap = (here.x - to.x).abs().max((here.z - to.z).abs());
    let hop_span = if at.level == to.level {
        (at.x - to.x).abs().max((at.z - to.z).abs())
    } else {
        i32::MAX
    };
    if hop_span <= close_enough {
        here == to
    } else {
        to_gap <= close_enough
    }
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
    door_crossed_tiles(edge.at, edge.to, edge.dir, here)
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
    door_dir_none_arrived_tiles(edge.at, edge.to, here, close_enough)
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
