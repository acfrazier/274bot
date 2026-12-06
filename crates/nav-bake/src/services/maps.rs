//! Map-file scanning: per-map NPC/loc placement hits indexed by content id.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use crate::pack::{mapsquare_coords, parse_loc_fields, parse_map_line, parse_npc_row};
use nav_planner::collision::game_plane;

pub(super) struct NpcHit {
    pub x: i32,
    pub z: i32,
    pub plane: u8,
}

pub(super) struct LocHit {
    pub x: i32,
    pub z: i32,
    pub plane: u8,
    pub shape: u8,
    pub rotation: u8,
    pub link_below: bool,
}

/// Both scan counters, then the NPC and loc hits indexed by content id.
pub(super) type MapScan = (
    usize,
    usize,
    BTreeMap<i32, Vec<NpcHit>>,
    BTreeMap<i32, Vec<LocHit>>,
);

/// The interesting-id sets and hit maps one map's lines are collected into.
pub(super) struct MapHits<'a> {
    pub interesting_npcs: &'a HashSet<i32>,
    pub interesting_locs: &'a HashSet<i32>,
    pub npc_hits: &'a mut BTreeMap<i32, Vec<NpcHit>>,
    pub loc_hits: &'a mut BTreeMap<i32, Vec<LocHit>>,
}

pub(super) fn scan_maps(
    content_root: &Path,
    interesting_npcs: &HashSet<i32>,
    interesting_locs: &HashSet<i32>,
) -> Result<MapScan, String> {
    let dir = content_root.join("maps");
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) => return Err(format!("maps {}: {e}", dir.display())),
    };
    let mut npc_hits: BTreeMap<i32, Vec<NpcHit>> = BTreeMap::new();
    let mut loc_hits: BTreeMap<i32, Vec<LocHit>> = BTreeMap::new();
    let mut map_count = 0usize;
    let mut total_npc_spawns = 0usize;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let Some((mx, mz)) = mapsquare_coords(name) else {
            continue;
        };
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("map {}: {e}", path.display()))?;
        map_count += 1;
        let mut hits = MapHits {
            interesting_npcs,
            interesting_locs,
            npc_hits: &mut npc_hits,
            loc_hits: &mut loc_hits,
        };
        total_npc_spawns += collect_hits_from_map(mx, mz, &text, &mut hits);
    }
    for hits in npc_hits.values_mut() {
        hits.sort_by_key(|hit| (hit.plane, hit.x, hit.z));
    }
    for hits in loc_hits.values_mut() {
        hits.sort_by_key(|hit| (hit.plane, hit.x, hit.z, hit.shape, hit.rotation));
    }
    Ok((map_count, total_npc_spawns, npc_hits, loc_hits))
}

fn collect_hits_from_map(mx: i32, mz: i32, text: &str, hits: &mut MapHits<'_>) -> usize {
    let mut section = None;
    let mut link_below = [0u64; 64];
    let mut pending_npcs = Vec::new();
    let mut pending_locs = Vec::new();
    let mut total_npc_spawns = 0usize;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(name) = crate::pack::section(line) {
            section = Some(name);
            continue;
        }
        match section {
            Some("MAP") => {
                if line.as_bytes().first() != Some(&b'1') {
                    continue;
                }
                let Some((level, x, z, flags)) = parse_map_line(line) else {
                    continue;
                };
                if level == 1 && flags & 2 != 0 && x < 64 && z < 64 {
                    link_below[z] |= 1u64 << x;
                }
            }
            Some("NPC") => {
                let Some((plane, lx, lz, id)) = parse_npc_row(line) else {
                    continue;
                };
                total_npc_spawns += 1;
                if hits.interesting_npcs.contains(&id) {
                    pending_npcs.push((plane, lx, lz, id));
                }
            }
            Some("LOC") => {
                collect_loc_hit(line, hits, &mut pending_locs);
            }
            _ => {}
        }
    }
    flush_npc_hits(mx, mz, pending_npcs, hits.npc_hits);
    flush_loc_hits(mx, mz, &link_below, pending_locs, hits.loc_hits);
    total_npc_spawns
}

fn collect_loc_hit(
    line: &str,
    hits: &MapHits<'_>,
    pending_locs: &mut Vec<(u8, i32, i32, i32, u8, u8)>,
) {
    if hits.interesting_locs.is_empty() {
        return;
    }
    let Some(id) = loc_line_id(line) else {
        return;
    };
    if !hits.interesting_locs.contains(&id) {
        return;
    }
    let Some((plane, lx, lz, id, shape, rotation)) = parse_loc_line(line) else {
        return;
    };
    pending_locs.push((plane, lx, lz, id, shape, rotation));
}

fn flush_npc_hits(
    mx: i32,
    mz: i32,
    pending_npcs: Vec<(u8, i32, i32, i32)>,
    npc_hits: &mut BTreeMap<i32, Vec<NpcHit>>,
) {
    for (plane, lx, lz, id) in pending_npcs {
        npc_hits.entry(id).or_default().push(NpcHit {
            x: mx * 64 + lx,
            z: mz * 64 + lz,
            plane,
        });
    }
}

fn flush_loc_hits(
    mx: i32,
    mz: i32,
    link_below: &[u64; 64],
    pending_locs: Vec<(u8, i32, i32, i32, u8, u8)>,
    loc_hits: &mut BTreeMap<i32, Vec<LocHit>>,
) {
    for (plane, lx, lz, id, shape, rotation) in pending_locs {
        let linked = link_below[lz as usize] & (1u64 << lx as usize) != 0;
        if game_plane(i32::from(plane), linked).is_none() {
            continue;
        }
        loc_hits.entry(id).or_default().push(LocHit {
            x: mx * 64 + lx,
            z: mz * 64 + lz,
            plane,
            shape,
            rotation,
            link_below: linked,
        });
    }
}

fn loc_line_id(line: &str) -> Option<i32> {
    line.split_once(':')?
        .1
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

fn parse_loc_line(line: &str) -> Option<(u8, i32, i32, i32, u8, u8)> {
    let loc = parse_loc_fields(line)?;
    if loc.level < 0
        || loc.level > 3
        || loc.shape < 0
        || loc.shape > 22
        || loc.angle < 0
        || loc.angle > 3
    {
        return None;
    }
    Some((
        loc.level as u8,
        loc.x as i32,
        loc.z as i32,
        loc.loc_id,
        loc.shape as u8,
        loc.angle as u8,
    ))
}
