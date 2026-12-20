//! Runs every transport producer in its fixed order, then sorts and indexes
//! the finished graph.

use super::*;

/// The mutable outputs every producer writes into.
#[derive(Default)]
struct Derived {
    graph: TransportGraph,
    skipped: HashMap<&'static str, usize>,
    audit: VarpGateAudit,
}

/// Run every producer in its fixed order, then sort and index the graph.
pub(super) fn derive_transports_with_audit(
    inputs: BakeInputs<'_>,
    shadow: Option<&mut NavShadow>,
) -> (TransportGraph, HashMap<&'static str, usize>, VarpGateAudit) {
    let gates = ObservableGates::from_content(inputs.content_root, inputs.quests);
    let ids = loc_ids_by_name(inputs.content_root);
    let owned_positions;
    let positions = if let Some(squares) = inputs.squares {
        owned_positions = loc_positions_parsed(squares);
        &owned_positions
    } else {
        owned_positions = loc_positions(inputs.content_root);
        &owned_positions
    };
    let owned_npc_positions;
    let npc_positions = if let Some(squares) = inputs.squares {
        owned_npc_positions = npc_positions_parsed(squares);
        &owned_npc_positions
    } else {
        owned_npc_positions = npc_positions(inputs.content_root);
        &owned_npc_positions
    };
    let world = LocWorld {
        content_root: inputs.content_root,
        ids: &ids,
        positions,
        loc_defs: inputs.loc_defs,
        collision: inputs.collision,
    };
    let mut out = Derived::default();
    door_producers(world, npc_positions, &gates, inputs, &mut out);
    crossing_producers(world, &gates, &mut out);
    let lever_state = lever_and_legend_producers(world, inputs.quests, &mut out);
    stage_and_vertical_producers(world, &gates, inputs, shadow, &mut out);
    finish(world, out, lever_state)
}

/// Doors, locks, ladders, shortcuts, ropes, webs and boats.
fn door_producers(
    world: LocWorld<'_>,
    npc_positions: &HashMap<i32, Vec<index::NpcPlacement>>,
    gates: &ObservableGates,
    inputs: BakeInputs<'_>,
    out: &mut Derived,
) {
    let Derived {
        graph,
        skipped,
        audit,
    } = out;
    let LocWorld {
        content_root,
        ids,
        positions,
        collision,
        ..
    } = world;
    door_edges(
        world.door_content(),
        DoorGates {
            collision,
            observable: gates,
        },
        graph,
        skipped,
        audit,
        inputs.preloaded_doors,
    );
    brass_key_door_edges(content_root, ids, positions, graph, skipped, collision);
    membergate_edges(content_root, ids, positions, graph, skipped, collision);
    magicguild_door_edges(content_root, ids, positions, graph, collision, skipped);
    rangingguild_door_edges(content_root, ids, positions, graph, skipped);
    scripted_door_edges(content_root, ids, positions, graph, collision, skipped);
    ladder_stair_edges(world, graph, skipped);
    trapdoor_edges(content_root, ids, positions, collision, graph, skipped);
    shortcut_edges(content_root, ids, positions, world.loc_defs, graph, skipped);
    island_rope_edges(content_root, ids, positions, world.loc_defs, graph, skipped);
    web_edges(content_root, ids, positions, graph, collision, skipped);
    boat_edges(
        npc_positions,
        graph,
        gates,
        audit,
        inputs.game_data,
        skipped,
    );
}

/// Journal-gated routes, gliders and spirit trees.
fn crossing_producers(world: LocWorld<'_>, gates: &ObservableGates, out: &mut Derived) {
    let Derived {
        graph,
        skipped,
        audit,
    } = out;
    cart_edges(
        world.content_root,
        graph,
        gates.completed_quest_name("zombiequeen", "zombiequeen_complete"),
        skipped,
    );
    if let Some(name) = gates.completed_quest_name("runemysteries", "runemysteries_complete") {
        essence_mine_edges(graph, name);
    } else {
        bump(skipped, SKIP_ESSENCE_JOURNAL_NAME, ESSENCE_WIZARDS.len());
    }
    if let Some(name) = gates.completed_quest_name("treequest", "tree_complete") {
        elkoy_edges(graph, name);
    } else {
        bump(skipped, SKIP_ELKOY_JOURNAL_NAME, ELKOY_ESCORTS.len());
    }
    glider_edges(world.content_root, graph);
    spirit_tree_edges(world, graph, skipped, gates, audit);
}

/// Wilderness and state levers, Al Kharid tolls, Zanaris and the legends
/// quest. Returns the state tables the lever gates bake.
fn lever_and_legend_producers(
    world: LocWorld<'_>,
    quests: Option<&QuestSource<'_>>,
    out: &mut Derived,
) -> LeverGateBake {
    let Derived { graph, skipped, .. } = out;
    let LocWorld {
        content_root,
        ids,
        positions,
        collision,
        ..
    } = world;
    lever_edges(content_root, ids, positions, graph, skipped);
    let lever_state = lever_gate_edges(world, graph, skipped);
    toll_edges(content_root, ids, positions, graph, collision, skipped);
    zanaris_door_edges(content_root, ids, positions, graph, skipped);
    legends_edges(world, quests, graph, skipped);
    lever_state
}

/// The stage doors, direct climbs, 377 aliases, teleports and members guards.
fn stage_and_vertical_producers(
    world: LocWorld<'_>,
    gates: &ObservableGates,
    inputs: BakeInputs<'_>,
    shadow: Option<&mut NavShadow>,
    out: &mut Derived,
) {
    let Derived {
        graph,
        skipped,
        audit,
    } = out;
    stage_door_edges(StageDoorArgs {
        content: world.door_content(),
        gates: DoorGates {
            collision: world.collision,
            observable: gates,
        },
        graph,
        skipped,
        audit,
        quests: inputs.quests,
        shadow,
    });
    scripted_climb_edges(world, graph, skipped);
    if inputs.game_data.is_some_and(|data| data.revision() == 377) {
        supplemental_edges_377(world, graph, skipped);
    }
    teleport_edges(world.content_root, graph, skipped);
    apply_members_guards(&MembersGuards::from_content(world.content_root), graph);
}

/// Canonical order, lever-gate state tables, approaches and the edge index.
fn finish(
    world: LocWorld<'_>,
    out: Derived,
    lever_state: LeverGateBake,
) -> (TransportGraph, HashMap<&'static str, usize>, VarpGateAudit) {
    let Derived {
        mut graph,
        mut skipped,
        audit,
    } = out;
    graph.edges.sort_by(edge_order);
    graph.teleports.sort_by(edge_order);
    graph.state = if lever_state.is_empty() {
        None
    } else {
        match lever_state.finish(&graph) {
            Some(tables) => Some(tables),
            None => {
                let before = graph.edges.len();
                graph.edges.retain(|edge| edge.extra.is_none());
                bump(
                    &mut skipped,
                    SKIP_LEVER_GATE_STATE,
                    before - graph.edges.len(),
                );
                None
            }
        }
    };
    graph.approaches = graph
        .edges
        .iter()
        .map(|edge| edge_approach(edge, world.positions, world.loc_defs))
        .collect();
    graph.rebuild_index(world.collision);
    (graph, skipped, audit)
}

/// The walk approach of a ladder, stair, agility or spirit-tree edge: the
/// footprint and angle of the placement on the edge's tile.
fn edge_approach(
    edge: &TransportEdge,
    positions: &HashMap<i32, Vec<Placement>>,
    loc_defs: &LocDefs,
) -> Option<api::query::loc_approach::LocApproach> {
    if !matches!(
        edge.kind,
        TransportKind::Ladder
            | TransportKind::Stairs
            | TransportKind::AgilityShortcut
            | TransportKind::SpiritTree
    ) {
        return None;
    }
    let placement = positions.get(&edge.loc_id)?.iter().find(|loc| {
        loc.x == edge.at.x
            && loc.z == edge.at.z
            && loc.level == edge.at.level
            && matches!(loc.shape, 10 | 11 | 22)
    })?;
    let def = loc_defs.loc(edge.loc_id)?;
    Some(
        api::query::loc_approach::LocApproach::from_loc_def(
            def.width,
            def.length,
            placement.angle,
            def.force_approach,
        )
        .expect("cache footprint dimensions fit in a byte"),
    )
}

/// Canonical pack order: by kind, loc and interact tile, then by every other
/// packed field. Jewellery rubs and spirit-tree destinations are the
/// exception: their relative order is the script's dialog choice order that
/// the traveller answers by position (`dest_dialog_choice`), so a sibling
/// family compares equal and the stable sort keeps the emitted order.
pub(super) fn edge_order(a: &TransportEdge, b: &TransportEdge) -> std::cmp::Ordering {
    fn tile(t: WorldTile) -> (i32, i32, i32) {
        (t.level, t.x, t.z)
    }
    fn rest(e: &TransportEdge) -> impl Ord + '_ {
        (
            tile(e.to),
            e.takeoff.map(tile),
            (e.option, e.ticks, e.dir.map(|d| d as u8), e.open_loc_id),
            (
                &e.skill_req,
                &e.item_req,
                &e.consumed_req,
                &e.item_returns,
                &e.quest_req,
            ),
            (
                &e.varp_req,
                &e.worn_req,
                &e.worn_all_req,
                &e.forbidden_held,
                &e.forbidden_worn,
                e.members_req,
                e.wildy_cap,
            ),
            &e.quest_gates,
        )
    }
    let family = (a.kind as u8, a.loc_id, tile(a.at)).cmp(&(b.kind as u8, b.loc_id, tile(b.at)));
    let dialog_ordered = match a.kind {
        TransportKind::Teleport => a.loc_id > 0,
        TransportKind::SpiritTree => true,
        _ => false,
    };
    if family.is_ne() || dialog_ordered {
        return family;
    }
    rest(a).cmp(&rest(b))
}

pub(super) fn report(
    content_root: &Path,
    graph: &TransportGraph,
    skipped: &HashMap<&'static str, usize>,
) {
    let mut by_kind: HashMap<TransportKind, usize> = HashMap::new();
    for e in &graph.edges {
        *by_kind.entry(e.kind).or_default() += 1;
    }
    let spell_teles = graph
        .teleports
        .iter()
        .filter(|e| !e.skill_req.is_empty())
        .count();
    let jewel_teles = graph.teleports.len() - spell_teles;
    eprintln!(
        "derive_transports({}): {} edges ({} doors, {} ladders, {} stairs, {} agility shortcuts, {} boats, {} gliders, {} spirit trees, {} npc hops); {} teleports ({} spells, {} jewellery); {} skipped rows",
        content_root.display(),
        graph.edges.len(),
        by_kind.get(&TransportKind::Door).copied().unwrap_or(0),
        by_kind.get(&TransportKind::Ladder).copied().unwrap_or(0),
        by_kind.get(&TransportKind::Stairs).copied().unwrap_or(0),
        by_kind.get(&TransportKind::AgilityShortcut).copied().unwrap_or(0),
        by_kind.get(&TransportKind::Boat).copied().unwrap_or(0),
        by_kind.get(&TransportKind::Glider).copied().unwrap_or(0),
        by_kind.get(&TransportKind::SpiritTree).copied().unwrap_or(0),
        by_kind.get(&TransportKind::Npc).copied().unwrap_or(0),
        graph.teleports.len(),
        spell_teles,
        jewel_teles,
        skipped.values().sum::<usize>(),
    );
    let mut reasons: Vec<_> = skipped.keys().collect();
    reasons.sort();
    for r in reasons {
        eprintln!("derive_transports: skipped {}: {}", skipped[r], r);
    }
}
