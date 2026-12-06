//! Ladder and stair producers (m8aq `resolvePlacements` port), including the
//! scripted direct climbs and their open/climb pairs.
use super::super::*;
use super::climb::{climb_helper_ticks, direct_climb, direct_open};
use super::model::*;
use super::resolve::resolve_ladder_stair_rules;
use super::script::parse_script;

/// Ladder/stairs edges (m8aq `resolvePlacements` — one edge per placement,
/// `at` the loc tile, `to` the resolved landing).
pub(in crate::transport) fn ladder_stair_edges(
    content_root: &Path,
    ids: &HashMap<String, i32>,
    positions: &HashMap<i32, Vec<Placement>>,
    loc_defs: &LocDefs,
    collision: &WorldCollision,
    graph: &mut TransportGraph,
    skipped: &mut HashMap<&'static str, usize>,
) {
    let scripts = content_root
        .join("scripts")
        .join("ladders+stairs")
        .join("scripts");
    let mut rules = ScriptRules::new();
    for (file, kind) in [
        ("ladders.rs2", TransportKind::Ladder),
        ("stairs.rs2", TransportKind::Stairs),
    ] {
        if let Ok(text) = fs::read_to_string(scripts.join(file)) {
            parse_script(&text, kind, &mut rules);
        }
    }
    let world = ClimbWorld {
        ids,
        positions,
        loc_defs,
        collision,
    };
    resolve_ladder_stair_rules(&rules, &HashMap::new(), world, graph, skipped);
}

/// Every `(loc id, option)` handler body; `None` marks a duplicate, which
/// cannot certify either half of an unconditional opening/climb pair.
type Handlers = HashMap<(i32, i32), Option<(String, String)>>;

/// Complete the same vertical extractor with direct area/quest climbs after
/// specialized producers. Their already-derived edges and prices stay intact.
pub(in crate::transport) fn scripted_climb_edges(
    content_root: &Path,
    ids: &HashMap<String, i32>,
    positions: &HashMap<i32, Vec<Placement>>,
    loc_defs: &LocDefs,
    collision: &WorldCollision,
    graph: &mut TransportGraph,
    skipped: &mut HashMap<&'static str, usize>,
) {
    let climb_ticks =
        fs::read_to_string(content_root.join("scripts/ladders+stairs/scripts/ladders.rs2"))
            .ok()
            .and_then(|text| climb_helper_ticks(&text));
    let mut handlers = Handlers::new();
    visit_rs2(&content_root.join("scripts"), &mut |text| {
        collect_handlers_in(text, ids, loc_defs, &mut handlers);
    });
    let covered: HashSet<_> = graph
        .edges
        .iter()
        .map(|edge| (edge.loc_id, edge.option))
        .collect();
    let mut staged = Staged::default();
    scripted_direct_rules(&handlers, loc_defs, climb_ticks, &mut staged);
    scripted_open_rules(&handlers, ids, loc_defs, &mut staged);
    // Specialized coordinate/angle producers retain their existing edges and prices.
    staged
        .rules
        .retain(|(name, option), _| !covered.contains(&(ids[name], *option)));
    let world = ClimbWorld {
        ids,
        positions,
        loc_defs,
        collision,
    };
    resolve_ladder_stair_rules(&staged.rules, &staged.extras, world, graph, skipped);
}

/// Record each Open/Climb handler in one script text; a second declaration of
/// the same `(id, option)` poisons it.
fn collect_handlers_in(
    text: &str,
    ids: &HashMap<String, i32>,
    loc_defs: &LocDefs,
    handlers: &mut Handlers,
) {
    for (op, name, body) in script_blocks(text) {
        let Some(option) = oploc_option(&op) else {
            continue;
        };
        let Some(&id) = ids.get(&name) else {
            continue;
        };
        if !loc_defs
            .op_at(id, option)
            .is_some_and(|op| op == "Open" || op.starts_with("Climb"))
        {
            continue;
        }
        handlers
            .entry((id, option))
            .and_modify(|handler| *handler = None)
            .or_insert(Some((name, body)));
    }
}

/// Stage every Climb handler whose body is one direct landing.
fn scripted_direct_rules(
    handlers: &Handlers,
    loc_defs: &LocDefs,
    climb_ticks: Option<i32>,
    staged: &mut Staged,
) {
    for (&(id, option), handler) in handlers {
        let Some((name, body)) = handler else {
            continue;
        };
        if !loc_defs
            .op_at(id, option)
            .is_some_and(|op| op.starts_with("Climb"))
        {
            continue;
        }
        let Some((landing, ticks)) = direct_climb(body, climb_ticks) else {
            continue;
        };
        let kind = if name.contains("stair") {
            TransportKind::Stairs
        } else {
            TransportKind::Ladder
        };
        let key = (name.clone(), option);
        staged.rules.insert(
            key.clone(),
            (
                kind,
                ScriptRule {
                    fallback: Some(Outcome::Landing(landing)),
                    ..ScriptRule::default()
                },
            ),
        );
        staged.extras.insert(key, ticks);
    }
}

/// Stage every Open leaf whose one loc change targets an already staged Climb.
fn scripted_open_rules(
    handlers: &Handlers,
    ids: &HashMap<String, i32>,
    loc_defs: &LocDefs,
    staged: &mut Staged,
) {
    for (&(id, option), handler) in handlers {
        let Some((name, body)) = handler else {
            continue;
        };
        if loc_defs.op_at(id, option) != Some("Open") {
            continue;
        }
        let Some((open_name, opening_ticks)) = direct_open(body) else {
            continue;
        };
        let Some(&open_id) = ids.get(&open_name) else {
            continue;
        };
        let Some(Some((open_handler, _))) = handlers.get(&(open_id, option)) else {
            continue;
        };
        let open_key = (open_handler.clone(), option);
        let Some((kind, open_rule)) = staged.rules.get(&open_key) else {
            continue;
        };
        let Some(Outcome::Landing(landing)) = open_rule.fallback.as_ref() else {
            continue;
        };
        let Some(ticks) = staged.extras[&open_key].checked_add(opening_ticks) else {
            continue;
        };
        let (kind, landing) = (*kind, *landing);
        let key = (name.clone(), option);
        staged.rules.insert(
            key.clone(),
            (
                kind,
                ScriptRule {
                    fallback: Some(Outcome::Landing(landing)),
                    open_loc_id: Some(open_id),
                    ..ScriptRule::default()
                },
            ),
        );
        staged.extras.insert(key, ticks);
    }
}
