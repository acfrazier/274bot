use super::*;

// ---------------------------------------------------------------------------
// Edgeville brass-key hut door.
// ---------------------------------------------------------------------------

pub(super) const BRASS_KEY_DOOR_NAME: &str = "brasskeydoor";
pub(super) const BRASS_KEY_NAME: &str = "edgevilledungeonkey";
pub(super) const BRASS_KEY_OPEN_LABEL: &str = "open_edgeville_dungeon_door";
/// The Edgeville surface-hut door is not a generic `Open` door:
/// `[oploc1,brasskeydoor]` is locked, while the `oplocu` handler admits only
/// `edgevilledungeonkey`, verifies it is still held, teleports across, and
/// temporarily replaces the closed leaf with `inviswall` plus the configured
/// `next_loc_stage` leaf at `door_open(angle, shape)`. These semantics are
/// modelled by name; the handlers must exist exactly once.
///
/// The two edges preserve those source endpoints. Entering starts at the
/// closed placement and lands on the replacement tile; leaving starts at
/// that replacement tile and lands on the original placement. This differs
/// deliberately from the generic-door `at ± 1` pair. Every alias, handler,
/// config, placement shape, and endpoint must resolve or the family is
/// omitted.
pub(super) fn brass_key_door_edges(
    content_root: &Path,
    ids: &HashMap<String, i32>,
    positions: &HashMap<i32, Vec<Placement>>,
    graph: &mut TransportGraph,
    skipped: &mut HashMap<&'static str, usize>,
    collision: &WorldCollision,
) {
    let Some(&door_id) = ids.get(BRASS_KEY_DOOR_NAME) else {
        bump(skipped, SKIP_BRASS_KEY_SOURCE, 1);
        return;
    };
    let objs = obj_ids_by_name(content_root);
    let Some(&key_id) = objs.get(BRASS_KEY_NAME) else {
        bump(skipped, SKIP_BRASS_KEY_SOURCE, 1);
        return;
    };
    let Some(open_id) = brass_key_open_loc_id(content_root, ids, door_id) else {
        bump(skipped, SKIP_BRASS_KEY_SOURCE, 1);
        return;
    };
    if !brass_key_handlers_present(content_root) {
        bump(skipped, SKIP_BRASS_KEY_SOURCE, 1);
        return;
    }
    let Some(placements) = positions.get(&door_id) else {
        return;
    };
    for placement in placements {
        let (closed, replacement, open_dir) = match brass_key_endpoints(placement, collision) {
            Ok(endpoints) => endpoints,
            Err(reason) => {
                bump(skipped, reason, 1);
                continue;
            }
        };
        for (at, to, dir) in [
            (closed, replacement, open_dir),
            (replacement, closed, opposite(open_dir)),
        ] {
            graph.edges.push(TransportEdge {
                extra: None,
                takeoff: None,
                worn_all_req: Vec::new(),
                forbidden_held: Vec::new(),
                forbidden_worn: Vec::new(),
                kind: TransportKind::Door,
                player_delta: None,
                at,
                to,
                loc_id: door_id,
                option: 0,
                ticks: 1,
                dir: Some(dir),
                open_loc_id: Some(open_id),
                skill_req: vec![],
                item_req: vec![(key_id, 1)],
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
    }
}

/// The closed placement, its replacement tile and the open direction. Err
/// carries the skip reason: the placement is not a straight ground-level
/// door, or its far side is not standable.
fn brass_key_endpoints(
    placement: &Placement,
    collision: &WorldCollision,
) -> Result<(WorldTile, WorldTile, DoorDir), &'static str> {
    if placement.level != 0 || placement.shape != 0 {
        return Err(SKIP_BRASS_KEY_SHAPE);
    }
    let Some(open_dir) = door_dir(placement.angle) else {
        return Err(SKIP_BRASS_KEY_SHAPE);
    };
    let closed = WorldTile {
        x: placement.x,
        z: placement.z,
        level: placement.level,
    };
    let Some(replacement) = door_far_side(closed, open_dir, collision) else {
        return Err(SKIP_BRASS_KEY_ENDPOINT);
    };
    if !collision.standable(closed) {
        return Err(SKIP_BRASS_KEY_ENDPOINT);
    }
    Ok((closed, replacement, open_dir))
}

/// Resolve the brass-key door's configured replacement leaf. Duplicate
/// identical declarations are harmless; a conflicting declaration omits the
/// family.
pub(super) fn brass_key_open_loc_id(
    content_root: &Path,
    ids: &HashMap<String, i32>,
    door_id: i32,
) -> Option<i32> {
    let mut found = None;
    let mut conflicted = false;
    visit_loc_configs(&content_root.join("scripts"), &mut |text| {
        if !parse_door_config_ids(text, ids).contains(&door_id) {
            return;
        }
        let Some(open) = parse_door_open_ids(text, ids).get(&door_id).copied() else {
            conflicted = true;
            return;
        };
        if matches!(found, Some(previous) if previous != open) {
            conflicted = true;
        } else {
            found = Some(open);
        }
    });
    (!conflicted).then_some(found).flatten()
}

/// The brass-key door's three handlers are each declared exactly once.
pub(super) fn brass_key_handlers_present(content_root: &Path) -> bool {
    let path = content_root
        .join("scripts")
        .join("areas")
        .join("area_edgeville")
        .join("scripts")
        .join("edgeville_dungeon.rs2");
    let Ok(text) = fs::read_to_string(path) else {
        return false;
    };
    [
        ("oploc1", BRASS_KEY_DOOR_NAME),
        ("oplocu", BRASS_KEY_DOOR_NAME),
        ("label", BRASS_KEY_OPEN_LABEL),
    ]
    .into_iter()
    .all(|(op, name)| selected_script_bodies(&text, op, name).len() == 1)
}

/// Bodies of one selected `[op,name]` block, stopping at the next header
/// even when that next header has an inline body. `script_blocks` retains
/// its historical next-line-only behavior; the brass-key source ends with
/// inline odd-wall handlers that must not be mistaken for label content.
pub(super) fn selected_script_bodies(
    text: &str,
    selected_op: &str,
    selected_name: &str,
) -> Vec<String> {
    super::script_text::collect_script_blocks(text, |raw| {
        let before_comment = match raw.split_once("//") {
            Some((before, _)) => before,
            None => raw,
        };
        let header_line = before_comment.trim();
        if let Some(after_open) = header_line.strip_prefix('[') {
            let Some(header) = super::script_text::parse_script_header(
                header_line,
                super::script_text::ScriptHeaderStyle::Trimmed,
            ) else {
                return if after_open.contains(']') {
                    super::script_text::ScriptBlockLine::Boundary
                } else {
                    super::script_text::ScriptBlockLine::Body(raw)
                };
            };
            let inline = header.tail.trim();
            return super::script_text::ScriptBlockLine::Header {
                value: (header.kind.to_string(), header.name.to_string()),
                inline_body: (!inline.is_empty()).then_some(inline),
                inline_body_newline: true,
                keep: header.kind == selected_op && header.name == selected_name,
            };
        }
        super::script_text::ScriptBlockLine::Body(raw)
    })
    .into_iter()
    .filter(|((op, name), _)| op == selected_op && name == selected_name)
    .map(|(_, body)| body)
    .collect()
}
