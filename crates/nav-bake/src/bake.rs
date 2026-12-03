//! Shared world bake: local content inputs produce the whole-world collision,
//! transport graph, bank table, packed navigation data, and `.navflags`.
//! The offline `nav-pack` CLI and local-data builder use [`bake_world`] so
//! derivation remains in one place. Product builds only stage its payloads.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use api::obj_names::LocDefs;
use api::snapshot::WorldTile;
use client::config::Cache;
use client::dash3d::{CollisionFlag, LocAngle, LocShape};
use client::io::JagFile;

use crate::canlight;
use crate::collision::bake_from_maps;
use crate::pack::{
    derive_banks, encode_canlight_sidecar, encode_flags_sidecar, encode_reach_sidecar,
    encode_with_atlas, produce_multiway_keys_from_path, SidecarSections,
};
use crate::services::StepStrategy;
use crate::transport::{
    assert_transmitted_varp_reqs, derive_transports_for_bake, require_members_guards,
    require_wilderness_teleport_legality,
};
use nav_planner::canlight::BANK_ZONES_REL;
use nav_planner::collision::WorldCollision;
use nav_planner::paint::bake_reach;
use nav_planner::zones::{
    ThreatEnvelope, Zone, ZoneClass, ZoneGroup, ZoneKind, ZoneTable, NO_GROUP, NO_SHAPE,
};

#[path = "loc_defs_377.rs"]
mod loc_defs_377;

#[path = "hunter_doors.rs"]
mod hunter_doors;

/// Door loc configs under `content/scripts/doors/configs`.
pub const DOOR_CONFIGS: [&str; 3] = ["doors.loc", "doubledoors.loc", "opened_doors.loc"];

/// `content/` inputs of a revision-bound bake. `gates.loc` lives under the
/// content tree, sibling of `maps/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentInputs {
    pub maps_dir: PathBuf,
    pub doors_dir: PathBuf,
    pub gates: PathBuf,
}

/// Resolve the three content inputs of a bake from a `content/` root.
pub fn content_inputs(content_dir: &Path) -> ContentInputs {
    ContentInputs {
        maps_dir: content_dir.join("maps"),
        doors_dir: content_dir.join("scripts/doors/configs"),
        gates: content_dir.join("scripts/general_use/configs/gates.loc"),
    }
}

/// The loc-definition jag of a revision-bound cache directory: revisions 289
/// and 377 keep `config` inside the cache directory. Revision 274 reads the
/// server `data/pack/config` beside the `client/` cache directory.
pub fn config_jag_for(revision: u16, cache_dir: &Path) -> Result<PathBuf, crate::GenerationError> {
    if matches!(revision, 289 | 377) {
        Ok(cache_dir.join("config"))
    } else {
        cache_dir
            .parent()
            .map(|parent| parent.join("config"))
            .ok_or_else(|| crate::GenerationError::CachePathMissingParent {
                cache_dir: cache_dir.to_path_buf(),
            })
    }
}

/// One bake request: selected revision and direct local source paths.
pub struct BakeRequest<'a> {
    /// Revision selecting the game-data schema. `None` uses revision 274.
    pub revision: Option<u16>,
    /// Root containing `<revision>.json` and `<revision>/quests.json`.
    pub game_data_dir: &'a Path,
    pub maps_dir: &'a Path,
    pub doors_dir: &'a Path,
    pub gates: &'a Path,
    pub config_jag: &'a Path,
    /// Root of the matching Lost City engine checkout.
    pub engine_dir: &'a Path,
    /// Build an interpreter report without changing the baked graph or pack.
    pub nav_shadow: bool,
    /// Explicit packed server location table for revision-377 collision LocDefs.
    /// Required for revision 377; ignored for other revisions.
    pub server_loc_dat_377: Option<&'a Path>,
    /// A missing required config would bake a world that silently disagrees
    /// with the server. Only explicitly diagnostic callers should skip them.
    pub require_all_door_configs: bool,
}

/// What one bake produced, in the order the CLI summarises it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BakeSummary {
    pub mapsquares: usize,
    pub width: usize,
    pub height: usize,
    pub walkable: usize,
    pub edges: usize,
    pub banks: usize,
}

/// The pack and separate flags bytes produced by one bake.
pub struct BakedNav {
    pub pack: Vec<u8>,
    pub flags: Vec<u8>,
    pub summary: BakeSummary,
    /// Non-fatal notes the caller reports (skipped door configs).
    pub notes: Vec<String>,
    /// Optional JSON report from the non-mutating interpreter shadow.
    pub nav_shadow: Option<String>,
}

struct DerivedZones {
    table: ZoneTable,
    npc_count: usize,
    npc_kind_count: usize,
    always_count: usize,
    level_rule_count: usize,
    shaped_count: usize,
    total_npc_spawns: usize,
}

struct PendingZone {
    zone: Zone,
    npc_id: i32,
    shape_bits: Option<u64>,
    carve_visibility: bool,
    mobile_reach: Option<MobileReach>,
}

/// Engine facts that bound where a moving hunter can acquire a player.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MobileReach {
    /// NPC footprint side (`npc.size`).
    size: i32,
    /// Chebyshev bound on the NPC's south-west tile from its spawn: the larger
    /// of its wander box and the farthest a valid chase can carry it.
    move_radius: i32,
    /// `huntrange`, measured from the NPC's south-west tile.
    hunt_range: i32,
    /// Attack distance beyond the NPC footprint for AP attacks.
    attack_range: i32,
    /// The engine's spawn-to-target tether, before collision clipping.
    target_radius: i32,
    /// A reachable script mode uses melee attacks.
    melee: bool,
    /// Reachable script modes use the player-to-NPC projectile ray.
    ap: bool,
    /// The hunt mode requires `check_vis=lineofsight`.
    line_of_sight: bool,
    /// The collision rule the engine steps this NPC under.
    strategy: StepStrategy,
}

/// How a player hunt uses its target. `queue1`..=`queue20` is not melee contact:
/// `Npc.ts` runs `[ai_queueN]` with no target on every tile within `huntrange`
/// of the south-west tile (`ScriptIterators.ts` `distanceToSW`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HuntDispatch {
    Melee,
    Ranged,
    Queue,
}

fn player_hunt_dispatch(find_newmode: &str) -> Result<HuntDispatch, String> {
    let trigger = find_newmode.to_ascii_lowercase();
    if trigger.starts_with("applayer") {
        Ok(HuntDispatch::Ranged)
    } else if trigger.starts_with("opplayer") {
        Ok(HuntDispatch::Melee)
    } else if queue_player_mode(&trigger) {
        Ok(HuntDispatch::Queue)
    } else {
        Err(trigger)
    }
}

/// Chebyshev square of `huntrange` around the south-west tile, inclusive.
/// No shape mask: corners and diagonals stay covered.
fn queue_trigger_zone(
    spawn: WorldTile,
    huntrange: i32,
    class: ZoneClass,
    cap: u16,
    kind: u16,
) -> Result<Zone, String> {
    if huntrange < 1 {
        return Err(format!(
            "queue hunt range {huntrange} does not cover a tile"
        ));
    }
    let radius = u8::try_from(huntrange)
        .map_err(|_| format!("queue hunt range {huntrange} exceeds the pack"))?;
    Ok(Zone::npc(spawn, radius, class, cap, kind))
}

fn queue_player_mode(trigger: &str) -> bool {
    trigger
        .strip_prefix("queue")
        .and_then(|rest| rest.parse::<u8>().ok())
        .is_some_and(|slot| (1..=20).contains(&slot))
}

fn derive_zone_table(
    content_root: &Path,
    collision: &WorldCollision,
    graph: &nav_planner::transport::TransportGraphBuilder,
    npc_types: &[client::config::NpcType],
    door_ids: &HashSet<i32>,
    opened_door_ids: &HashSet<i32>,
) -> Result<DerivedZones, crate::GenerationError> {
    let inputs =
        crate::services::collect_hunter_inputs(content_root, npc_types, door_ids, opened_door_ids)
            .map_err(|detail| crate::GenerationError::HunterInputInvalid { detail })?;
    let definitions: HashMap<_, _> = inputs
        .definitions
        .iter()
        .map(|definition| (definition.npc_id, definition))
        .collect();

    let mut used_ids = HashSet::new();
    for spawn in &inputs.spawns {
        if definitions
            .get(&spawn.npc_id)
            .is_some_and(|definition| definition.huntrange > 0)
        {
            used_ids.insert(spawn.npc_id);
        }
    }
    let mut kinds = Vec::with_capacity(used_ids.len() + nav_planner::zones::curated::HAZARDS.len());
    let mut kind_indices = HashMap::with_capacity(used_ids.len());
    for definition in &inputs.definitions {
        if !used_ids.contains(&definition.npc_id) {
            continue;
        }
        let vislevel = u16::try_from(definition.vislevel).map_err(|_| {
            crate::GenerationError::HunterCombatLevelInvalid {
                npc_id: definition.id.clone(),
                level: definition.vislevel,
            }
        })?;
        let kind_index = u16::try_from(kinds.len())
            .map_err(|_| crate::GenerationError::ZoneKindCountOverflow)?;
        kind_indices.insert(definition.npc_id, kind_index);
        kinds.push(ZoneKind::new(
            definition.id.as_str(),
            format!("{} (L{})", definition.display_name, definition.vislevel),
            definition.npc_id,
            vislevel,
            definition.attack_styles.ap,
            definition.vis_off,
        ));
    }

    let mut movable_door_faces = openable_door_faces(&inputs.openable_doors)?;
    movable_door_faces.extend(openable_door_faces(&inputs.opened_doors)?);
    let mut door_masks = HashMap::new();
    for &(x, z, level, face) in &movable_door_faces {
        // A door may open. Remove only its own wall and projectile face, not
        // permanent collision elsewhere in the hunter's rectangle.
        *door_masks.entry((x, z, level)).or_insert(0u32) |=
            u32::from(face) | (u32::from(face) << 9);
    }
    let mut pending = Vec::with_capacity(used_ids.len());
    for spawn in &inputs.spawns {
        let Some(definition) = definitions.get(&spawn.npc_id).copied() else {
            return Err(crate::GenerationError::HunterSpawnMissingConfig {
                npc_id: spawn.npc_id,
            });
        };
        if definition.huntrange < 1 {
            continue;
        }
        // NPCs hunt on their raw spawn plane even on link-below tiles.
        // The engine remaps loc/land collision, not GameMap::loadNpcs.
        let class = match definition.check_nottoostrong.to_ascii_lowercase().as_str() {
            "off" => ZoneClass::Always,
            "outside_wilderness" => ZoneClass::LevelRule,
            other => {
                return Err(crate::GenerationError::HunterCheckModeUnsupported {
                    npc_id: definition.id.clone(),
                    value: other.to_owned(),
                })
            }
        };
        let cap = if class == ZoneClass::Always {
            u16::MAX
        } else {
            u16::try_from(definition.vislevel)
                .ok()
                .and_then(|level| level.checked_mul(2))
                .ok_or_else(|| crate::GenerationError::HunterCombatCapInvalid {
                    npc_id: definition.id.clone(),
                })?
        };
        let dispatch = match player_hunt_dispatch(&definition.find_newmode) {
            Ok(dispatch) => dispatch,
            Err(trigger) => {
                return Err(crate::GenerationError::HunterFindModeUnsupported {
                    npc_id: definition.id.clone(),
                    value: trigger,
                });
            }
        };
        let ap = definition.attack_styles.ap;
        let kind = *kind_indices.get(&spawn.npc_id).ok_or_else(|| {
            crate::GenerationError::HunterKindMissing {
                npc_id: definition.id.clone(),
            }
        })?;
        let tile = WorldTile {
            x: spawn.x,
            z: spawn.z,
            level: i32::from(spawn.level),
        };
        let size = definition.size;
        if size < 1 {
            return Err(crate::GenerationError::HunterSizeInvalid {
                npc_id: definition.id.clone(),
                size,
            });
        }
        let (zone, shape_bits, mobile_reach) = if dispatch == HuntDispatch::Queue {
            // The engine trigger is the huntrange square around the NPC's
            // current south-west tile. A wanderer can leave its spawn, so the
            // packed square also covers that wander box. No melee shape: a
            // cleared corner is still a trigger.
            let wander = if definition.stationary() || definition.never_wanders {
                0
            } else {
                definition.wanderrange
            };
            let radius = wander.checked_add(definition.huntrange).ok_or_else(|| {
                crate::GenerationError::HunterAcquisitionRadiusOverflow {
                    npc_id: definition.id.clone(),
                }
            })?;
            let zone = queue_trigger_zone(tile, radius, class, cap, kind).map_err(|detail| {
                crate::GenerationError::StationaryHunterBoundsInvalid {
                    npc_id: definition.id.clone(),
                    detail,
                }
            })?;
            (zone, None, None)
        } else if definition.stationary() && !ap {
            let width = u8::try_from(size)
                .ok()
                .filter(|size| *size <= 6)
                .ok_or_else(|| crate::GenerationError::StationaryMeleeHunterTooLarge {
                    npc_id: definition.id.clone(),
                })?;
            let bits = hunter_doors::stationary_shape(
                &inputs,
                collision,
                tile,
                width,
                &movable_door_faces,
            )
            .map_err(
                |source| crate::GenerationError::StationaryMeleeShapeInvalid {
                    npc_id: definition.id.clone(),
                    source: Box::new(source),
                },
            )?;
            (
                Zone::shaped_npc(tile, width, width, class, cap, kind, NO_SHAPE),
                Some(bits),
                None,
            )
        } else if definition.stationary() && ap {
            let attack_range = definition
                .attackrange
                .max(i32::from(definition.attack_styles.melee));
            let (min_x, min_z, max_x, max_z) =
                stationary_ranged_bounds(tile, size, definition.huntrange, attack_range).map_err(
                    |detail| crate::GenerationError::StationaryHunterBoundsInvalid {
                        npc_id: definition.id.clone(),
                        detail,
                    },
                )?;
            // Unshaped zones must be squares around the south-west tile. A
            // size>1 footprint makes the attack intersection wider east and
            // north; the pack stores the smallest covering square, which
            // includes that intersection.
            let zone = packable_stationary_ranged_zone(
                tile,
                (min_x, min_z, max_x, max_z),
                (class, cap, kind),
            )
            .map_err(|detail| {
                crate::GenerationError::StationaryHunterBoundsInvalid {
                    npc_id: definition.id.clone(),
                    detail,
                }
            })?;
            (zone, None, None)
        } else {
            let wander = if definition.never_wanders {
                0
            } else {
                definition.wanderrange
            };
            let acquisition = wander.checked_add(definition.huntrange).ok_or_else(|| {
                crate::GenerationError::HunterAcquisitionRadiusOverflow {
                    npc_id: definition.id.clone(),
                }
            })?;
            let melee = definition.attack_styles.melee;
            let ranged = definition.attack_styles.ap;
            let attack_range = if ranged { definition.attackrange } else { 1 };
            let tether_range =
                (if ranged { definition.attackrange } else { 0 }).max(if melee { 1 } else { 0 });
            let tether = definition
                .maxrange
                .checked_add(tether_range)
                .ok_or_else(|| crate::GenerationError::HunterTetherRangeOverflow {
                    npc_id: definition.id.clone(),
                })?;
            let radius = u8::try_from(acquisition.min(tether)).map_err(|_| {
                crate::GenerationError::HunterRadiusTooLarge {
                    npc_id: definition.id.clone(),
                    radius: acquisition.min(tether),
                }
            })?;
            // A chase holds the NPC's footprint next to a target that is still
            // inside the tether, and a non-wandering NPC stays wherever its last
            // chase ended, so it can hunt from anywhere in that envelope.
            let move_radius = tether
                .checked_add(size)
                .ok_or_else(|| crate::GenerationError::HunterChaseRadiusOverflow {
                    npc_id: definition.id.clone(),
                })?
                .max(wander);
            let strategy = StepStrategy::of(definition.move_restrict).ok_or_else(|| {
                crate::GenerationError::HunterStepRuleMissing {
                    npc_id: definition.id.clone(),
                }
            })?;
            let reach = MobileReach {
                size,
                move_radius,
                hunt_range: definition.huntrange,
                attack_range,
                target_radius: i32::from(u8::try_from(tether).map_err(|_| {
                    crate::GenerationError::HunterRadiusTooLarge {
                        npc_id: definition.id.clone(),
                        radius: tether,
                    }
                })?),
                melee,
                ap: ranged,
                line_of_sight: definition.check_lineofsight,
                strategy,
            };
            (Zone::npc(tile, radius, class, cap, kind), None, Some(reach))
        };
        // Only a stationary NPC always casts from its spawn.
        let carve_visibility = ap && definition.check_lineofsight && definition.stationary();
        pending.push(PendingZone {
            zone,
            npc_id: spawn.npc_id,
            shape_bits,
            carve_visibility,
            mobile_reach,
        });
    }
    pending.sort_unstable_by_key(|row| {
        (
            row.zone.level,
            row.zone.spawn_z,
            row.zone.spawn_x,
            row.npc_id,
        )
    });

    let npc_count = pending.len();
    let always_count = pending
        .iter()
        .filter(|row| row.zone.class == ZoneClass::Always)
        .count();
    let level_rule_count = npc_count - always_count;
    let mut zones = Vec::with_capacity(npc_count + nav_planner::zones::curated::HAZARDS.len());
    let mut shapes = Vec::new();
    let mut carves = Vec::new();
    let mut threats = Vec::new();
    for mut row in pending {
        if let Some(bits) = row.shape_bits {
            row.zone.shape = u16::try_from(shapes.len())
                .map_err(|_| crate::GenerationError::ZoneShapeCountOverflow)?;
            shapes.push(bits);
        }
        let level = i32::from(row.zone.level);
        let (min_x, min_z, max_x, max_z) = (
            row.zone.min_x,
            row.zone.min_z,
            row.zone.max_x,
            row.zone.max_z,
        );
        // Movable door leaves are not permanent cover or walls. Keep the
        // conservative rectangle wherever an open or closed leaf could affect
        // LOS or the hunter's movement.
        if row.carve_visibility
            && !openable_door_within(&inputs.openable_doors, level, min_x, min_z, max_x, max_z)
            && !openable_door_within(&inputs.opened_doors, level, min_x, min_z, max_x, max_z)
        {
            let definition = definitions[&row.npc_id];
            append_ranged_visibility_carves(
                collision,
                &row.zone,
                zones.len(),
                definition.size,
                definition.attack_styles.melee,
                &mut carves,
            )?;
        }
        if let Some(reach) = row.mobile_reach {
            if hunter_doors::needs_conservative_reach(&inputs, &row.zone, reach) {
                // Preserve the old upper bound near movable non-straight
                // leaves until their complete collision footprint is known.
                threats.push(hunter_doors::conservative_threat(
                    &row.zone,
                    reach,
                    zones.len(),
                )?);
            } else {
                let flag = |x, z| {
                    collision.flag(x, z, level)
                        & !door_masks.get(&(x, z, level)).copied().unwrap_or(0)
                };
                let (member, threat) =
                    mobile_acquisition(collision, &flag, &row.zone, reach, zones.len())?;
                append_mobile_reach_carves(&row.zone, &member, zones.len(), &mut carves)?;
                threats.push(threat);
            }
        }
        zones.push(row.zone);
    }

    let mut groups = Vec::with_capacity(crate::zones::GROUPS.len());
    for spec in crate::zones::GROUPS {
        let group_index = u16::try_from(groups.len())
            .map_err(|_| crate::GenerationError::ZoneGroupCountOverflow)?;
        let mut members = Vec::new();
        for (index, zone) in zones.iter_mut().enumerate() {
            let npc_id = kinds[usize::from(zone.kind)].npc_id;
            if spec.npc_ids.contains(&npc_id)
                && spec.rect.contains(WorldTile {
                    x: zone.spawn_x,
                    z: zone.spawn_z,
                    level: i32::from(zone.level),
                })
            {
                if zone.group != NO_GROUP {
                    return Err(crate::GenerationError::DuplicateCuratedZoneMembership {
                        kind_id: kinds[usize::from(zone.kind)].id.clone(),
                        x: zone.spawn_x,
                        z: zone.spawn_z,
                        level: zone.level,
                    });
                }
                zone.group = group_index;
                members.push(
                    u16::try_from(index).map_err(|_| crate::GenerationError::ZoneCountOverflow)?,
                );
            }
        }
        if members.is_empty() {
            return Err(crate::GenerationError::EmptyCuratedZoneGroup {
                group_id: spec.id.to_owned(),
            });
        }
        groups.push(ZoneGroup::new(
            spec.id,
            spec.label,
            spec.rect,
            members.into_boxed_slice(),
        ));
    }

    let npc_kind_count = kinds.len();
    for hazard in nav_planner::zones::curated::HAZARDS {
        let kind_index = u16::try_from(kinds.len())
            .map_err(|_| crate::GenerationError::ZoneKindCountOverflow)?;
        kinds.push(ZoneKind::new(hazard.id, hazard.label, -1, 0, false, false));
        zones.push(Zone::hazard(hazard.rect, hazard.level, kind_index));
    }
    let table = ZoneTable::from_parts(
        zones,
        kinds,
        groups,
        carves,
        shapes,
        collision.origin,
        u32::try_from(collision.width)
            .map_err(|_| crate::GenerationError::ZoneGridDimensionOverflow { axis: "width" })?,
        u32::try_from(collision.height)
            .map_err(|_| crate::GenerationError::ZoneGridDimensionOverflow { axis: "height" })?,
        &graph.wilderness,
    )
    .and_then(|table| table.with_threat_envelopes(threats))
    .map_err(|source| crate::GenerationError::DerivedZoneTableInvalid { source })?;
    Ok(DerivedZones {
        npc_count,
        npc_kind_count,
        always_count,
        level_rule_count,
        shaped_count: table.shapes().len(),
        total_npc_spawns: inputs.total_npc_spawns,
        table,
    })
}

/// Pack an attack intersection as an unshaped square around the south-west
/// tile. A square is stored at its own radius. A wider east/north side, from
/// a multi-tile footprint, uses the smallest covering radius.
fn packable_stationary_ranged_zone(
    spawn: WorldTile,
    bounds: (i32, i32, i32, i32),
    zone: (ZoneClass, u16, u16),
) -> Result<Zone, String> {
    let (min_x, min_z, max_x, max_z) = bounds;
    let (class, cap, kind) = zone;
    if min_x > spawn.x || min_z > spawn.z || max_x < spawn.x || max_z < spawn.z {
        return Err("stationary ranged bounds do not contain the spawn".into());
    }
    let west = spawn.x - min_x;
    let east = max_x - spawn.x;
    let south = spawn.z - min_z;
    let north = max_z - spawn.z;
    let radius = west.max(east).max(south).max(north);
    let radius = u8::try_from(radius)
        .map_err(|_| format!("stationary ranged covering radius {radius} exceeds the pack"))?;
    Ok(Zone::npc(spawn, radius, class, cap, kind))
}

fn stationary_ranged_bounds(
    spawn: WorldTile,
    size: i32,
    hunt_range: i32,
    attack_range: i32,
) -> Result<(i32, i32, i32, i32), String> {
    let footprint_max_x = spawn
        .x
        .checked_add(size - 1)
        .ok_or_else(|| "stationary hunter footprint overflows x".to_string())?;
    let footprint_max_z = spawn
        .z
        .checked_add(size - 1)
        .ok_or_else(|| "stationary hunter footprint overflows z".to_string())?;
    let min_x = spawn
        .x
        .checked_sub(hunt_range)
        .ok_or_else(|| "stationary hunter acquisition bounds overflow x".to_string())?
        .max(
            spawn
                .x
                .checked_sub(attack_range)
                .ok_or_else(|| "stationary hunter attack bounds overflow x".to_string())?,
        );
    let min_z = spawn
        .z
        .checked_sub(hunt_range)
        .ok_or_else(|| "stationary hunter acquisition bounds overflow z".to_string())?
        .max(
            spawn
                .z
                .checked_sub(attack_range)
                .ok_or_else(|| "stationary hunter attack bounds overflow z".to_string())?,
        );
    let max_x = spawn
        .x
        .checked_add(hunt_range)
        .ok_or_else(|| "stationary hunter acquisition bounds overflow x".to_string())?
        .min(
            footprint_max_x
                .checked_add(attack_range)
                .ok_or_else(|| "stationary hunter attack bounds overflow x".to_string())?,
        );
    let max_z = spawn
        .z
        .checked_add(hunt_range)
        .ok_or_else(|| "stationary hunter acquisition bounds overflow z".to_string())?
        .min(
            footprint_max_z
                .checked_add(attack_range)
                .ok_or_else(|| "stationary hunter attack bounds overflow z".to_string())?,
        );
    if min_x > max_x || min_z > max_z {
        return Err("stationary hunter range intersection is empty".into());
    }
    Ok((min_x, min_z, max_x, max_z))
}

/// Keep the range-derived index bounds, subtracting only cells hidden from the
/// NPC's spawn tile. The engine's HuntIterator casts from the player to the
/// NPC's current tile; the caller limits this spawn-centred approximation to
/// stationary NPCs. A zero-wander mobile NPC can still finish a chase elsewhere.
/// Horizontal runs keep the existing packed carve representation compact.
/// Mixed scripts also keep cardinal melee contact when projectile sight fails.
fn append_ranged_visibility_carves(
    collision: &WorldCollision,
    zone: &Zone,
    index: usize,
    npc_size: i32,
    melee: bool,
    carves: &mut Vec<(u16, nav_planner::router::AvoidRect)>,
) -> Result<(), crate::GenerationError> {
    use api::line_of_sight::{has_line_of_sight_local, Footprint};

    if collision.flags.is_none() {
        return Err(crate::GenerationError::RangedVisibilityNeedsRawFlags);
    }
    let index = u16::try_from(index)
        .map_err(|_| crate::GenerationError::ZoneCarveIndexOverflow { index })?;
    let level = i32::from(zone.level);
    let npc = Footprint {
        lx: zone.spawn_x,
        lz: zone.spawn_z,
        size: npc_size,
    };
    let visible = |x, z| {
        if melee {
            let dx = x - zone.spawn_x;
            let dz = z - zone.spawn_z;
            if (dx >= 0 && dx < npc_size && dz >= -1 && dz <= npc_size)
                || (dz >= 0 && dz < npc_size && dx >= -1 && dx <= npc_size)
            {
                return true;
            }
        }
        has_line_of_sight_local(
            &|x, z| Some(collision.flag(x, z, level) as i32),
            Footprint {
                lx: x,
                lz: z,
                size: 1,
            },
            npc,
        )
    };
    for z in zone.min_z..=zone.max_z {
        let mut x = zone.min_x;
        while x <= zone.max_x {
            if visible(x, z) {
                x += 1;
                continue;
            }
            let min_x = x;
            while x < zone.max_x && !visible(x + 1, z) {
                x += 1;
            }
            carves.push((
                index,
                nav_planner::router::AvoidRect {
                    min_x,
                    max_x: x,
                    min_z: z,
                    max_z: z,
                    level: Some(level),
                },
            ));
            x += 1;
        }
    }
    Ok(())
}

/// Whether an openable (closed) door stands within the inclusive box grown by
/// one tile on `level`.
fn openable_door_within(
    doors: &[crate::services::OpenableDoor],
    level: i32,
    min_x: i32,
    min_z: i32,
    max_x: i32,
    max_z: i32,
) -> bool {
    doors.iter().any(|door| {
        door.level == level
            && door.x >= min_x - 1
            && door.x <= max_x + 1
            && door.z >= min_z - 1
            && door.z <= max_z + 1
    })
}

/// Engine `routefinder/flags.ts` movement masks. The baked raw flags share the
/// engine's wall (`0xff`), loc (`0x100`), projectile-blocker (`0x3fe00`),
/// ground-decor (`0x40000`) and ground (`0x200000`) bits; dynamic NPC/player
/// occupancy is never baked, so it is treated as open.
mod npc_block {
    pub const SOUTH: u32 = 0x24_0102;
    pub const NORTH: u32 = 0x24_0120;
    pub const WEST: u32 = 0x24_0108;
    pub const EAST: u32 = 0x24_0180;
    pub const SOUTH_WEST: u32 = 0x24_010e;
    pub const SOUTH_EAST: u32 = 0x24_0183;
    pub const NORTH_WEST: u32 = 0x24_0138;
    pub const NORTH_EAST: u32 = 0x24_01e0;
    pub const NORTH_AND_SOUTH_EAST: u32 = 0x24_013e;
    pub const NORTH_AND_SOUTH_WEST: u32 = 0x24_01e3;
    pub const NORTH_EAST_AND_WEST: u32 = 0x24_018f;
    pub const SOUTH_EAST_AND_WEST: u32 = 0x24_01f8;
}

/// Whether the engine moves a `size`×`size` NPC whose south-west tile is
/// `(x, z)` one step by `(dx, dz)`: `PathingEntity.takeStep` takes a diagonal
/// only for width-1 NPCs and otherwise tries the E/W then the N/S component,
/// each through `StepValidator.canTravel` under the NPC's own collision
/// `strategy` with no dynamic extra flag.
fn npc_step_ok(
    flag: &impl Fn(i32, i32) -> u32,
    x: i32,
    z: i32,
    (dx, dz): (i32, i32),
    size: i32,
    strategy: StepStrategy,
) -> bool {
    use npc_block::*;
    let open = |x: i32, z: i32, mask: u32| strategy.can_move(flag(x, z), mask);
    let s = size;
    match (dx, dz) {
        (0, -1) if s == 1 => open(x, z - 1, SOUTH),
        (0, 1) if s == 1 => open(x, z + 1, NORTH),
        (-1, 0) if s == 1 => open(x - 1, z, WEST),
        (1, 0) if s == 1 => open(x + 1, z, EAST),
        (-1, -1) if s == 1 => {
            open(x - 1, z - 1, SOUTH_WEST) && open(x - 1, z, WEST) && open(x, z - 1, SOUTH)
        }
        (-1, 1) if s == 1 => {
            open(x - 1, z + 1, NORTH_WEST) && open(x - 1, z, WEST) && open(x, z + 1, NORTH)
        }
        (1, -1) if s == 1 => {
            open(x + 1, z - 1, SOUTH_EAST) && open(x + 1, z, EAST) && open(x, z - 1, SOUTH)
        }
        (1, 1) if s == 1 => {
            open(x + 1, z + 1, NORTH_EAST) && open(x + 1, z, EAST) && open(x, z + 1, NORTH)
        }
        // Sizes 2 and up: the engine's size-2 cases equal this general form.
        (0, -1) => {
            open(x, z - 1, SOUTH_WEST)
                && open(x + s - 1, z - 1, SOUTH_EAST)
                && (x + 1..x + s - 1).all(|mid| open(mid, z - 1, NORTH_EAST_AND_WEST))
        }
        (0, 1) => {
            open(x, z + s, NORTH_WEST)
                && open(x + s - 1, z + s, NORTH_EAST)
                && (x + 1..x + s - 1).all(|mid| open(mid, z + s, SOUTH_EAST_AND_WEST))
        }
        (-1, 0) => {
            open(x - 1, z, SOUTH_WEST)
                && open(x - 1, z + s - 1, NORTH_WEST)
                && (z + 1..z + s - 1).all(|mid| open(x - 1, mid, NORTH_AND_SOUTH_EAST))
        }
        (1, 0) => {
            open(x + s, z, SOUTH_EAST)
                && open(x + s, z + s - 1, NORTH_EAST)
                && (z + 1..z + s - 1).all(|mid| open(x + s, mid, NORTH_AND_SOUTH_WEST))
        }
        _ => false,
    }
}

/// Bake acquisition and pursuit from the same collision-reachable NPC positions.
/// `Npc.ts:652-701` bounds the target by its spawn tether. Movement follows
/// `PathingEntity.takeStep`; attacks follow `inOperableDistance` (melee) or
/// `inApproachDistance` (footprint range and the reverse projectile ray).
fn mobile_acquisition(
    collision: &WorldCollision,
    flag: &impl Fn(i32, i32) -> u32,
    zone: &Zone,
    reach: MobileReach,
    index: usize,
) -> Result<(Vec<bool>, ThreatEnvelope), crate::GenerationError> {
    use api::line_of_sight::{has_line_of_sight_local, Footprint};
    use api::query::loc_approach::LocApproach;

    if collision.flags.is_none() {
        return Err(crate::GenerationError::MobileReachNeedsRawFlags);
    }
    let level = i32::from(zone.level);
    let radius = reach.move_radius;
    let side = (2 * radius + 1) as usize;
    let (spawn_x, spawn_z) = (zone.spawn_x, zone.spawn_z);
    let cell = |x: i32, z: i32| -> Option<usize> {
        let (dx, dz) = (x - spawn_x + radius, z - spawn_z + radius);
        (dx >= 0 && dz >= 0 && dx < side as i32 && dz < side as i32)
            .then(|| dz as usize * side + dx as usize)
    };
    let mut occupied = vec![false; side * side];
    let mut queue = std::collections::VecDeque::from([(spawn_x, spawn_z)]);
    occupied[cell(spawn_x, spawn_z).expect("spawn is the flood centre")] = true;
    while let Some((x, z)) = queue.pop_front() {
        for dir @ (dx, dz) in [
            (0, -1),
            (0, 1),
            (-1, 0),
            (1, 0),
            (-1, -1),
            (-1, 1),
            (1, -1),
            (1, 1),
        ] {
            let Some(next) = cell(x + dx, z + dz) else {
                continue;
            };
            if occupied[next] || !npc_step_ok(flag, x, z, dir, reach.size, reach.strategy) {
                continue;
            }
            occupied[next] = true;
            queue.push_back((x + dx, z + dz));
        }
    }
    let occupied_at = |x, z| cell(x, z).is_some_and(|index| occupied[index]);
    let visible = |x, z, npc_x, npc_z, size| {
        has_line_of_sight_local(
            &|x, z| Some(flag(x, z) as i32),
            Footprint {
                lx: x,
                lz: z,
                size: 1,
            },
            Footprint {
                lx: npc_x,
                lz: npc_z,
                size,
            },
        )
    };
    let mut threat = ThreatEnvelope {
        zone: u16::try_from(index)
            .map_err(|_| crate::GenerationError::ZoneCarveIndexOverflow { index })?,
        min_x: spawn_x - reach.target_radius,
        min_z: spawn_z - reach.target_radius,
        max_x: spawn_x + reach.target_radius,
        max_z: spawn_z + reach.target_radius,
        words: Box::new([]),
    };
    let threat_width = (threat.max_x - threat.min_x + 1) as usize;
    let mut words = vec![0u64; (threat_width * threat_width).div_ceil(64)];
    let melee = LocApproach {
        width: u8::try_from(reach.size).map_err(|_| crate::GenerationError::HunterSizeInvalid {
            npc_id: format!("zone {index}"),
            size: reach.size,
        })?,
        length: reach.size as u8,
        blocked_sides: 0,
    };
    let mut attack_min = (i32::MAX, i32::MAX);
    let mut attack_max = (i32::MIN, i32::MIN);
    let melee_radius = reach.target_radius - reach.attack_range.max(1) + 1;
    for z in threat.min_z..=threat.max_z {
        for x in threat.min_x..=threat.max_x {
            // Npc.ts:665-670 excludes OpTrigger target-tether corners only
            // from melee reach, independently of the NPC's footprint.
            let melee_corner = reach.melee
                && (x - spawn_x).abs() == melee_radius
                && (z - spawn_z).abs() == melee_radius;
            let ap_attacked = reach.ap
                && (z - reach.size + 1 - reach.attack_range..=z + reach.attack_range).any(
                    |npc_z| {
                        (x - reach.size + 1 - reach.attack_range..=x + reach.attack_range).any(
                            |npc_x| {
                                occupied_at(npc_x, npc_z) && visible(x, z, npc_x, npc_z, reach.size)
                            },
                        )
                    },
                );
            let melee_attacked = reach.melee
                && !melee_corner
                && (z - reach.size..=z + 1).any(|npc_z| {
                    (x - reach.size..=x + 1).any(|npc_x| {
                        occupied_at(npc_x, npc_z)
                            && melee.can_operate(
                                WorldTile {
                                    x: npc_x,
                                    z: npc_z,
                                    level,
                                },
                                WorldTile { x, z, level },
                                flag(x, z) as i32,
                            )
                    })
                });
            let attacked = ap_attacked || melee_attacked;
            if attacked {
                let bit = (z - threat.min_z) as usize * threat_width + (x - threat.min_x) as usize;
                words[bit / 64] |= 1u64 << (bit % 64);
                attack_min.0 = attack_min.0.min(x);
                attack_min.1 = attack_min.1.min(z);
                attack_max.0 = attack_max.0.max(x);
                attack_max.1 = attack_max.1.max(z);
            }
        }
    }
    let width = (zone.max_x - zone.min_x + 1) as usize;
    let height = (zone.max_z - zone.min_z + 1) as usize;
    let hunt = reach.hunt_range;
    let mut member = vec![false; width * height];
    for z in zone.min_z..=zone.max_z {
        for x in zone.min_x..=zone.max_x {
            // HuntIterator acquires through a clear hunt ray even where no
            // attack is possible. Pursuit can reach attack tiles later.
            let acquired = (z - hunt..=z + hunt).any(|npc_z| {
                (x - hunt..=x + hunt).any(|npc_x| {
                    occupied_at(npc_x, npc_z)
                        && (!reach.line_of_sight || visible(x, z, npc_x, npc_z, 1))
                })
            });
            member[(z - zone.min_z) as usize * width + (x - zone.min_x) as usize] = acquired;
        }
    }
    // Store only the nonzero bounding box. This changes the bit layout, not
    // attack membership, and costs nothing in the runtime lookup.
    if attack_min.0 <= attack_max.0
        && (attack_min != (threat.min_x, threat.min_z)
            || attack_max != (threat.max_x, threat.max_z))
    {
        let compact_width = (attack_max.0 - attack_min.0 + 1) as usize;
        let compact_height = (attack_max.1 - attack_min.1 + 1) as usize;
        let mut compact = vec![0u64; (compact_width * compact_height).div_ceil(64)];
        for z in attack_min.1..=attack_max.1 {
            for x in attack_min.0..=attack_max.0 {
                let source =
                    (z - threat.min_z) as usize * threat_width + (x - threat.min_x) as usize;
                if words[source / 64] & (1u64 << (source % 64)) != 0 {
                    let target =
                        (z - attack_min.1) as usize * compact_width + (x - attack_min.0) as usize;
                    compact[target / 64] |= 1u64 << (target % 64);
                }
            }
        }
        (threat.min_x, threat.min_z) = attack_min;
        (threat.max_x, threat.max_z) = attack_max;
        words = compact;
    }
    threat.words = words.into_boxed_slice();
    Ok((member, threat))
}

/// Subtract every cell of a moving hunter's rectangle that
/// [`mobile_acquisition`] rules out. Identical horizontal runs on consecutive
/// rows merge into one rectangle to keep the packed carve list compact.
fn append_mobile_reach_carves(
    zone: &Zone,
    member: &[bool],
    index: usize,
    carves: &mut Vec<(u16, nav_planner::router::AvoidRect)>,
) -> Result<(), crate::GenerationError> {
    let index = u16::try_from(index)
        .map_err(|_| crate::GenerationError::ZoneCarveIndexOverflow { index })?;
    let level = i32::from(zone.level);
    let width = (zone.max_x - zone.min_x + 1) as usize;
    // (min_x, max_x, carve position) of the runs that end on the previous row.
    let mut open_runs: Vec<(i32, i32, usize)> = Vec::new();
    for z in zone.min_z..=zone.max_z {
        let row = &member[(z - zone.min_z) as usize * width..][..width];
        let mut next_runs = Vec::new();
        let mut x = zone.min_x;
        while x <= zone.max_x {
            if row[(x - zone.min_x) as usize] {
                x += 1;
                continue;
            }
            let run_min = x;
            while x < zone.max_x && !row[(x + 1 - zone.min_x) as usize] {
                x += 1;
            }
            let position = match open_runs
                .iter()
                .find(|(min_x, max_x, _)| *min_x == run_min && *max_x == x)
            {
                Some(&(_, _, position)) => {
                    carves[position].1.max_z = z;
                    position
                }
                None => {
                    carves.push((
                        index,
                        nav_planner::router::AvoidRect {
                            min_x: run_min,
                            max_x: x,
                            min_z: z,
                            max_z: z,
                            level: Some(level),
                        },
                    ));
                    carves.len() - 1
                }
            };
            next_runs.push((run_min, x, position));
            x += 1;
        }
        open_runs = next_runs;
    }
    Ok(())
}

fn stationary_melee_shape(
    collision: &WorldCollision,
    spawn: WorldTile,
    size: u8,
    openable_door_faces: &HashSet<(i32, i32, i32, u8)>,
) -> Result<u64, crate::GenerationError> {
    let side = u32::from(size) + 2;
    if side * side > u64::BITS {
        return Err(crate::GenerationError::StationaryMeleeFootprintTooLarge);
    }
    let mut mask = 0u64;
    for dz in 0..u32::from(size) {
        for dx in 0..u32::from(size) {
            set_shape_cell(&mut mask, dx + 1, dz + 1, side)?;
        }
    }
    let size_i32 = i32::from(size);
    for offset in 0..size_i32 {
        let west_z = spawn
            .z
            .checked_add(offset)
            .ok_or(crate::GenerationError::StationaryMeleeFootprintOverflow { axis: "z" })?;
        if face_is_open(
            collision,
            openable_door_faces,
            spawn.x,
            west_z,
            spawn.level,
            CollisionFlag::W_W as u8,
        ) {
            set_shape_cell(
                &mut mask,
                0,
                u32::try_from(offset + 1).expect("Offset is bounded by the u8 hunter size"),
                side,
            )?;
        }
        let east_x = spawn
            .x
            .checked_add(size_i32 - 1)
            .ok_or(crate::GenerationError::StationaryMeleeFootprintOverflow { axis: "x" })?;
        if face_is_open(
            collision,
            openable_door_faces,
            east_x,
            west_z,
            spawn.level,
            CollisionFlag::W_E as u8,
        ) {
            set_shape_cell(
                &mut mask,
                u32::from(size) + 1,
                u32::try_from(offset + 1).expect("Offset is bounded by the u8 hunter size"),
                side,
            )?;
        }
        let south_x = spawn
            .x
            .checked_add(offset)
            .ok_or(crate::GenerationError::StationaryMeleeFootprintOverflow { axis: "x" })?;
        if face_is_open(
            collision,
            openable_door_faces,
            south_x,
            spawn.z,
            spawn.level,
            CollisionFlag::W_S as u8,
        ) {
            set_shape_cell(
                &mut mask,
                u32::try_from(offset + 1).expect("Offset is bounded by the u8 hunter size"),
                0,
                side,
            )?;
        }
        let north_z = spawn
            .z
            .checked_add(size_i32 - 1)
            .ok_or(crate::GenerationError::StationaryMeleeFootprintOverflow { axis: "z" })?;
        if face_is_open(
            collision,
            openable_door_faces,
            south_x,
            north_z,
            spawn.level,
            CollisionFlag::W_N as u8,
        ) {
            set_shape_cell(
                &mut mask,
                u32::try_from(offset + 1).expect("Offset is bounded by the u8 hunter size"),
                u32::from(size) + 1,
                side,
            )?;
        }
    }
    Ok(mask)
}

fn set_shape_cell(
    mask: &mut u64,
    x: u32,
    z: u32,
    width: u32,
) -> Result<(), crate::GenerationError> {
    let bit = z
        .checked_mul(width)
        .and_then(|row| row.checked_add(x))
        .filter(|bit| *bit < u64::BITS)
        .ok_or(crate::GenerationError::StationaryMeleeMaskBitOutOfRange)?;
    *mask |= 1u64 << bit;
    Ok(())
}

fn face_is_open(
    collision: &WorldCollision,
    openable_door_faces: &HashSet<(i32, i32, i32, u8)>,
    x: i32,
    z: i32,
    level: i32,
    wall_flag: u8,
) -> bool {
    let is_door = openable_door_faces.contains(&(x, z, level, wall_flag));
    is_door || collision_walk_byte(collision, x, z, level) & wall_flag == 0
}

fn collision_walk_byte(collision: &WorldCollision, x: i32, z: i32, level: i32) -> u8 {
    let Ok(plane) = usize::try_from(level) else {
        return 0;
    };
    if plane >= 4 {
        return 0;
    }
    let Some(local_x) = x.checked_sub(collision.origin.x) else {
        return 0;
    };
    let Some(local_z) = z.checked_sub(collision.origin.z) else {
        return 0;
    };
    let (Ok(local_x), Ok(local_z)) = (usize::try_from(local_x), usize::try_from(local_z)) else {
        return 0;
    };
    if local_x >= collision.width || local_z >= collision.height {
        return 0;
    }
    let Some(index) = plane
        .checked_mul(collision.width.saturating_mul(collision.height))
        .and_then(|base| {
            local_z
                .checked_mul(collision.width)
                .and_then(|row| base.checked_add(row))
        })
        .and_then(|row| row.checked_add(local_x))
    else {
        return 0;
    };
    collision.walk.get(index).copied().unwrap_or(0)
}

fn openable_door_faces(
    doors: &[crate::services::OpenableDoor],
) -> Result<HashSet<(i32, i32, i32, u8)>, crate::GenerationError> {
    let mut faces = HashSet::with_capacity(doors.len().saturating_mul(2));
    for door in doors {
        if i32::from(door.shape) != LocShape::WALL_STRAIGHT {
            continue;
        }
        let (tile_flag, opposite_flag, dx, dz) = match i32::from(door.rotation) {
            angle if angle == LocAngle::WEST => {
                (CollisionFlag::W_W as u8, CollisionFlag::W_E as u8, -1, 0)
            }
            angle if angle == LocAngle::NORTH => {
                (CollisionFlag::W_N as u8, CollisionFlag::W_S as u8, 0, 1)
            }
            angle if angle == LocAngle::EAST => {
                (CollisionFlag::W_E as u8, CollisionFlag::W_W as u8, 1, 0)
            }
            angle if angle == LocAngle::SOUTH => {
                (CollisionFlag::W_S as u8, CollisionFlag::W_N as u8, 0, -1)
            }
            _ => continue,
        };
        faces.insert((door.x, door.z, door.level, tile_flag));
        let Some(neighbor_x) = door.x.checked_add(dx) else {
            return Err(crate::GenerationError::OpenableDoorFaceOverflow { axis: "x" });
        };
        let Some(neighbor_z) = door.z.checked_add(dz) else {
            return Err(crate::GenerationError::OpenableDoorFaceOverflow { axis: "z" });
        };
        faces.insert((neighbor_x, neighbor_z, door.level, opposite_flag));
    }
    Ok(faces)
}

/// Read game and quest facts from local generator inputs.
fn selected_game_data(
    revision: Option<u16>,
    game_data_dir: &Path,
) -> Result<
    (
        std::sync::Arc<api::game_data::SelectedGameData>,
        api::game_data::QuestIdentityFacts,
    ),
    crate::GenerationError,
> {
    let selected_revision = revision.unwrap_or(274);
    let game_revision = match selected_revision {
        274 => api::selected::ClientRevision::R274,
        289 => api::selected::ClientRevision::R289,
        377 => api::selected::ClientRevision::R377,
        revision => return Err(crate::GenerationError::UnsupportedRevision { revision }),
    };

    let core_path = game_data_dir.join(format!("{selected_revision}.json"));
    let core_bytes = std::fs::read(&core_path).map_err(|source| {
        crate::GenerationError::SourceInput(crate::SourceInputError::Io {
            context: crate::SourceInputContext::GameData,
            path: core_path.clone(),
            source,
        })
    })?;
    let game_data = api::game_data::decode_game_data(&core_bytes, game_revision, &core_path)
        .map_err(
            |error| crate::GenerationError::SelectedGameDataUnavailable {
                revision: selected_revision,
                detail: error.to_string(),
            },
        )?;

    let quests_path = game_data_dir
        .join(selected_revision.to_string())
        .join("quests.json");
    let quests_bytes = std::fs::read(&quests_path).map_err(|source| {
        crate::GenerationError::SourceInput(crate::SourceInputError::Io {
            context: crate::SourceInputContext::QuestFacts,
            path: quests_path,
            source,
        })
    })?;
    let (quest_facts, _schema) =
        api::game_data::decode_quest_identity(&quests_bytes).map_err(|error| {
            crate::GenerationError::QuestFactsUnavailable {
                revision: selected_revision,
                detail: format!("{error:?}"),
            }
        })?;
    Ok((game_data, quest_facts))
}

/// Bake the whole world for one request. Every `.jm2` under the maps dir
/// bakes or the call fails; non-`.jm2` files are metadata and skipped.
pub fn bake_world(request: &BakeRequest<'_>) -> Result<BakedNav, crate::GenerationError> {
    let server_loc_dat_377 = if request.revision == Some(377) {
        Some(request.server_loc_dat_377.ok_or_else(|| {
            crate::GenerationError::SourceInput(crate::SourceInputError::Io {
                context: crate::SourceInputContext::LocDefinitions,
                path: request.config_jag.to_path_buf(),
                source: std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "revision 377 requires an explicit server_loc_dat_377 path",
                ),
            })
        })?)
    } else {
        None
    };
    let content_root = request.maps_dir.parent().unwrap_or(Path::new("."));
    let mut notes = Vec::new();

    // The 289 parser admits numeric door declarations and the closed categories
    // (pack/config_parse.rs). Resolving 377 names must not promote a named
    // op1=Open refusal into a door. Other named doors use handler proofs.
    let door_names = if request.revision == Some(377) {
        crate::transport::loc_ids_by_name(content_root)
    } else {
        HashMap::new()
    };
    let parse_doors = if request.revision == Some(377) {
        crate::pack::parse_door_config_377
    } else {
        crate::pack::parse_door_config_ids
    };
    // Openable wall door loc ids from the Server door configs.
    let mut door_ids = HashSet::new();
    // Closed door id -> the id it becomes when opened, from the same configs.
    let mut door_open_ids = HashMap::new();
    let mut parsed_door_configs = Vec::with_capacity(DOOR_CONFIGS.len() + 1);
    let mut config_failed = 0usize;
    for name in DOOR_CONFIGS {
        let path = request.doors_dir.join(name);
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                door_ids.extend(parse_doors(&text, &door_names));
                door_open_ids.extend(crate::pack::parse_door_open_ids(&text, &door_names));
                parsed_door_configs.push(path);
            }
            Err(e) => {
                if request.require_all_door_configs {
                    return Err(crate::GenerationError::SourceInput(
                        crate::SourceInputError::Io {
                            context: crate::SourceInputContext::DoorConfig,
                            path,
                            source: e,
                        },
                    ));
                }
                notes.push(format!("skipping {name}: {e}"));
                config_failed += 1;
            }
        }
    }
    // Fence gates (`scripts/general_use/configs/gates.loc`) join the door
    // set so their tiles do not stamp blocked in the bake. The configured ids
    // and source paths are passed to `door_edges` to avoid deriving them twice.
    match std::fs::read_to_string(request.gates) {
        Ok(text) => {
            door_ids.extend(parse_doors(&text, &door_names));
            door_open_ids.extend(crate::pack::parse_door_open_ids(&text, &door_names));
            parsed_door_configs.push(request.gates.to_path_buf());
        }
        Err(e) => {
            if request.require_all_door_configs {
                return Err(crate::GenerationError::SourceInput(
                    crate::SourceInputError::Io {
                        context: crate::SourceInputContext::GatesConfig,
                        path: request.gates.to_path_buf(),
                        source: e,
                    },
                ));
            }
            notes.push(format!("skipping gates.loc: {e}"));
            config_failed += 1;
        }
    }
    if config_failed == DOOR_CONFIGS.len() + 1 {
        return Err(crate::GenerationError::NoDoorConfigs {
            needed: DOOR_CONFIGS.join(", "),
            doors_dir: request.doors_dir.to_path_buf(),
            gates: request.gates.to_path_buf(),
        });
    }
    // Open states of those doors: a player can close one placed open.
    let opened_door_ids: HashSet<i32> = door_open_ids
        .iter()
        .filter(|(closed, _)| door_ids.contains(*closed))
        .map(|(_, open)| *open)
        .collect();

    // Client NPC/loc records continue to supply the navpois surface; 377
    // collision LocDefs use the engine's server-then-client LocType decode.
    let (loc_defs, npc_types, loc_types, client_varbits) = match std::fs::read(request.config_jag) {
        Ok(bytes) => {
            let jag = JagFile::new(bytes);
            let client_varbits = if request.nav_shadow {
                Some(jag.read("varbit.dat").ok_or_else(|| {
                    crate::GenerationError::NavShadowVarbitsMissing {
                        path: request.config_jag.to_path_buf(),
                    }
                })?)
            } else {
                None
            };
            let mut engine_loc_defs = None;
            let (npcs, locs) = if let Some(server_loc_dat_path) = server_loc_dat_377 {
                let cache =
                    client::config::config_377::Cache377::unpack(&jag).map_err(|source| {
                        crate::GenerationError::ConfigDecode377 {
                            path: request.config_jag.to_path_buf(),
                            source,
                        }
                    })?;
                let mut locs: Vec<client::config::LocType> =
                    cache.locs.into_iter().map(Into::into).collect();
                let server_loc_dat = std::fs::read(server_loc_dat_path).map_err(|source| {
                    crate::GenerationError::SourceInput(crate::SourceInputError::Io {
                        context: crate::SourceInputContext::LocDefinitions,
                        path: server_loc_dat_path.to_path_buf(),
                        source,
                    })
                })?;
                let client_loc_dat = jag.read("loc.dat");
                let collision_defs = loc_defs_377::from_server_and_client(
                    &mut locs,
                    &server_loc_dat,
                    client_loc_dat.as_deref(),
                )
                .map_err(|source| crate::GenerationError::ConfigDecode377 {
                    path: if source.table == "loc.dat" {
                        request.config_jag.to_path_buf()
                    } else {
                        server_loc_dat_path.to_path_buf()
                    },
                    source,
                })?;
                engine_loc_defs = Some(collision_defs);
                (cache.npcs.into_iter().map(Into::into).collect(), locs)
            } else {
                let cache = Cache::unpack(&jag);
                (cache.npcs, cache.locs)
            };
            let loc_defs = engine_loc_defs.unwrap_or_else(|| LocDefs::from_locs(&locs));
            (loc_defs, npcs, locs, client_varbits)
        }
        Err(e) => {
            return Err(crate::GenerationError::SourceInput(
                crate::SourceInputError::Io {
                    context: crate::SourceInputContext::LocDefinitions,
                    path: request.config_jag.to_path_buf(),
                    source: e,
                },
            ));
        }
    };

    // Whole-world collision bake (the walkability source of truth).
    let mut collision =
        bake_from_maps(request.maps_dir, &loc_defs, &door_ids).map_err(|source| {
            crate::GenerationError::CollisionBake {
                source: Box::new(source),
            }
        })?;
    let walkable = walkable_tiles(&collision);

    // The transport graph from the Server content tree (maps/scripts/pack
    // all live under the maps dir's parent); door edge from/to snap to the
    // nearest walkable tile on the collision just baked.
    let (game_data, quest_facts) = selected_game_data(request.revision, request.game_data_dir)?;
    let quest_source = crate::transport::QuestSource {
        facts: &quest_facts,
    };
    let shadow = if request.nav_shadow {
        let client_varbits = client_varbits.as_deref().ok_or_else(|| {
            crate::GenerationError::NavShadowVarbitsMissing {
                path: request.config_jag.to_path_buf(),
            }
        })?;
        Some(crate::transport::load_nav_shadow(
            request.engine_dir,
            content_root,
            request.maps_dir,
            &loc_types,
            client_varbits,
            request.revision.unwrap_or(274),
        )?)
    } else {
        None
    };
    let (mut graph, audit, nav_shadow) = derive_transports_for_bake(
        content_root,
        &loc_defs,
        &collision,
        (&door_ids, &parsed_door_configs),
        Some(&quest_source),
        &game_data,
        shadow,
    )?;
    assert_transmitted_varp_reqs(content_root, &graph);
    require_wilderness_teleport_legality(content_root, &graph).map_err(|detail| {
        crate::GenerationError::TransportValidation {
            validator: crate::TransportValidator::WildernessTeleportLegality,
            detail,
        }
    })?;
    require_members_guards(content_root, &graph, &audit).map_err(|detail| {
        crate::GenerationError::TransportValidation {
            validator: crate::TransportValidator::MembersGuards,
            detail,
        }
    })?;
    let derived_zones = derive_zone_table(
        content_root,
        &collision,
        &graph,
        &npc_types,
        &door_ids,
        &opened_door_ids,
    )?;
    let zone_count = derived_zones.table.zones().len();
    let group_count = derived_zones.table.groups().len();
    let hazard_count = nav_planner::zones::curated::HAZARDS.len();
    let npc_kind_count = derived_zones.npc_kind_count;
    let npc_count = derived_zones.npc_count;
    let always_count = derived_zones.always_count;
    let level_rule_count = derived_zones.level_rule_count;
    let shaped_count = derived_zones.shaped_count;
    let total_npc_spawns = derived_zones.total_npc_spawns;
    let carve_count = derived_zones.table.carves().len();
    graph.zones = Some(derived_zones.table);
    notes.push(format!(
    "zones: {zone_count} ({npc_count} NPC, {hazard_count} hazard), \
     {npc_kind_count} NPC kinds, {group_count} groups, {shaped_count} stationary melee shapes; \
     {total_npc_spawns} map NPC spawns counted; {always_count} Always / {level_rule_count} LevelRule; \
     {carve_count} carves"
));
    if audit.converted != 0 {
        notes.push(format!(
            "converted {} non-transmitted varp requirements to completed journal gates",
            audit.converted
        ));
    }
    if !audit.omitted.is_empty() {
        let mut omitted: Vec<_> = audit.omitted.into_iter().collect();
        omitted.sort_unstable_by_key(|(id, _)| *id);
        notes.push(format!("omitted non-transmitted varp-gated edges without a unique completed journal proof: {omitted:?}"));
    }

    // NPC access comes from the same content-derived facts as named-bank placements.
    let banks = derive_banks(
        content_root,
        request.game_data_dir,
        request.revision.unwrap_or(274),
    )?;

    let bank_zones_path = content_root.join(BANK_ZONES_REL);
    let bank_zones_bytes = std::fs::read(&bank_zones_path).map_err(|source| {
        crate::GenerationError::SourceInput(crate::SourceInputError::Io {
            context: crate::SourceInputContext::BankZones,
            path: bank_zones_path.clone(),
            source,
        })
    })?;
    let bank_zones_text = std::str::from_utf8(&bank_zones_bytes).map_err(|source| {
        crate::GenerationError::SourceInput(crate::SourceInputError::InvalidUtf8 {
            context: crate::SourceInputContext::BankZones,
            path: bank_zones_path,
            source,
        })
    })?;
    let zones = canlight::parse_bank_zones(bank_zones_text)?;
    let flags_ref = collision
        .flags
        .as_ref()
        .expect("bake_from_maps always stamps raw flags");
    let canlight_bits =
        canlight::bake_canlight(&collision, flags_ref, request.maps_dir, &loc_defs, &zones)?;

    // Only raw flags stay external. Optional sections retain each payload's
    // complete header and body.
    let multiway_path = request.maps_dir.join("multiway.csv");
    graph.multiway = produce_multiway_keys_from_path(&multiway_path)?;
    let atlas = crate::reachability::bake_atlas(&collision, &graph, request.maps_dir, &loc_defs)?;
    let flags = collision
        .flags
        .take()
        .expect("bake_from_maps always stamps raw flags");
    let flags_bytes =
        encode_flags_sidecar(collision.origin, collision.width, collision.height, &flags);
    drop(flags);
    notes.push(format!(
        "atlas: unmatched joins {}, exceptional landings {}, unmatched teleports {}, unmatched sessions {}",
        atlas.unmatched_join_count(),
        atlas.exceptional_landing_count(),
        atlas.unmatched_teleport_count(),
        atlas.unmatched_session_count(),
    ));
    let reach_bits = bake_reach(&collision, &graph.clone().build_indexed(&collision));
    let reach_bytes = encode_reach_sidecar(
        collision.origin,
        collision.width,
        collision.height,
        &reach_bits,
    );
    let canlight_bytes = encode_canlight_sidecar(
        collision.origin,
        collision.width,
        collision.height,
        &canlight_bits,
    );
    let pois = request
        .revision
        .map(|revision| {
            crate::services::produce_navpois(&crate::services::ProduceRequest {
                revision,
                content_root,
                npcs: &npc_types,
                locs: &loc_types,
            })
            .map(|produced| produced.bytes)
        })
        .transpose()?;
    let pack = encode_with_atlas(
        &collision,
        &graph,
        &banks,
        &atlas,
        SidecarSections {
            reach: Some(&reach_bytes),
            canlight: Some(&canlight_bytes),
            pois: pois.as_deref(),
        },
    )
    .map_err(|source| crate::GenerationError::PackEncodeFailed { source })?;
    Ok(BakedNav {
        pack,
        flags: flags_bytes,
        summary: BakeSummary {
            mapsquares: squares_baked(request.maps_dir),
            width: collision.width,
            height: collision.height,
            walkable,
            edges: graph.edges.len(),
            banks: banks.len(),
        },
        notes,
        nav_shadow,
    })
}

/// Count `.jm2` files under `maps_dir` (for the summary line).
pub fn squares_baked(maps_dir: &Path) -> usize {
    std::fs::read_dir(maps_dir)
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("jm2"))
                .count()
        })
        .unwrap_or(0)
}

/// Count tiles with no walk-blocking flag on the bake's level-0 plane.
fn walkable_tiles(c: &WorldCollision) -> usize {
    (0..c.height)
        .flat_map(|z| (0..c.width).map(move |x| (c.origin.x + x as i32, c.origin.z + z as i32)))
        .filter(|(x, z)| {
            c.walkable(WorldTile {
                x: *x,
                z: *z,
                level: 0,
            })
        })
        .count()
}

#[cfg(test)]
#[path = "bake_tests.rs"]
mod tests;
