use super::*;

/// The Al Kharid border toll: 10 coins (`inv_del(inv, coins, 10)` in
/// `border_gate.rs2`'s `pass_toll_gate`, guarded by
/// `inv_total(inv, coins) < 10`).
const AL_KHARID_TOLL_COINS: i32 = 10;
/// The Shantay henge doorway's `to`: `p_teleport(0_51_48_40_46)`
/// (3304,3118) then `p_telejump(movecoord(coord,0,0,-3))` → (3304,3115)
/// in `shantay_pass.rs2`'s `[queue,shantay_pass_enter]`.
pub(super) const SHANTAY_NORTH_TO: WorldTile = WorldTile {
    x: 3304,
    z: 3115,
    level: 0,
};

/// The Shantay henge edge ticks: OP_BASE 1 + the `p_teleport` tick + the
/// `p_telejump` tick (both `p_delay(0)` in the queue block).
pub(super) const SHANTAY_NORTH_TICKS: i32 = 3;

/// The Shantay henge free desert exit telejumps `movecoord(coord,0,0,3)`
/// from the player's interaction stand. Pinning `takeoff` to `at` makes
/// `to` the landing from that same stand, as the content requires.
/// The free desert exit ticks: OP_BASE 1 + the `p_telejump` tick (the
/// branch's own `p_delay(0)`).
pub(super) const SHANTAY_SOUTH_TICKS: i32 = 2;

/// Al Kharid border-toll and Shantay-pass edges, derived from the loc
/// config, scripts and jm2 placements. Both toll locs have paid crossings
/// (`consumed_req` coins) and, when `border_gate.rs2` proves the free branch,
/// parallel crossings gated by the corresponding completed quest journal
/// row. `%princequest` is not transmitted to the client; `quests.rs2`
/// links it to a green `questlist:prince` row only at `^prince_complete`,
/// which must be at least the free-branch `^prince_saved` threshold. A
/// missing content fact omits the free crossing instead of assuming it open.
///
/// The toll gates (`border_gate_toll_left`/`_right`, loc 2882/2883) parse
/// as doors under [`parse_door_config_ids`], at the m51_50 (4,27)/(4,28)
/// placements (3268,3227)/(3268,3228). `open_loc_id` is the config's
/// `next_loc_stage` leaf (loc 1562/1563).
/// The Shantay henge doorway (loc 4031,
/// `op1=Go-through`) derives two `TransportKind::Door` edges, one per
/// script branch — the gated hop (`at` the m51_48 (38,44) placement =
/// (3302,3116), `to` [`SHANTAY_NORTH_TO`], one Shantay pass consumed,
/// from the pass/Al Kharid side `coordz(coord) > coordz(loc_coord)`, the
/// `inv_del(inv, shantay_pass, 1)` + `[queue,shantay_pass_enter]`
/// teleport) and the free desert exit (`at` the stand one tile south of the
/// placement, on the desert side `coordz(coord) <= coordz(loc_coord)`,
/// with `to` derived from that stand by +3z, no inventory requirement —
/// the same block's `p_telejump(movecoord(coord,0,0,3))`).
/// These edges are not plain walks: both interact with the loc, and only
/// the pass-side hop enters the desert.
pub(super) fn toll_edges(
    content_root: &Path,
    ids: &HashMap<String, i32>,
    positions: &HashMap<i32, Vec<Placement>>,
    graph: &mut TransportGraph,
    collision: &WorldCollision,
    skipped: &mut HashMap<&'static str, usize>,
) {
    let gate_applicable = toll_gate_applicable(ids);
    let henge_applicable = ids.contains_key(SHANTAY_HENGE_LOC_NAME);
    // The toll charge and the Shantay pass resolve by name through
    // `pack/obj.pack`; a missing pack skips the family instead of faking
    // an item id.
    let objs = obj_ids_by_name(content_root);
    let (Some(&coins_id), Some(&pass_id)) = (objs.get("coins"), objs.get("shantay_pass")) else {
        bump(
            skipped,
            SKIP_TOLL_OBJ_PACK,
            toll_applicable_route_count(gate_applicable, henge_applicable),
        );
        return;
    };

    let alkharid = alkharid_dir(content_root);
    let Ok(config) = fs::read_to_string(alkharid.join("configs").join("border_gate.loc")) else {
        if gate_applicable > 0 {
            bump(skipped, SKIP_TOLL_CONFIG, gate_applicable);
        }
        if henge_applicable {
            bump(skipped, SKIP_TOLL_HENGE, 1);
        }
        return;
    };
    let toll_ids = parse_door_config_ids(&config, ids);
    let open_ids = parse_door_open_ids(&config, ids);
    // Packed declared gate ids whose named openable block was not admitted.
    // Ids that entered `toll_ids` already use SKIP_TOLL_GATE on zero-emission.
    bump_unadmitted_packed_ids(
        skipped,
        SKIP_TOLL_CONFIG,
        ids,
        TOLL_GATE_LOC_NAMES,
        &toll_ids,
    );
    let waiver = toll_waiver_gate(content_root, &alkharid);
    for id in toll_ids {
        let edge_start = graph.edges.len();
        let Some(placements) = positions.get(&id) else {
            if loc_is_packed(ids, id) {
                bump(skipped, SKIP_TOLL_GATE, 1);
            }
            continue;
        };
        let crossing = TollCrossing {
            loc_id: id,
            open_loc_id: open_ids.get(&id).copied(),
            coins_id,
            waiver: waiver.as_deref(),
        };
        for p in placements {
            toll_placement_edges(graph, &crossing, p, collision);
        }
        if graph.edges.len() == edge_start && loc_is_packed(ids, id) {
            bump(skipped, SKIP_TOLL_GATE, 1);
        }
    }

    toll_shantay_henge_edges(ids, positions, graph, pass_id, skipped);
}

/// The Al Kharid content directory holding the border gate's scripts and configs.
fn alkharid_dir(content_root: &Path) -> PathBuf {
    content_root
        .join("scripts")
        .join("areas")
        .join("area_alkharid")
}

/// Whether `id` is one of the packed loc ids.
fn loc_is_packed(ids: &HashMap<String, i32>, id: i32) -> bool {
    ids.values().any(|&packed| packed == id)
}

/// The crossing rules shared by every placement of one toll gate loc.
struct TollCrossing<'a> {
    loc_id: i32,
    open_loc_id: Option<i32>,
    coins_id: i32,
    /// The journal-waiver quest, when the content proves the free arm.
    waiver: Option<&'a str>,
}

/// Both sides of one straight wall placement of a toll gate. The free waiver
/// crossing is emitted first on equal-cost searches (bank-fetch diagnosis);
/// both alternatives remain available.
fn toll_placement_edges(
    graph: &mut TransportGraph,
    crossing: &TollCrossing<'_>,
    p: &Placement,
    collision: &WorldCollision,
) {
    if p.level != 0 || p.shape != 0 {
        return;
    }
    let Some(angle_dir) = door_dir(p.angle) else {
        return;
    };
    let at = WorldTile {
        x: p.x,
        z: p.z,
        level: p.level,
    };
    for dir in [angle_dir, opposite(angle_dir)] {
        let Some(to) = straight_door_landing(at, angle_dir, dir, collision) else {
            continue;
        };
        let edge = |consumed_req, quest_req| TransportEdge {
            extra: None,
            takeoff: None,
            worn_all_req: Vec::new(),
            forbidden_held: Vec::new(),
            forbidden_worn: Vec::new(),
            kind: TransportKind::Door,
            player_delta: None,
            at,
            to,
            loc_id: crossing.loc_id,
            option: 1, // Open (oploc1, `@find_and_talk_to_border_guard`)
            ticks: 1,
            dir: Some(dir),
            open_loc_id: crossing.open_loc_id,
            skill_req: vec![],
            item_req: vec![],
            consumed_req,
            item_returns: vec![],
            quest_req,
            varp_req: vec![],
            worn_req: vec![],
            members_req: false,
            wildy_cap: None,
            quest_gates: None,
        };
        if let Some(quest) = crossing.waiver {
            graph.edges.push(edge(vec![], vec![quest.to_string()]));
        }
        graph.edges.push(edge(
            vec![(crossing.coins_id, AL_KHARID_TOLL_COINS)],
            vec![],
        ));
    }
}

/// Resolve the only free arm in `[label,talk_to_border_guard]`: a threshold
/// guard must call `@pass_toll_gate` before the coin-dialogue arm. The label
/// has formal parameters, so the no-parameter `script_blocks` parser cannot
/// identify it. Match its varp to the journal-colour script, require that
/// journal green implies the guard threshold, then resolve its visible row
/// name from `questlist.if`. Unproven content never waives the toll.
fn toll_waiver_gate(content_root: &Path, alkharid: &Path) -> Option<String> {
    let script = fs::read_to_string(alkharid.join("scripts").join("border_gate.rs2")).ok()?;
    let body = script
        .split_once("[label,talk_to_border_guard]")?
        .1
        .split("\n[")
        .next()?;
    let (guard, varp, threshold) = toll_guard_threshold(body)?;
    let arm = body.split_once(guard)?.1.split_once('}')?.0;
    if !arm
        .lines()
        .any(|line| line.trim().starts_with("@pass_toll_gate("))
    {
        return None;
    }
    varp_ids_by_name(content_root).get(varp)?;
    let journal = JournalLinks::from_content(content_root);
    let saved = journal.constant(threshold)?;
    journal.completed_name(varp, saved).map(str::to_owned)
}

/// The `if (%varp >= ^threshold) {` guard of the talk-to-guard label: the
/// guard line itself, its varp and its threshold constant.
fn toll_guard_threshold(body: &str) -> Option<(&str, &str, &str)> {
    let guard = body.lines().find(|line| line.trim().starts_with("if (%"))?;
    let condition = guard.trim().strip_prefix("if (")?.strip_suffix(") {")?;
    let (varp, threshold) = condition.split_once(">=")?;
    let varp = varp.trim().strip_prefix('%')?;
    let threshold = threshold.trim().strip_prefix('^')?;
    Some((guard, varp, threshold))
}

pub(super) fn toll_shantay_henge_edges(
    ids: &HashMap<String, i32>,
    positions: &HashMap<i32, Vec<Placement>>,
    graph: &mut TransportGraph,
    pass_id: i32,
    skipped: &mut HashMap<&'static str, usize>,
) {
    // The free desert exit pins its operation stand one tile south of the
    // henge placement. Other nearby stands also trigger the script's free
    // branch, but the traveller must operate from this one so its +3z
    // landing matches the packed `to`.
    let Some(&henge_id) = ids.get("shantay_pass_henge_doorway") else {
        return;
    };
    let Some(placements) = positions.get(&henge_id) else {
        bump(skipped, SKIP_TOLL_HENGE, 1);
        return;
    };
    let edge_start = graph.edges.len();
    for p in placements {
        if p.level != 0 {
            continue;
        }
        let at = WorldTile {
            x: p.x,
            z: p.z,
            level: p.level,
        };
        let desert_at = WorldTile {
            x: p.x,
            z: p.z - 1,
            level: p.level,
        };
        let desert_to = WorldTile {
            x: desert_at.x,
            z: desert_at.z + 3,
            level: desert_at.level,
        };
        graph.edges.push(TransportEdge {
            extra: None,
            takeoff: None,
            worn_all_req: Vec::new(),
            forbidden_held: Vec::new(),
            forbidden_worn: Vec::new(),
            kind: TransportKind::Door,
            player_delta: None,
            at,
            to: SHANTAY_NORTH_TO,
            loc_id: henge_id,
            option: 1, // Go-through (oploc1)
            ticks: SHANTAY_NORTH_TICKS,
            dir: None,
            open_loc_id: None,
            skill_req: vec![],
            item_req: vec![],
            consumed_req: vec![(pass_id, 1)],
            item_returns: vec![],
            quest_req: vec![],
            varp_req: vec![],
            worn_req: vec![],
            members_req: false,
            wildy_cap: None,
            quest_gates: None,
        });
        graph.edges.push(TransportEdge {
            extra: None,
            takeoff: Some(desert_at),
            worn_all_req: Vec::new(),
            forbidden_held: Vec::new(),
            forbidden_worn: Vec::new(),
            kind: TransportKind::Door,
            player_delta: None,
            at: desert_at,
            to: desert_to,
            loc_id: henge_id,
            option: 1, // Go-through (oploc1)
            ticks: SHANTAY_SOUTH_TICKS,
            dir: None,
            open_loc_id: None,
            skill_req: vec![],
            item_req: vec![],
            consumed_req: vec![],
            item_returns: vec![],
            quest_req: vec![],
            varp_req: vec![],
            worn_req: vec![],
            members_req: false,
            wildy_cap: None,
            quest_gates: None,
        });
    }
    if graph.edges.len() == edge_start {
        bump(skipped, SKIP_TOLL_HENGE, 1);
    }
}
