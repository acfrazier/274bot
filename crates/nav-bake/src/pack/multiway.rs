//! Survivable S3 multiway producer: read a revision's `maps/multiway.csv`
//! and emit sorted unique packed v18 keys.

use std::path::Path;

use api::snapshot::WorldTile;
use nav_planner::pack::{pack_tile_key, PackError};

use crate::GenerationError;

const SQUARE: i32 = 64;
const LEVELS: i32 = 4;

/// Failures while reading or packing a revision's multiway table.
#[derive(Debug, thiserror::Error)]
pub enum MultiwayError {
    /// A data line is not `level_mapX_mapZ_localX_localZ`.
    #[error("multiway line {line}: {token:?} is not level_mapX_mapZ_localX_localZ")]
    Malformed { line: usize, token: String },
    /// A packed-coord component is not an integer.
    #[error("multiway line {line}: {token:?} has a non-integer {component}")]
    ComponentInvalid {
        line: usize,
        token: String,
        component: &'static str,
    },
    /// The plane is outside `0..=3`.
    #[error("multiway line {line}: {token:?} has level {level} outside 0..=3")]
    LevelInvalid {
        line: usize,
        token: String,
        level: i32,
    },
    /// A local mapsquare coordinate is outside `0..64`.
    #[error("multiway line {line}: {token:?} has a local coordinate outside 0..64")]
    LocalInvalid { line: usize, token: String },
    /// A mapsquare coordinate expands past the 32-bit tile range.
    #[error("multiway line {line}: {token:?} expands outside the 32-bit tile range")]
    CoordinateOverflow { line: usize, token: String },
    /// Packing the resolved game tile failed bounds checks.
    #[error("multiway line {line}: {source}")]
    Pack {
        line: usize,
        #[source]
        source: PackError,
    },
    /// The multiway table could not be read.
    #[error("multiway {path}: {source}")]
    Read {
        path: std::path::PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// Produce sorted unique packed keys from a `multiway.csv` body.
pub fn produce_multiway_keys(csv: &str) -> Result<Box<[u32]>, MultiwayError> {
    let mut keys = Vec::new();
    for (index, raw) in csv.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with("//") {
            continue;
        }
        let tile = parse_content_coord(index + 1, line)?;
        let key = pack_tile_key(tile).map_err(|source| MultiwayError::Pack {
            line: index + 1,
            source,
        })?;
        keys.push(key);
    }
    keys.sort_unstable();
    keys.dedup();
    Ok(keys.into_boxed_slice())
}

/// Read a revision's `maps/multiway.csv` and produce packed keys.
pub fn produce_multiway_keys_from_path(path: &Path) -> Result<Box<[u32]>, GenerationError> {
    let csv = std::fs::read_to_string(path).map_err(|source| MultiwayError::Read {
        path: path.to_path_buf(),
        source,
    })?;
    Ok(produce_multiway_keys(&csv)?)
}

fn parse_content_coord(line: usize, token: &str) -> Result<WorldTile, MultiwayError> {
    let mut parts = token.split('_');
    let level = next_component(&mut parts, line, token, "level")?;
    let map_x = next_component(&mut parts, line, token, "mapX")?;
    let map_z = next_component(&mut parts, line, token, "mapZ")?;
    let local_x = next_component(&mut parts, line, token, "localX")?;
    let local_z = next_component(&mut parts, line, token, "localZ")?;
    if parts.next().is_some() {
        return Err(MultiwayError::Malformed {
            line,
            token: token.to_owned(),
        });
    }
    if !(0..LEVELS).contains(&level) {
        return Err(MultiwayError::LevelInvalid {
            line,
            token: token.to_owned(),
            level,
        });
    }
    if !(0..SQUARE).contains(&local_x) || !(0..SQUARE).contains(&local_z) {
        return Err(MultiwayError::LocalInvalid {
            line,
            token: token.to_owned(),
        });
    }
    // `i32::MAX * 64` would wrap in release and panic in the dev profile.
    Ok(WorldTile {
        x: expand_coord(map_x, local_x, line, token)?,
        z: expand_coord(map_z, local_z, line, token)?,
        level,
    })
}

fn next_component(
    parts: &mut std::str::Split<'_, char>,
    line: usize,
    token: &str,
    component: &'static str,
) -> Result<i32, MultiwayError> {
    let part = parts.next().ok_or_else(|| MultiwayError::Malformed {
        line,
        token: token.to_owned(),
    })?;
    part.parse::<i32>()
        .map_err(|_| MultiwayError::ComponentInvalid {
            line,
            token: token.to_owned(),
            component,
        })
}

fn expand_coord(map: i32, local: i32, line: usize, token: &str) -> Result<i32, MultiwayError> {
    map.checked_mul(SQUARE)
        .and_then(|base| base.checked_add(local))
        .ok_or_else(|| MultiwayError::CoordinateOverflow {
            line,
            token: token.to_owned(),
        })
}
