//! Hunter zone-table derivation: the per-spawn hunt zones, their stationary
//! shapes, visibility carves and mobile threat envelopes, packed with the
//! curated zone groups and hazards into the final [`ZoneTable`].

use std::collections::{HashMap, HashSet};
use std::path::Path;

use api::snapshot::WorldTile;
use nav_planner::collision::WorldCollision;
use nav_planner::zones::{
    ThreatEnvelope, Zone, ZoneClass, ZoneFootprint, ZoneGrid, ZoneGroup, ZoneKind, ZoneKindFlags,
    ZoneTable, ZoneTableParts, NO_GROUP, NO_SHAPE,
};

use crate::services::StepStrategy;

use super::doors::{openable_door_faces, openable_door_within};
use super::hunter_doors;
use super::hunter_reach::{append_mobile_reach_carves, mobile_acquisition, MobileReach};
use super::stationary_ranged::{
    append_ranged_visibility_carves, packable_stationary_ranged_zone, stationary_ranged_bounds,
};

/// The derived hunter zone table plus the summary counts the bake reports.
pub(super) struct DerivedZones {
    pub table: ZoneTable,
    pub npc_count: usize,
    pub npc_kind_count: usize,
    pub always_count: usize,
    pub level_rule_count: usize,
    pub shaped_count: usize,
    pub total_npc_spawns: usize,
}

/// One spawn's not-yet-packed zone. `shape_bits` and `mobile_reach` are
/// resolved against the collision and door faces during assembly; `carve_size`
/// and `carve_melee` feed the ranged-visibility carve without the definition.
struct PendingZone {
    zone: Zone,
    npc_id: i32,
    shape_bits: Option<u64>,
    carve_visibility: bool,
    carve_size: i32,
    carve_melee: bool,
    mobile_reach: Option<MobileReach>,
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

/// The nameable engine facts drawn from one hunter definition, so the zone
/// construction can be decomposed without naming the services-internal type.
struct HuntFacts {
    id: String,
    stationary: bool,
    never_wanders: bool,
    wanderrange: i32,
    huntrange: i32,
    maxrange: i32,
    attackrange: i32,
    size: i32,
    melee: bool,
    ap: bool,
    line_of_sight: bool,
    strategy: Option<StepStrategy>,
}

/// The zone geometry and pack coordinates every branch builds its zone with.
struct ZonePlan {
    tile: WorldTile,
    class: ZoneClass,
    cap: u16,
    kind: u16,
}

/// The shared collision and door context the stationary-melee branch needs.
struct ZoneBuildContext<'a> {
    inputs: &'a crate::services::HunterBakeInputs,
    collision: &'a WorldCollision,
    movable_door_faces: &'a HashSet<(i32, i32, i32, u8)>,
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

/// The npc ids a spawn references whose definition hunts (`huntrange > 0`).
fn collect_used_ids(inputs: &crate::services::HunterBakeInputs) -> HashSet<i32> {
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
    used_ids
}

/// One [`ZoneKind`] and its `npc_id` index per used definition, in definition
/// order. The combat level must fit the packed `u16` vislevel.
fn build_zone_kinds(
    inputs: &crate::services::HunterBakeInputs,
    used_ids: &HashSet<i32>,
) -> Result<(Vec<ZoneKind>, HashMap<i32, u16>), crate::GenerationError> {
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
            ZoneKindFlags {
                ap: definition.attack_styles.ap,
                vis_off: definition.vis_off,
            },
        ));
    }
    Ok((kinds, kind_indices))
}

/// The movable door faces and the per-tile flag masks they remove.
type DoorMasks = (HashSet<(i32, i32, i32, u8)>, HashMap<(i32, i32, i32), u32>);

/// The movable door faces and the per-tile flag masks they remove. A door may
/// open, so only its own wall and projectile face are cleared, not permanent
/// collision elsewhere in the hunter's rectangle.
fn build_door_masks(
    inputs: &crate::services::HunterBakeInputs,
) -> Result<DoorMasks, crate::GenerationError> {
    let mut movable_door_faces = openable_door_faces(&inputs.openable_doors)?;
    movable_door_faces.extend(openable_door_faces(&inputs.opened_doors)?);
    let mut door_masks = HashMap::new();
    for &(x, z, level, face) in &movable_door_faces {
        *door_masks.entry((x, z, level)).or_insert(0u32) |=
            u32::from(face) | (u32::from(face) << 9);
    }
    Ok((movable_door_faces, door_masks))
}

/// One pending zone per hunting spawn, in spawn order. The queue, stationary
/// melee, stationary ranged and mobile branches each build their zone shape.
fn build_pending_zones(
    inputs: &crate::services::HunterBakeInputs,
    collision: &WorldCollision,
    kind_indices: &HashMap<i32, u16>,
    movable_door_faces: &HashSet<(i32, i32, i32, u8)>,
) -> Result<Vec<PendingZone>, crate::GenerationError> {
    let definitions: HashMap<_, _> = inputs
        .definitions
        .iter()
        .map(|definition| (definition.npc_id, definition))
        .collect();
    let context = ZoneBuildContext {
        inputs,
        collision,
        movable_door_faces,
    };
    let mut pending = Vec::new();
    for spawn in &inputs.spawns {
        let Some(definition) = definitions.get(&spawn.npc_id).copied() else {
            return Err(crate::GenerationError::HunterSpawnMissingConfig {
                npc_id: spawn.npc_id,
            });
        };
        if definition.huntrange < 1 {
            continue;
        }
        let facts = HuntFacts {
            id: definition.id.clone(),
            stationary: definition.stationary(),
            never_wanders: definition.never_wanders,
            wanderrange: definition.wanderrange,
            huntrange: definition.huntrange,
            maxrange: definition.maxrange,
            attackrange: definition.attackrange,
            size: definition.size,
            melee: definition.attack_styles.melee,
            ap: definition.attack_styles.ap,
            line_of_sight: definition.check_lineofsight,
            strategy: StepStrategy::of(definition.move_restrict),
        };
        let (class, cap) = hunt_class_and_cap(
            &definition.id,
            &definition.check_nottoostrong,
            definition.vislevel,
        )?;
        let dispatch = match player_hunt_dispatch(&definition.find_newmode) {
            Ok(dispatch) => dispatch,
            Err(trigger) => {
                return Err(crate::GenerationError::HunterFindModeUnsupported {
                    npc_id: definition.id.clone(),
                    value: trigger,
                });
            }
        };
        let kind = *kind_indices.get(&spawn.npc_id).ok_or_else(|| {
            crate::GenerationError::HunterKindMissing {
                npc_id: definition.id.clone(),
            }
        })?;
        let size = definition.size;
        if size < 1 {
            return Err(crate::GenerationError::HunterSizeInvalid {
                npc_id: definition.id.clone(),
                size,
            });
        }
        let plan = ZonePlan {
            tile: WorldTile {
                x: spawn.x,
                z: spawn.z,
                level: i32::from(spawn.level),
            },
            class,
            cap,
            kind,
        };
        let (zone, shape_bits, mobile_reach) = if dispatch == HuntDispatch::Queue {
            queue_zone_pending(&facts, &plan)?
        } else if facts.stationary && !facts.ap {
            stationary_melee_zone_pending(&facts, &plan, &context)?
        } else if facts.stationary && facts.ap {
            stationary_ranged_zone_pending(&facts, &plan)?
        } else {
            mobile_zone_pending(&facts, &plan)?
        };
        // Only a stationary NPC always casts from its spawn.
        let carve_visibility = facts.ap && facts.line_of_sight && facts.stationary;
        pending.push(PendingZone {
            zone,
            npc_id: spawn.npc_id,
            shape_bits,
            carve_visibility,
            carve_size: facts.size,
            carve_melee: facts.melee,
            mobile_reach,
        });
    }
    Ok(pending)
}

/// The pack combat class and cap a definition's `checknottoostrong` and combat
/// level resolve to. `off` is always-on; `outside_wilderness` follows the level
/// rule with a `2 * vislevel` cap.
fn hunt_class_and_cap(
    id: &str,
    check_nottoostrong: &str,
    vislevel: i32,
) -> Result<(ZoneClass, u16), crate::GenerationError> {
    let class = match check_nottoostrong.to_ascii_lowercase().as_str() {
        "off" => ZoneClass::Always,
        "outside_wilderness" => ZoneClass::LevelRule,
        other => {
            return Err(crate::GenerationError::HunterCheckModeUnsupported {
                npc_id: id.to_owned(),
                value: other.to_owned(),
            })
        }
    };
    let cap = if class == ZoneClass::Always {
        u16::MAX
    } else {
        u16::try_from(vislevel)
            .ok()
            .and_then(|level| level.checked_mul(2))
            .ok_or_else(|| crate::GenerationError::HunterCombatCapInvalid {
                npc_id: id.to_owned(),
            })?
    };
    Ok((class, cap))
}

/// The queue-trigger square: wander box plus hunt range around the spawn.
fn queue_zone_pending(
    facts: &HuntFacts,
    plan: &ZonePlan,
) -> Result<(Zone, Option<u64>, Option<MobileReach>), crate::GenerationError> {
    // The engine trigger is the huntrange square around the NPC's
    // current south-west tile. A wanderer can leave its spawn, so the
    // packed square also covers that wander box. No melee shape: a
    // cleared corner is still a trigger.
    let wander = if facts.stationary || facts.never_wanders {
        0
    } else {
        facts.wanderrange
    };
    let radius = wander.checked_add(facts.huntrange).ok_or_else(|| {
        crate::GenerationError::HunterAcquisitionRadiusOverflow {
            npc_id: facts.id.clone(),
        }
    })?;
    let zone = queue_trigger_zone(plan.tile, radius, plan.class, plan.cap, plan.kind).map_err(
        |detail| crate::GenerationError::StationaryHunterBoundsInvalid {
            npc_id: facts.id.clone(),
            detail,
        },
    )?;
    Ok((zone, None, None))
}

/// The stationary melee footprint: a `size`×`size` shape, widened conservatively
/// near movable non-straight door leaves.
fn stationary_melee_zone_pending(
    facts: &HuntFacts,
    plan: &ZonePlan,
    context: &ZoneBuildContext<'_>,
) -> Result<(Zone, Option<u64>, Option<MobileReach>), crate::GenerationError> {
    let width = u8::try_from(facts.size)
        .ok()
        .filter(|size| *size <= 6)
        .ok_or_else(|| crate::GenerationError::StationaryMeleeHunterTooLarge {
            npc_id: facts.id.clone(),
        })?;
    let bits = hunter_doors::stationary_shape(
        context.inputs,
        context.collision,
        plan.tile,
        width,
        context.movable_door_faces,
    )
    .map_err(
        |source| crate::GenerationError::StationaryMeleeShapeInvalid {
            npc_id: facts.id.clone(),
            source: Box::new(source),
        },
    )?;
    Ok((
        Zone::shaped_npc(
            plan.tile,
            ZoneFootprint {
                width,
                height: width,
            },
            plan.class,
            plan.cap,
            plan.kind,
            NO_SHAPE,
        ),
        Some(bits),
        None,
    ))
}

/// The stationary ranged attack intersection, packed as the smallest covering
/// square around the south-west tile.
fn stationary_ranged_zone_pending(
    facts: &HuntFacts,
    plan: &ZonePlan,
) -> Result<(Zone, Option<u64>, Option<MobileReach>), crate::GenerationError> {
    let attack_range = facts.attackrange.max(facts.melee as i32);
    let (min_x, min_z, max_x, max_z) =
        stationary_ranged_bounds(plan.tile, facts.size, facts.huntrange, attack_range).map_err(
            |detail| crate::GenerationError::StationaryHunterBoundsInvalid {
                npc_id: facts.id.clone(),
                detail,
            },
        )?;
    // Unshaped zones must be squares around the south-west tile. A
    // size>1 footprint makes the attack intersection wider east and
    // north; the pack stores the smallest covering square, which
    // includes that intersection.
    let zone = packable_stationary_ranged_zone(
        plan.tile,
        (min_x, min_z, max_x, max_z),
        (plan.class, plan.cap, plan.kind),
    )
    .map_err(
        |detail| crate::GenerationError::StationaryHunterBoundsInvalid {
            npc_id: facts.id.clone(),
            detail,
        },
    )?;
    Ok((zone, None, None))
}

/// The mobile hunter's envelope: acquisition and pursuit bounded by the spawn
/// tether and the wander box, resolved into a [`MobileReach`].
fn mobile_zone_pending(
    facts: &HuntFacts,
    plan: &ZonePlan,
) -> Result<(Zone, Option<u64>, Option<MobileReach>), crate::GenerationError> {
    let wander = if facts.never_wanders {
        0
    } else {
        facts.wanderrange
    };
    let acquisition = wander.checked_add(facts.huntrange).ok_or_else(|| {
        crate::GenerationError::HunterAcquisitionRadiusOverflow {
            npc_id: facts.id.clone(),
        }
    })?;
    let attack_range = if facts.ap { facts.attackrange } else { 1 };
    let tether_range = (if facts.ap { facts.attackrange } else { 0 }).max(facts.melee as i32);
    let tether = facts.maxrange.checked_add(tether_range).ok_or_else(|| {
        crate::GenerationError::HunterTetherRangeOverflow {
            npc_id: facts.id.clone(),
        }
    })?;
    let radius = u8::try_from(acquisition.min(tether)).map_err(|_| {
        crate::GenerationError::HunterRadiusTooLarge {
            npc_id: facts.id.clone(),
            radius: acquisition.min(tether),
        }
    })?;
    // A chase holds the NPC's footprint next to a target that is still
    // inside the tether, and a non-wandering NPC stays wherever its last
    // chase ended, so it can hunt from anywhere in that envelope.
    let move_radius = tether
        .checked_add(facts.size)
        .ok_or_else(|| crate::GenerationError::HunterChaseRadiusOverflow {
            npc_id: facts.id.clone(),
        })?
        .max(wander);
    let strategy = facts
        .strategy
        .ok_or_else(|| crate::GenerationError::HunterStepRuleMissing {
            npc_id: facts.id.clone(),
        })?;
    let reach = MobileReach {
        size: facts.size,
        move_radius,
        hunt_range: facts.huntrange,
        attack_range,
        target_radius: i32::from(u8::try_from(tether).map_err(|_| {
            crate::GenerationError::HunterRadiusTooLarge {
                npc_id: facts.id.clone(),
                radius: tether,
            }
        })?),
        melee: facts.melee,
        ap: facts.ap,
        line_of_sight: facts.line_of_sight,
        strategy,
    };
    Ok((
        Zone::npc(plan.tile, radius, plan.class, plan.cap, plan.kind),
        None,
        Some(reach),
    ))
}

/// The assembled zone list plus the shape bit words, visibility carves and
/// mobile threat envelopes the pack encodes.
type AssembledZones = (
    Vec<Zone>,
    Vec<u64>,
    Vec<(u16, nav_planner::router::AvoidRect)>,
    Vec<ThreatEnvelope>,
);

/// Resolve each pending zone's shape, visibility carves and mobile threat
/// envelope against the collision, then assemble the packed zone list.
fn assemble_zones(
    pending: Vec<PendingZone>,
    collision: &WorldCollision,
    inputs: &crate::services::HunterBakeInputs,
    door_masks: &HashMap<(i32, i32, i32), u32>,
) -> Result<AssembledZones, crate::GenerationError> {
    let mut zones = Vec::with_capacity(pending.len() + nav_planner::zones::curated::HAZARDS.len());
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
            append_ranged_visibility_carves(
                collision,
                &row.zone,
                zones.len(),
                row.carve_size,
                row.carve_melee,
                &mut carves,
            )?;
        }
        if let Some(reach) = row.mobile_reach {
            if hunter_doors::needs_conservative_reach(inputs, &row.zone, reach) {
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
    Ok((zones, shapes, carves, threats))
}

/// Assign each curated zone group its member zones. A zone already in another
/// group is an error, and an empty group is an error.
fn build_curated_groups(
    zones: &mut [Zone],
    kinds: &[ZoneKind],
) -> Result<Vec<ZoneGroup>, crate::GenerationError> {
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
    Ok(groups)
}

/// Append the curated hazard zones after the NPC zones and kinds.
fn append_hazards(
    kinds: &mut Vec<ZoneKind>,
    zones: &mut Vec<Zone>,
) -> Result<(), crate::GenerationError> {
    for hazard in nav_planner::zones::curated::HAZARDS {
        let kind_index = u16::try_from(kinds.len())
            .map_err(|_| crate::GenerationError::ZoneKindCountOverflow)?;
        kinds.push(ZoneKind::new(
            hazard.id,
            hazard.label,
            -1,
            0,
            ZoneKindFlags::default(),
        ));
        zones.push(Zone::hazard(hazard.rect, hazard.level, kind_index));
    }
    Ok(())
}

/// Derive the whole-world hunter zone table from the content tree and the
/// baked collision, resolving every spawn into a zone, shape, carve or threat.
pub(super) fn derive_zone_table(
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
    let used_ids = collect_used_ids(&inputs);
    let (mut kinds, kind_indices) = build_zone_kinds(&inputs, &used_ids)?;
    let (movable_door_faces, door_masks) = build_door_masks(&inputs)?;
    let mut pending = build_pending_zones(&inputs, collision, &kind_indices, &movable_door_faces)?;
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
    let (mut zones, shapes, carves, threats) =
        assemble_zones(pending, collision, &inputs, &door_masks)?;
    let groups = build_curated_groups(&mut zones, &kinds)?;

    let npc_kind_count = kinds.len();
    append_hazards(&mut kinds, &mut zones)?;
    let table = ZoneTable::from_parts(
        ZoneTableParts {
            zones,
            kinds,
            groups,
            carves,
            shapes,
        },
        ZoneGrid {
            origin: collision.origin,
            cols: u32::try_from(collision.width)
                .map_err(|_| crate::GenerationError::ZoneGridDimensionOverflow { axis: "width" })?,
            rows: u32::try_from(collision.height).map_err(|_| {
                crate::GenerationError::ZoneGridDimensionOverflow { axis: "height" }
            })?,
        },
        &graph.wilderness,
    )
    .and_then(|table| table.with_threat_envelopes(threats))
    .map_err(|source| crate::GenerationError::DerivedZoneTableInvalid { source })?;
    Ok(DerivedZones {
        npc_count,
        npc_kind_count,
        always_count,
        level_rule_count: npc_count - always_count,
        shaped_count: table.shapes().len(),
        total_npc_spawns: inputs.total_npc_spawns,
        table,
    })
}
