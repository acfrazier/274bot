use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use api::obj_names::LocDefs;
use api::snapshot::WorldTile;
use client::config::LocType;
use client::dash3d::{CollisionFlag, LocShape};
use nav_planner::collision::WorldCollision;
use nav_planner::transport::{
    DoorDir, TransportEdge, TransportGraphBuilder as TransportGraph, TransportKind,
    WildernessRules, WildernessZone, CELLAR_SHIFT, SHILO_CART_ROUTES, WEB_USE_OPTION,
};
use rs2vm::profile::EngineProfile;
use rs2vm::program::{LoadError as ProgramLoadError, Program};

use crate::pack::{parse_door_config, parse_door_config_ids, parse_door_open_ids};

mod brass_key;
mod condparse;
mod door_members;
mod doors;
mod gates;
mod gliders;
mod index;
mod legends;
mod lever_gates;
mod levers;
mod magic_guild;
mod membergate;
mod members_guard;
mod nav_shadow;
mod nav_world;
mod npc_hops;
mod observable;
mod quest_doors;
mod ranging_guild;
mod rs2_syntax;
#[cfg(test)]
mod rs2vm_engine_oracles;
mod script_text;
mod scripted_doors;
mod shortcuts;
mod spirit_trees;
mod stage_doors;
mod static_routes;
mod teleports;
mod toll;
mod vertical;
mod webs;
mod wilderness;
mod zanaris;
pub(crate) use nav_shadow::NavShadow;

/// Failures while loading or serializing an optional interpreter shadow.
#[derive(Debug, thiserror::Error)]
pub enum NavShadowError {
    /// The engine bytecode or config input failed to load.
    #[error("load interpreter program: {0}")]
    Program(#[source] ProgramLoadError),
    /// The map data could not form the shadow's base world.
    #[error("load shadow navigation world: {detail}")]
    World { detail: String },
    /// The shadow result could not be encoded as JSON.
    #[error("serialize nav-shadow report: {0}")]
    Serialize(#[source] serde_json::Error),
    /// The requested engine revision has no interpreter profile.
    #[error("unsupported nav-shadow revision {revision}")]
    UnsupportedRevision { revision: u16 },
}

/// Load the interpreter program and immutable map world for one shadow run.
pub(crate) fn load_nav_shadow(
    engine: &Path,
    content_root: &Path,
    maps_dir: &Path,
    loc_types: &[LocType],
    client_varbits: &[u8],
    revision: u16,
) -> Result<NavShadow, NavShadowError> {
    let program =
        Program::load(engine, content_root, client_varbits).map_err(NavShadowError::Program)?;
    let world = nav_world::NavWorld::load(maps_dir, content_root, loc_types).map_err(|source| {
        NavShadowError::World {
            detail: source.to_string(),
        }
    })?;
    let profile = match revision {
        274 => EngineProfile::R274,
        289 => EngineProfile::R289,
        377 => EngineProfile::R377,
        revision => return Err(NavShadowError::UnsupportedRevision { revision }),
    };
    Ok(NavShadow::new(
        program,
        world,
        profile,
        revision,
        content_root,
    ))
}

use brass_key::*;
use condparse::{
    arm_opens_directly, body_labels, check_axis_def, check_axis_or_proc, if_head_and_arm,
    proc_bitfield_varp, proc_bodies, script_blocks, script_header, script_varp_gate,
    top_level_statements,
};
use door_members::*;
use doors::*;
use gates::*;
use gliders::*;
use index::*;
pub(crate) use index::{
    loc_ids_by_name, loc_positions, npc_positions, visit_loc_configs, Placement,
};
use legends::*;
use lever_gates::*;
use levers::*;
use magic_guild::*;
use membergate::*;
pub(crate) use members_guard::require_members_guards;
use members_guard::{apply_members_guards, MembersGuards};
use npc_hops::*;
pub(crate) use observable::{assert_transmitted_varp_reqs, VarpGateAudit};
use observable::{JournalLinks, ObservableGates};
use quest_doors::*;
use ranging_guild::*;
use script_text::*;
use scripted_doors::*;
use shortcuts::*;
use spirit_trees::*;
use stage_doors::*;
use static_routes::*;
use teleports::*;
use toll::*;
use vertical::*;
use webs::*;
pub(crate) use wilderness::require_wilderness_teleport_legality;
use wilderness::*;
use zanaris::*;

#[cfg(test)]
#[path = "transport_tests.rs"]
mod tests;

pub(crate) struct QuestSource<'a> {
    pub(crate) facts: &'a api::game_data::QuestIdentityFacts,
}

pub fn derive_transports(
    content_root: &Path,
    loc_defs: &LocDefs,
    collision: &WorldCollision,
) -> TransportGraph {
    derive_transports_with_audit(content_root, loc_defs, collision, None, None, None, None).0
}
/// Derive the graph, gate accounting, and optional non-mutating interpreter report.
pub(crate) fn derive_transports_for_bake(
    content_root: &Path,
    loc_defs: &LocDefs,
    collision: &WorldCollision,
    door_configs: (&HashSet<i32>, &[PathBuf]),
    quests: Option<&QuestSource<'_>>,
    game_data: &api::game_data::SelectedGameData,
    shadow: Option<NavShadow>,
) -> Result<(TransportGraph, VarpGateAudit, Option<String>), NavShadowError> {
    let mut shadow = shadow;
    let (graph, skipped, audit) = derive_transports_with_audit(
        content_root,
        loc_defs,
        collision,
        Some(door_configs),
        quests,
        Some(game_data),
        shadow.as_mut(),
    );
    report(content_root, &graph, &skipped);
    let shadow_report = shadow
        .map(NavShadow::finish)
        .transpose()
        .map_err(NavShadowError::Serialize)?;
    Ok((graph, audit, shadow_report))
}

#[cfg(test)]
fn derive_transports_with_skips(
    content_root: &Path,
    loc_defs: &LocDefs,
    collision: &WorldCollision,
) -> (TransportGraph, HashMap<&'static str, usize>) {
    let (graph, skipped, _) =
        derive_transports_with_audit(content_root, loc_defs, collision, None, None, None, None);
    (graph, skipped)
}

/// The content indexes every loc-backed door producer reads.
#[derive(Clone, Copy)]
struct DoorContent<'a> {
    content_root: &'a Path,
    ids: &'a HashMap<String, i32>,
    positions: &'a HashMap<i32, Vec<Placement>>,
    loc_defs: &'a LocDefs,
}

/// The collision and observable gates a door producer checks crossings against.
#[derive(Clone, Copy)]
struct DoorGates<'a> {
    collision: &'a WorldCollision,
    observable: &'a ObservableGates,
}

fn derive_transports_with_audit(
    content_root: &Path,
    loc_defs: &LocDefs,
    collision: &WorldCollision,
    preloaded_doors: Option<(&HashSet<i32>, &[PathBuf])>,
    quests: Option<&QuestSource<'_>>,
    game_data: Option<&api::game_data::SelectedGameData>,
    shadow: Option<&mut NavShadow>,
) -> (TransportGraph, HashMap<&'static str, usize>, VarpGateAudit) {
    let mut graph = TransportGraph::default();
    let mut skipped: HashMap<&'static str, usize> = HashMap::new();
    let mut audit = VarpGateAudit::default();
    let gates = ObservableGates::from_content(content_root, quests);

    let ids = loc_ids_by_name(content_root);
    let positions = loc_positions(content_root);

    door_edges(
        DoorContent {
            content_root,
            ids: &ids,
            positions: &positions,
            loc_defs,
        },
        DoorGates {
            collision,
            observable: &gates,
        },
        &mut graph,
        &mut skipped,
        &mut audit,
        preloaded_doors,
    );
    brass_key_door_edges(
        content_root,
        &ids,
        &positions,
        &mut graph,
        &mut skipped,
        collision,
    );
    membergate_edges(content_root, &ids, &mut graph, &mut skipped, collision);
    magicguild_door_edges(
        content_root,
        &ids,
        &positions,
        &mut graph,
        collision,
        &mut skipped,
    );
    rangingguild_door_edges(content_root, &ids, &positions, &mut graph, &mut skipped);
    scripted_door_edges(
        content_root,
        &ids,
        &positions,
        &mut graph,
        collision,
        &mut skipped,
    );
    ladder_stair_edges(
        content_root,
        &ids,
        &positions,
        loc_defs,
        collision,
        &mut graph,
        &mut skipped,
    );
    trapdoor_edges(
        content_root,
        &ids,
        &positions,
        collision,
        &mut graph,
        &mut skipped,
    );
    shortcut_edges(
        content_root,
        &ids,
        &positions,
        loc_defs,
        &mut graph,
        &mut skipped,
    );
    island_rope_edges(
        content_root,
        &ids,
        &positions,
        loc_defs,
        &mut graph,
        &mut skipped,
    );
    web_edges(
        content_root,
        &ids,
        &positions,
        &mut graph,
        collision,
        &mut skipped,
    );
    boat_edges(
        content_root,
        &mut graph,
        &gates,
        &mut audit,
        game_data,
        &mut skipped,
    );
    cart_edges(
        content_root,
        &mut graph,
        gates.completed_quest_name("zombiequeen", "zombiequeen_complete"),
        &mut skipped,
    );
    if let Some(name) = gates.completed_quest_name("runemysteries", "runemysteries_complete") {
        essence_mine_edges(&mut graph, name);
    } else {
        bump(
            &mut skipped,
            SKIP_ESSENCE_JOURNAL_NAME,
            ESSENCE_WIZARDS.len(),
        );
    }
    if let Some(name) = gates.completed_quest_name("treequest", "tree_complete") {
        elkoy_edges(&mut graph, name);
    } else {
        bump(&mut skipped, SKIP_ELKOY_JOURNAL_NAME, ELKOY_ESCORTS.len());
    }
    glider_edges(content_root, &mut graph);
    spirit_tree_edges(
        content_root,
        &ids,
        &positions,
        &mut graph,
        &mut skipped,
        &gates,
        &mut audit,
    );
    lever_edges(content_root, &ids, &positions, &mut graph, &mut skipped);
    let lever_state = lever_gate_edges(
        content_root,
        &ids,
        &positions,
        loc_defs,
        &mut graph,
        collision,
        &mut skipped,
    );
    toll_edges(
        content_root,
        &ids,
        &positions,
        &mut graph,
        collision,
        &mut skipped,
    );
    zanaris_door_edges(content_root, &ids, &positions, &mut graph, &mut skipped);
    legends_edges(
        content_root,
        &positions,
        loc_defs,
        &mut graph,
        collision,
        &mut skipped,
        quests,
    );
    // After every other loc-backed producer: a named wall or ladder opener
    // no producer above admitted is evaluated per crossing.
    stage_door_edges(
        DoorContent {
            content_root,
            ids: &ids,
            positions: &positions,
            loc_defs,
        },
        DoorGates {
            collision,
            observable: &gates,
        },
        &mut graph,
        &mut skipped,
        &mut audit,
        quests,
        shadow,
    );
    scripted_climb_edges(
        content_root,
        &ids,
        &positions,
        loc_defs,
        collision,
        &mut graph,
        &mut skipped,
    );
    if game_data.is_some_and(|data| data.revision() == 377) {
        supplemental_edges_377(
            content_root,
            &ids,
            &positions,
            loc_defs,
            collision,
            &mut graph,
            &mut skipped,
        );
    }
    teleport_edges(content_root, &mut graph, &mut skipped);
    // After every producer: the members gate each edge's source handler
    // declares, read once for every kind.
    apply_members_guards(&MembersGuards::from_content(content_root), &mut graph);

    // The derivers visit hash sets and directory listings whose order varies
    // per run and per filesystem. A revision's pack must be a fixed point of
    // its inputs, so edges are put in a canonical order before indexing.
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
        .map(|edge| {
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
        })
        .collect();
    graph.rebuild_index(collision);

    (graph, skipped, audit)
}

/// Canonical pack order: by kind, loc and interact tile, then by every other
/// packed field. Jewellery rubs and spirit-tree destinations are the
/// exception: their relative order is the script's dialog choice order that
/// the traveller answers by position (`dest_dialog_choice`), so a sibling
/// family compares equal and the stable sort keeps the emitted order.
fn edge_order(a: &TransportEdge, b: &TransportEdge) -> std::cmp::Ordering {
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
// ---------------------------------------------------------------------------
// Skip reasons (m8aq strings kept verbatim where they exist there).
// ---------------------------------------------------------------------------

const SKIP_NO_RULE: &str = "no rule for this placement (script reports it unhandled)";
const SKIP_DIALOG: &str = "destination is behind a dialog";
const SKIP_HANDOFF: &str = "destination handed to another script";
const SKIP_RANDOM: &str = "destination is randomised";
const SKIP_UNPARSED: &str = "destination expression not understood";
const SKIP_DEST_OUTSIDE: &str = "destination outside the grid box";
const SKIP_SCATTER_NO_TILE: &str = "scattered landing has no walkable tile in its ring";
const SKIP_UNPRICED: &str = "no measured tick cost for this loc name";
const SKIP_NO_DOOR_CONFIGS: &str = "no door configs parsed under scripts/doors/configs";
const SKIP_TELEPORT_BAD_DEST: &str = "teleport destination does not parse";
const SKIP_TELEPORT_UNRESOLVED_RUNE: &str = "teleport rune name not in pack/obj.pack";
const SKIP_TELEPORT_UNRESOLVED_ITEM: &str = "jewellery item name not in pack/obj.pack";
const SKIP_TELEPORT_UNPROVEN_CONSUMPTION: &str = "jewellery inventory transformation is not proven";
const SKIP_WILDERNESS_RULES: &str = "wilderness level formula or zones cannot be derived";
const SKIP_TELEPORT_WILDY_CAP: &str = "teleport wilderness cap cannot be derived";
const SKIP_SPIRIT_NO_DEST: &str = "spirit tree block lists no resolvable destination";
const SKIP_ESSENCE_JOURNAL_NAME: &str =
    "Rune Mysteries journal name unresolved for essence-mine hops";
const SKIP_ELKOY_JOURNAL_NAME: &str = "Tree Gnome Village journal name unresolved for Elkoy hops";
const SKIP_SHILO_CART_JOURNAL_NAME: &str = "Shilo Village journal name unresolved for cart routes";
const SKIP_SHILO_CART_HANDLER: &str = "cart dialogue has no recognized completion-gate shape";
const SKIP_WEB_NO_FAR: &str = "slashable web has no standable far side";
const SKIP_FREE_ARM_GATE_CONFLICT: &str =
    "door reads as both a varp-gated door and a directional free arm (gate kept)";
const SKIP_GATE_MEMBER_OVERRIDE: &str =
    "closed gate member has a loc-specific open script (named override wins)";
const SKIP_GATE_MEMBER_HANDLER: &str = "closed gate category has no generic open handler";
const SKIP_GATE_MEMBER_SHAPE: &str = "closed gate member declares no Open op (unsupported shape)";
const SKIP_DOOR_SHAPE: &str =
    "door placement shape has no ~door_open crossing (wall corner/L, or a non-generic diagonal)";
const SKIP_DOOR_MEMBER_CONFLICT: &str = "closed door member is defined twice with different data";
const SKIP_DOOR_MEMBER_SHAPE: &str = "closed door member declares no Open op";
const SKIP_DOOR_MEMBER_HANDLER: &str = "closed door category has no generic open handler";
const SKIP_DOOR_MEMBER_OVERRIDE: &str =
    "closed door member has a loc-specific open script (named override wins)";
const SKIP_DOOR_MEMBER_STAGE: &str = "closed door member's next_loc_stage open leaf is unresolved";
const SKIP_SWAP_DOOR_BLOCKS: &str = "in-place swap door's open loc still blocks walk";
const SKIP_SCRIPTED_DOOR_SOURCE: &str =
    "scripted wall crossing opener is missing or declared twice, or its worn obj is unresolved";
const SKIP_STAGE_DOOR_PROCS: &str =
    "no modelled engine door open proc is defined exactly once (no stage doors)";
const SKIP_STAGE_DOOR_CONFLICT: &str =
    "named wall/ladder opener is declared more than once, unparsed, or split across aliases";
const SKIP_STAGE_DOOR_UNPROVEN: &str =
    "named wall/ladder opener never provably moves the player across (dialog, NPC, key, write, or unmodelled check)";
const SKIP_STAGE_DOOR_UNOBSERVABLE: &str =
    "named wall/ladder opener moves the player only behind a varp with no transmission or unique journal proof";
const SKIP_GATE_MEMBER_STAGE: &str =
    "closed gate member's next_loc_stage open leaf is unresolved or mismatched";
const SKIP_BRASS_KEY_SOURCE: &str = "brass-key door aliases, config, or handlers did not resolve";
const SKIP_BRASS_KEY_SHAPE: &str = "brass-key door placement is not a level-0 straight wall";
const SKIP_BRASS_KEY_ENDPOINT: &str = "brass-key door source teleport endpoint is not standable";
const SKIP_GATE_MEMBER_PAIR: &str =
    "closed gate member has no adjacent paired open-stage placement";
const SKIP_GATE_MEMBER_CONFLICT: &str = "closed gate member is defined twice with different data";
const SKIP_MEMBERGATE_HANDLER: &str = "membergate named handler is missing";
const SKIP_MEMBERGATE_CONFLICT: &str = "membergate is defined twice with different data";
const SKIP_MEMBERGATE_STAGE: &str = "membergate open leaf is unresolved or mismatched";
const SKIP_MEMBERGATE_PAIR: &str = "membergate has no complementary paired placement";
const SKIP_MEMBERGATE_SHAPE: &str = "membergate declares no Open op or the wrong closed category";
const SKIP_LEVER_SOURCE: &str = "wilderness lever script or constants did not load";
const SKIP_LEVER_ROUTE: &str = "wilderness lever oploc1 block did not resolve to a hop";
const SKIP_LEVER_GATE_PLACEMENT: &str = "state lever block has no placed lever or wall";
const SKIP_LEVER_GATE_LANDING: &str = "state lever crossing has no two standable endpoints";
const SKIP_LEVER_GATE_ZONE: &str =
    "state lever, stand or probe is more than two zones from the crossing";
const SKIP_LEVER_GATE_STAND: &str =
    "state lever has no standable tile the engine operates it from, with a walk to the crossing";
const SKIP_LEVER_GATE_NO_OPEN: &str = "state lever action does not open the crossing collaterally";
const SKIP_LEVER_GATE_LIFE: &str = "state lever walk does not fit inside the open life";
const SKIP_LEVER_GATE_STATE: &str = "state lever rows could not be indexed after sort";
const SKIP_TOLL_OBJ_PACK: &str = "toll or shantay item name missing from pack/obj.pack";
const SKIP_TOLL_CONFIG: &str = "Al Kharid border_gate.loc did not load or parse toll gates";
const SKIP_TOLL_GATE: &str = "Al Kharid border toll gate placement did not derive crossings";
const SKIP_TOLL_HENGE: &str = "Shantay henge doorway did not resolve to hops";
const SKIP_MAGICGUILD_SCRIPT: &str = "magic guild opener script did not load or parse";
const SKIP_MAGICGUILD_CONFIG: &str = "magic guild door config did not admit named doors";
const SKIP_MAGICGUILD_DOOR: &str = "magic guild door placement did not derive crossings";
const SKIP_RANGINGGUILD_CONFIG: &str = "ranging guild ranging.loc did not load or admit Open";
const SKIP_RANGINGGUILD_SCRIPT: &str = "ranging guild door opener did not parse";
const SKIP_RANGINGGUILD_PLACEMENT: &str =
    "ranging guild door placement is not the expected single diagonal";
const SKIP_ZANARIS_SOURCE: &str = "Zanaris shed door script did not load or declare oploc1";
const SKIP_ZANARIS_ROUTE: &str = "Zanaris shed door block did not resolve to a hop";
const SKIP_ISLAND_ROPE_CONFIG: &str = "shortcuts.loc did not load or admit island_rope_swing";
const SKIP_ISLAND_ROPE_PARAMS: &str = "island_rope_swing block missing start_coord or end_coord";
const SKIP_ISLAND_ROPE_JOIN: &str = "island_rope_swing placement does not join start_coord";
/// Category leaf whose handler omits the agility-10 gate (`loc_type ! tree_ropeswing2`).
const ISLAND_ROPE_RETURN: &str = "tree_ropeswing2";
const ISLAND_ROPE_CATEGORY: &str = "island_rope_swing";

/// Pack names for wilderness lever `[oploc1,*]` blocks (one skip unit each).
const WILDERNESS_LEVER_LOC_NAMES: &[&str] = &["wildinlever", "wildoutlever"];
/// Pack names for Al Kharid border toll gates (one skip unit each).
const TOLL_GATE_LOC_NAMES: &[&str] = &["border_gate_toll_left", "border_gate_toll_right"];
const SHANTAY_HENGE_LOC_NAME: &str = "shantay_pass_henge_doorway";
/// One reciprocal enter/exit pair for ranging guild door 2514.
const RANGINGGUILD_DECLARED_PAIR: usize = 1;
/// One Zanaris shed `[oploc1,zanarisdoor]` hop (per level-0 wall placement).
const ZANARIS_DECLARED_ROUTES: usize = 1;

/// m8aq `types.ts` world box: every reachable 2004 tile. Destinations
/// outside it are skipped (m8aq's `idxOf` returns -1 there).
const LEVELS: i32 = 4;
const X0: i32 = 1856;
const X1: i32 = 3648;
const Z0: i32 = 1280;
const Z1: i32 = 10368;
/// Standard RS2 skill id (Server `PlayerStat`).
const SKILL_AGILITY: i32 = 16;
/// Standard RS2 skill id for Magic (Server `PlayerStat`).
const SKILL_MAGIC: i32 = 6;
/// Standard RS2 skill ids for the guild doors (Server `PlayerStat`).
const SKILL_COOKING: i32 = 7;
const SKILL_FISHING: i32 = 10;
const SKILL_CRAFTING: i32 = 12;
/// Standard RS2 skill id for Ranged (Server `PlayerStat`).
const SKILL_RANGED: i32 = 4;
/// Teleport edges have no origin tile (cast/rubbed from anywhere); `at` is
/// a wire-only placeholder that is never indexed into
/// [`TransportGraph::at`].
const TELEPORT_PLACEHOLDER_AT: WorldTile = WorldTile {
    x: 0,
    z: 0,
    level: 0,
};
/// Spell teleport ticks: OP_BASE 1 + the `player_teleport_normal` cast
/// `p_delay(2)` (the spell's whole channel).
const SPELL_TELEPORT_TICKS: i32 = 3;
/// Jewellery rub teleport ticks: OP_BASE 1 + the rub script's `p_delay(1)`.
const JEWELLERY_TELEPORT_TICKS: i32 = 2;
/// Spirit-tree teleport ticks: OP_BASE 1 + the `spirit_tree_tele` label's
/// `p_delay(0)` (the tree's whole channel).
const SPIRIT_TREE_TICKS: i32 = 1;
/// Lever teleport ticks: OP_BASE 1 + the `p_delay(1)` + `p_delay(0)` in
/// `wilderness_lever.rs2` (the pull channel's whole channel; the once-only
/// warning dialog is execute, not search).
const LEVER_TICKS: i32 = 2;
/// Essence-mine wizard teleport ticks: OP_BASE 1 + the `p_delay(4)` in
/// `teleport_to_essence_mine` (the portal channel's whole channel).
const ESSENCE_MINE_TICKS: i32 = 5;

fn in_world_box(t: &WorldTile) -> bool {
    (0..LEVELS).contains(&t.level) && (X0..X1).contains(&t.x) && (Z0..Z1).contains(&t.z)
}

/// m8aq `packCoord`.
fn pack_coord(level: i32, x: i32, z: i32) -> i32 {
    ((level & 0x3) << 28) | ((x & 0x3fff) << 14) | (z & 0x3fff)
}

/// Engine operation cost for invoking a transport.
const OP_BASE_TICKS: i32 = 1;
/// Standard ladder extras include the arrival delay and `p_delay(0)`.
const ARRIVAL_DELAY_TICKS: i32 = 1;
const P_DELAY_BASE_TICKS: i32 = 1;
const LADDER_EXTRA_TICKS: i32 = ARRIVAL_DELAY_TICKS + P_DELAY_BASE_TICKS;

/// m8aq `costs.ts` `BY_NAME` extras (ladders/stairs/shortcuts relevant to the
/// parsed scripts). A loc name absent here is unpriced, like `SKIP_UNPRICED`.
/// Edge ticks = `OP_BASE_TICKS` + extra.
const EXTRA_TICKS: &[(&str, i32)] = &[
    // ladders.rs2: two ticks for a climb, one for a shipladder / wizard tower.
    ("ship_ladder", LADDER_EXTRA_TICKS),
    ("ship_laddertop", LADDER_EXTRA_TICKS),
    ("laddertop", LADDER_EXTRA_TICKS),
    ("ladder", LADDER_EXTRA_TICKS),
    ("laddermiddle", LADDER_EXTRA_TICKS),
    ("laddertop_directional", LADDER_EXTRA_TICKS),
    ("ladder_directional", LADDER_EXTRA_TICKS),
    ("ladder_cellar", LADDER_EXTRA_TICKS),
    ("ladder_from_cellar", LADDER_EXTRA_TICKS),
    ("ladder_from_cellar_directional", LADDER_EXTRA_TICKS),
    ("ladder_cellar_inside_down", LADDER_EXTRA_TICKS),
    // trapdoors.rs2: Open then Climb-down / p_telejump z±6400.
    ("trapdoor", 2),
    ("trapdoor_open", 2),
    ("trapdoor_level1", 2),
    ("trapdoor_open_level1", 2),
    ("phoenixladder", 2),
    ("grandtree_laddermiddle", 2),
    ("laddertop_norim", 2),
    ("shipladder_angled", 1),
    ("shipladder_top_angled", 1),
    ("wizards_tower_laddertop", 1),
    ("wizards_tower_ladder", 1),
    // stairs.rs2.
    ("stairs", 1),
    ("stairstop", 1),
    ("spookystairs", 1),
    ("spookystairstop", 1),
    ("stairs_cellar", 1),
    ("loc_1734", 1),
    ("loc_1736", 1),
    ("outdoorstairs_wooden_bottom", 1),
    ("cryptstairsdown", 1),
    ("cryptstairsup", 1),
    ("board_game_stairs_top", 1),
    ("board_game_stairs_base", 1),
    ("board_game_stairs_grey_all", 1),
    ("board_game_stairs_grey_top", 1),
    ("board_game_stairs_grey_base", 1),
    ("board_game_stairs_grey_base2", 1),
    ("yanillestairsdown", 0),
    ("yanillestairsup", 0),
    ("spiralstairs", 0),
    ("spiralstairsmiddle", 0),
    ("spiralstairstop", 0),
    ("spiralstairs_wooden", 0),
    // Revision 377 stairs.rs2 names the Lumbridge spiral staircase by id.
    // These handlers have no p_arrivedelay or p_delay, like spiralstairs above.
    ("scenery_1738", 0),
    ("scenery_1739", 0),
    ("scenery_1740", 0),
    // Revision 377 stairs.rs2:1175-1201: Wizard's Tower's direct
    // p_telejump handlers have no arrival delay or p_delay.
    ("fai_wiztower_spiralstairs", 0),
    ("fai_wiztower_spiralstairs_middle", 0),
    ("fai_wiztower_spiralstairstop", 0),
    // Miscellania castle: the same `p_arrivedelay; p_telejump(movecoord(
    // coord, 0, ±1, 0))` Climb-up/-down bodies as `spiralstairsmiddle`.
    ("spiralstairsmiddle_wooden", 0),
    ("spiralstairstop_wooden", 0),
    ("balance40up", 0),
    ("woodenstairs", 0),
    ("woodenstairstop", 0),
    // agility shortcuts.
    ("fullstyle", 1),
    ("watchshortcut", 0),
    ("castlecrumbly", 2),
    // agility_dungeon.rs2: Walk-across the Yanille balancing ledge
    // (forcemove 8 tiles + p_delay).
    ("balancing_ledge3", 8),
    // island_rope_swing: curated extra=1 (ticks=2), fullstyle exactmove
    // analogue. Source does not publish a nav extra; unmeasured.
    ("tree_ropeswing1", 1),
    ("tree_ropeswing2", 1),
    ("tree_ropeswing3", 1),
];

fn extra_ticks(name: &str) -> Option<i32> {
    EXTRA_TICKS
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, extra)| *extra)
}
fn edge_ticks(extra: i32) -> Option<i32> {
    OP_BASE_TICKS.checked_add(extra)
}

fn delay_ticks(delay: i32) -> Option<i32> {
    if delay < 0 {
        None
    } else {
        delay.checked_add(P_DELAY_BASE_TICKS)
    }
}

fn bump(skipped: &mut HashMap<&'static str, usize>, reason: &'static str, n: usize) {
    if n > 0 {
        *skipped.entry(reason).or_default() += n;
    }
}

/// How many declared producer loc names are present in the selected pack.
fn packed_declared_names(ids: &HashMap<String, i32>, names: &[&str]) -> usize {
    names.iter().filter(|name| ids.contains_key(**name)).count()
}

fn wilderness_lever_applicable(ids: &HashMap<String, i32>) -> usize {
    packed_declared_names(ids, WILDERNESS_LEVER_LOC_NAMES)
}

fn toll_gate_applicable(ids: &HashMap<String, i32>) -> usize {
    packed_declared_names(ids, TOLL_GATE_LOC_NAMES)
}

fn toll_applicable_route_count(gate_applicable: usize, henge_applicable: bool) -> usize {
    gate_applicable + usize::from(henge_applicable)
}

/// One skip per unique packed declared loc id that is not in `admitted`.
/// Duplicate pack names for the same id are not counted twice.
fn bump_unadmitted_packed_ids(
    skipped: &mut HashMap<&'static str, usize>,
    reason: &'static str,
    ids: &HashMap<String, i32>,
    names: &[&str],
    admitted: &HashSet<i32>,
) {
    let mut seen = HashSet::new();
    for name in names {
        let Some(&id) = ids.get(*name) else {
            continue;
        };
        if !seen.insert(id) {
            continue;
        }
        if !admitted.contains(&id) {
            bump(skipped, reason, 1);
        }
    }
}

fn report(content_root: &Path, graph: &TransportGraph, skipped: &HashMap<&'static str, usize>) {
    let mut by_kind: HashMap<TransportKind, usize> = HashMap::new();
    for e in &graph.edges {
        *by_kind.entry(e.kind).or_default() += 1;
    }
    // Spells always carry the magic-level skill req; jewellery rubs never do.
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
// ---------------------------------------------------------------------------
// Doors.
// ---------------------------------------------------------------------------

/// `DoorDir` for a placement angle (0=west, 1=north, 2=east, 3=south —
/// the [`client::dash3d::LocAngle`] order), `None` for any other angle.
fn door_dir(angle: i32) -> Option<DoorDir> {
    match angle {
        0 => Some(DoorDir::W),
        1 => Some(DoorDir::N),
        2 => Some(DoorDir::E),
        3 => Some(DoorDir::S),
        _ => None,
    }
}

/// The opposite crossing direction of a door edge's `dir`.
fn opposite(dir: DoorDir) -> DoorDir {
    match dir {
        DoorDir::N => DoorDir::S,
        DoorDir::E => DoorDir::W,
        DoorDir::S => DoorDir::N,
        DoorDir::W => DoorDir::E,
    }
}
/// The `(dx, dz)` tile step of a crossing direction.
fn dir_delta(dir: DoorDir) -> (i32, i32) {
    match dir {
        DoorDir::N => (0, 1),
        DoorDir::S => (0, -1),
        DoorDir::E => (1, 0),
        DoorDir::W => (-1, 0),
    }
}
/// A wall door can expose the adjacent tile, not erase intervening scenery.
fn door_far_side(at: WorldTile, dir: DoorDir, collision: &WorldCollision) -> Option<WorldTile> {
    let (dx, dz) = dir_delta(dir);
    let to = WorldTile {
        x: at.x + dx,
        z: at.z + dz,
        level: at.level,
    };
    collision.standable(to).then_some(to)
}
/// A straight wall separates `at` from `at + angle_dir`, not from both
/// neighbours. `~door_open` removes that wall (and `open_and_close_door`
/// teleports to the same two endpoints). The reverse lands on the loc's
/// original tile; scenery behind it is irrelevant and is never skipped.
fn straight_door_landing(
    at: WorldTile,
    angle_dir: DoorDir,
    dir: DoorDir,
    collision: &WorldCollision,
) -> Option<WorldTile> {
    if dir == angle_dir {
        door_far_side(at, dir, collision)
    } else {
        collision.standable(at).then_some(at)
    }
}
