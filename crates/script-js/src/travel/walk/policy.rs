//! Walk policy, the resilient-walk options and the shared walk predicates.

use super::*;

pub(in crate::travel) fn scene_now(host: &mut dyn Host) -> Instant {
    host.clock().now()
}

/// Frozen `WalkOptions.policy` fields the host walk reads (`types.ts:154`).
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::travel) struct WalkPolicy {
    #[serde(default)]
    pub(in crate::travel) use_teleports: Option<bool>,
    #[serde(default)]
    pub(in crate::travel) distance_before_teleport: Option<i32>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::travel) struct WalkResilientOpts {
    #[serde(default)]
    pub(in crate::travel) radius: i32,
    #[serde(default)]
    pub(in crate::travel) attempts: Option<u32>,
    #[serde(default)]
    pub(in crate::travel) timeout_ms: Option<u64>,
    #[serde(default)]
    pub(in crate::travel) scene_radius: Option<i32>,
    #[serde(default)]
    pub(in crate::travel) use_teleport_catalog: Option<bool>,
    #[serde(default)]
    pub(in crate::travel) policy: WalkPolicy,
    /// Frozen `avoidZones`: rectangles and the known frozen catalog ids are
    /// resolved by the host at the walk's arm-time endpoints.
    #[serde(default)]
    pub(in crate::travel) avoid_zones: Vec<InspectAvoidWire>,
    /// Per-walk named danger-zone exemptions.
    #[serde(default)]
    pub(in crate::travel) cross_zones: Vec<String>,
    /// Additive prerequisite grants; an explicit false narrows global allow.
    #[serde(default)]
    pub(in crate::travel) allow_prereq_dialogue: Option<bool>,
    #[serde(default)]
    pub(in crate::travel) allow_quest_start: Option<bool>,
}

#[derive(Deserialize)]
pub struct WalkResilientArgs {
    pub(in crate::travel) tile: TileArg,
    #[serde(default)]
    pub(in crate::travel) opts: WalkResilientOpts,
}

pub fn known_avoid_catalog_id(id: &str) -> bool {
    script::native::AVOID_CATALOG_IDS.contains(&id)
}

/// Why `avoid` cannot route, if it cannot: an unknown catalog id, a
/// rectangle with inverted bounds or a level off 0–3, or more than
/// [`MAX_AVOID`] raw entries. The host rechecks the expanded rectangle bound.
pub fn avoid_refusal(avoid: &[InspectAvoidWire]) -> Option<String> {
    if avoid.len() > MAX_AVOID {
        return Some("avoidZones: more than 16 entries".into());
    }
    avoid.iter().find_map(zone_refusal)
}

/// The refusal for one avoid zone, if it cannot route.
fn zone_refusal(zone: &InspectAvoidWire) -> Option<String> {
    match zone {
        InspectAvoidWire::Unsupported => {
            Some("avoidZones: expected a rectangle or a known catalog zone id".into())
        }
        InspectAvoidWire::Catalog(id) if !known_avoid_catalog_id(id) => {
            Some(format!("avoidZones: unknown zone {id:?}"))
        }
        InspectAvoidWire::Catalog(_) => None,
        InspectAvoidWire::Rect {
            min_x,
            max_x,
            min_z,
            max_z,
            level,
        } => {
            (min_x > max_x || min_z > max_z || level.is_some_and(|level| !(0..=3).contains(&level)))
                .then(|| "avoidZones: a rectangle with inverted bounds or a level off 0-3".into())
        }
    }
}

/// Frozen `resolveWalkUseTeleports` (`WalkExecutor.ts:165–177`): an explicit
/// false wins, then an explicit true. Unset falls to the global
/// `navTeleports` toggle, which the host does not have; its frozen default
/// is off.
pub fn resolve_teleports(catalog: Option<bool>, policy: Option<bool>) -> bool {
    if catalog == Some(false) || policy == Some(false) {
        return false;
    }
    catalog == Some(true) || policy == Some(true)
}

/// Frozen `teleportAllowedByPolicy`'s span gate (`policy.ts:61–67`) with
/// `routeSpanChebyshev` (`policy.ts:72–74`, levels ignored).
pub fn teleport_span_allows(min_span: i32, from: WorldTile, to: WorldTile) -> bool {
    min_span <= 0 || (from.x - to.x).abs().max((from.z - to.z).abs()) >= min_span
}

/// Frozen `walkChebyshev`: Chebyshev on the plane, never close across a floor.
pub(in crate::travel) fn walk_chebyshev(a: WorldTile, b: WorldTile) -> i32 {
    let xz = (a.x - b.x).abs().max((a.z - b.z).abs());
    if a.level == b.level {
        xz
    } else {
        1_000_000 + xz
    }
}

pub(in crate::travel) fn world(tile: Tile) -> WorldTile {
    WorldTile {
        x: tile.x,
        z: tile.z,
        level: tile.level,
    }
}

/// The posted player tile since the login.
pub fn here() -> Option<WorldTile> {
    with_scene(|scene| scene.since_login().here().map(world))
}

/// Whether the posted session marks an owned random event (`ours`).
pub(in crate::travel) fn ours() -> bool {
    with_scene(|scene| scene.since_login().ours().unwrap_or(false))
}

/// Whether this walking operation has a runtime event or user-movement
/// intent pending. Guardian `hold` freezes the row rather than interrupting.
pub fn interrupted(host: &dyn Host) -> bool {
    host.event_pending() || ours() || host.user_move_intent_interrupted()
}

/// Frozen `backoffTicks` (`walkLadder.ts:39–40`).
pub(in crate::travel) fn backoff_ticks(no_progress_passes: u32) -> u32 {
    BACKOFF_MAX.min(BACKOFF_MIN + 2 * no_progress_passes.saturating_sub(1))
}
