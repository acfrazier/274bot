use nav_planner::movement::{cardinal_entry_mask, step_ok};

use super::*;

/// Quest-gated door reqs and free arms, keyed by loc id.
type QuestDoorSets = (HashMap<i32, Vec<(i32, i32)>>, HashMap<i32, FreeDoorArm>);

/// Door edges from `scripts/doors/configs/*.loc` plus
/// `scripts/general_use/configs/gates.loc` (fence gates) openable ids +
/// the jm2 LOC placements (on their game plane, every level), two edges
/// per placement: `at` = the door loc tile, `dir` = the crossing direction
/// and its opposite (a door is bidirectional), `to` = the crossing's
/// standable landing, `open_loc_id` = the config's open leaf. `option` 1
/// is the `Open` op; `to` is never a snap. A straight wall (shape 0)
/// separates `at` and its angle neighbour: the forward crossing lands on
/// that neighbour and the reverse on `at` ([`straight_door_landing`]).
/// A diagonal (shape 9) crosses its tile only when its open is the generic
/// `~open_door` ([`diagonal_door_crossings`]); other shapes have no
/// `~door_open` offset in `door_procs.rs2` and are counted and left out.
///
/// Quest-gated doors (`scripts/quests/*/configs/*.loc` and
/// `scripts/areas/*/configs/*.loc` named blocks) join the door set when
/// their `[oploc1,<name>]` open script declares a varp gate; producers
/// carry transmitted varps or convert the gate to a unique completed
/// journal proof, omitting edges with no live-observable proof.
/// A door whose open script instead proves a directional free arm
/// ([`quest_door_free_arms`]) keeps that crossing with empty requirements.
/// The gated reverse is omitted unless [`completed_quest_reverse`] proves a
/// conservative completed-quest requirement for that loc (Death Plateau hut
/// doors only); a missing or incomplete quest fact still fails closed.
/// The packed format carries no masked bitfield, so raw varp 315 is never the gate.
/// Closed fence-gate members declared outside `gates.loc` (the quest/area
/// configs) join the door set only through [`inherited_closed_gates`] —
/// the closed gate categories whose effective handler is the verified
/// generic one — and closed door members declared outside the door
/// configs likewise through [`generic_closed_doors`]. In-place swap doors
/// (curtains, fur doors: [`swap_doors`]) cross like a straight door.
pub(super) fn door_edges(
    content: DoorContent<'_>,
    gates: DoorGates<'_>,
    graph: &mut TransportGraph,
    skipped: &mut HashMap<&'static str, usize>,
    audit: &mut VarpGateAudit,
    preloaded_doors: Option<(&HashSet<i32>, &[PathBuf])>,
) {
    let DoorContent {
        content_root,
        ids,
        positions,
        loc_defs,
    } = content;
    let preloaded_paths = preloaded_doors.map_or(&[][..], |(_, paths)| paths);
    let mut extra_door_ids = HashSet::new();
    let mut open_ids: HashMap<i32, i32> = HashMap::new();
    read_door_config_sets(
        content_root,
        ids,
        preloaded_paths,
        &mut extra_door_ids,
        &mut open_ids,
    );
    let generic = extend_closed_member_doors(
        content_root,
        ids,
        positions,
        skipped,
        &mut extra_door_ids,
        &mut open_ids,
    );
    let swaps = swap_doors(content_root, ids, loc_defs, skipped);
    extra_door_ids.extend(swaps.keys().copied());
    open_ids.extend(swaps.iter().map(|(&id, &open)| (id, open)));
    let (door_reqs, free_arms) = quest_door_sets(content_root, ids, skipped, &mut extra_door_ids);

    let configured_door_ids = preloaded_doors.map_or(&extra_door_ids, |(ids, _)| ids);
    if configured_door_ids.is_empty() && extra_door_ids.is_empty() {
        bump(skipped, SKIP_NO_DOOR_CONFIGS, 1);
        return;
    }
    for id in configured_door_ids.iter().chain(
        extra_door_ids
            .iter()
            .filter(|id| !configured_door_ids.contains(id)),
    ) {
        let Some(placements) = positions.get(id) else {
            continue;
        };
        let door = door_loc(id, ids, &open_ids, &free_arms, &door_reqs, &generic);
        for p in placements {
            push_placement_crossings(graph, audit, &gates, skipped, &door, p);
        }
    }
}

/// The facts one door loc's placements share, read once per loc.
struct DoorLoc<'a> {
    id: i32,
    open_loc_id: Option<i32>,
    free_arm: Option<&'a FreeDoorArm>,
    quest_reverse: Option<&'static str>,
    varp_req: Vec<(i32, i32)>,
    swings_off_tile: bool,
}

fn door_loc<'a>(
    id: &i32,
    ids: &HashMap<String, i32>,
    open_ids: &HashMap<i32, i32>,
    free_arms: &'a HashMap<i32, FreeDoorArm>,
    door_reqs: &HashMap<i32, Vec<(i32, i32)>>,
    generic: &HashMap<i32, GenericDoor>,
) -> DoorLoc<'a> {
    let free_arm = free_arms.get(id);
    DoorLoc {
        id: *id,
        open_loc_id: open_ids.get(id).copied(),
        free_arm,
        quest_reverse: free_arm.and_then(|_| completed_quest_reverse(*id, ids)),
        varp_req: door_reqs.get(id).cloned().unwrap_or_default(),
        // Only the generic `~open_door` moves the leaf off a diagonal
        // door's tile; a quest door's own open script is not read for it.
        swings_off_tile: generic
            .get(id)
            .is_some_and(|member| member.category == DOOR_CLOSED)
            && free_arm.is_none()
            && !door_reqs.contains_key(id),
    }
}

/// Both crossings of one door placement, each admitted through the observable
/// gates. A gated reverse without a proven completed-quest requirement stays
/// omitted rather than ungated.
fn push_placement_crossings(
    graph: &mut TransportGraph,
    audit: &mut VarpGateAudit,
    gates: &DoorGates<'_>,
    skipped: &mut HashMap<&'static str, usize>,
    door: &DoorLoc<'_>,
    p: &Placement,
) {
    let Some(angle_dir) = door_dir(p.angle) else {
        return;
    };
    let at = WorldTile {
        x: p.x,
        z: p.z,
        level: p.level,
    };
    // Opening the wall joins its two sides, not the two tiles
    // flanking the loc. Neither landing may erase scenery.
    let crossings = match p.shape {
        LocShape::WALL_STRAIGHT => [angle_dir, opposite(angle_dir)]
            .map(|dir| straight_crossing(at, angle_dir, dir, gates.collision)),
        LocShape::WALL_DIAGONAL if door.swings_off_tile => {
            diagonal_door_crossings(at, p.angle, gates.collision)
        }
        _ => {
            bump(skipped, SKIP_DOOR_SHAPE, 1);
            return;
        }
    };
    for (dir, to) in crossings.into_iter().flatten() {
        let is_free = door
            .free_arm
            .is_some_and(|arm| dir == arm.free_dir(angle_dir));
        let is_gated_reverse = door.free_arm.is_some() && !is_free;
        // A directional door keeps the crossing its open script
        // proves free. The gated reverse is emitted only with the
        // conservative completed-quest mapping; otherwise it stays
        // omitted rather than ungated.
        if is_gated_reverse && door.quest_reverse.is_none() {
            continue;
        }
        gates.observable.admit_edge(
            graph,
            TransportEdge {
                extra: None,
                takeoff: None,
                worn_all_req: Vec::new(),
                forbidden_held: Vec::new(),
                forbidden_worn: Vec::new(),
                kind: TransportKind::Door,
                player_delta: None,
                at,
                to,
                loc_id: door.id,
                option: 1,
                ticks: 1,
                dir: Some(dir),
                open_loc_id: door.open_loc_id,
                skill_req: vec![],
                item_req: vec![],
                consumed_req: vec![],
                item_returns: vec![],
                quest_req: if is_gated_reverse {
                    door.quest_reverse
                        .map(|q| vec![q.to_string()])
                        .unwrap_or_default()
                } else {
                    vec![]
                },
                // The proven free crossing has no requirement; a door
                // with a readable gate carries it on both crossings.
                // The quest-gated reverse is not a varp gate.
                varp_req: if door.free_arm.is_some() {
                    vec![]
                } else {
                    door.varp_req.clone()
                },
                worn_req: vec![],
                members_req: false,
                wildy_cap: None,
                quest_gates: None,
            },
            audit,
        );
    }
}

/// The crossing from `at` in `dir`, landing where [`straight_door_landing`]
/// finds a standable tile.
fn straight_crossing(
    at: WorldTile,
    angle_dir: DoorDir,
    dir: DoorDir,
    collision: &WorldCollision,
) -> Option<(DoorDir, WorldTile)> {
    straight_door_landing(at, angle_dir, dir, collision).map(|to| (dir, to))
}

/// Openable door ids and open leaves from every door config except the
/// preloaded ones, which the caller already parsed.
fn read_door_config_sets(
    content_root: &Path,
    ids: &HashMap<String, i32>,
    preloaded_paths: &[PathBuf],
    extra_door_ids: &mut HashSet<i32>,
    open_ids: &mut HashMap<i32, i32>,
) {
    let configs = content_root.join("scripts").join("doors").join("configs");
    if let Ok(entries) = fs::read_dir(&configs) {
        for ent in entries.flatten() {
            let path = ent.path();
            if path.extension().and_then(|s| s.to_str()) != Some("loc") {
                continue;
            }
            if let Ok(text) = fs::read_to_string(&path) {
                if !preloaded_paths.contains(&path) {
                    extra_door_ids.extend(parse_door_config(&text));
                }
                open_ids.extend(parse_door_open_ids(&text, ids));
            }
        }
    }
    read_gates_loc_sets(content_root, ids, preloaded_paths, extra_door_ids, open_ids);
}

/// Fence gates live outside the door configs dir: `gates.loc` under
/// `scripts/general_use/configs`. The closed gate categories count as
/// openable like `door_closed`, so the same parse collects them.
fn read_gates_loc_sets(
    content_root: &Path,
    ids: &HashMap<String, i32>,
    preloaded_paths: &[PathBuf],
    extra_door_ids: &mut HashSet<i32>,
    open_ids: &mut HashMap<i32, i32>,
) {
    let gates = content_root
        .join("scripts")
        .join("general_use")
        .join("configs")
        .join("gates.loc");
    if let Ok(text) = fs::read_to_string(&gates) {
        if !preloaded_paths.contains(&gates) {
            extra_door_ids.extend(parse_door_config(&text));
        }
        open_ids.extend(parse_door_open_ids(&text, ids));
    }
}

/// Closed gate members declared outside `gates.loc` (the quest/area configs)
/// join the door set only while their effective handler is the verified
/// generic category open behavior. Closed doors anywhere in the content whose
/// effective handler is a verified generic door category (West Ardougne's
/// `loc_2997`, the Rellekka/Troll Stronghold/games room members) join the same
/// set. Returns the generic door members, keyed by loc id.
fn extend_closed_member_doors(
    content_root: &Path,
    ids: &HashMap<String, i32>,
    positions: &HashMap<i32, Vec<Placement>>,
    skipped: &mut HashMap<&'static str, usize>,
    extra_door_ids: &mut HashSet<i32>,
    open_ids: &mut HashMap<i32, i32>,
) -> HashMap<i32, GenericDoor> {
    let supported_handlers = generic_gate_handlers(content_root);
    let members_gates = members_gate_handlers(content_root);
    let inherited = inherited_closed_gates(
        content_root,
        ids,
        positions,
        &supported_handlers,
        &members_gates,
        skipped,
    );
    extra_door_ids.extend(inherited.keys().copied());
    open_ids.extend(inherited.iter().map(|(&id, &open)| (id, open)));
    let overridden = oploc1_overrides(content_root);
    let generic = generic_closed_doors(content_root, ids, &overridden, skipped);
    extra_door_ids.extend(generic.keys().copied());
    open_ids.extend(generic.iter().map(|(&id, door)| (id, door.open)));
    generic
}

/// Quest-gated door reqs and free arms, both admitted to the door set. A door
/// that also declares a readable direct-varp gate keeps the existing two-edge
/// gate: the two readings would disagree about the same crossing, and the free
/// arm is never a fallback for a gate.
fn quest_door_sets(
    content_root: &Path,
    ids: &HashMap<String, i32>,
    skipped: &mut HashMap<&'static str, usize>,
    extra_door_ids: &mut HashSet<i32>,
) -> QuestDoorSets {
    let constants = script_constants(content_root);
    let varps = varp_ids_by_name(content_root);
    let door_names = door_config_names(content_root, ids);
    let door_reqs = quest_door_reqs(content_root, &door_names, ids, &constants, &varps);
    let mut free_arms = quest_door_free_arms(content_root, &door_names, ids, &constants, &varps);
    for id in door_reqs.keys() {
        if free_arms.remove(id).is_some() {
            bump(skipped, SKIP_FREE_ARM_GATE_CONFLICT, 1);
        }
    }
    extra_door_ids.extend(door_reqs.keys().copied());
    extra_door_ids.extend(free_arms.keys().copied());
    (door_reqs, free_arms)
}

/// The two crossings of a closed diagonal (`wall_diagonal`, shape 9)
/// `door_closed` door on `at`, from the engine's own rules:
///
/// - The closed door is a 1×1 ground-layer footprint on `at`
///   (`changeLocCollision` → `changeLoc`), so the tile itself is blocked;
///   the diagonal wall line runs corner to corner — SW↔NE for angles 0/2,
///   NW↔SE for 1/3 — leaving the angle's side `{door_dir(angle),
///   door_dir(angle + 1)}` and the opposite side.
/// - It is opened from a cardinal neighbour (`ReachStrategy.reachWall1`,
///   `WALL_DIAGONAL`) and `~open_door` deletes it, freeing `at`, then adds
///   the leaf (`next_loc_stage`, also `wall_diagonal`) on
///   `~door_open(angle, wall_diagonal)` = the cardinal `door_dir(angle +
///   1)`, which the leaf's footprint now blocks.
///
/// So one crossing lands on the angle's side through its free cardinal
/// (`door_dir(angle)`), and the other on the opposite side through
/// `opposite(door_dir(angle))`, else `opposite(door_dir(angle + 1))`. A
/// crossing needs a standable landing the step off `at` may enter, and a
/// standable cardinal on the approach side from which the step onto `at`
/// is not walled (the door's own footprint aside) and `at` is not blocked
/// ground; otherwise it is left out. The landing's `dir` is the step off
/// `at`, so the traveller's half-plane crossing test keeps working.
pub(super) fn diagonal_door_crossings(
    at: WorldTile,
    angle: i32,
    collision: &WorldCollision,
) -> [Option<(DoorDir, WorldTile)>; 2] {
    let (Some(front), Some(leaf)) = (door_dir(angle), door_dir((angle + 1) & 3)) else {
        return [None, None];
    };
    let angle_side = [front, leaf];
    let other_side = [opposite(front), opposite(leaf)];
    [
        diagonal_side_landing(at, other_side, &[front], collision),
        diagonal_side_landing(at, angle_side, &other_side, collision),
    ]
}

/// Whether the cardinal neighbour `from` can step onto the closed door's tile:
/// the neighbour stands, the approach side is not walled (the door's own
/// footprint aside) and the tile is not blocked ground.
fn enters_door_tile(at: WorldTile, from: DoorDir, collision: &WorldCollision) -> bool {
    let (dx, dz) = dir_delta(from);
    let stand = WorldTile {
        x: at.x + dx,
        z: at.z + dz,
        level: at.level,
    };
    let Some(mask) = cardinal_entry_mask((-dx, -dz)) else {
        return false;
    };
    // The door's own footprint is the `SQ_BLOCKED` base the open
    // removes; face walls and blocked ground stay.
    let faces = collision.walkable_word(at.x, at.z, at.level) & !nav_planner::collision::SQ_BLOCKED;
    let ground = collision.flag(at.x, at.z, at.level) & CollisionFlag::WR_GRND as u32;
    collision.standable(stand) && faces & mask == 0 && ground == 0
}

/// One crossing's landing: an approach neighbour must enter the door's tile,
/// then the first of `landings` whose far side the step may enter is taken.
fn diagonal_side_landing(
    at: WorldTile,
    approach: [DoorDir; 2],
    landings: &[DoorDir],
    collision: &WorldCollision,
) -> Option<(DoorDir, WorldTile)> {
    if !approach
        .into_iter()
        .any(|from| enters_door_tile(at, from, collision))
    {
        return None;
    }
    landings.iter().find_map(|&dir| {
        let to = door_far_side(at, dir, collision)?;
        step_ok(collision, at, dir_delta(dir)).then_some((dir, to))
    })
}
