use std::collections::HashMap;
use std::fs;
use std::path::Path;

use api::obj_names::LocDefView;
use api::query::loc_approach::LocApproach;
use api::selected::{FactKey, QuestGate};
use nav_planner::quest_gates::QuestGates;
use nav_planner::transport::{
    DoorDir, TransportEdge, TransportGraphBuilder as TransportGraph, TransportKind,
};

use super::*;

mod config;
use config::{unique_constant, unique_loc_config, unique_pack_id};

const SKIP_GATE_CONFIG: &str = "Legends gate config or placement was not usable";
const SKIP_GATE_QUEST: &str = "Legends quest facts are missing or inconsistent";
const SKIP_JUNGLE_CONFIG: &str = "Legends jungle loc config or placement was not usable";
const SKIP_JUNGLE_GEOMETRY: &str = "Legends jungle crossing has no standable landing";
const SKIP_JUNGLE_TOOLS: &str = "Legends jungle item or tool facts are incomplete";
const SKIP_JUNGLE_QUEST: &str = "Legends quest facts were unavailable";

const LEGENDS_GATE_LOCATIONS: [GateLoc; 2] = [
    GateLoc {
        name: "legendsguildgatel",
    },
    GateLoc {
        name: "legendsguildgater",
    },
];

// Trees roll after five ticks; bushes roll after three ticks.
const JUNGLE_LOCS: [JungleLoc; 5] = [
    JungleLoc {
        name: "kharazi_jungle_tree_logs",
        ticks: 5,
    },
    JungleLoc {
        name: "kharazi_jungle_tree1",
        ticks: 5,
    },
    JungleLoc {
        name: "kharazi_jungle_tree2",
        ticks: 5,
    },
    JungleLoc {
        name: "kharazi_jungle_plant1",
        ticks: 3,
    },
    JungleLoc {
        name: "kharazi_jungle_plant2",
        ticks: 3,
    },
];

const JUNGLE_MAPS: [&str; 2] = ["thkaramjamap", "thkaramjamapcomp"];
const AXES: [&str; 7] = [
    "rune_axe",
    "adamant_axe",
    "mithril_axe",
    "black_axe",
    "steel_axe",
    "iron_axe",
    "bronze_axe",
];
const MACHETTE: &str = "machette";
const MAP_BLOCKED_MASK: u32 = 0x240100;
const LEGENDS_CONFIG: &str = "quests/quest_legends/configs/quest_legends.loc";

#[derive(Clone, Copy)]
struct GateLoc {
    name: &'static str,
}

#[derive(Clone, Copy)]
struct JungleLoc {
    name: &'static str,
    ticks: i32,
}

/// The shared read-only inputs of the legends producers.
#[derive(Clone, Copy)]
struct LegendsSite<'a> {
    content_root: &'a Path,
    positions: &'a HashMap<i32, Vec<Placement>>,
    loc_defs: &'a LocDefs,
    collision: &'a WorldCollision,
}

/// A gate's loc id, the open loc it becomes, its tile and its wall direction.
type GateSite = (i32, i32, WorldTile, DoorDir);

#[derive(Clone, Copy)]
struct JungleCrossing {
    loc_id: i32,
    at: WorldTile,
    takeoff: WorldTile,
    to: WorldTile,
    ticks: i32,
}

#[derive(Clone, Copy)]
struct JungleToolOptions<'a> {
    machette: i32,
    machette_wearable: bool,
    axes: &'a [i32],
    worn_axes: &'a [i32],
}

/// The resolved jungle tools: the machette, the axes and their worn subset.
struct JungleTools {
    machette: i32,
    machette_wearable: bool,
    axes: Vec<i32>,
    worn_axes: Vec<i32>,
    map_ids: Vec<i32>,
}

/// One jungle loc placed on the map, with its config-checked def.
#[derive(Clone, Copy)]
struct JungleSpot<'d> {
    loc: JungleLoc,
    id: i32,
    def: &'d LocDefView,
}

/// Everything one jungle pass reads.
struct JungleRun<'a> {
    site: LegendsSite<'a>,
    loc_ids: Vec<(JungleLoc, i32)>,
    tools: JungleToolOptions<'a>,
    map_ids: &'a [i32],
    quest: Option<LegendsQuest>,
}

#[derive(Clone, Copy)]
struct JungleToolUse {
    machette_worn: bool,
    axe: JungleAxeUse,
}

#[derive(Clone, Copy)]
enum JungleAxeUse {
    Carried(i32),
    Worn,
}

struct LegendsQuest {
    quest: FactKey,
    signal: FactKey,
    started_min: i32,
}

#[derive(Default)]
struct LocConfigBuilder {
    op1: Vec<String>,
    active: Vec<String>,
    blockwalk: Vec<String>,
    next_stage: Vec<String>,
}

#[derive(Debug)]
struct LocConfig {
    op1: String,
    active: Option<String>,
    blockwalk: Option<String>,
    next_stage: String,
}

pub(super) fn legends_edges(
    world: LocWorld<'_>,
    quests: Option<&QuestSource<'_>>,
    graph: &mut TransportGraph,
    skipped: &mut HashMap<&'static str, usize>,
) {
    let LocWorld {
        content_root,
        positions,
        loc_defs,
        collision,
        ..
    } = world;
    let site = LegendsSite {
        content_root,
        positions,
        loc_defs,
        collision,
    };
    if let Some(quest) = legends_quest(content_root, quests) {
        gate_edges(site, graph, skipped, &quest);
    } else {
        bump(skipped, SKIP_GATE_QUEST, 1);
    }
    jungle_edges(site, graph, skipped, quests);
}

fn gate_edges(
    site: LegendsSite<'_>,
    graph: &mut TransportGraph,
    skipped: &mut HashMap<&'static str, usize>,
    quest: &LegendsQuest,
) {
    let Some(gates) = gate_sites(site) else {
        bump(skipped, SKIP_GATE_CONFIG, 1);
        return;
    };
    // Varp 139 is not sent to the live client. Require typed progress evidence.
    let Ok(quest_gates) = QuestGates::new([QuestGate::Window(api::selected::StageWindow {
        quest: quest.quest.clone(),
        signal: quest.signal.clone(),
        values: api::selected::InclusiveRange {
            min: Some(quest.started_min),
            max: None,
        },
    })]) else {
        bump(skipped, SKIP_GATE_QUEST, 1);
        return;
    };
    let directions = push_gate_edges(graph, site.collision, &gates, &quest_gates);
    if directions != LEGENDS_GATE_LOCATIONS.len() * 2 {
        bump(
            skipped,
            SKIP_GATE_CONFIG,
            LEGENDS_GATE_LOCATIONS.len() * 2 - directions,
        );
    }
}

/// Every legends gate's site, or `None` when any gate is unusable.
fn gate_sites(site: LegendsSite<'_>) -> Option<Vec<GateSite>> {
    LEGENDS_GATE_LOCATIONS
        .iter()
        .map(|&gate| gate_site(site, gate))
        .collect()
}

fn gate_site(site: LegendsSite<'_>, gate: GateLoc) -> Option<GateSite> {
    let id = unique_pack_id(site.content_root, "loc.pack", gate.name)?;
    let config = unique_loc_config(site.content_root, LEGENDS_CONFIG, gate.name)?;
    if config.op1 != "Open"
        || config.active.as_deref() != Some("yes")
        || config.next_stage.is_empty()
    {
        return None;
    }
    let open_loc_id = unique_pack_id(site.content_root, "loc.pack", &config.next_stage)?;
    let Some([placement]) = site.positions.get(&id).map(Vec::as_slice) else {
        return None;
    };
    if placement.shape != LocShape::WALL_STRAIGHT {
        return None;
    }
    let angle_dir = door_dir(placement.angle)?;
    let at = WorldTile {
        x: placement.x,
        z: placement.z,
        level: placement.level,
    };
    Some((id, open_loc_id, at, angle_dir))
}

/// Push both directions of every gate that has a standable landing; returns
/// how many directions were pushed.
fn push_gate_edges(
    graph: &mut TransportGraph,
    collision: &WorldCollision,
    gates: &[GateSite],
    quest_gates: &QuestGates,
) -> usize {
    let mut directions = 0;
    for &(id, open_loc_id, at, angle_dir) in gates {
        for dir in [angle_dir, opposite(angle_dir)] {
            let Some(to) = straight_door_landing(at, angle_dir, dir, collision) else {
                continue;
            };
            graph
                .edges
                .push(gate_edge(at, to, id, dir, open_loc_id, quest_gates));
            directions += 1;
        }
    }
    directions
}

/// One gate traversal edge, gated by the quest window.
fn gate_edge(
    at: WorldTile,
    to: WorldTile,
    id: i32,
    dir: DoorDir,
    open_loc_id: i32,
    quest_gates: &QuestGates,
) -> TransportEdge {
    TransportEdge {
        extra: None,
        kind: TransportKind::Door,
        at,
        to,
        takeoff: None,
        player_delta: None,
        loc_id: id,
        option: 1,
        ticks: 1,
        dir: Some(dir),
        open_loc_id: Some(open_loc_id),
        skill_req: vec![],
        item_req: vec![],
        consumed_req: vec![],
        item_returns: vec![],
        quest_req: vec![],
        varp_req: vec![],
        worn_req: vec![],
        worn_all_req: vec![],
        forbidden_held: vec![],
        forbidden_worn: vec![],
        members_req: false,
        wildy_cap: None,
        quest_gates: Some(quest_gates.clone()),
    }
}

fn jungle_edges(
    site: LegendsSite<'_>,
    graph: &mut TransportGraph,
    skipped: &mut HashMap<&'static str, usize>,
    quests: Option<&QuestSource<'_>>,
) {
    if site.collision.flags.is_none() {
        bump(skipped, SKIP_JUNGLE_GEOMETRY, 1);
        return;
    }
    let Some(tools) = resolve_jungle_tools(site.content_root, skipped) else {
        return;
    };
    let quest = legends_quest(site.content_root, quests);
    if quest.is_none() {
        bump(skipped, SKIP_JUNGLE_QUEST, 1);
    }
    let run = JungleRun {
        site,
        loc_ids: resolve_jungle_locs(site.content_root),
        tools: JungleToolOptions {
            machette: tools.machette,
            machette_wearable: tools.machette_wearable,
            axes: &tools.axes,
            worn_axes: &tools.worn_axes,
        },
        map_ids: &tools.map_ids,
        quest,
    };
    for &(loc, id) in &run.loc_ids {
        run.loc(loc, id, graph, skipped);
    }
}

/// The machette, axes and map items the jungle crossings may require. `None`
/// when a required tool is missing from the pack.
fn resolve_jungle_tools(
    content_root: &Path,
    skipped: &mut HashMap<&'static str, usize>,
) -> Option<JungleTools> {
    let mut map_ids = JUNGLE_MAPS
        .iter()
        .filter_map(|&name| unique_pack_id(content_root, "obj.pack", name))
        .collect::<Vec<_>>();
    let machette = unique_pack_id(content_root, "obj.pack", MACHETTE);
    let resolved_axes = AXES
        .iter()
        .filter_map(|&name| Some((name, unique_pack_id(content_root, "obj.pack", name)?)))
        .collect::<Vec<_>>();
    if map_ids.is_empty() || machette.is_none() || resolved_axes.is_empty() {
        bump(skipped, SKIP_JUNGLE_TOOLS, 1);
        return None;
    }
    let machette_id = machette?;
    let (machette_wearable, worn_axes) = right_hand_worn(content_root, machette_id, &resolved_axes);
    let mut axes = resolved_axes.iter().map(|&(_, id)| id).collect::<Vec<_>>();
    axes.sort_unstable();
    map_ids.sort_unstable();
    Some(JungleTools {
        machette: machette_id,
        machette_wearable,
        axes,
        worn_axes,
        map_ids,
    })
}

/// Whether the machette and each axe are worn in the right hand, and the
/// worn axes in sorted order.
fn right_hand_worn(
    content_root: &Path,
    machette_id: i32,
    axes: &[(&str, i32)],
) -> (bool, Vec<i32>) {
    let constants = script_constants(content_root);
    let objects = std::iter::once((MACHETTE.to_string(), machette_id))
        .chain(axes.iter().map(|&(name, id)| (name.to_string(), id)))
        .collect::<HashMap<_, _>>();
    let worn_slots = stage_doors::worn_slot_facts(content_root, &objects, &constants);
    let right_hand = constants.get("wearpos_rhand").copied();
    let worn = |id: &i32| match right_hand {
        Some(slot) => worn_slots.get(id) == Some(&slot),
        None => false,
    };
    let machette_wearable = worn(&machette_id);
    let mut worn_axes = axes
        .iter()
        .map(|&(_, id)| id)
        .filter(|id| worn(id))
        .collect::<Vec<_>>();
    worn_axes.sort_unstable();
    (machette_wearable, worn_axes)
}

/// The jungle locs that resolve to a unique pack id.
fn resolve_jungle_locs(content_root: &Path) -> Vec<(JungleLoc, i32)> {
    JUNGLE_LOCS
        .iter()
        .filter_map(|loc| Some((*loc, unique_pack_id(content_root, "loc.pack", loc.name)?)))
        .collect()
}

impl JungleRun<'_> {
    /// One jungle loc: its chop-down config, then each of its placements.
    fn loc(
        &self,
        loc: JungleLoc,
        id: i32,
        graph: &mut TransportGraph,
        skipped: &mut HashMap<&'static str, usize>,
    ) {
        let Some(config) = unique_loc_config(self.site.content_root, LEGENDS_CONFIG, loc.name)
        else {
            bump(skipped, SKIP_JUNGLE_CONFIG, 1);
            return;
        };
        if config.op1 != "Chop-down" || config.blockwalk.as_deref() != Some("no") {
            bump(skipped, SKIP_JUNGLE_CONFIG, 1);
            return;
        }
        let Some(def) = self.site.loc_defs.loc(id) else {
            bump(skipped, SKIP_JUNGLE_CONFIG, 1);
            return;
        };
        let spot = JungleSpot { loc, id, def };
        for placement in self.site.positions.get(&id).into_iter().flatten() {
            self.placement(spot, placement, graph, skipped);
        }
    }

    /// Emit the crossings of one placed jungle loc over every open takeoff.
    fn placement(
        &self,
        spot: JungleSpot<'_>,
        placement: &Placement,
        graph: &mut TransportGraph,
        skipped: &mut HashMap<&'static str, usize>,
    ) {
        if placement.shape != LocShape::CENTREPIECE_STRAIGHT {
            bump(skipped, SKIP_JUNGLE_GEOMETRY, 1);
            return;
        }
        let at = WorldTile {
            x: placement.x,
            z: placement.z,
            level: placement.level,
        };
        let Some(approach) = LocApproach::from_loc_def(
            spot.def.width,
            spot.def.length,
            placement.angle,
            spot.def.force_approach,
        ) else {
            bump(skipped, SKIP_JUNGLE_GEOMETRY, 1);
            return;
        };
        let mut emitted = false;
        for takeoff in takeoff_stands(self.site.collision, at, &approach) {
            let Some(to) = jungle_landing(takeoff, at) else {
                continue;
            };
            if !self.landing_open(to) {
                continue;
            }
            let before = graph.edges.len();
            let crossing = JungleCrossing {
                loc_id: spot.id,
                at,
                takeoff,
                to,
                ticks: spot.loc.ticks,
            };
            emit_jungle_variants(
                graph,
                crossing,
                self.tools,
                self.map_ids,
                self.quest.as_ref(),
            );
            emitted |= graph.edges.len() > before;
        }
        if !emitted {
            bump(skipped, SKIP_JUNGLE_GEOMETRY, 1);
        }
    }

    /// Whether a crossing may land on `to`. The handler permits a blocked
    /// landing only when another active jungle loc occupies it; model that
    /// successful roll.
    fn landing_open(&self, to: WorldTile) -> bool {
        let collision = self.site.collision;
        let map_blocked = collision.flag(to.x, to.z, to.level) & MAP_BLOCKED_MASK != 0;
        let destination_is_jungle = self
            .loc_ids
            .iter()
            .any(|(_, candidate_id)| self.is_placed_at(*candidate_id, to));
        if map_blocked && !destination_is_jungle {
            return false;
        }
        collision.standable(to) || destination_is_jungle
    }

    fn is_placed_at(&self, id: i32, tile: WorldTile) -> bool {
        self.site
            .positions
            .get(&id)
            .into_iter()
            .flatten()
            .any(|p| p.x == tile.x && p.z == tile.z && p.level == tile.level)
    }
}

/// The standable tiles a jungle loc can be operated from, in sorted order.
fn takeoff_stands(
    collision: &WorldCollision,
    at: WorldTile,
    approach: &LocApproach,
) -> Vec<WorldTile> {
    let mut stands = Vec::new();
    for x in at.x - 1..=at.x + i32::from(approach.width) {
        for z in at.z - 1..=at.z + i32::from(approach.length) {
            let stand = WorldTile {
                x,
                z,
                level: at.level,
            };
            if stand != at
                && collision.standable(stand)
                && approach.can_operate(
                    at,
                    stand,
                    collision.walkable_word(x, z, stand.level) as i32,
                )
            {
                stands.push(stand);
            }
        }
    }
    stands.sort_unstable_by_key(|stand| (stand.level, stand.x, stand.z));
    stands.dedup();
    stands
}

fn emit_jungle_variants(
    graph: &mut TransportGraph,
    crossing: JungleCrossing,
    tools: JungleToolOptions<'_>,
    map_ids: &[i32],
    quest: Option<&LegendsQuest>,
) {
    for &map_id in map_ids {
        emit_jungle_unlock_variants(graph, crossing, tools, JungleUnlock::Item(map_id));
    }
    if let Some(quest) = quest {
        let completed_gate = QuestGates::new([QuestGate::Complete(quest.quest.clone())]).ok();
        if let Some(completed_gate) = completed_gate.as_ref() {
            emit_jungle_unlock_variants(
                graph,
                crossing,
                tools,
                JungleUnlock::Complete(completed_gate),
            );
        }
    }
}

fn emit_jungle_unlock_variants(
    graph: &mut TransportGraph,
    crossing: JungleCrossing,
    tools: JungleToolOptions<'_>,
    unlock: JungleUnlock<'_>,
) {
    for machette_worn in [false, true] {
        if machette_worn && !tools.machette_wearable {
            continue;
        }
        for &axe in tools.axes {
            push_jungle_edge(
                graph,
                crossing,
                tools,
                JungleToolUse {
                    machette_worn,
                    axe: JungleAxeUse::Carried(axe),
                },
                unlock,
            );
        }
        if !tools.worn_axes.is_empty() && !machette_worn {
            push_jungle_edge(
                graph,
                crossing,
                tools,
                JungleToolUse {
                    machette_worn,
                    axe: JungleAxeUse::Worn,
                },
                unlock,
            );
        }
    }
}

fn push_jungle_edge(
    graph: &mut TransportGraph,
    crossing: JungleCrossing,
    tools: JungleToolOptions<'_>,
    tool_use: JungleToolUse,
    unlock: JungleUnlock<'_>,
) {
    let mut item_req = Vec::with_capacity(3);
    let worn_req = match tool_use.axe {
        JungleAxeUse::Carried(axe) => {
            item_req.push((axe, 1));
            Vec::new()
        }
        JungleAxeUse::Worn => tools.worn_axes.to_vec(),
    };
    if !tool_use.machette_worn {
        item_req.push((tools.machette, 1));
    }
    let quest_gates = match unlock {
        JungleUnlock::Item(id) => {
            item_req.push((id, 1));
            None
        }
        JungleUnlock::Complete(gates) => Some(gates.clone()),
    };
    item_req.sort_unstable();
    let worn_all_req = if tool_use.machette_worn {
        vec![tools.machette]
    } else {
        Vec::new()
    };
    graph.edges.push(TransportEdge {
        extra: None,
        kind: TransportKind::AgilityShortcut,
        at: crossing.at,
        to: crossing.to,
        takeoff: Some(crossing.takeoff),
        player_delta: None,
        loc_id: crossing.loc_id,
        option: 1,
        ticks: crossing.ticks,
        dir: None,
        open_loc_id: None,
        skill_req: vec![],
        item_req,
        consumed_req: vec![],
        item_returns: vec![],
        quest_req: vec![],
        varp_req: vec![],
        worn_req,
        worn_all_req,
        forbidden_held: vec![],
        forbidden_worn: vec![],
        members_req: false,
        wildy_cap: None,
        quest_gates,
    });
}

#[derive(Clone, Copy)]
enum JungleUnlock<'a> {
    Item(i32),
    Complete(&'a QuestGates),
}

fn jungle_landing(takeoff: WorldTile, at: WorldTile) -> Option<WorldTile> {
    let dx = at.x.checked_sub(takeoff.x)?;
    let dz = at.z.checked_sub(takeoff.z)?;
    let dir = if dx > 0 {
        if dz.abs() > dx.abs() {
            if dz > 0 {
                DoorDir::N
            } else {
                DoorDir::S
            }
        } else {
            DoorDir::E
        }
    } else if dz.abs() > dx.abs() {
        if dz > 0 {
            DoorDir::N
        } else {
            DoorDir::S
        }
    } else {
        DoorDir::W
    };
    let (x, z) = dir_delta(dir);
    Some(WorldTile {
        x: takeoff.x.checked_add(x.checked_mul(2)?)?,
        z: takeoff.z.checked_add(z.checked_mul(2)?)?,
        level: takeoff.level,
    })
}

fn legends_quest(content_root: &Path, quests: Option<&QuestSource<'_>>) -> Option<LegendsQuest> {
    let quests = quests?;
    let started = unique_constant(
        content_root,
        "quests/quest_legends/configs/quest_legends.constant",
        "legends_not_started",
    )?;
    let complete = unique_constant(
        content_root,
        "general/configs/quest.constant",
        "legends_complete",
    )?;
    let varp_id = unique_pack_id(content_root, "varp.pack", "legendsquest")?;
    let matching = quests
        .facts
        .rows
        .iter()
        .filter(|row| row.id == "legends" || row.varp == "legendsquest" || row.varp_id == varp_id)
        .collect::<Vec<_>>();
    let [row] = matching.as_slice() else {
        return None;
    };
    if row.id != "legends"
        || row.varp != "legendsquest"
        || row.varp_id != varp_id
        || row.complete != complete
        || !row.unknown_sides.is_empty()
    {
        return None;
    }
    let started_min = started.checked_add(1)?;
    Some(LegendsQuest {
        quest: FactKey::new(&row.id),
        signal: FactKey::new(&row.varp),
        started_min,
    })
}

fn script_constants(content_root: &Path) -> HashMap<String, i32> {
    super::script_constants(content_root)
}
