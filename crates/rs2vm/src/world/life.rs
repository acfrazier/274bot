use super::{Life, LocInfo, LocObj, LocRecord, PlacedLoc, WorldError, ZoneKey};
use crate::profile::LocDuration;
use crate::{Coord, LocTypeId, Ticks};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Aging {
    Keep(Ticks),
    Uncertain(Ticks),
    Expired,
}

/// The script validator accepts packed coordinates in 0..=i32::MAX
/// (`src/engine/script/ScriptValidators.ts:94-100`); CoordGrid unpacks their fields
/// (`src/engine/CoordGrid.ts:129-133`).
pub(super) fn validate_coord(coord: Coord) -> Result<(), WorldError> {
    if coord.0 < 0 {
        return Err(WorldError::InvalidCoordinate { value: coord.0 });
    }
    Ok(())
}

/// Loc packs a 14-bit type id (`src/engine/entity/Loc.ts:20-24`). The command validator also
/// checks the selected pack's type count (`src/engine/script/ScriptValidators.ts:106`).
pub(super) fn validate_loc_type(ty: LocTypeId) -> Result<(), WorldError> {
    if !(0..=0x3fff).contains(&ty.0) {
        return Err(WorldError::InvalidLocType { value: ty.0 });
    }
    Ok(())
}

pub(super) fn validate_angle(angle: u8) -> Result<(), WorldError> {
    if angle > 3 {
        return Err(WorldError::InvalidLocAngle { value: angle });
    }
    Ok(())
}

/// Matches src/engine/routefinder/flags.ts:120-150.
pub(super) fn loc_shape_layer(shape: u8) -> Result<u8, WorldError> {
    match shape {
        0..=3 => Ok(0),
        4..=8 => Ok(1),
        9..=21 => Ok(2),
        22 => Ok(3),
        _ => Err(WorldError::InvalidLocShape { value: shape }),
    }
}

fn validate_loc_info(info: LocInfo) -> Result<u8, WorldError> {
    validate_loc_type(info.ty)?;
    validate_angle(info.angle)?;
    loc_shape_layer(info.shape)
}

/// R377's LOC_ADD and LOC_CHANGE handlers allow zero only at instance coordinates
/// (`src/engine/script/handlers/LocOps.ts:26-27,64-65`, `src/engine/CoordGrid.ts:24-27`).
pub(super) fn validate_duration_policy(
    duration: i32,
    policy: LocDuration,
) -> Result<(), WorldError> {
    if duration < 0 || (duration == 0 && policy == LocDuration::Positive) {
        return Err(WorldError::InvalidDuration { value: duration });
    }
    Ok(())
}

/// LOC_DEL keeps the positive duration validator (`src/engine/script/handlers/LocOps.ts:74-76`).
pub(super) fn validate_positive_duration(duration: i32) -> Result<(), WorldError> {
    if duration < 1 {
        return Err(WorldError::InvalidDuration { value: duration });
    }
    Ok(())
}

pub(super) fn validate_zone_key(zone: ZoneKey) -> Result<(), WorldError> {
    if !(0..=2047).contains(&zone.x)
        || !(0..=2047).contains(&zone.z)
        || !(0..=3).contains(&zone.level)
    {
        return Err(WorldError::InvalidZoneKey { zone });
    }
    Ok(())
}

pub(super) fn validate_world_zone(
    zone: ZoneKey,
    placements: &[PlacedLoc],
) -> Result<(), WorldError> {
    for (index, placement) in placements.iter().enumerate() {
        if validate_coord(placement.tile).is_err()
            || ZoneKey::of(placement.tile) != zone
            || validate_loc_info(placement.info).is_err()
        {
            return Err(WorldError::InvalidWorldPlacement { id: placement.id });
        }
        if placements[..index]
            .iter()
            .any(|previous| previous.id == placement.id)
        {
            return Err(WorldError::DuplicatePlacedId { id: placement.id });
        }
    }
    Ok(())
}

pub(super) fn record_from_placed(placement: PlacedLoc) -> Result<LocRecord, WorldError> {
    let layer = validate_loc_info(placement.info)
        .map_err(|_| WorldError::InvalidWorldPlacement { id: placement.id })?;
    validate_coord(placement.tile)
        .map_err(|_| WorldError::InvalidWorldPlacement { id: placement.id })?;
    Ok(LocRecord {
        tile: placement.tile,
        layer,
        life: Life::Respawn,
        base: placement.info,
        cur: placement.info,
        active: true,
        left: None,
        unknown: false,
    })
}

pub(super) fn exact_ticks(duration: i32) -> Ticks {
    let ticks = duration as u32;
    Ticks {
        min: ticks,
        max: ticks,
    }
}

/// Entity stores at least one tick and World decrements life in the zone phase
/// (`src/engine/entity/Entity.ts:36-43`, `src/engine/World.ts:963-970`).
pub(super) fn age_result(left: Option<Ticks>, elapsed: Ticks) -> Option<Aging> {
    let left = left?;
    if left.min > left.max {
        return None;
    }
    let remaining = Ticks {
        min: left.min.saturating_sub(elapsed.max),
        max: left.max.saturating_sub(elapsed.min),
    };
    if remaining.max == 0 {
        Some(Aging::Expired)
    } else if remaining.min == 0 {
        Some(Aging::Uncertain(remaining))
    } else {
        Some(Aging::Keep(remaining))
    }
}

pub(super) fn expiry_changes_zone(record: &LocRecord) -> bool {
    match record.life {
        Life::Respawn => !record.active || record.cur != record.base,
        Life::Despawn => record.active,
    }
}

pub(super) fn move_to_end(order: &mut Vec<LocObj>, obj: LocObj) {
    if let Some(position) = order.iter().position(|&candidate| candidate == obj) {
        let moved = order.remove(position);
        order.push(moved);
    }
}
