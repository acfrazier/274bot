use super::*;
use crate::walk_permissions::DangerDecision;
use nav_planner::router::AvoidRect;

/// One `label [name]` item per zone key, in key order: the text a refusal
/// names each blocking zone by.
pub(crate) fn zone_witness_items(
    table: &nav_planner::zones::ZoneTable,
    keys: &[ZoneKey],
) -> Vec<String> {
    keys.iter()
        .map(|&key| format!("{} [{}]", table.label(key), table.name(key)))
        .collect()
}

pub(crate) fn blocked_zone_detail(
    table: &nav_planner::zones::ZoneTable,
    keys: &[ZoneKey],
) -> String {
    format!(
        "{BLOCKED_ZONES_PREFIX}{}",
        zone_witness_items(table, keys).join(", ")
    )
}
pub(super) const BLOCKED_ZONES_PREFIX: &str = "blocked by danger zones: ";
pub(super) const ZONE_HINT_PREFIX: &str = "a route exists if these zones are crossed: ";

pub(super) fn zone_hint_detail(table: &nav_planner::zones::ZoneTable, keys: &[ZoneKey]) -> String {
    format!(
        "{ZONE_HINT_PREFIX}{}",
        zone_witness_items(table, keys).join(", ")
    )
}

/// How a user lets a script walk cross the zones its refusal names.
/// WalkTo carries its own one-walk hint (`walk_map/actions.rs`).
pub(super) const SCRIPT_DANGER_HINT: &str =
    "to allow it, set Danger routing to Always in Nav config, or allow danger zones in the script's own settings if it has that option";

/// Resolve a walk's frozen avoid rectangles and validate its named crossings.
/// A non-empty `cross` list reaches the one danger decision as
/// `crossing_requested`, never here.
pub(crate) fn resolve_route_exclusions(
    world: &NavWorld,
    from: WorldTile,
    to: WorldTile,
    state: &WorldState,
    mut exclusions: ScriptRouteExclusions,
) -> Result<ScriptRouteExclusions, String> {
    if exclusions.avoid_wire.len() > route_inspect::MAX_AVOID {
        return Err("avoidZones: more than 16 entries".to_string());
    }
    let zones = world.graph.zones.as_ref();
    for entry in &exclusions.avoid_wire {
        push_avoid_wire(&mut exclusions.avoid, entry, zones, from, to, state)?;
    }
    if exclusions.avoid.len() > route_inspect::MAX_AVOID {
        return Err("avoidZones: more than 16 entries".to_string());
    }
    check_avoid_bounds(&exclusions.avoid)?;
    // Every name must resolve against the pack's catalog. The list has no
    // length limit.
    check_crossings(&exclusions.cross, zones)?;
    Ok(exclusions)
}

/// Appends one wire avoid entry: a literal rectangle, or the rectangles of a
/// catalog zone.
fn push_avoid_wire(
    avoid: &mut Vec<AvoidRect>,
    entry: &script::interact::InspectAvoidWire,
    zones: Option<&nav_planner::zones::ZoneTable>,
    from: WorldTile,
    to: WorldTile,
    state: &WorldState,
) -> Result<(), String> {
    match entry {
        script::interact::InspectAvoidWire::Rect {
            min_x,
            max_x,
            min_z,
            max_z,
            level,
        } => avoid.push(AvoidRect {
            min_x: *min_x,
            max_x: *max_x,
            min_z: *min_z,
            max_z: *max_z,
            level: *level,
        }),
        script::interact::InspectAvoidWire::Catalog(id) => {
            push_catalog_avoid(avoid, id.as_str(), zones, from, to, state)?;
        }
        script::interact::InspectAvoidWire::Unsupported => {
            return Err("avoidZones: expected a rectangle or a known catalog zone id".to_string());
        }
    }
    Ok(())
}

/// Appends the rectangles of a known catalog zone, from its baked group.
fn push_catalog_avoid(
    avoid: &mut Vec<AvoidRect>,
    id: &str,
    zones: Option<&nav_planner::zones::ZoneTable>,
    from: WorldTile,
    to: WorldTile,
    state: &WorldState,
) -> Result<(), String> {
    let Some(table) = zones else {
        return Err(format!(
            "avoidZones: zone catalog unavailable for {id:?} (legacy grid pack)"
        ));
    };
    if !nav_planner::zones::AVOID_CATALOG_IDS.contains(&id) {
        return Err(format!("avoidZones: unknown zone {id:?}"));
    }
    let Some(group) = table.resolve(id).and_then(|key| match key {
        ZoneKey::Group(index) => table.groups().get(usize::from(index)),
        ZoneKey::Zone(_) => None,
    }) else {
        return Err(format!(
            "avoidZones: catalog zone {id:?} has no baked group geometry"
        ));
    };
    match id {
        "white-wolf-mountain" => avoid.push(group.rect),
        "draynor-jail-guards" => {
            push_draynor_guards(avoid, table, &group.members, from, to, state);
        }
        _ => unreachable!(),
    }
    Ok(())
}

/// The Draynor jail guard zones avoid as one group: all members unless an
/// endpoint lies inside one of them or the player's combat level is above 50.
fn push_draynor_guards(
    avoid: &mut Vec<AvoidRect>,
    table: &nav_planner::zones::ZoneTable,
    members: &[u16],
    from: WorldTile,
    to: WorldTile,
    state: &WorldState,
) {
    let endpoint_inside = members.iter().any(|member| {
        let rect = draynor_member_rect(table, *member);
        rect.contains(from) || rect.contains(to)
    });
    let combat_high = state.combat_level.is_some_and(|level| level > 50);
    if !endpoint_inside && !combat_high {
        avoid.extend(
            members
                .iter()
                .map(|member| draynor_member_rect(table, *member)),
        );
    }
}

/// The rectangle of one zone member of a catalog group.
fn draynor_member_rect(table: &nav_planner::zones::ZoneTable, member: u16) -> AvoidRect {
    let zone = &table.zones()[usize::from(member)];
    AvoidRect {
        min_x: zone.min_x,
        max_x: zone.max_x,
        min_z: zone.min_z,
        max_z: zone.max_z,
        level: Some(i32::from(zone.level)),
    }
}

/// Rejects a rectangle with inverted bounds or a level outside 0-3.
fn check_avoid_bounds(avoid: &[AvoidRect]) -> Result<(), String> {
    for rect in avoid {
        let level_off = rect.level.is_some_and(|level| !(0..=3).contains(&level));
        if rect.min_x > rect.max_x || rect.min_z > rect.max_z || level_off {
            return Err(
                "avoidZones: a rectangle with inverted bounds or a level off 0-3".to_string(),
            );
        }
    }
    Ok(())
}

/// Every named crossing zone must resolve against the pack's catalog.
fn check_crossings(
    cross: &[Arc<str>],
    zones: Option<&nav_planner::zones::ZoneTable>,
) -> Result<(), String> {
    for name in cross {
        let Some(table) = zones else {
            return Err(format!(
                "crossZones: zone catalog unavailable (legacy grid pack); cannot resolve {name:?}"
            ));
        };
        if table.resolve(name).is_none() {
            return Err(format!("crossZones: unknown zone {name:?}"));
        }
    }
    Ok(())
}
/// Exclusions retained with a request so reconnects re-resolve the original
/// symbolic catalog entries at their new arm-time endpoints.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ScriptRouteExclusions {
    pub(crate) avoid: Vec<AvoidRect>,
    pub(crate) avoid_wire: Vec<script::interact::InspectAvoidWire>,
    pub(crate) cross: Vec<Arc<str>>,
}
impl ScriptRouteExclusions {
    pub(super) fn is_empty(&self) -> bool {
        self.avoid.is_empty() && self.avoid_wire.is_empty() && self.cross.is_empty()
    }
}

pub(super) fn native_route_exclusions(
    avoid: &[Arc<str>],
    cross: &[Arc<str>],
    compat: Option<&ScriptRouteExclusions>,
) -> ScriptRouteExclusions {
    // Compat requests keep their original wire entries: re-resolve them at the
    // new endpoints, not at rectangles from the previous find, which would
    // otherwise accumulate on every reissue.
    let mut exclusions = compat.map_or_else(ScriptRouteExclusions::default, |original| {
        ScriptRouteExclusions {
            avoid_wire: original.avoid_wire.clone(),
            cross: original.cross.clone(),
            ..Default::default()
        }
    });
    for name in avoid {
        if !exclusions.avoid_wire.iter().any(|entry| {
            matches!(entry, script::interact::InspectAvoidWire::Catalog(existing) if existing == name.as_ref())
        }) {
            exclusions
                .avoid_wire
                .push(script::interact::InspectAvoidWire::Catalog(name.to_string()));
        }
    }
    for name in cross {
        if !exclusions.cross.contains(name) {
            exclusions.cross.push(Arc::clone(name));
        }
    }
    exclusions
}

/// A native walk's exclusions and its one danger decision; a compat walk keeps
/// its original wire entries, and its `crossZones` is the crossing request.
pub(super) fn native_walk_danger(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    request: (&[Arc<str>], &[Arc<str>], script::native::WalkOptions),
    session_permissions: Option<script::native::WalkPermissions>,
    compat: Option<&ScriptRouteExclusions>,
) -> (ScriptRouteExclusions, FindOptions, DangerDecision) {
    let (avoid, cross, walk) = request;
    let exclusions = native_route_exclusions(avoid, cross, compat);
    let (options, decision) = super::super::walk_permissions::native_admission(
        navs,
        name,
        walk,
        session_permissions,
        !exclusions.cross.is_empty(),
    );
    (exclusions, options, decision)
}
