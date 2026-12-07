use api_read::selected::FactStrings;
use api_read::snapshot::WorldTile;

use crate::router::AvoidRect;
use crate::transport::WildernessRules;
use crate::zones::{
    Zone, ZoneClass, ZoneGrid, ZoneGroup, ZoneKind, ZoneKindFlags, ZoneTable, ZoneTableParts,
    NO_GROUP, NO_SHAPE,
};

use super::{read_i32, read_key, read_u16, read_u32, read_u64, read_u8, PackError, PackRead};

pub const MAX_PACKED_INDEX: usize = 32_767;

pub(super) struct ZoneRows {
    zones: Vec<Zone>,
    kinds: Vec<ZoneKind>,
    groups: Vec<ZoneGroup>,
    carves: Vec<(u16, AvoidRect)>,
    shapes: Vec<u64>,
}

pub(super) fn read_table<R: PackRead>(
    r: &mut R,
    keys: &mut FactStrings,
) -> Result<ZoneRows, PackError> {
    let kind_count = read_count(r, u16::MAX as usize, 15, "zone kind")?;
    let kinds = read_kinds(r, keys, kind_count)?;
    let zone_count = read_count(r, MAX_PACKED_INDEX, 14, "zone")?;
    let (mut zones, east_extents) = read_zones(r, &kinds, zone_count)?;
    let group_count = read_count(r, MAX_PACKED_INDEX, 29, "zone group")?;
    let groups = read_groups(r, keys, &mut zones, zone_count, group_count)?;
    let carve_count = read_count(r, u32::MAX as usize, 18, "zone carve")?;
    let carves = read_carves(r, &zones, carve_count)?;
    let shape_count = read_count(r, MAX_PACKED_INDEX, 11, "zone shape")?;
    if shape_count > zone_count {
        return Err(PackError::BadLength(
            "zone shape count exceeds zone count".into(),
        ));
    }
    let shapes = read_shapes(r, &kinds, &mut zones, &east_extents, shape_count)?;
    Ok(ZoneRows {
        zones,
        kinds,
        groups,
        carves,
        shapes,
    })
}

fn read_kinds<R: PackRead>(
    r: &mut R,
    keys: &mut FactStrings,
    kind_count: usize,
) -> Result<Vec<ZoneKind>, PackError> {
    let mut kinds = Vec::with_capacity(kind_count);
    for _ in 0..kind_count {
        let npc_id = read_i32(r)?;
        let vislevel = read_u16(r)?;
        let flags = read_u8(r)?;
        if npc_id < -1 || flags & !0b11 != 0 {
            return Err(PackError::BadLength(
                "invalid zone kind identity or flags".into(),
            ));
        }
        let id = read_key(r, keys)?;
        let label = read_key(r, keys)?;
        kinds.push(ZoneKind::new(
            id.0,
            label.0,
            npc_id,
            vislevel,
            ZoneKindFlags {
                ap: flags & 1 != 0,
                vis_off: flags & 2 != 0,
            },
        ));
    }
    Ok(kinds)
}

fn read_zones<R: PackRead>(
    r: &mut R,
    kinds: &[ZoneKind],
    zone_count: usize,
) -> Result<(Vec<Zone>, Vec<u8>), PackError> {
    let mut zones = Vec::with_capacity(zone_count);
    let mut east_extents = Vec::with_capacity(zone_count);
    for _ in 0..zone_count {
        match read_u8(r)? {
            0 => read_npc_zone(r, kinds, &mut zones, &mut east_extents)?,
            1 => read_hazard_zone(r, kinds, &mut zones, &mut east_extents)?,
            tag => {
                return Err(PackError::BadLength(format!(
                    "zone tag {tag} is not 0 or 1"
                )));
            }
        }
    }
    Ok((zones, east_extents))
}

fn read_npc_zone<R: PackRead>(
    r: &mut R,
    kinds: &[ZoneKind],
    zones: &mut Vec<Zone>,
    east_extents: &mut Vec<u8>,
) -> Result<(), PackError> {
    let spawn_x = read_i32(r)?;
    let spawn_z = read_i32(r)?;
    let east_extent = read_u8(r)?;
    let level = read_u8(r)?;
    let class = read_class(read_u8(r)?)?;
    let kind = read_u16(r)?;
    if level > 3 {
        return Err(PackError::BadLength(
            "NPC zone level is out of range".into(),
        ));
    }
    let kind_row = kinds
        .get(usize::from(kind))
        .ok_or_else(|| PackError::BadLength("zone kind index is out of range".into()))?;
    if kind_row.npc_id < 0 {
        return Err(PackError::BadLength("NPC zone kind has npc_id -1".into()));
    }
    let cap = match class {
        ZoneClass::Always => u16::MAX,
        ZoneClass::LevelRule => kind_row
            .vislevel
            .checked_mul(2)
            .ok_or_else(|| PackError::BadLength("NPC zone cap overflows u16".into()))?,
    };
    zones.push(Zone::npc(
        WorldTile {
            x: spawn_x,
            z: spawn_z,
            level: i32::from(level),
        },
        east_extent,
        class,
        cap,
        kind,
    ));
    east_extents.push(east_extent);
    Ok(())
}

fn read_hazard_zone<R: PackRead>(
    r: &mut R,
    kinds: &[ZoneKind],
    zones: &mut Vec<Zone>,
    east_extents: &mut Vec<u8>,
) -> Result<(), PackError> {
    let rect = AvoidRect {
        min_x: read_i32(r)?,
        max_x: read_i32(r)?,
        min_z: read_i32(r)?,
        max_z: read_i32(r)?,
        level: None,
    };
    let level = read_u8(r)?;
    let class = read_class(read_u8(r)?)?;
    let kind = read_u16(r)?;
    if level > 3 || class != ZoneClass::Always {
        return Err(PackError::BadLength(
            "invalid hazard zone class or level".into(),
        ));
    }
    let kind_row = kinds
        .get(usize::from(kind))
        .ok_or_else(|| PackError::BadLength("zone kind index is out of range".into()))?;
    if kind_row.npc_id != -1 {
        return Err(PackError::BadLength(
            "hazard zone kind does not have npc_id -1".into(),
        ));
    }
    zones.push(Zone::hazard(rect, level, kind));
    east_extents.push(0);
    Ok(())
}

fn read_groups<R: PackRead>(
    r: &mut R,
    keys: &mut FactStrings,
    zones: &mut [Zone],
    zone_count: usize,
    group_count: usize,
) -> Result<Vec<ZoneGroup>, PackError> {
    let mut groups = Vec::with_capacity(group_count);
    for group_index in 0..group_count {
        let id = read_key(r, keys)?;
        let label = read_key(r, keys)?;
        let rect = read_group_rect(r)?;
        let members = read_group_members(r, zones, zone_count, group_index)?;
        groups.push(ZoneGroup::new(
            id.0,
            label.0,
            rect,
            members.into_boxed_slice(),
        ));
    }
    Ok(groups)
}

fn read_group_rect<R: PackRead>(r: &mut R) -> Result<AvoidRect, PackError> {
    Ok(AvoidRect {
        min_x: read_i32(r)?,
        max_x: read_i32(r)?,
        min_z: read_i32(r)?,
        max_z: read_i32(r)?,
        level: match read_u8(r)? as i8 {
            -1 => None,
            level @ 0..=3 => Some(i32::from(level)),
            level => {
                return Err(PackError::BadLength(format!(
                    "zone group level {level} is invalid"
                )))
            }
        },
    })
}

fn read_group_members<R: PackRead>(
    r: &mut R,
    zones: &mut [Zone],
    zone_count: usize,
    group_index: usize,
) -> Result<Vec<u16>, PackError> {
    let member_count = read_count(r, zone_count, 2, "zone group member")?;
    let mut members = Vec::with_capacity(member_count);
    for _ in 0..member_count {
        let member = read_u16(r)?;
        let zone = zones
            .get_mut(usize::from(member))
            .ok_or_else(|| PackError::BadLength("zone group member is out of range".into()))?;
        if zone.group != NO_GROUP {
            return Err(PackError::BadLength(
                "zone belongs to more than one group".into(),
            ));
        }
        zone.group = u16::try_from(group_index)
            .map_err(|_| PackError::BadLength("zone group index exceeds packed limit".into()))?;
        members.push(member);
    }
    Ok(members)
}

fn read_carves<R: PackRead>(
    r: &mut R,
    zones: &[Zone],
    carve_count: usize,
) -> Result<Vec<(u16, AvoidRect)>, PackError> {
    let mut carves = Vec::with_capacity(carve_count);
    for _ in 0..carve_count {
        let zone_index = read_u16(r)?;
        let zone = zones
            .get(usize::from(zone_index))
            .ok_or_else(|| PackError::BadLength("carve zone index is out of range".into()))?;
        carves.push((
            zone_index,
            AvoidRect {
                min_x: read_i32(r)?,
                max_x: read_i32(r)?,
                min_z: read_i32(r)?,
                max_z: read_i32(r)?,
                level: Some(i32::from(zone.level)),
            },
        ));
    }
    Ok(carves)
}

fn read_shapes<R: PackRead>(
    r: &mut R,
    kinds: &[ZoneKind],
    zones: &mut [Zone],
    east_extents: &[u8],
    shape_count: usize,
) -> Result<Vec<u64>, PackError> {
    let mut shapes = Vec::with_capacity(shape_count);
    for _ in 0..shape_count {
        let bits = read_shape_row(r, kinds, zones, east_extents, shapes.len())?;
        shapes.push(bits);
    }
    Ok(shapes)
}

fn read_shape_row<R: PackRead>(
    r: &mut R,
    kinds: &[ZoneKind],
    zones: &mut [Zone],
    east_extents: &[u8],
    shape_index: usize,
) -> Result<u64, PackError> {
    let zone_index = read_u16(r)?;
    let north_extent = read_u8(r)?;
    let bits = read_u64(r)?;
    let zone = zones
        .get_mut(usize::from(zone_index))
        .ok_or_else(|| PackError::BadLength("shape zone index is out of range".into()))?;
    let kind = kinds
        .get(usize::from(zone.kind))
        .ok_or_else(|| PackError::BadLength("shape kind index is out of range".into()))?;
    if kind.npc_id < 0 || zone.shape != NO_SHAPE {
        return Err(PackError::BadLength(
            "zone shape is duplicated or belongs to a hazard".into(),
        ));
    }
    let east_extent = *east_extents
        .get(usize::from(zone_index))
        .ok_or_else(|| PackError::BadLength("shape east-extent index is out of range".into()))?;
    if !(1..=6).contains(&east_extent) || !(1..=6).contains(&north_extent) {
        return Err(PackError::BadLength(
            "zone shape footprint exceeds 8x8 bounds".into(),
        ));
    }
    apply_shape_bounds(zone, east_extent, north_extent, shape_index)?;
    Ok(bits)
}

fn apply_shape_bounds(
    zone: &mut Zone,
    east_extent: u8,
    north_extent: u8,
    shape_index: usize,
) -> Result<(), PackError> {
    zone.min_x = zone.spawn_x.saturating_sub(1);
    zone.min_z = zone.spawn_z.saturating_sub(1);
    zone.max_x = zone
        .spawn_x
        .checked_add(i32::from(east_extent))
        .ok_or_else(|| PackError::BadLength("zone shape bounds overflow x".into()))?;
    zone.max_z = zone
        .spawn_z
        .checked_add(i32::from(north_extent))
        .ok_or_else(|| PackError::BadLength("zone shape bounds overflow z".into()))?;
    zone.shape = u16::try_from(shape_index)
        .map_err(|_| PackError::BadLength("zone shape index exceeds packed limit".into()))?;
    Ok(())
}

pub(super) fn read_threats<R: PackRead>(
    r: &mut R,
) -> Result<Vec<crate::zones::ThreatEnvelope>, PackError> {
    let threat_count = read_count(r, MAX_PACKED_INDEX, 22, "zone threat envelope")?;
    let mut threat_envelopes = Vec::with_capacity(threat_count);
    for _ in 0..threat_count {
        let zone = read_u16(r)?;
        let min_x = read_i32(r)?;
        let min_z = read_i32(r)?;
        let max_x = read_i32(r)?;
        let max_z = read_i32(r)?;
        let word_count = usize::try_from(read_u32(r)?)
            .map_err(|_| PackError::BadLength("threat envelope word count exceeds usize".into()))?;
        let expected_words = crate::zones::threat_word_count(min_x, min_z, max_x, max_z)
            .map(|(word_count, _)| word_count)
            .ok_or_else(|| {
                PackError::BadLength("threat envelope bounds or size are invalid".into())
            })?;
        if word_count != expected_words {
            return Err(PackError::BadLength(
                "threat envelope word count is invalid".into(),
            ));
        }
        if word_count > r.remaining() / 8 {
            return Err(PackError::Truncated);
        }
        let mut words = Vec::with_capacity(word_count);
        for _ in 0..word_count {
            words.push(read_u64(r)?);
        }
        threat_envelopes.push(crate::zones::ThreatEnvelope {
            zone,
            min_x,
            min_z,
            max_x,
            max_z,
            words: words.into_boxed_slice(),
        });
    }
    Ok(threat_envelopes)
}

impl ZoneRows {
    pub(super) fn finish(
        self,
        origin: WorldTile,
        cols: u32,
        rows: u32,
        wilderness: &WildernessRules,
        threats: Vec<crate::zones::ThreatEnvelope>,
    ) -> Result<ZoneTable, PackError> {
        if threats.len() > self.zones.len() {
            return Err(PackError::BadLength(
                "zone threat envelope count exceeds zone count".into(),
            ));
        }
        ZoneTable::from_parts(
            ZoneTableParts {
                zones: self.zones,
                kinds: self.kinds,
                groups: self.groups,
                carves: self.carves,
                shapes: self.shapes,
            },
            ZoneGrid { origin, cols, rows },
            wilderness,
        )
        .and_then(|table| table.with_threat_envelopes(threats))
        .map_err(|error| PackError::BadLength(format!("invalid zone table: {error}")))
    }
}

fn read_count<R: PackRead>(
    r: &mut R,
    max: usize,
    min_row_bytes: usize,
    what: &str,
) -> Result<usize, PackError> {
    let count = usize::try_from(read_u32(r)?)
        .map_err(|_| PackError::BadLength(format!("{what} count exceeds usize")))?;
    if count > max {
        return Err(PackError::BadLength(format!(
            "{what} count {count} exceeds its packed bound"
        )));
    }
    if count > r.remaining() / min_row_bytes {
        return Err(PackError::Truncated);
    }
    Ok(count)
}

fn read_class(value: u8) -> Result<ZoneClass, PackError> {
    match value {
        0 => Ok(ZoneClass::Always),
        1 => Ok(ZoneClass::LevelRule),
        _ => Err(PackError::BadLength(format!(
            "zone class {value} is invalid"
        ))),
    }
}
