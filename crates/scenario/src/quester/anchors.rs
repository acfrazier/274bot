//! The authored approach anchor a Path scenario stands on.

use super::seeds::QuesterPathSeeds;
use api::snapshot::WorldTile;
use script::quester::path::PathDocument;
use serde_json::Value;

/// The first authored approach in the Path's not-started sequence. Path
/// scenarios use this as their default stand; an explicit seed stand may
/// override it.
pub fn quester_path_start_anchor(path: &PathDocument) -> Result<WorldTile, String> {
    let role = path
        .roles
        .first()
        .filter(|_| path.roles.len() == 1)
        .ok_or("Path start needs exactly one role")?;
    let progress = role
        .progress
        .as_ref()
        .ok_or("Path start role has no progress colours")?;
    let not_started = progress.colour.not_started.0.as_ref();
    let sequence = role
        .sequences
        .iter()
        .find(|sequence| sequence.stage.0.as_ref() == not_started)
        .ok_or_else(|| format!("Path has no not-started sequence {not_started}"))?;
    for step in &sequence.steps {
        if let Some(tile) = find_anchor_tile(&step.args)? {
            return Ok(tile);
        }
    }
    for fallback in &role.sequences {
        if fallback.stage.0.as_ref() == not_started {
            continue;
        }
        for step in &fallback.steps {
            if let Some(tile) = find_anchor_tile(&step.args)? {
                return Ok(tile);
            }
        }
    }
    Err(format!(
        "Path not-started sequence {not_started} has no authored anchor.tile"
    ))
}

pub(super) fn quester_path_stand(
    path_start: WorldTile,
    seeds: Option<&QuesterPathSeeds>,
) -> WorldTile {
    seeds.map_or(path_start, |seeds| WorldTile {
        x: seeds.stand[0],
        z: seeds.stand[1],
        level: seeds.stand[2],
    })
}

fn find_anchor_tile(value: &Value) -> Result<Option<WorldTile>, String> {
    if let Some(tile) = value.get("anchor").and_then(|anchor| anchor.get("tile")) {
        let coordinates = tile
            .as_array()
            .filter(|coordinates| coordinates.len() == 3)
            .ok_or("Path anchor.tile must contain [x,z,level]")?;
        let tile = WorldTile {
            x: anchor_coordinate(coordinates, 0)?,
            z: anchor_coordinate(coordinates, 1)?,
            level: anchor_coordinate(coordinates, 2)?,
        };
        if !(0..=16383).contains(&tile.x)
            || !(0..=16383).contains(&tile.z)
            || !(0..=3).contains(&tile.level)
        {
            return Err("Path anchor.tile is outside world coordinates".into());
        }
        return Ok(Some(tile));
    }
    match value {
        Value::Array(values) => {
            for value in values {
                if let Some(tile) = find_anchor_tile(value)? {
                    return Ok(Some(tile));
                }
            }
        }
        Value::Object(fields) => {
            for value in fields.values() {
                if let Some(tile) = find_anchor_tile(value)? {
                    return Ok(Some(tile));
                }
            }
        }
        _ => {}
    }
    Ok(None)
}

/// One anchor.tile coordinate, as an i32.
fn anchor_coordinate(tile: &[Value], index: usize) -> Result<i32, &'static str> {
    tile[index]
        .as_i64()
        .and_then(|value| i32::try_from(value).ok())
        .ok_or("Path anchor.tile coordinates must be integers")
}
