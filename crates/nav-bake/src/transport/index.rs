use super::*;
use crate::pack::{mapsquare_coords, parse_npc_row};

/// One loc placement read from a jm2 file (all levels). `level` is the
/// engine's game plane, not the raw LOC plane (see [`parse_jm2_locs`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Placement {
    pub(crate) id: i32,
    pub(crate) shape: i32,
    pub(crate) angle: i32,
    pub(crate) level: i32,
    pub(crate) x: i32,
    pub(crate) z: i32,
}

/// `pack/loc.pack` id→name lines → name → id (m8aq `locIdsByName`).
pub(crate) fn loc_ids_by_name(content_root: &Path) -> HashMap<String, i32> {
    pack_ids_by_name(content_root, "loc.pack")
}

/// `pack/obj.pack` id→name lines → name → id (the spell-rune and jewellery
/// item id map).
pub(super) fn obj_ids_by_name(content_root: &Path) -> HashMap<String, i32> {
    pack_ids_by_name(content_root, "obj.pack")
}

/// `pack/<file>` `id=name` lines → name → id.
pub(super) fn pack_ids_by_name(content_root: &Path, file: &str) -> HashMap<String, i32> {
    let mut out = HashMap::new();
    let Ok(text) = fs::read_to_string(content_root.join("pack").join(file)) else {
        return out;
    };
    for line in text.lines() {
        let Some((id, name)) = line.split_once('=') else {
            continue;
        };
        let Ok(id) = id.trim().parse::<i32>() else {
            continue;
        };
        let name = name.trim();
        if id >= 0 && !name.is_empty() {
            out.insert(name.to_string(), id);
        }
    }
    out
}

/// One jm2 `==== NPC ====` placement. Coordinates are already the engine
/// game plane (no loc LINK_BELOW shift).
pub(crate) struct NpcPlacement {
    pub(crate) id: i32,
    pub(crate) level: i32,
    pub(crate) x: i32,
    pub(crate) z: i32,
}

/// All jm2 loc placements grouped by id (m8aq `locPositions`).
pub(crate) fn loc_positions(content_root: &Path) -> HashMap<i32, Vec<Placement>> {
    let mut out: HashMap<i32, Vec<Placement>> = HashMap::new();
    let Ok(entries) = fs::read_dir(content_root.join("maps")) else {
        return out;
    };
    for ent in entries.flatten() {
        let path = ent.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let Some((mx, mz)) = mapsquare_coords(name) else {
            continue;
        };
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        for p in parse_jm2_locs(&text, mx, mz) {
            out.entry(p.id).or_default().push(p);
        }
    }
    out
}

/// All jm2 NPC placements grouped by id. NPC rows are already on the
/// engine game plane (see [`nav_planner::map::services`] scan).
pub(crate) fn npc_positions(content_root: &Path) -> HashMap<i32, Vec<NpcPlacement>> {
    let mut out: HashMap<i32, Vec<NpcPlacement>> = HashMap::new();
    let Ok(entries) = fs::read_dir(content_root.join("maps")) else {
        return out;
    };
    for ent in entries.flatten() {
        let path = ent.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let Some((mx, mz)) = mapsquare_coords(name) else {
            continue;
        };
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        for p in parse_jm2_npcs(&text, mx, mz) {
            out.entry(p.id).or_default().push(p);
        }
    }
    out
}

/// Every `LOC` placement in a jm2 text (all levels), in absolute coords, on
/// the engine's game plane: like the server's `GameMap.loadLocations`, a
/// loc whose tile carries LINK_BELOW on the level-1 MAP flags sits one
/// plane down, and one that would land below plane 0 is not loaded at all
/// ([`nav_planner::collision::game_plane`], the rule the collision bake stamps
/// by). `loc_coord` in the loc's scripts and the collision plane its
/// footprint blocks are both that game plane.
pub(super) fn parse_jm2_locs(text: &str, mx: i32, mz: i32) -> Vec<Placement> {
    parse_jm2_locs_ordered(text, mx, mz)
        .into_iter()
        .map(|(placement, _)| placement)
        .collect()
}

/// Every `LOC` placement with the original packed-map sort coordinate.
pub(super) fn parse_jm2_locs_ordered(text: &str, mx: i32, mz: i32) -> Vec<(Placement, i32)> {
    let mut out = Vec::new();
    let mut link_below: HashSet<(usize, usize)> = HashSet::new();
    let mut section: Option<&str> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(name) = crate::pack::section(line) {
            section = Some(name);
            continue;
        }
        if section == Some("MAP") {
            if let Some((1, x, z, flags)) = crate::pack::parse_map_line(line) {
                if flags & 2 != 0 {
                    link_below.insert((x, z));
                }
            }
            continue;
        }
        if section != Some("LOC") {
            continue;
        }
        if let Some(entry) = parse_jm2_loc(line, mx, mz) {
            out.push(entry);
        }
    }
    out.retain_mut(|(placement, _)| place_on_game_plane(placement, mx, mz, &link_below));
    out
}

/// One `LOC` record (`level x z: id shape angle ...`) → its placement and the
/// raw packed sort coordinate, before the bridge adjustment.
fn parse_jm2_loc(line: &str, mx: i32, mz: i32) -> Option<(Placement, i32)> {
    let (coords, data) = line.split_once(':')?;
    let mut c = coords.split_whitespace();
    let level = c.next()?.parse::<i32>().ok()?;
    let x = c.next()?.parse::<i32>().ok()?;
    let z = c.next()?.parse::<i32>().ok()?;
    if c.next().is_some() {
        return None;
    }
    let mut d = data.split_whitespace();
    let id = d.next()?.parse::<i32>().ok()?;
    let shape: i32 = d.next().and_then(|t| t.parse().ok()).unwrap_or(0);
    let angle: i32 = d.next().and_then(|t| t.parse().ok()).unwrap_or(0);
    let packed_coord = (level << 12) | (x << 6) | z;
    let placement = Placement {
        id,
        shape,
        angle,
        level,
        x: mx * 64 + x,
        z: mz * 64 + z,
    };
    Some((placement, packed_coord))
}

/// Move a placement onto its game plane, one level down when its own tile is
/// bridged. Returns false when the placement has no game plane.
fn place_on_game_plane(
    placement: &mut Placement,
    mx: i32,
    mz: i32,
    link_below: &HashSet<(usize, usize)>,
) -> bool {
    let local = (
        usize::try_from(placement.x - mx * 64).ok(),
        usize::try_from(placement.z - mz * 64).ok(),
    );
    let bridged = match local {
        (Some(x), Some(z)) => link_below.contains(&(x, z)),
        _ => false,
    };
    match nav_planner::collision::game_plane(placement.level, bridged) {
        Some(plane) => {
            placement.level = plane;
            true
        }
        None => false,
    }
}

/// Every `NPC` placement in a jm2 text. Unlike locs, NPC rows are already
/// the engine game plane and carry only `id` after the colon.
pub(super) fn parse_jm2_npcs(text: &str, mx: i32, mz: i32) -> Vec<NpcPlacement> {
    let mut out = Vec::new();
    let mut section: Option<&str> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(name) = crate::pack::section(line) {
            section = Some(name);
            continue;
        }
        if section != Some("NPC") {
            continue;
        }
        let Some((level, x, z, id)) = parse_npc_row(line) else {
            continue;
        };
        out.push(NpcPlacement {
            id,
            level: i32::from(level),
            x: mx * 64 + x,
            z: mz * 64 + z,
        });
    }
    out
}

/// Every `.loc` config text under `scripts`, recursively.
pub(crate) fn visit_loc_configs(dir: &Path, cb: &mut impl FnMut(&str)) {
    visit_configs(dir, "loc", cb);
}

/// Every `.<ext>` config text under `dir`, recursively.
pub(super) fn visit_configs(dir: &Path, ext: &str, cb: &mut impl FnMut(&str)) {
    for path in files_with_extension(vec![dir.to_path_buf()], ext) {
        if let Ok(text) = fs::read_to_string(&path) {
            cb(&text);
        }
    }
}

/// A `param=next_loc_stage,<value>` value → the open leaf id. Named values
/// and `loc_N` aliases resolve through [`loc_pack_id`]; an integer that is
/// not a pack id is refused.
pub(super) fn stage_open_loc_id(value: &str, ids: &HashMap<String, i32>) -> Option<i32> {
    loc_pack_id(value, ids)
}

/// Named loc row or `loc_N` alias → pack id. `loc_N` is admitted only when
/// N is an id `pack/loc.pack` actually carries; an arbitrary integer is not
/// a loc. Named rows win when the pack lists that name.
pub(super) fn loc_pack_id(name: &str, ids: &HashMap<String, i32>) -> Option<i32> {
    if let Some(&id) = ids.get(name) {
        return Some(id);
    }
    let n = name.strip_prefix("loc_")?;
    if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let id: i32 = n.parse().ok()?;
    ids.values().copied().any(|v| v == id).then_some(id)
}

/// Every `^<name> = <int>` constant under `content/scripts` (the value map
/// the door scripts' `case ^…`/`if (%… >= ^…)` keys resolve through).
pub(super) fn script_constants(content_root: &Path) -> HashMap<String, i32> {
    let mut out = HashMap::new();
    for path in files_with_extension(vec![content_root.join("scripts")], "constant") {
        if let Ok(text) = fs::read_to_string(&path) {
            parse_constant_lines(&text, &mut out);
        }
    }
    out
}

/// Add the `^name = <int>` constants of one `.constant` text. The first value a
/// name declares wins.
fn parse_constant_lines(text: &str, out: &mut HashMap<String, i32>) {
    for raw in text.lines() {
        let line = raw.trim();
        let Some(rest) = line.strip_prefix('^') else {
            continue;
        };
        let Some((name, val)) = rest.split_once('=') else {
            continue;
        };
        let name = name.trim();
        let Ok(val) = val.trim().parse::<i32>() else {
            continue;
        };
        if !name.is_empty() {
            out.entry(name.to_string()).or_insert(val);
        }
    }
}

/// Every `^<name> = level_mx_mz_lx_lz` coordinate constant under `content/scripts`.
pub(super) fn script_coord_constants(content_root: &Path) -> HashMap<String, WorldTile> {
    let mut out = HashMap::new();
    for path in files_with_extension(vec![content_root.join("scripts")], "constant") {
        if let Ok(text) = fs::read_to_string(&path) {
            parse_coord_constant_lines(&text, &mut out);
        }
    }
    out
}

fn parse_coord_constant_lines(text: &str, out: &mut HashMap<String, WorldTile>) {
    for raw in text.lines() {
        let line = raw.split("//").next().unwrap_or("").trim();
        let Some(rest) = line.strip_prefix('^') else {
            continue;
        };
        let Some((name, val)) = rest.split_once('=') else {
            continue;
        };
        let name = name.trim();
        let Some((level, x, z)) = coord_literal(val.trim()) else {
            continue;
        };
        if !name.is_empty() {
            out.entry(name.to_string())
                .or_insert(WorldTile { x, z, level });
        }
    }
}

/// `pack/varp.pack` `id=name` → name → id (like [`loc_ids_by_name`]).
pub(super) fn varp_ids_by_name(content_root: &Path) -> HashMap<String, i32> {
    pack_ids_by_name(content_root, "varp.pack")
}

/// Every `[<name>]` block in a door config (`scripts/doors/configs/`,
/// `scripts/quests/`, `scripts/areas/`, `scripts/general_use/configs/`)
/// that can open (`op1=Open` or `category=door_closed`, the
/// [`parse_door_config`] rule) and resolves to a numeric loc id.
pub(super) fn door_config_names(
    content_root: &Path,
    ids: &HashMap<String, i32>,
) -> HashSet<String> {
    let scripts = content_root.join("scripts");
    let roots = vec![
        scripts.join("doors").join("configs"),
        scripts.join("quests"),
        scripts.join("areas"),
        scripts.join("general_use").join("configs"),
    ];
    let mut out = HashSet::new();
    for path in files_with_extension(roots, "loc") {
        if let Ok(text) = fs::read_to_string(&path) {
            openable_loc_names(&text, ids, &mut out);
        }
    }
    out
}

/// Add the openable `[<name>]` blocks of one `.loc` text whose name resolves to
/// a loc id.
fn openable_loc_names(text: &str, ids: &HashMap<String, i32>, out: &mut HashSet<String>) {
    let mut cur: Option<&str> = None;
    let mut openable = false;
    for raw in text.lines() {
        let line = raw.trim();
        if let Some(name) = config_header(line) {
            if let Some(prev) = cur {
                if openable && ids.contains_key(prev) {
                    out.insert(prev.to_string());
                }
            }
            cur = Some(name);
            openable = false;
        } else if cur.is_some() && (line == "op1=Open" || line == "category=door_closed") {
            openable = true;
        }
    }
    if let Some(name) = cur {
        if openable && ids.contains_key(name) {
            out.insert(name.to_string());
        }
    }
}

/// Every file under `roots` with extension `ext`, in the walk order the
/// directory visitors have always used.
fn files_with_extension(roots: Vec<PathBuf>, ext: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = roots;
    while let Some(dir) = pending.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for ent in entries.flatten() {
            let path = ent.path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().and_then(|s| s.to_str()) == Some(ext) {
                found.push(path);
            }
        }
    }
    found
}

/// Visit every script and report whether all directories and files were read.
/// Producers that need a whole-content invariant must reject a partial scan.
pub(super) fn visit_rs2(dir: &Path, cb: &mut impl FnMut(&str)) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    let mut complete = true;
    for entry in entries {
        let Ok(entry) = entry else {
            complete = false;
            continue;
        };
        let path = entry.path();
        if path.is_dir() {
            complete &= visit_rs2(&path, cb);
        } else if path.extension().and_then(|s| s.to_str()) == Some("rs2") {
            match fs::read_to_string(&path) {
                Ok(text) => cb(&text),
                Err(_) => complete = false,
            }
        }
    }
    complete
}
