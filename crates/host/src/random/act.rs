//! The guardian's Act-phase helpers: the tool / hazard / sacrificial /
//! fishing predicates, the per-slot [`GearLoss`] history, the [`PlantActor`]
//! handle and the wrong-talk cooldown bin (guardian spec
//! `2026-09-01-random-event-guardian-design.md`).

use std::collections::{HashMap, VecDeque};

use super::{CooldownMap, PICK_NAME};
use api::query::SceneQuery;
use api::random::RandomKind;
use api::snapshot::{GameSnapshot, ItemView, NpcView, WorldTile};

/// Ground-search radius for lost tool/gear (rs2b0t `.within(10)`).
pub const LOST_GEAR_RADIUS: i32 = 10;

/// Hazard loc source names in detection order, with optional display-name
/// overrides for random-event detection.
pub(super) const HAZARD_LOCS: [(&str, Option<&str>); 3] = [
    ("whirlpool", None),
    ("gas chest", Some("poisonous gas")),
    ("smoking rock", None),
];

/// Frozen random-event step distance (`RandomEvents.ts:64-65`).
pub const HAZARD_STEP: i32 = 4;
/// `eventEvade.ts:7-16` order, retained for equal-distance hazard choices.
pub const HAZARD_COMPASS: [(i32, i32); 8] = [
    (1, 0),
    (1, 1),
    (0, 1),
    (-1, 1),
    (-1, 0),
    (-1, -1),
    (0, -1),
    (1, -1),
];

/// Pack-full sacrificial drop names, matched as substrings (the rs2b0t
/// `COMMON_BANK_LOOT` junk list; a name that is not a 274 obj never
/// matches a held row, so the take falls through).
pub const SACRIFICIAL_DROP: &[&str] = &[
    "uncut",
    "sapphire",
    "emerald",
    "ruby",
    "diamond",
    "opal",
    "jade",
    "topaz",
    "strange fruit",
    "beer",
    "kebab",
];

/// Fishing gear the macro randoms can knock off (rs2b0t `FISHING_GEAR`).
/// Consumables (bait/feather) are not stolen tools and are not tracked.
pub const FISHING_GEAR: &[&str] = &[
    "small fishing net",
    "big fishing net",
    "fishing rod",
    "oily fishing rod",
    "fly fishing rod",
    "harpoon",
    "lobster pot",
];

/// How long a proved fishing-gear loss stays recoverable (rs2b0t 90 s).
pub const GEAR_LOSS_WINDOW_MS: u64 = 90_000;

/// Macro whirlpool fishing-spot type ids (rs2b0t `WHIRLPOOL_NPC_IDS`).
pub const WHIRLPOOL_NPC_IDS: &[usize] = &super::IDS.whirlpool_npc_ids;

/// The random's axe/pickaxe handle sits in the inventory, worn, or on
/// the ground near us (rs2b0t `handleLocation` vs inv/ground).
pub fn has_lost_tool(snap: &GameSnapshot) -> bool {
    snap.inventory()
        .iter()
        .any(|i| is_tool_handle(i.def.name.as_deref()))
        || snap
            .equipment()
            .iter()
            .any(|i| is_tool_handle(i.def.name.as_deref()))
        || snap
            .ground_items()
            .iter()
            .any(|g| g.distance <= LOST_GEAR_RADIUS && is_tool_handle(g.def.name.as_deref()))
}

/// A tool handle name (`*axe handle` / `*pickaxe handle`).
pub fn is_tool_handle(name: Option<&str>) -> bool {
    tool_part(name, "handle").is_some()
}

pub fn tool_part(name: Option<&str>, part: &str) -> Option<bool> {
    let (tool, suffix) = name?.trim().rsplit_once(' ')?;
    if !suffix.eq_ignore_ascii_case(part) {
        return None;
    }
    let tool = tool.rsplit(' ').next()?;
    if tool.eq_ignore_ascii_case("pickaxe") {
        Some(true)
    } else if tool.eq_ignore_ascii_case("axe") {
        Some(false)
    } else {
        None
    }
}

/// A hazard loc name (the 0.1.2 detect list).
pub fn is_hazard_loc_name(name: Option<&str>) -> bool {
    let Some(name) = name else {
        return false;
    };
    let name = name.trim().to_lowercase();
    HAZARD_LOCS
        .iter()
        .any(|&(source, _)| source == name.as_str())
}

/// Chebyshev distance between two world tiles.
pub fn cheb(a: (i32, i32), b: (i32, i32)) -> i32 {
    WorldTile::new(a.0, a.1, 0).chebyshev_xz(WorldTile::new(b.0, b.1, 0))
}

/// Engine chase stop: Chebyshev distance past maxrange+1, except the
/// diagonal corner exactly at maxrange+1 (`Npc.ts:661-670`).
pub fn outside_chase_range(player: (i32, i32), start: (i32, i32), maxrange: i32) -> bool {
    let dx = (player.0 - start.0).abs();
    let dz = (player.1 - start.1).abs();
    let stop = maxrange.saturating_add(1);
    dx.max(dz) > stop || (dx == stop && dz == stop)
}

/// Fallback four-tile hazard escape ring ordered farthest from the hazard.
pub fn hazard_flee_candidates(
    from: (i32, i32),
    hazard: (i32, i32),
) -> [(i32, i32); HAZARD_COMPASS.len()] {
    let mut tiles =
        HAZARD_COMPASS.map(|(dx, dz)| (from.0 + dx * HAZARD_STEP, from.1 + dz * HAZARD_STEP));
    for i in 1..tiles.len() {
        let tile = tiles[i];
        let distance = cheb(tile, hazard);
        let mut j = i;
        while j > 0 && cheb(tiles[j - 1], hazard) < distance {
            tiles[j] = tiles[j - 1];
            j -= 1;
        }
        tiles[j] = tile;
    }
    tiles
}

/// Collision-aware hazard escape candidates using the live scene's walkable
/// collision grid when available, falling back to the compass ring otherwise.
pub fn hazard_flee_candidates_in_scene(
    snap: &GameSnapshot,
    from: (i32, i32),
    hazard: (i32, i32),
) -> Vec<(i32, i32)> {
    let scene_view = snap.scene();
    if !scene_view.available || scene_view.collision_flags.is_empty() {
        return hazard_flee_candidates(from, hazard).to_vec();
    }
    let level = snap.tile().map_or(scene_view.level, |(_, _, l)| l);
    let origin = WorldTile::new(from.0, from.1, level);
    let scene = SceneQuery::new(scene_view, Some(origin));
    if !scene.contains(origin) {
        return hazard_flee_candidates(from, hazard).to_vec();
    }
    let reachable = bfs_hazard_escape(&scene, origin, hazard);
    if reachable.is_empty() {
        return hazard_flee_candidates(from, hazard).to_vec();
    }
    reachable
}

fn bfs_hazard_escape(
    scene: &SceneQuery<'_>,
    origin: WorldTile,
    hazard: (i32, i32),
) -> Vec<(i32, i32)> {
    let origin_dist = cheb((origin.x, origin.z), hazard);
    let mut visited: HashMap<(i32, i32), u8> = HashMap::new();
    let mut queue = VecDeque::new();
    visited.insert((origin.x, origin.z), 0);
    queue.push_back((origin.x, origin.z, 0u8));
    let mut candidates: Vec<((i32, i32), i32, u8)> = Vec::new();
    while let Some((cx, cz, depth)) = queue.pop_front() {
        if depth > 0 {
            let dist = cheb((cx, cz), hazard);
            if dist > origin_dist && dist >= 2 {
                candidates.push(((cx, cz), dist, depth));
            }
        }
        if i32::from(depth) >= HAZARD_STEP {
            continue;
        }
        let cur = WorldTile::new(cx, cz, origin.level);
        for (dx, dz) in HAZARD_COMPASS {
            let next = (cx + dx, cz + dz);
            if next == hazard || visited.contains_key(&next) {
                continue;
            }
            let next_tile = WorldTile::new(next.0, next.1, origin.level);
            if scene.can_step(cur, next_tile) {
                visited.insert(next, depth + 1);
                queue.push_back((next.0, next.1, depth + 1));
            }
        }
    }
    candidates.sort_by_key(|&(tile, dist, depth)| (std::cmp::Reverse(dist), depth, tile));
    candidates.into_iter().map(|(tile, _, _)| tile).collect()
}

/// Whether the backpack has no free slot (the pack-full gate for the
/// lost gear/tool sacrificial drop); an unposted pack is not full.
pub fn pack_full(snap: &GameSnapshot) -> bool {
    api::stock::Stock::pages(snap).pack_full() == Some(true)
}

/// One held item we may sacrifice for a full pack, else `None` (the Take
/// then tries anyway).
pub fn sacrificial_item(snap: &GameSnapshot) -> Option<&ItemView> {
    snap.inventory()
        .iter()
        .find(|i| is_sacrificial_name(i.def.name.as_deref()))
}

/// Whether a held item name is one of the sacrificial drop names
/// (substring match, case-insensitive).
fn is_sacrificial_name(name: Option<&str>) -> bool {
    let Some(n) = name else {
        return false;
    };
    let l = n.to_lowercase();
    SACRIFICIAL_DROP.iter().any(|j| l.contains(j))
}

fn fishing_gear_index(name: &str) -> Option<usize> {
    FISHING_GEAR
        .iter()
        .position(|&gear| name.eq_ignore_ascii_case(gear))
}

/// Per-slot fishing-gear ownership and recent-loss history. Stateless
/// public detect has none of this, so unowned ground gear fails closed.
#[derive(Clone, Debug)]
pub struct GearLoss {
    held_mask: u8,
    lost_at: [Option<u64>; 7],
    was_suppressed: bool,
    last_fishing_tick: Option<u32>,
    can_recover: bool,
}

impl GearLoss {
    pub fn new() -> Self {
        debug_assert_eq!(FISHING_GEAR.len(), 7);
        Self {
            held_mask: 0,
            lost_at: [None; 7],
            was_suppressed: false,
            last_fishing_tick: None,
            can_recover: false,
        }
    }

    pub fn observe(&mut self, snap: &GameSnapshot, now_ms: u64) {
        let fishing_nearby = fishing_spot_nearby(snap);
        let suppressed = snap.bank_component_id() >= 0 || snap.shop().open;
        let tick = snap.tick();
        if fishing_nearby {
            self.last_fishing_tick = Some(tick);
        }
        self.can_recover = self
            .last_fishing_tick
            .is_some_and(|seen| tick >= seen && tick - seen <= 1)
            && !suppressed
            && !self.was_suppressed;
        let mut now_mask = 0u8;
        for item in snap.inventory() {
            if let Some(name) = item.def.name.as_deref() {
                if let Some(idx) = fishing_gear_index(name) {
                    now_mask |= 1u8 << idx;
                }
            }
        }
        for (idx, lost_slot) in self.lost_at.iter_mut().enumerate() {
            let bit = 1u8 << idx;
            if now_mask & bit != 0 {
                *lost_slot = None;
            } else if self.can_recover && (self.held_mask & bit != 0) {
                *lost_slot = Some(now_ms);
            }
        }
        self.held_mask = now_mask;
        self.was_suppressed = suppressed;
    }

    pub fn recently_lost(&self, gear: &str, now_ms: u64) -> bool {
        let Some(idx) = fishing_gear_index(gear) else {
            return false;
        };
        let Some(at) = self.lost_at[idx] else {
            return false;
        };
        self.can_recover && now_ms.saturating_sub(at) <= GEAR_LOSS_WINDOW_MS
    }
}

impl Default for GearLoss {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether a fishing spot NPC (or whirlpool type) sits within the gear
/// loss radius of the local player.
fn fishing_spot_nearby(snap: &GameSnapshot) -> bool {
    let Some((x, z, level)) = snap.tile() else {
        return false;
    };
    let player = WorldTile { x, z, level };
    snap.npcs().iter().any(|npc| {
        api::query::chebyshev_to(player, npc.network) <= LOST_GEAR_RADIUS
            && (item_named(npc.name.as_deref(), "fishing spot")
                || matches!(npc.r#type, Some(id) if WHIRLPOOL_NPC_IDS.contains(&id)))
    })
}

/// A fishing-gear item on the ground near us that this slot recently held
/// and then lost while the fishing-nearby latch was live. Without that
/// per-slot history, detection fails closed.
pub fn lost_gear(snap: &GameSnapshot, now_ms: u64, loss: Option<&GearLoss>) -> Option<String> {
    let loss = loss?;
    for gear in FISHING_GEAR {
        if !loss.recently_lost(gear, now_ms) {
            continue;
        }
        let in_inv = snap
            .inventory()
            .iter()
            .any(|i| item_named(i.def.name.as_deref(), gear));
        if !in_inv
            && snap
                .ground_items()
                .iter()
                .any(|g| g.distance <= LOST_GEAR_RADIUS && item_named(g.def.name.as_deref(), gear))
        {
            return Some((*gear).to_string());
        }
    }
    None
}

pub fn item_named(name: Option<&str>, want: &str) -> bool {
    name.is_some_and(|n| n.eq_ignore_ascii_case(want))
}

/// Trapped kinds: the player is stuck and the host must freeze the slot
/// (maze / mime / strange box). **Not** `lamp`: Genie Talk-to is the
/// solve; a leftover lamp is inert XP when `lamp_auto` is off.
pub fn is_trapped(kind: RandomKind) -> bool {
    matches!(kind, RandomKind::Maze | RandomKind::Mime | RandomKind::Box)
}

/// Client-visible identity used to pin a probe to one NPC actor. The client
/// exposes no owner or spawn generation, so every available structural field
/// that matters to this interaction is revalidated before each step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlantActor {
    pub slot: usize,
    pub type_id: Option<usize>,
    pub name: String,
    pub op_slot: usize,
    pub op: String,
}

impl PlantActor {
    pub fn from_npc(npc: &NpcView) -> Option<Self> {
        let name = npc.name.as_deref()?.trim().to_lowercase();
        if name != PICK_NAME {
            return None;
        }
        let (op_slot, op) = npc.actions.iter().enumerate().find_map(|(slot, action)| {
            let op = action.as_deref()?.trim();
            if op.eq_ignore_ascii_case("pick") || op.eq_ignore_ascii_case("take") {
                Some((slot, op.to_lowercase()))
            } else {
                None
            }
        })?;
        Some(Self {
            slot: npc.index,
            type_id: npc.r#type,
            name,
            op_slot,
            op,
        })
    }
}

/// Whether NPC slot `index` is in the 45 s wrong-talk bin at `now_ms`
/// (cooldown map values are expiry timestamps).
pub fn binned(index: usize, now_ms: u64, cooldown: &CooldownMap) -> bool {
    cooldown.get(&index).is_some_and(|until| now_ms < *until)
}

#[cfg(test)]
#[path = "act_tests.rs"]
mod tests;
