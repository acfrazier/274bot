use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use api::obj_names::LocDefs;
use api::snapshot::WorldTile;
use client_adapter::config::LocType;
use client_adapter::dash3d::{CollisionFlag, LocShape};
use nav_planner::collision::WorldCollision;
use nav_planner::transport::{
    dir_delta, DoorDir, TransportEdge, TransportGraphBuilder as TransportGraph, TransportKind,
    WildernessRules, WildernessZone, CELLAR_SHIFT, SHILO_CART_ROUTES, WEB_USE_OPTION,
};
use rs2vm::profile::EngineProfile;
use rs2vm::program::{LoadError as ProgramLoadError, Program};

use crate::pack::{parse_door_config, parse_door_config_ids, parse_door_open_ids};

mod brass_key;
mod condparse;
mod derive;
mod door_geometry;
mod door_members;
mod doors;
mod gates;
mod gliders;
pub(crate) mod index;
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
mod script_text;
mod scripted_doors;
mod shortcuts;
mod skips;
mod spirit_trees;
mod stage_doors;
mod static_routes;
mod teleports;
mod ticks;
mod toll;
mod vertical;
mod webs;
mod wilderness;
mod world_box;
mod zanaris;
pub(crate) use nav_shadow::NavShadow;

mod producers;
use derive::edge_order;
use door_geometry::*;
pub(crate) use index::{
    loc_ids_by_name, loc_positions, loc_positions_parsed, npc_positions, npc_positions_parsed,
    visit_loc_configs, Placement,
};
pub(crate) use members_guard::require_members_guards;
use observable::ObservableGates;
pub(crate) use observable::{assert_transmitted_varp_reqs, VarpGateAudit};
use producers::*;
use skips::*;
use ticks::*;
pub(crate) use wilderness::require_wilderness_teleport_legality;
use world_box::*;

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
pub(crate) fn load_nav_shadow_parsed(
    engine: &Path,
    content_root: &Path,
    squares: &[crate::pack::ParsedMapSquare],
    loc_types: &[LocType],
    client_varbits: &[u8],
    revision: u16,
) -> Result<NavShadow, NavShadowError> {
    let program =
        Program::load(engine, content_root, client_varbits).map_err(NavShadowError::Program)?;
    let world =
        nav_world::NavWorld::load_parsed(content_root, squares, loc_types).map_err(|source| {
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

pub(crate) struct QuestSource<'a> {
    pub(crate) facts: &'a api::game_data::QuestIdentityFacts,
}

/// Every input one transport derivation reads, bundled once per bake.
#[derive(Clone, Copy)]
pub(crate) struct BakeInputs<'a> {
    pub(crate) content_root: &'a Path,
    pub(crate) loc_defs: &'a LocDefs,
    pub(crate) collision: &'a WorldCollision,
    pub(crate) squares: Option<&'a [crate::pack::ParsedMapSquare]>,
    pub(crate) preloaded_doors: Option<(&'a HashSet<i32>, &'a [PathBuf])>,
    pub(crate) quests: Option<&'a QuestSource<'a>>,
    pub(crate) game_data: Option<&'a api::game_data::SelectedGameData>,
}

/// The loc-backed content and collision every placement producer reads.
#[derive(Clone, Copy)]
struct LocWorld<'a> {
    content_root: &'a Path,
    ids: &'a HashMap<String, i32>,
    positions: &'a HashMap<i32, Vec<Placement>>,
    loc_defs: &'a LocDefs,
    collision: &'a WorldCollision,
}

impl<'a> LocWorld<'a> {
    fn door_content(self) -> DoorContent<'a> {
        DoorContent {
            content_root: self.content_root,
            ids: self.ids,
            positions: self.positions,
            loc_defs: self.loc_defs,
        }
    }
}

pub fn derive_transports(
    content_root: &Path,
    loc_defs: &LocDefs,
    collision: &WorldCollision,
) -> TransportGraph {
    derive::derive_transports_with_audit(
        BakeInputs {
            content_root,
            loc_defs,
            collision,
            squares: None,
            preloaded_doors: None,
            quests: None,
            game_data: None,
        },
        None,
    )
    .0
}

/// Derive the graph, gate accounting, and optional non-mutating interpreter report.
pub(crate) fn derive_transports_for_bake(
    inputs: BakeInputs<'_>,
    shadow: Option<NavShadow>,
) -> Result<(TransportGraph, VarpGateAudit, Option<String>), NavShadowError> {
    let mut shadow = shadow;
    let (graph, skipped, audit) = derive::derive_transports_with_audit(inputs, shadow.as_mut());
    derive::report(inputs.content_root, &graph, &skipped);
    let shadow_report = shadow
        .map(NavShadow::finish)
        .transpose()
        .map_err(NavShadowError::Serialize)?;
    Ok((graph, audit, shadow_report))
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

/// Category leaf whose handler omits the agility-10 gate (`loc_type ! tree_ropeswing2`).
const ISLAND_ROPE_RETURN: &str = "tree_ropeswing2";
const ISLAND_ROPE_CATEGORY: &str = "island_rope_swing";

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
