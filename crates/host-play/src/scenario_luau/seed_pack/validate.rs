use api::snapshot::WorldTile;
use serde_json::Value;

use super::super::super::fixtures;
use super::{NameTable, ResolvedName, MAX_GRANT_BYTES};

pub(super) fn validate_command_name(name: &str) -> Result<(), String> {
    let name = name.strip_prefix('~').unwrap_or(name);
    let mut bytes = name.bytes();
    if !bytes.next().is_some_and(|byte| byte.is_ascii_lowercase())
        || !bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
    {
        return Err("seed pack template must start with one lower-case command name".into());
    }
    Ok(())
}

pub(super) fn validate_operation_name(name: &str) -> Result<(), String> {
    let mut bytes = name.bytes();
    if !bytes.next().is_some_and(|byte| byte.is_ascii_lowercase())
        || !bytes.all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
        })
    {
        return Err("seed pack operation names must use lower-case ASCII identifiers".into());
    }
    Ok(())
}

pub(super) fn validate_parameter_name(name: &str) -> Result<(), String> {
    let mut bytes = name.bytes();
    if !bytes.next().is_some_and(|byte| byte.is_ascii_lowercase())
        || !bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
    {
        return Err("seed pack parameter names must use lower-case ASCII identifiers".into());
    }
    Ok(())
}

pub(super) fn validate_resolved_name(name: &ResolvedName, table: NameTable) -> Result<(), String> {
    fixtures::validate_name(&name.name, table.as_str())?;
    if name.id < 0 {
        return Err(format!(
            "selected {} name has a negative id",
            table.as_str()
        ));
    }
    Ok(())
}

pub(super) fn integer_value(
    value: &Value,
    minimum: i32,
    maximum: i32,
    name: &str,
) -> Result<i32, String> {
    let number = value
        .as_number()
        .ok_or_else(|| format!("seed pack argument {name:?} must be an integer"))?;
    let parsed = if let Some(value) = number.as_i64() {
        value
    } else if let Some(value) = number.as_u64() {
        i64::try_from(value)
            .map_err(|_| format!("seed pack argument {name:?} is outside its declared bounds"))?
    } else if let Some(value) = number.as_f64() {
        if !value.is_finite() || value.fract() != 0.0 {
            return Err(format!(
                "seed pack argument {name:?} must be finite and integral"
            ));
        }
        if value < f64::from(minimum) || value > f64::from(maximum) {
            return Err(format!(
                "seed pack argument {name:?} is outside its declared bounds"
            ));
        }
        value as i64
    } else {
        return Err(format!("seed pack argument {name:?} must be an integer"));
    };
    if parsed < i64::from(minimum) || parsed > i64::from(maximum) {
        return Err(format!(
            "seed pack argument {name:?} is outside its declared bounds"
        ));
    }
    i32::try_from(parsed)
        .map_err(|_| format!("seed pack argument {name:?} is outside its declared bounds"))
}

pub(super) fn tile_value(value: &Value, name: &str) -> Result<WorldTile, String> {
    let fields = value
        .as_object()
        .ok_or_else(|| format!("seed pack argument {name:?} must be a tile table"))?;
    if fields.len() != 3
        || !["x", "z", "level"]
            .iter()
            .all(|field| fields.contains_key(*field))
    {
        return Err(format!(
            "seed pack tile argument {name:?} needs only x, z and level"
        ));
    }
    // R289/R377 engine/src/network/game/client/handler/ClientCheatHandler.ts:577-610 maps 0..255 squares and 0..63 local
    // coordinates to world x/z 0..16,383, with planes 0..3.
    Ok(WorldTile {
        x: integer_value(&fields["x"], 0, 16_383, name)?,
        z: integer_value(&fields["z"], 0, 16_383, name)?,
        level: integer_value(&fields["level"], 0, 3, name)?,
    })
}

pub(super) fn validate_tile(x: i32, z: i32, level: i32) -> Result<(), String> {
    if !(0..=16_383).contains(&x) || !(0..=16_383).contains(&z) || !(0..=3).contains(&level) {
        return Err("seed pack tile is outside the selected engine's coordinate bounds".into());
    }
    Ok(())
}

pub(super) fn tile_command_arguments(tile: &WorldTile) -> String {
    // R289/R377 engine/src/network/game/client/handler/ClientCheatHandler.ts:577-610 takes plane, map x/z and local x/z.
    let map_x = tile.x >> 6;
    let map_z = tile.z >> 6;
    let local_x = tile.x & 63;
    let local_z = tile.z & 63;
    format!("{},{},{},{},{}", tile.level, map_x, map_z, local_x, local_z)
}

pub(super) fn validate_grant_identity(grant: &str) -> Result<(), String> {
    if grant.is_empty()
        || grant.len() > MAX_GRANT_BYTES
        || grant.bytes().any(|byte| !(0x21..=0x7e).contains(&byte))
    {
        return Err("seed pack grant identity must be 1 through 160 printable ASCII bytes".into());
    }
    Ok(())
}
