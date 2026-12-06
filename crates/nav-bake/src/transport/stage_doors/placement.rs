//! Placement geometry and content facts around a stage-door loc: the
//! crossing role a placement takes, its `category=`/`next_loc_stage` config,
//! and the statement classes the interpreter accepts.
use super::super::rs2_syntax::Stmt;
use super::*;
/// Side effects excluded from the spatial-only player-relative mode. The
/// shared `p_arrivedelay` call is modeled timing and remains safe; its tick
/// is still priced by `extra_ticks("ladder_cellar")`.
pub(in crate::transport) fn relative_landing_side_effect(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Call(name, _) => INERT_CALLS.contains(&name.as_str()) && name != "p_arrivedelay",
        Stmt::Block(body) => body.iter().any(relative_landing_side_effect),
        Stmt::If(arms, other) => {
            arms.iter()
                .any(|(_, body)| body.iter().any(relative_landing_side_effect))
                || other
                    .as_deref()
                    .is_some_and(|body| body.iter().any(relative_landing_side_effect))
        }
        _ => false,
    }
}

/// `door_procs.rs2` `[proc,check_axis]`: the coord shares the loc's z for
/// a north/south wall, its x for a west/east wall.
pub(in crate::transport) fn check_axis(coord: WorldTile, loc: WorldTile, angle: i32) -> bool {
    match angle {
        1 | 3 => coord.z == loc.z,
        0 | 2 => coord.x == loc.x,
        _ => false,
    }
}

/// Statements that neither move, wait on input, write state nor bind:
/// inert calls and `if`s made only of them.
pub(in crate::transport) fn inert(stmts: &[Stmt]) -> bool {
    stmts.iter().all(inert_stmt)
}

fn inert_stmt(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Call(name, _) => INERT_CALLS.contains(&name.as_str()),
        Stmt::Block(body) => inert(body),
        Stmt::If(arms, other) => {
            arms.iter().all(|(_, body)| inert(body)) && other.as_deref().is_none_or(inert)
        }
        _ => false,
    }
}

/// A loc's `category=` and `param=next_loc_stage` from every `.loc`
/// config (the `_unpack` trees included — the pack tool compiles them). A
/// loc declared twice with different values keeps neither.
pub(in crate::transport) fn loc_config_facts(
    content_root: &Path,
    ids: &HashMap<String, i32>,
) -> HashMap<i32, (Option<String>, Option<i32>)> {
    let mut out: HashMap<i32, (Option<String>, Option<i32>)> = HashMap::new();
    let mut conflicted: HashSet<i32> = HashSet::new();
    visit_loc_configs(&content_root.join("scripts"), &mut |text| {
        read_loc_config_facts(text, ids, &mut out, &mut conflicted);
    });
    out
}

fn read_loc_config_facts(
    text: &str,
    ids: &HashMap<String, i32>,
    out: &mut HashMap<i32, (Option<String>, Option<i32>)>,
    conflicted: &mut HashSet<i32>,
) {
    let mut cur: Option<(i32, Option<String>, Option<i32>)> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if let Some(name) = config_header(line) {
            flush_loc_facts(&mut cur, out, conflicted);
            cur = loc_pack_id(name, ids).map(|id| (id, None, None));
            continue;
        }
        let Some((_, category, stage)) = cur.as_mut() else {
            continue;
        };
        if let Some(value) = line.strip_prefix("category=") {
            *category = Some(value.trim().to_string());
        } else if let Some(value) = line.strip_prefix("param=next_loc_stage,") {
            *stage = stage_open_loc_id(value.trim(), ids);
        }
    }
    flush_loc_facts(&mut cur, out, conflicted);
}

fn flush_loc_facts(
    cur: &mut Option<(i32, Option<String>, Option<i32>)>,
    out: &mut HashMap<i32, (Option<String>, Option<i32>)>,
    conflicted: &mut HashSet<i32>,
) {
    let Some((id, category, stage)) = cur.take() else {
        return;
    };
    match out.get(&id) {
        Some(prev) if prev.0 != category || prev.1 != stage => {
            out.remove(&id);
            conflicted.insert(id);
        }
        Some(_) => {}
        None if conflicted.contains(&id) => {}
        None => {
            out.insert(id, (category, stage));
        }
    }
}

/// Every block reachable from `block` through `@label` jumps (bounded),
/// and whether any names a terminal call — the loc is an opener at all.
pub(in crate::transport) fn names_terminal(src: &Sources, block: &Block) -> bool {
    let mut pending = vec![block];
    let mut seen: HashSet<*const Block> = HashSet::new();
    while let Some(b) = pending.pop() {
        if !seen.insert(b as *const Block) || seen.len() > MAX_JUMPS {
            continue;
        }
        let mut calls = Vec::new();
        b.body.iter().for_each(|s| s.calls(&mut calls));
        for c in &calls {
            if let Some(label) = c.strip_prefix('@') {
                if let Lookup::Found(next) = Sources::one(&src.labels, label) {
                    pending.push(next);
                }
            } else if c == "~climb_ladder"
                || OPEN_PROCS
                    .iter()
                    .any(|p| c.strip_prefix('~') == Some(p.name))
            {
                return true;
            }
        }
    }
    false
}

/// Loc names with an `[oploc…]` block in `ladders+stairs/scripts/
/// {ladders,stairs}.rs2` (the files [`ladder_stair_edges`] reads).
pub(in crate::transport) fn vertical_rule_names(content_root: &Path) -> HashSet<String> {
    let dir = content_root
        .join("scripts")
        .join("ladders+stairs")
        .join("scripts");
    let mut out = HashSet::new();
    for file in ["ladders.rs2", "stairs.rs2"] {
        let Ok(text) = fs::read_to_string(dir.join(file)) else {
            continue;
        };
        for (kind, name, _, _) in header_blocks(&text) {
            if oploc_option(&kind).is_some() {
                out.insert(name);
            }
        }
    }
    out
}

/// How a placement is used: a straight wall crossed along its angle, or a
/// centre-shaped loc (a ladder) climbed from any side.
pub(in crate::transport) enum Role {
    Wall(DoorDir),
    Ladder,
}

pub(in crate::transport) fn placement_role(p: &Placement) -> Option<Role> {
    match p.shape {
        LocShape::WALL_STRAIGHT => door_dir(p.angle).map(Role::Wall),
        LocShape::CENTREPIECE_STRAIGHT | LocShape::CENTREPIECE_DIAGONAL => Some(Role::Ladder),
        _ => None,
    }
}
