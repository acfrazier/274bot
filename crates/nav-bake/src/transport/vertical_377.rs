//! 377-only vertical aliases and direct absolute climbs. Legacy extraction is
//! unchanged; this producer runs only for the explicitly selected revision.
use super::*;
use std::collections::hash_map::Entry;

pub(in crate::transport) fn supplemental_edges_377(
    content_root: &Path,
    ids: &HashMap<String, i32>,
    positions: &HashMap<i32, Vec<Placement>>,
    loc_defs: &LocDefs,
    collision: &WorldCollision,
    graph: &mut TransportGraph,
    skipped: &mut HashMap<&'static str, usize>,
) {
    let ladder_source =
        fs::read_to_string(content_root.join("scripts/ladders+stairs/scripts/ladders.rs2")).ok();
    let climb_ticks = ladder_source.as_deref().and_then(climb_helper_ticks);
    let mut staged = Staged::default();

    // 377 ladders.rs2:90-97 renamed ladder_from_cellar to ladder_1755.
    // Retain the coordinate-specific Zanaris landing and the relative fallback,
    // not an invented unconditional return. Its cost is certified by the same
    // canonical climb helper as direct climbs (ladders.rs2:178-185).
    if let Some((source, helper_ticks)) = ladder_source.as_deref().zip(climb_ticks) {
        ladder_1755_rules(source, helper_ticks, &mut staged);
    }
    stair_alias_rules(content_root, ids, loc_defs, graph, &mut staged);
    trapdoor_9472_rules(content_root, ids, loc_defs, graph, climb_ticks, &mut staged);
    let world = ClimbWorld {
        ids,
        positions,
        loc_defs,
        collision,
    };
    resolve_ladder_stair_rules(&staged.rules, &staged.extras, world, graph, skipped);
    manhole_edges_377(content_root, world, graph, skipped);
}

fn ladder_1755_rules(source: &str, helper_ticks: i32, staged: &mut Staged) {
    parse_script(source, TransportKind::Ladder, &mut staged.rules);
    staged
        .rules
        .retain(|(name, option), _| name == "ladder_1755" && *option == 1);
    if let Some(ticks) = ARRIVAL_DELAY_TICKS.checked_add(helper_ticks) {
        staged.extras.insert(("ladder_1755".to_owned(), 1), ticks);
    }
}

/// Whether `(id, option)` has no edge yet and is a `Climb` op on its loc.
fn is_unclaimed_climb(graph: &TransportGraph, loc_defs: &LocDefs, id: i32, option: i32) -> bool {
    !graph
        .edges
        .iter()
        .any(|edge| edge.loc_id == id && edge.option == option)
        && loc_defs
            .op_at(id, option)
            .is_some_and(|op| op.starts_with("Climb"))
}

/// 377 renamed several legacy stair aliases to scenery_<id>. Read their
/// coordinate switches, including explicit middle-stair up/down options,
/// rather than granting a name-based price to an unsupported handler.
fn stair_alias_rules(
    content_root: &Path,
    ids: &HashMap<String, i32>,
    loc_defs: &LocDefs,
    graph: &TransportGraph,
    staged: &mut Staged,
) {
    let Ok(source) =
        fs::read_to_string(content_root.join("scripts/ladders+stairs/scripts/stairs.rs2"))
    else {
        return;
    };
    for (op, name, body) in script_blocks(&source) {
        let Some(option) = oploc_option(&op) else {
            continue;
        };
        let Some(&id) = ids.get(&name) else {
            continue;
        };
        if !is_unclaimed_climb(graph, loc_defs, id, option) {
            continue;
        }
        let Some((rule, ticks)) = coordinate_stair_switch(&body) else {
            continue;
        };
        let key = (name, option);
        staged
            .rules
            .insert(key.clone(), (TransportKind::Stairs, rule));
        staged.extras.insert(key, ticks);
    }
}

/// Unlike the standard two-phase trapdoor pair, trapdoor_9472 directly
/// p_telejumps to an absolute tile (general_use/scripts/trapdoors.rs2:25-29).
/// Reuse the strict AST recognizer: only presentation, suspension and one
/// fixed move are admitted. Any gate, unknown side effect or non-climb op
/// remains unsupported, and an existing specialized producer always wins.
fn trapdoor_9472_rules(
    content_root: &Path,
    ids: &HashMap<String, i32>,
    loc_defs: &LocDefs,
    graph: &TransportGraph,
    climb_ticks: Option<i32>,
    staged: &mut Staged,
) {
    visit_rs2(&content_root.join("scripts"), &mut |text| {
        direct_climb_rules_in(text, ids, loc_defs, graph, climb_ticks, staged);
    });
}

/// Stage every admitted absolute direct climb found in one script text.
fn direct_climb_rules_in(
    text: &str,
    ids: &HashMap<String, i32>,
    loc_defs: &LocDefs,
    graph: &TransportGraph,
    climb_ticks: Option<i32>,
    staged: &mut Staged,
) {
    for (op, name, body) in script_blocks(text) {
        let Some(option) = oploc_option(&op) else {
            continue;
        };
        let Some((landing, ticks)) = direct_climb(&body, climb_ticks) else {
            continue;
        };
        if !matches!(landing, Landing::Abs { .. }) {
            continue;
        }
        let Some(&id) = ids.get(&name) else {
            continue;
        };
        if !is_unclaimed_climb(graph, loc_defs, id, option) {
            continue;
        }
        let kind = if name.contains("stair") {
            TransportKind::Stairs
        } else {
            TransportKind::Ladder
        };
        let key = (name, option);
        staged.rules.entry(key.clone()).or_insert((
            kind,
            ScriptRule {
                fallback: Some(Outcome::Landing(landing)),
                ..ScriptRule::default()
            },
        ));
        staged.extras.insert(key, ticks);
    }
}

/// Only a canonical location-coordinate switch whose arms each make one
/// fixed jump. A dialogue, gate, extra effect or changed default fails closed.
fn coordinate_stair_switch(body: &str) -> Option<(ScriptRule, i32)> {
    let statements = parse_body(body)?;
    let (switch, ticks) = arrival_switch(&statements)?;
    let Stmt::Switch(Expr::Word(on), arms) = switch else {
        return None;
    };
    if on != "loc_coord" {
        return None;
    }
    let mut rule = ScriptRule::default();
    let mut default_seen = false;
    for (keys, body) in arms {
        if matches!(keys.as_slice(), [Expr::Word(key)] if key == "default") {
            if default_seen || !is_unhandled_default(body) {
                return None;
            }
            default_seen = true;
            continue;
        }
        add_jump_arm(&mut rule, keys, body)?;
    }
    (default_seen && !rule.by_loc_coord.is_empty()).then_some((rule, ticks))
}

/// The switch statement, with the arrival delay it may follow.
fn arrival_switch(statements: &[Stmt]) -> Option<(&Stmt, i32)> {
    match statements {
        [Stmt::Call(name, args), switch @ Stmt::Switch(..)]
            if name == "p_arrivedelay" && args.is_empty() =>
        {
            Some((switch, ARRIVAL_DELAY_TICKS))
        }
        [switch @ Stmt::Switch(..)] => Some((switch, 0)),
        _ => None,
    }
}

/// A `default` arm must only jump to `unhandled_stairs` with the coord.
fn is_unhandled_default(body: &[Stmt]) -> bool {
    matches!(
        body,
        [Stmt::Jump(label, args)]
            if label == "unhandled_stairs"
                && matches!(args.as_slice(), [Expr::Word(coord)] if coord == "loc_coord")
    )
}

/// Record one `p_telejump` arm for each coord key it names.
fn add_jump_arm(rule: &mut ScriptRule, keys: &[Expr], body: &[Stmt]) -> Option<()> {
    let destination = jump_destination(body)?;
    if keys.is_empty() {
        return None;
    }
    for key in keys {
        let Expr::Word(coord) = key else {
            return None;
        };
        let (level, x, z) = coord_literal(coord)?;
        let outcome = landing_expr(destination);
        if !matches!(outcome, Outcome::Landing(_)) {
            return None;
        }
        match rule.by_loc_coord.entry(pack_coord(level, x, z)) {
            Entry::Vacant(entry) => {
                entry.insert(outcome);
            }
            Entry::Occupied(entry) if entry.get() == &outcome => {}
            Entry::Occupied(_) => return None,
        }
    }
    Some(())
}

/// The palace coin alcove is reached through Varrock's sewer. Its surface
/// entrance is a source-proved Open → Climb pair, not a direct closed-loc jump.
fn manhole_edges_377(
    content_root: &Path,
    world: ClimbWorld,
    graph: &mut TransportGraph,
    skipped: &mut HashMap<&'static str, usize>,
) {
    let Some((open_id, extra, closed)) = manhole_open_leaf(content_root, world) else {
        return;
    };
    let mut staged = Staged::default();
    let mut pair = None;
    for (name, cost) in [
        ("manholeopen", Some(extra)),
        ("manholeclosed", extra.checked_add(OP_BASE_TICKS)),
    ] {
        let Some(id) = stage_manhole(name, cost, world, graph, closed.as_deref(), &mut staged)
        else {
            continue;
        };
        if name == "manholeclosed" {
            pair = Some((id, open_id));
        }
    }
    let first = graph.edges.len();
    resolve_ladder_stair_rules(&staged.rules, &staged.extras, world, graph, skipped);
    if let Some((closed_id, open_id)) = pair {
        for edge in &mut graph.edges[first..] {
            if edge.loc_id == closed_id {
                edge.open_loc_id = Some(open_id);
            }
        }
    }
}

/// Split the `manholes.rs2` oploc1 blocks into the closed and open bodies.
/// A duplicated block makes the whole source unusable (`None`).
fn manhole_bodies(source: &str) -> Option<(Option<String>, Option<String>)> {
    let mut closed = None;
    let mut open = None;
    for (op, name, body) in script_blocks(source) {
        if op != "oploc1" {
            continue;
        }
        let slot = match name.as_str() {
            "manholeclosed" => &mut closed,
            "manholeopen" => &mut open,
            _ => continue,
        };
        if slot.replace(body).is_some() {
            return None;
        }
    }
    Some((closed, open))
}

/// Stage one manhole entry, returning its loc id when it was admitted.
fn stage_manhole(
    name: &str,
    cost: Option<i32>,
    world: ClimbWorld,
    graph: &TransportGraph,
    closed: Option<&str>,
    staged: &mut Staged,
) -> Option<i32> {
    let cost = cost?;
    let &id = world.ids.get(name)?;
    if graph
        .edges
        .iter()
        .any(|edge| edge.loc_id == id && edge.option == 1)
    {
        return None;
    }
    if name == "manholeclosed"
        && (world.loc_defs.op_at(id, 1) != Some("Open")
            || !closed.is_some_and(manhole_opener_is_supported))
    {
        return None;
    }
    let key = (name.to_owned(), 1);
    staged.rules.insert(
        key.clone(),
        (
            TransportKind::Ladder,
            ScriptRule {
                fallback: Some(Outcome::Landing(Landing::FromZ { d: 6400 })),
                ..ScriptRule::default()
            },
        ),
    );
    staged.extras.insert(key, cost);
    Some(id)
}

/// Certify all opener side effects. A gate, extra action, changed cover
/// placement, or unknown statement cannot become an unconditional edge.
fn manhole_opener_is_supported(body: &str) -> bool {
    let Some(statements) = parse_body(body) else {
        return false;
    };
    let mut changed = false;
    let mut cover = false;
    for statement in statements {
        let Stmt::Call(name, args) = statement else {
            return false;
        };
        match (name.as_str(), args.as_slice()) {
            ("mes", [Expr::Str(calls)]) if calls.is_empty() => {}
            ("sound_synth", [Expr::Word(_), Expr::Num(1), Expr::Num(0)]) => {}
            ("loc_change", [Expr::Word(open), Expr::Num(400)])
                if open == "manholeopen" && !changed =>
            {
                changed = true;
            }
            (
                "loc_add",
                [Expr::Call(call, coord), Expr::Word(object), Expr::Word(angle), Expr::Word(shape), Expr::Num(400)],
            ) if call == "movecoord"
                && matches!(coord.as_slice(), [Expr::Word(origin), Expr::Num(0), Expr::Num(0), Expr::Num(-1)] if origin == "loc_coord")
                && object == "manhole_cover"
                && angle == "loc_angle"
                && shape == "loc_shape"
                && changed
                && !cover =>
            {
                cover = true;
            }
            _ => return false,
        }
    }
    changed && cover
}

/// The destination of a body that is exactly one `p_telejump(dest)` call.
fn jump_destination(body: &[Stmt]) -> Option<&Expr> {
    match body {
        [Stmt::Call(name, args)] if name == "p_telejump" => match args.as_slice() {
            [destination] => Some(destination),
            _ => None,
        },
        _ => None,
    }
}

/// The certified open leaf of the manhole pair: its loc id, its arrival cost
/// and the closed body, when the source carries one `oploc1` each.
fn manhole_open_leaf(content_root: &Path, world: ClimbWorld) -> Option<(i32, i32, Option<String>)> {
    let source =
        fs::read_to_string(content_root.join("scripts/general_use/scripts/manholes.rs2")).ok()?;
    let (closed, open) = manhole_bodies(&source)?;
    let (landing, extra) = direct_climb(&open?, None)?;
    if landing != (Landing::FromZ { d: 6400 }) {
        return None;
    }
    let open_id = *world.ids.get("manholeopen")?;
    world
        .loc_defs
        .op_at(open_id, 1)
        .is_some_and(|op| op.starts_with("Climb"))
        .then_some((open_id, extra, closed))
}
