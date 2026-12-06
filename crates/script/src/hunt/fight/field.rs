//! The Fight field pick: which npcs are huntable from where, the anchor
//! and safespot geometry, and the target choice one engage step reads.

use super::mode::FightRuntime;
use super::observation::{scene_ready, FightNpc, FightObservation, Sighting};
use super::projection::{shield_false, Projection, Site, Style};
use super::{
    gap_sw, Tile, FIELD_RADIUS, HOLD_GAP_MS, SAFESPOT_BLIND_MS, SETTLE_MS, TAVERLEY_BLACK,
    TAVERLEY_BLUE,
};
use crate::hunt::scene;
use api::snapshot::WorldTile;
use std::time::{Duration, Instant};

pub(super) fn uses_safespot(style: Style) -> bool {
    style != Style::Melee
}

pub(super) fn chase_mode(style: Style, fire_at_range: bool) -> bool {
    style == Style::Melee && fire_at_range
}

pub(super) fn holds_anchor(style: Style, fire_at_range: bool) -> bool {
    !chase_mode(style, fire_at_range)
}

pub(super) fn engage_range_for(style: Style) -> i32 {
    match style {
        Style::Melee => 1,
        Style::Range => 6,
        Style::Mage => 9,
    }
}

fn hunt_names(site: &Site) -> Vec<String> {
    let mut names = Vec::with_capacity(1 + site.also_hunt.len());
    names.push(site.target.clone());
    names.extend(site.also_hunt.iter().cloned());
    names
}

pub(super) fn anchor(proj: &Projection) -> Tile {
    if proj.style == Style::Melee {
        return proj.site.melee_anchor;
    }
    if proj.site.safespots.is_empty() {
        return proj.site.melee_anchor;
    }
    let idx = (proj.safespot_index.max(0) as usize).min(proj.site.safespots.len() - 1);
    proj.site.safespots[idx]
}

pub(super) fn at_tile(obs: &FightObservation, tile: Tile) -> bool {
    obs.here.is_some_and(|h| h.equals(tile))
}

fn on_any_safespot(obs: &FightObservation, site: &Site) -> bool {
    site.safespots.iter().any(|s| at_tile(obs, *s))
}

pub(super) fn hold_due(proj: &Projection, obs: &FightObservation) -> bool {
    proj.has_food || !on_any_safespot(obs, &proj.site)
}

pub(super) fn retreat_due(proj: &Projection, obs: &FightObservation) -> bool {
    let Some(here) = obs.here else {
        return false;
    };
    let in_lair = proj.site.area.contains(here, 1);
    if !in_lair
        || proj.site.safespots.is_empty()
        || on_any_safespot(obs, &proj.site)
        || proj.retreat_hp <= 0.0
    {
        return false;
    }
    !proj.has_food || proj.hp_fraction < proj.retreat_hp
}

pub(super) fn nearest_spot(from: Tile, spots: &[Tile]) -> i32 {
    let mut best = 0i32;
    let mut best_dist = i32::MAX;
    for (i, spot) in spots.iter().enumerate() {
        let dist = (spot.x - from.x).abs().max((spot.z - from.z).abs());
        if dist < best_dist {
            best_dist = dist;
            best = i as i32;
        }
    }
    best
}

/// Frozen `Tile.distanceTo`: Chebyshev xz, different level is `1_000_000 + xz`.
pub(super) fn distance_to(a: Tile, b: Tile) -> i32 {
    let xz = (a.x - b.x).abs().max((a.z - b.z).abs());
    if a.level != b.level {
        1_000_000 + xz
    } else {
        xz
    }
}

pub(super) fn retreat_aim(rotated: Option<i32>, from: Tile, spots: &[Tile]) -> (i32, i32) {
    let n = spots.len();
    let index = rotated.unwrap_or_else(|| nearest_spot(from, spots));
    let next = if n > 0 {
        (index as usize).wrapping_add(1) % n
    } else {
        index.max(0) as usize
    } as i32;
    (index, next)
}

fn taken_by_another(n: &FightNpc, engaged: Option<i32>, self_slot: i32) -> bool {
    if engaged == Some(n.index) {
        return false;
    }
    let targets_me = n.target_kind == 2 && n.target_index == self_slot;
    let targets_another = n.target_kind == 2 && n.target_index != self_slot;
    targets_another || (n.in_combat && !targets_me)
}

fn sighted_from(spot: Tile, n: &FightNpc) -> bool {
    let Some(network) = n.network_tile() else {
        return false;
    };
    api::line_of_sight::line_of_sight_v1(
        scene::with_scene(|scene| scene.since_login().collision()).as_ref(),
        WorldTile {
            x: spot.x,
            z: spot.z,
            level: spot.level,
        },
        WorldTile {
            x: network.x,
            z: network.z,
            level: network.level,
        },
        Some(n.size),
    )
}

fn huntable_near<'a>(
    site: &Site,
    name: &str,
    ours: Option<i32>,
    radius: i32,
    from: Option<Tile>,
    obs: &'a FightObservation,
) -> Vec<&'a FightNpc> {
    obs.npcs
        .iter()
        .filter(|n| {
            n.name == name
                && n.has_attack()
                && !taken_by_another(n, ours, obs.self_slot)
                && match (from, obs.here, n.network_tile()) {
                    (None, Some(here), Some(network)) => {
                        scene::network_distance(here, network) <= radius
                            && site.area.contains(network, n.size)
                    }
                    (Some(spot), _, Some(network)) => {
                        gap_sw(spot, network, n.size) <= radius
                            && site.area.contains(network, n.size)
                            && sighted_from(spot, n)
                    }
                    _ => false,
                }
        })
        .collect()
}

fn adults_near<'a>(
    site: &Site,
    ours: Option<i32>,
    radius: i32,
    from: Option<Tile>,
    obs: &'a FightObservation,
) -> Vec<&'a FightNpc> {
    let primary = huntable_near(site, &site.target, ours, radius, from, obs);
    if site.also_hunt.is_empty() {
        return primary;
    }
    let filler: Vec<&FightNpc> = site
        .also_hunt
        .iter()
        .flat_map(|name| huntable_near(site, name, ours, radius, from, obs))
        .collect();
    if primary.is_empty() {
        return filler;
    }
    let engaged: Vec<&FightNpc> = filler
        .into_iter()
        .filter(|n| {
            ours == Some(n.index) || (n.target_kind == 2 && n.target_index == obs.self_slot)
        })
        .collect();
    let mut out = engaged;
    out.extend(primary);
    out
}

fn field_row_open(rt: &FightRuntime, now: Instant, n: &FightNpc) -> bool {
    (rt.engaged.is_none() || rt.engaged == Some(n.index))
        && rt.skip.get(&n.index).is_none_or(|u| now >= *u)
}

pub(super) fn field<'a>(
    rt: &FightRuntime,
    proj: &Projection,
    obs: &'a FightObservation,
    radius: i32,
) -> Vec<&'a FightNpc> {
    if obs.here.is_none() {
        return Vec::new();
    }
    let now = rt.now();
    if proj.site.key == TAVERLEY_BLUE && proj.style == Style::Range {
        let r = radius.min(engage_range_for(Style::Range));
        return adults_near(&proj.site, rt.engaged, r, Some(anchor(proj)), obs)
            .into_iter()
            .filter(|n| field_row_open(rt, now, n))
            .collect();
    }
    let from = if uses_safespot(proj.style) {
        Some(anchor(proj))
    } else {
        None
    };
    adults_near(&proj.site, rt.engaged, radius, from, obs)
}

pub(super) fn in_reach(rt: &FightRuntime, proj: &Projection, n: &FightNpc) -> bool {
    let _ = rt;
    n.network_tile()
        .is_some_and(|origin| gap_sw(anchor(proj), origin, n.size) <= engage_range_for(proj.style))
}

pub(super) fn settled(seen: Option<&Sighting>, now: Instant, ms: u64) -> bool {
    seen.is_some_and(|s| now.saturating_duration_since(s.since) >= Duration::from_millis(ms))
}

pub(super) fn note_sighting(prev: Option<&Sighting>, tile: Tile, now: Instant) -> Sighting {
    if let Some(prev) = prev {
        if prev.x == tile.x && prev.z == tile.z {
            return Sighting {
                x: prev.x,
                z: prev.z,
                since: prev.since,
                at: now,
            };
        }
    }
    Sighting {
        x: tile.x,
        z: tile.z,
        since: now,
        at: now,
    }
}

pub(super) fn next_safespot(index: i32, spots: usize, hurt: bool, blind_ms: u64) -> i32 {
    if spots <= 1 {
        return 0;
    }
    if !hurt && blind_ms < SAFESPOT_BLIND_MS {
        return index;
    }
    (index + 1) % spots as i32
}

/// The frozen `hurtOnSpot` inputs that are not hp numbers, bundled so the
/// ladder reads one value instead of two loose bools.
pub(super) struct SpotState {
    pub(super) ranged_threat: bool,
    pub(super) on_spot: bool,
}

pub(super) fn hurt_on_spot(state: &SpotState, last_hp: i32, hp: i32) -> bool {
    !state.ranged_threat && state.on_spot && last_hp >= 0 && hp < last_hp
}

fn named_for_site(names: &[String], n: &FightNpc) -> bool {
    names.iter().any(|name| name == &n.name)
}

pub(super) fn still_there(site: &Site, idx: i32, obs: &FightObservation) -> bool {
    let names = hunt_names(site);
    obs.npcs
        .iter()
        .any(|n| n.index == idx && named_for_site(&names, n))
}

pub(super) fn blocks_loot_inner(
    rt: &mut FightRuntime,
    proj: &Projection,
    obs: &FightObservation,
) -> bool {
    if !scene_ready(obs) {
        return true;
    }
    if rt.engaged.is_some() {
        return true;
    }
    if let Some(loot) = rt.loot_target {
        if !still_there(&proj.site, loot, obs) {
            rt.loot_target = None;
        }
    }
    rt.loot_target.is_some()
}

pub(super) fn watch(rt: &mut FightRuntime, proj: &Projection, on_spot: bool) {
    let now = rt.now();
    let a = anchor(proj);
    let gap = now.saturating_duration_since(rt.polled_at) > Duration::from_millis(HOLD_GAP_MS);
    let anchor_changed = rt.watched_anchor.is_none_or(|w| !w.equals(a));
    if !on_spot || anchor_changed || gap {
        rt.interrupt_watch();
    }
    rt.watched_anchor = if on_spot { Some(a) } else { None };
    rt.polled_at = now;
}

pub(super) fn validate_inner(
    rt: &mut FightRuntime,
    proj: &Projection,
    obs: &FightObservation,
) -> bool {
    if shield_false(proj) {
        return false;
    }
    let on_spot = at_tile(obs, anchor(proj));
    watch(rt, proj, on_spot);
    let here = match obs.here {
        Some(h) => h,
        None => return false,
    };
    if !proj.site.area.contains(here, 1) || proj.hp_fraction < proj.panic_hp {
        return false;
    }
    if holds_anchor(proj.style, proj.site.fire_at_range) && !on_spot {
        return false;
    }
    rt.engaged.is_some()
        || !field(rt, proj, obs, FIELD_RADIUS).is_empty()
        || alternate(rt, proj, obs).is_some()
        || blind_due(rt, proj)
}

pub(super) fn blind_due(rt: &FightRuntime, proj: &Projection) -> bool {
    uses_safespot(proj.style)
        && proj.site.safespots.len() > 1
        && rt.now().saturating_duration_since(rt.blind_since)
            >= Duration::from_millis(SAFESPOT_BLIND_MS)
}

fn in_range_at(spot: Tile, n: &FightNpc) -> bool {
    n.network_tile()
        .is_some_and(|network| gap_sw(spot, network, n.size) <= engage_range_for(Style::Range))
}

fn range_ready(spot: Tile, proj: &Projection, obs: &FightObservation, rt: &FightRuntime) -> bool {
    adults_near(&proj.site, None, FIELD_RADIUS, Some(spot), obs)
        .into_iter()
        .any(|n| in_range_at(spot, n) && !rt.skip_due(n.index))
}

fn taverley_alternate(rt: &FightRuntime, proj: &Projection, obs: &FightObservation) -> bool {
    proj.site.key == TAVERLEY_BLACK
        && proj.style == Style::Range
        && at_tile(obs, anchor(proj))
        && rt.engaged.is_none()
        && rt.loot_target.is_none()
}

pub(super) fn alternate(
    rt: &FightRuntime,
    proj: &Projection,
    obs: &FightObservation,
) -> Option<i32> {
    if !taverley_alternate(rt, proj, obs) {
        return None;
    }
    if range_ready(anchor(proj), proj, obs, rt) {
        return None;
    }
    let a = anchor(proj);
    proj.site
        .safespots
        .iter()
        .enumerate()
        .filter(|(_, spot)| range_ready(**spot, proj, obs, rt))
        .min_by_key(|(_, spot)| gap_sw(a, **spot, 1))
        .map(|(i, _)| i as i32)
}

fn skip_candidates<'a>(
    rt: &FightRuntime,
    proj: &Projection,
    now: Instant,
    rows: &[&'a FightNpc],
) -> Vec<&'a FightNpc> {
    rows.iter()
        .copied()
        .filter(|n| {
            !rt.skip_due(n.index)
                && (!uses_safespot(proj.style)
                    || in_reach(rt, proj, n)
                    || settled(rt.seen.get(&n.index), now, SETTLE_MS))
        })
        .collect()
}

fn network_distance_from(here: Tile, n: &FightNpc) -> i32 {
    n.network_tile()
        .map_or(i32::MAX, |network| scene::network_distance(here, network))
}

fn sort_field_rows(rt: &FightRuntime, proj: &Projection, here: Tile, cand: &mut [&FightNpc]) {
    cand.sort_by(|a, b| {
        if holds_anchor(proj.style, proj.site.fire_at_range) {
            let ra = in_reach(rt, proj, a);
            let rb = in_reach(rt, proj, b);
            match rb.cmp(&ra) {
                std::cmp::Ordering::Equal => {
                    network_distance_from(here, a).cmp(&network_distance_from(here, b))
                }
                other => other,
            }
        } else {
            network_distance_from(here, a).cmp(&network_distance_from(here, b))
        }
    });
}

pub(super) fn pick_target<'a>(
    rt: &FightRuntime,
    proj: &Projection,
    obs: &'a FightObservation,
    rows: &[&'a FightNpc],
) -> Option<&'a FightNpc> {
    let here = obs.here?;
    let now = rt.now();
    if let Some(idx) = rt.engaged {
        if let Some(n) = rows
            .iter()
            .copied()
            .find(|n| n.index == idx && !rt.skip_due(n.index))
        {
            return Some(n);
        }
    }
    let mut cand = skip_candidates(rt, proj, now, rows);
    sort_field_rows(rt, proj, here, &mut cand);
    cand.first().copied()
}
