//! Producer for the static `area_allow_loc_add` subset baked as the `274L` canlight sidecar.
//!
//! The bit means immutable content would allow a loc add: the tile is on a loaded mapsquare,
//! outside every `bank_zones` AABB, has no baked engine FLOOR / FLOOR_DECORATION / LOC analogue
//! (`WR_GRND` / `WALK_SCENERY`), and is not covered by a static active map-loc footprint. It is
//! not a live predicate.

use std::collections::HashSet;
use std::path::Path;

use crate::pack::{parse_loc_fields, parse_map_line, section, LocOnSquare};
use crate::GenerationError;
use api::obj_names::LocDefs;
use api::snapshot::WorldTile;
use client::dash3d::{CollisionFlag, LocAngle};
use nav_planner::collision::{game_plane, WorldCollision};
use nav_planner::pack::{PackError, KEY_COORD_MAX};

const SQUARE: i32 = 64;
const LEVELS: i32 = 4;

/// Typed failures from parsing or deriving the canlight sidecar.
#[derive(Debug, thiserror::Error)]
pub enum CanlightError {
    /// A bank-zone table declaration is unsupported.
    #[error("bank_zones line {line}: expected table=coord_pair_table, got {row}")]
    BankZonesTableMismatch { line: usize, row: String },
    /// A bank-zone data row does not have the expected comma-separated form.
    #[error("bank_zones line {line}: malformed data row")]
    BankZonesMalformedDataRow { line: usize },
    /// A bank-zone data row declares a kind other than coord_pair.
    #[error("bank_zones line {line}: expected data=coord_pair, got {row}")]
    BankZonesDataKindMismatch { line: usize, row: String },
    /// A coord_pair row does not contain both packed coordinates.
    #[error("bank_zones line {line}: coord_pair needs two packed coords")]
    BankZonesPairMissingCoordinate { line: usize },
    /// A bank-zone row is not a recognized table or data declaration.
    #[error("bank_zones line {line}: unexpected {row}")]
    BankZonesUnexpectedRow { line: usize, row: String },
    /// The bank-zone source lacks its table header.
    #[error("bank_zones.dbrow has no [bank_zones] / coord_pair_table header")]
    BankZonesHeaderMissing,
    /// The bank-zone source contains no coordinate pairs.
    #[error("bank_zones.dbrow has no coord_pair rows")]
    BankZonesNoPairs,
    /// A packed coordinate does not have the five required components.
    #[error("packed coord {token:?} is not level_mapX_mapZ_localX_localZ")]
    PackedCoordinateMalformed { token: String },
    /// One packed coordinate component is not an integer.
    #[error("packed coord {token:?} has a non-integer {component}")]
    PackedCoordinateComponentInvalid {
        token: String,
        component: &'static str,
    },
    /// A packed coordinate has an unsupported plane.
    #[error("packed coord {token:?} has level {level} outside 0..=3")]
    PackedCoordinateLevelInvalid { token: String, level: i32 },
    /// A packed coordinate has an out-of-range local coordinate.
    #[error("packed coord {token:?} has a local coordinate outside 0..64")]
    PackedCoordinateLocalInvalid { token: String },
    /// A packed coordinate expands outside the v18 tile key range.
    #[error("packed coord {token:?} expands outside 0..16384 or overflows")]
    PackedCoordinateOutOfRange { token: String },
    /// Raw flags do not match the collision geometry.
    #[error("canlight flags length {actual} does not match collision geometry {width}x{height}x4")]
    FlagsLengthMismatch {
        actual: usize,
        width: usize,
        height: usize,
    },
    /// The bake was called without any bank-zone rows.
    #[error("canlight bake requires parsed bank_zones")]
    BankZonesRequired,
    /// The maps directory could not be read.
    #[error("canlight maps {path}: {source}")]
    MapsDirectoryRead {
        path: std::path::PathBuf,
        #[source]
        source: std::io::Error,
    },
    /// A maps-directory entry could not be read.
    #[error("canlight maps {path}: {source}")]
    MapsDirectoryEntryRead {
        path: std::path::PathBuf,
        #[source]
        source: std::io::Error,
    },
    /// A maps-directory filename is not in mapsquare form.
    #[error("{path}: not an m<x>_<z> mapsquare")]
    InvalidMapsquareName { path: std::path::PathBuf },
    /// The maps directory contains no mapsquares.
    #[error("canlight maps {path}: no m<x>_<z>.jm2 mapsquares")]
    MapsDirectoryEmpty { path: std::path::PathBuf },
    /// A mapsquare could not be read.
    #[error("canlight {path}: {source}")]
    MapsquareRead {
        path: std::path::PathBuf,
        #[source]
        source: std::io::Error,
    },
    /// A mapsquare could not be parsed as a pack.
    #[error("canlight {path}: {source}")]
    MapsquareInvalid {
        path: std::path::PathBuf,
        #[source]
        source: PackError,
    },
}

/// One inclusive `inzone` AABB from `bank_zones.dbrow`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BankZone {
    pub from: WorldTile,
    pub to: WorldTile,
}

impl BankZone {
    /// Engine `INZONE`: inclusive `from..=to` on x, level, and z. Authored
    /// order is preserved; a reversed pair matches the engine (never hits).
    pub fn contains(self, tile: WorldTile) -> bool {
        tile.x >= self.from.x
            && tile.x <= self.to.x
            && tile.level >= self.from.level
            && tile.level <= self.to.level
            && tile.z >= self.from.z
            && tile.z <= self.to.z
    }
}

/// Parse `bank_zones.dbrow`. Missing pairs, unknown rows, or a malformed
/// packed coord fail closed.
pub fn parse_bank_zones(text: &str) -> Result<Vec<BankZone>, GenerationError> {
    parse_bank_zones_inner(text).map_err(GenerationError::Canlight)
}

fn parse_bank_zones_inner(text: &str) -> Result<Vec<BankZone>, CanlightError> {
    let mut zones = Vec::new();
    let mut saw_header = false;
    for (index, raw) in text.lines().enumerate() {
        let line = raw.trim();
        let line_number = index + 1;
        if line.is_empty() || line.starts_with("//") {
            continue;
        }
        if line == "[bank_zones]" {
            saw_header = true;
            continue;
        }
        if let Some(rest) = line.strip_prefix("table=") {
            if rest.trim() != "coord_pair_table" {
                return Err(CanlightError::BankZonesTableMismatch {
                    line: line_number,
                    row: line.to_owned(),
                });
            }
            saw_header = true;
            continue;
        }
        if let Some(rest) = line.strip_prefix("data=") {
            zones.push(parse_coord_pair_row(rest, line, line_number)?);
            continue;
        }
        return Err(CanlightError::BankZonesUnexpectedRow {
            line: line_number,
            row: line.to_owned(),
        });
    }
    if !saw_header {
        return Err(CanlightError::BankZonesHeaderMissing);
    }
    if zones.is_empty() {
        return Err(CanlightError::BankZonesNoPairs);
    }
    Ok(zones)
}

/// Packed coord `level_mapX_mapZ_localX_localZ` → world tile
/// (`map*64 + local`).
pub fn unpack_packed_coord(token: &str) -> Result<WorldTile, GenerationError> {
    unpack_packed_coord_inner(token).map_err(GenerationError::Canlight)
}

fn unpack_packed_coord_inner(token: &str) -> Result<WorldTile, CanlightError> {
    let mut parts = token.split('_');
    let level = next_component(&mut parts, token, "level")?;
    let map_x = next_component(&mut parts, token, "mapX")?;
    let map_z = next_component(&mut parts, token, "mapZ")?;
    let local_x = next_component(&mut parts, token, "localX")?;
    let local_z = next_component(&mut parts, token, "localZ")?;
    if parts.next().is_some() {
        return Err(CanlightError::PackedCoordinateMalformed {
            token: token.to_owned(),
        });
    }
    if !(0..LEVELS).contains(&level) {
        return Err(CanlightError::PackedCoordinateLevelInvalid {
            token: token.to_owned(),
            level,
        });
    }
    if !(0..SQUARE).contains(&local_x) || !(0..SQUARE).contains(&local_z) {
        return Err(CanlightError::PackedCoordinateLocalInvalid {
            token: token.to_owned(),
        });
    }
    // Check each product and sum: `i32::MAX * 64` wraps in release and
    // panics in the dev profile. A tile outside the packed key range is an
    // error, never clamped.
    Ok(WorldTile {
        x: expand_coord(map_x, local_x, token)?,
        z: expand_coord(map_z, local_z, token)?,
        level,
    })
}

fn next_component(
    parts: &mut std::str::Split<'_, char>,
    token: &str,
    component: &'static str,
) -> Result<i32, CanlightError> {
    let part = parts
        .next()
        .ok_or_else(|| CanlightError::PackedCoordinateMalformed {
            token: token.to_owned(),
        })?;
    part.parse::<i32>()
        .map_err(|_| CanlightError::PackedCoordinateComponentInvalid {
            token: token.to_owned(),
            component,
        })
}

fn expand_coord(map: i32, local: i32, token: &str) -> Result<i32, CanlightError> {
    map.checked_mul(SQUARE)
        .and_then(|base| base.checked_add(local))
        .filter(|&tile| (0..KEY_COORD_MAX).contains(&tile))
        .ok_or_else(|| CanlightError::PackedCoordinateOutOfRange {
            token: token.to_owned(),
        })
}

fn parse_coord_pair_row(
    rest: &str,
    line: &str,
    line_number: usize,
) -> Result<BankZone, CanlightError> {
    let rest = rest.trim();
    let Some((kind, pair)) = rest.split_once(',') else {
        return Err(CanlightError::BankZonesMalformedDataRow { line: line_number });
    };
    if kind.trim() != "coord_pair" {
        return Err(CanlightError::BankZonesDataKindMismatch {
            line: line_number,
            row: line.to_owned(),
        });
    }
    let Some((from, to)) = pair.split_once(',') else {
        return Err(CanlightError::BankZonesPairMissingCoordinate { line: line_number });
    };
    Ok(BankZone {
        from: unpack_packed_coord_inner(from.trim())?,
        to: unpack_packed_coord_inner(to.trim())?,
    })
}
/// Bake the static canlight bitset for `collision`'s geometry. `flags` is
/// the raw bake still held before `flags.take()`. Loaded `.jm2` names
/// define coverage on every plane; LOC placements reuse the collision
/// parser (one extra maps-dir pass at bake, not a second content tree).
pub fn bake_canlight(
    collision: &WorldCollision,
    flags: &[u32],
    maps_dir: &Path,
    loc_defs: &LocDefs,
    zones: &[BankZone],
) -> Result<Vec<u64>, GenerationError> {
    bake_canlight_inner(collision, flags, maps_dir, loc_defs, zones)
        .map_err(GenerationError::Canlight)
}

fn bake_canlight_inner(
    collision: &WorldCollision,
    flags: &[u32],
    maps_dir: &Path,
    loc_defs: &LocDefs,
    zones: &[BankZone],
) -> Result<Vec<u64>, CanlightError> {
    let plane = collision.width.saturating_mul(collision.height);
    let cells = plane.saturating_mul(4);
    if flags.len() != cells {
        return Err(CanlightError::FlagsLengthMismatch {
            actual: flags.len(),
            width: collision.width,
            height: collision.height,
        });
    }
    if zones.is_empty() {
        return Err(CanlightError::BankZonesRequired);
    }
    let squares = list_mapsquares(maps_dir)?;
    let covered = coverage_plane(collision, &squares);
    let mut unsafe_locs = vec![false; cells];
    stamp_active_loc_coverage(collision, maps_dir, &squares, loc_defs, &mut unsafe_locs)?;

    let words = cells.div_ceil(64);
    let mut bits = vec![0u64; words];
    let wr_grnd = CollisionFlag::WR_GRND as u32;
    let scenery = CollisionFlag::WALK_SCENERY as u32;
    for level in 0..4i32 {
        for lz in 0..collision.height {
            for lx in 0..collision.width {
                let idx = (level as usize) * plane + lz * collision.width + lx;
                if !covered[lz * collision.width + lx] {
                    continue;
                }
                let tile = WorldTile {
                    x: collision.origin.x + lx as i32,
                    z: collision.origin.z + lz as i32,
                    level,
                };
                if zones.iter().any(|zone| zone.contains(tile)) {
                    continue;
                }
                let raw = flags[idx];
                if raw & wr_grnd != 0 || raw & scenery != 0 {
                    continue;
                }
                if unsafe_locs[idx] {
                    continue;
                }
                bits[idx / 64] |= 1 << (idx % 64);
            }
        }
    }
    Ok(bits)
}
fn list_mapsquares(maps_dir: &Path) -> Result<Vec<(i32, i32)>, CanlightError> {
    let mut squares = Vec::new();
    let entries =
        std::fs::read_dir(maps_dir).map_err(|source| CanlightError::MapsDirectoryRead {
            path: maps_dir.to_path_buf(),
            source,
        })?;
    for entry in entries {
        let entry = entry.map_err(|source| CanlightError::MapsDirectoryEntryRead {
            path: maps_dir.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("jm2") {
            continue;
        }
        let Some(name) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let coords = name
            .strip_prefix('m')
            .and_then(|n| n.split_once('_'))
            .and_then(|(x, z)| Some((x.parse::<i32>().ok()?, z.parse::<i32>().ok()?)))
            .ok_or(CanlightError::InvalidMapsquareName { path })?;
        squares.push(coords);
    }
    if squares.is_empty() {
        return Err(CanlightError::MapsDirectoryEmpty {
            path: maps_dir.to_path_buf(),
        });
    }
    squares.sort_unstable();
    Ok(squares)
}

fn coverage_plane(collision: &WorldCollision, squares: &[(i32, i32)]) -> Vec<bool> {
    let mut covered = vec![false; collision.width * collision.height];
    for &(square_x, square_z) in squares {
        let ox = square_x * SQUARE - collision.origin.x;
        let oz = square_z * SQUARE - collision.origin.z;
        if ox < 0 || oz < 0 {
            continue;
        }
        let (ox, oz) = (ox as usize, oz as usize);
        for z in 0..SQUARE as usize {
            for x in 0..SQUARE as usize {
                let lx = ox + x;
                let lz = oz + z;
                if lx < collision.width && lz < collision.height {
                    covered[lz * collision.width + lx] = true;
                }
            }
        }
    }
    covered
}

fn stamp_active_loc_coverage(
    collision: &WorldCollision,
    maps_dir: &Path,
    squares: &[(i32, i32)],
    loc_defs: &LocDefs,
    unsafe_locs: &mut [bool],
) -> Result<(), CanlightError> {
    for &(square_x, square_z) in squares {
        let path = maps_dir.join(format!("m{square_x}_{square_z}.jm2"));
        let text =
            std::fs::read_to_string(&path).map_err(|source| CanlightError::MapsquareRead {
                path: path.clone(),
                source,
            })?;
        stamp_square_active_locs(collision, square_x, square_z, &text, loc_defs, unsafe_locs)
            .map_err(|source| CanlightError::MapsquareInvalid {
                path: path.clone(),
                source,
            })?;
    }
    Ok(())
}

fn stamp_square_active_locs(
    collision: &WorldCollision,
    square_x: i32,
    square_z: i32,
    text: &str,
    loc_defs: &LocDefs,
    unsafe_locs: &mut [bool],
) -> Result<(), PackError> {
    let (map_rows, locs) = scan_square_sections(text);
    let link_below: HashSet<(usize, usize)> = map_rows
        .iter()
        .filter(|&&(level, _, _, f)| level == 1 && f & 2 != 0)
        .map(|&(_, x, z, _)| (x, z))
        .collect();
    for loc in &locs {
        stamp_loc_footprint(
            collision,
            (square_x, square_z),
            loc,
            link_below.contains(&(loc.x, loc.z)),
            loc_defs,
            unsafe_locs,
        );
    }
    Ok(())
}

/// One scanned MAP row: level, x, z and the row's flags.
type MapRow = (i32, usize, usize, u32);

/// Collect the MAP rows and level-agnostic LOC placements of one mapsquare
/// jm2 text, respecting `==== MAP ====` / `==== LOC ====` sections.
fn scan_square_sections(text: &str) -> (Vec<MapRow>, Vec<LocOnSquare>) {
    let mut map_rows = Vec::new();
    let mut locs = Vec::new();
    let mut in_map = false;
    let mut in_loc = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(name) = section(line) {
            in_map = name == "MAP";
            in_loc = name == "LOC";
            continue;
        }
        if in_map {
            if let Some(row) = parse_map_line(line) {
                map_rows.push(row);
            }
        } else if in_loc {
            if let Some(loc) = parse_loc_fields(line) {
                locs.push(loc);
            }
        }
    }
    (map_rows, locs)
}

fn stamp_loc_footprint(
    collision: &WorldCollision,
    square: (i32, i32),
    loc: &LocOnSquare,
    linked_below: bool,
    loc_defs: &LocDefs,
    unsafe_locs: &mut [bool],
) {
    let plane = collision.width * collision.height;
    let Some(true_level) = game_plane(loc.level, linked_below) else {
        return;
    };
    let (square_x, square_z) = square;
    let origin_x = square_x * SQUARE + loc.x as i32;
    let origin_z = square_z * SQUARE + loc.z as i32;
    let def = loc_defs.loc(loc.loc_id);
    // Conservative missing-def: treat as active 1×1 so a hole in the
    // loc table cannot become an all-allowed cell.
    let active = def.is_none_or(|d| d.active);
    if !active {
        return;
    }
    let (width, length) = def.map_or((1, 1), |d| (d.width.max(1), d.length.max(1)));
    let (span_x, span_z) = if loc.angle == LocAngle::NORTH || loc.angle == LocAngle::SOUTH {
        (length, width)
    } else {
        (width, length)
    };
    for dx in 0..span_x {
        for dz in 0..span_z {
            mark_unsafe(
                collision,
                plane,
                origin_x + dx,
                origin_z + dz,
                true_level,
                unsafe_locs,
            );
        }
    }
}

fn mark_unsafe(
    collision: &WorldCollision,
    plane: usize,
    x: i32,
    z: i32,
    level: i32,
    unsafe_locs: &mut [bool],
) {
    if !(0..LEVELS).contains(&level) {
        return;
    }
    let lx = x - collision.origin.x;
    let lz = z - collision.origin.z;
    if lx < 0 || lz < 0 {
        return;
    }
    let (lx, lz) = (lx as usize, lz as usize);
    if lx >= collision.width || lz >= collision.height {
        return;
    }
    let idx = level as usize * plane + lz * collision.width + lx;
    if let Some(cell) = unsafe_locs.get_mut(idx) {
        *cell = true;
    }
}
