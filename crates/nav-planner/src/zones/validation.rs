//! Table validation for the wire-derived zone rows and threat envelopes.

use std::collections::HashSet;

use super::table::{ThreatEnvelope, ZoneTableError};
use crate::router::AvoidRect;
use crate::transport::WildernessZone;

use super::zone::{Zone, ZoneClass, ZoneGroup, ZoneKind};
use super::{NO_GROUP, NO_SHAPE};

pub(super) fn validate_table_parts(
    zones: &[Zone],
    kinds: &[ZoneKind],
    groups: &[ZoneGroup],
    carves: &[(u16, AvoidRect)],
    shapes: &[u64],
) -> Result<(), ZoneTableError> {
    validate_row_counts(zones, kinds, groups, shapes)?;
    validate_kind_identities(kinds)?;
    let mut identities = validate_group_identities(groups)?;
    validate_kind_uniqueness(kinds)?;
    let mut seen_shapes = vec![false; shapes.len()];
    for zone in zones {
        validate_zone_row(
            zone,
            kinds,
            groups,
            shapes,
            &mut seen_shapes,
            &mut identities,
        )?;
    }
    if seen_shapes.iter().any(|seen| !seen) {
        return Err(ZoneTableError("unreferenced zone shape"));
    }
    validate_group_memberships(zones, groups)?;
    validate_group_backreferences(zones, groups)?;
    validate_carves(zones, carves)?;
    Ok(())
}

fn validate_row_counts(
    zones: &[Zone],
    kinds: &[ZoneKind],
    groups: &[ZoneGroup],
    shapes: &[u64],
) -> Result<(), ZoneTableError> {
    if zones.len() > 32_767
        || groups.len() > 32_767
        || kinds.len() > u16::MAX as usize
        || shapes.len() > u16::MAX as usize
    {
        return Err(ZoneTableError(
            "zone, group, kind, or shape count exceeds packed limit",
        ));
    }
    Ok(())
}

fn validate_kind_identities(kinds: &[ZoneKind]) -> Result<(), ZoneTableError> {
    if kinds
        .iter()
        .any(|kind| kind.id.trim().is_empty() || kind.label.trim().is_empty() || kind.npc_id < -1)
    {
        return Err(ZoneTableError("malformed zone kind identity"));
    }
    Ok(())
}

fn validate_group_identities(groups: &[ZoneGroup]) -> Result<HashSet<String>, ZoneTableError> {
    let mut identities = HashSet::with_capacity(groups.len());
    for group in groups {
        if group.id.trim().is_empty()
            || group.label.trim().is_empty()
            || !identities.insert(group.id.to_string())
            || group.members.is_empty()
            || !valid_rect(
                group.rect.min_x,
                group.rect.min_z,
                group.rect.max_x,
                group.rect.max_z,
            )
            || !(-1..=3).contains(&group.rect.level.unwrap_or(-1))
        {
            return Err(ZoneTableError("malformed or empty zone group"));
        }
    }
    Ok(identities)
}

fn validate_kind_uniqueness(kinds: &[ZoneKind]) -> Result<(), ZoneTableError> {
    let mut kind_ids = HashSet::with_capacity(kinds.len());
    let mut npc_ids = HashSet::with_capacity(kinds.len());
    for kind in kinds {
        if !kind_ids.insert(kind.id.as_ref()) || (kind.npc_id >= 0 && !npc_ids.insert(kind.npc_id))
        {
            return Err(ZoneTableError("duplicate kind identity"));
        }
    }
    Ok(())
}

fn validate_zone_row(
    zone: &Zone,
    kinds: &[ZoneKind],
    groups: &[ZoneGroup],
    shapes: &[u64],
    seen_shapes: &mut [bool],
    identities: &mut HashSet<String>,
) -> Result<(), ZoneTableError> {
    validate_zone_geometry(zone, kinds)?;
    let kind = &kinds[usize::from(zone.kind)];
    validate_zone_cap(zone, kind)?;
    validate_npc_extent(zone, kind)?;
    validate_zone_identity(zone, kind, identities)?;
    if zone.group != NO_GROUP && usize::from(zone.group) >= groups.len() {
        return Err(ZoneTableError("zone group index is out of range"));
    }
    if zone.shape != NO_SHAPE {
        validate_zone_shape(zone, kind, shapes, seen_shapes)?;
    }
    Ok(())
}

fn validate_zone_geometry(zone: &Zone, kinds: &[ZoneKind]) -> Result<(), ZoneTableError> {
    if !valid_rect(zone.min_x, zone.min_z, zone.max_x, zone.max_z)
        || zone.level > 3
        || usize::from(zone.kind) >= kinds.len()
    {
        return Err(ZoneTableError("malformed zone geometry or kind index"));
    }
    Ok(())
}

fn validate_zone_cap(zone: &Zone, kind: &ZoneKind) -> Result<(), ZoneTableError> {
    if zone.class == ZoneClass::Always && zone.cap != u16::MAX {
        return Err(ZoneTableError("Always zone has a non-sentinel cap"));
    }
    if zone.class == ZoneClass::LevelRule {
        let cap = kind
            .vislevel
            .checked_mul(2)
            .ok_or(ZoneTableError("zone kind combat cap overflows"))?;
        if zone.cap != cap {
            return Err(ZoneTableError("LevelRule zone cap differs from its kind"));
        }
    }
    Ok(())
}

fn validate_npc_extent(zone: &Zone, kind: &ZoneKind) -> Result<(), ZoneTableError> {
    if kind.npc_id < 0 {
        return Ok(());
    }
    let west = i64::from(zone.spawn_x) - i64::from(zone.min_x);
    let east = i64::from(zone.max_x) - i64::from(zone.spawn_x);
    let south = i64::from(zone.spawn_z) - i64::from(zone.min_z);
    let north = i64::from(zone.max_z) - i64::from(zone.spawn_z);
    if zone.shape == NO_SHAPE
        && (west != east || west != south || west != north || !(0..=u8::MAX as i64).contains(&west))
    {
        return Err(ZoneTableError(
            "unshaped NPC zone bounds do not match its radius",
        ));
    }
    if zone.shape != NO_SHAPE && (!(1..=6).contains(&east) || !(1..=6).contains(&north)) {
        return Err(ZoneTableError("shaped NPC extent exceeds pack bounds"));
    }
    Ok(())
}

fn validate_zone_identity(
    zone: &Zone,
    kind: &ZoneKind,
    identities: &mut HashSet<String>,
) -> Result<(), ZoneTableError> {
    if kind.npc_id == -1 {
        if zone.class != ZoneClass::Always || zone.shape != NO_SHAPE || zone.group != NO_GROUP {
            return Err(ZoneTableError("malformed hazard zone"));
        }
        if !identities.insert(kind.id.to_string()) {
            return Err(ZoneTableError("duplicate zone identity"));
        }
    } else {
        let id = format!(
            "{}@{},{},{}",
            kind.id, zone.spawn_x, zone.spawn_z, zone.level
        );
        if kind.id.contains('@') || !identities.insert(id) {
            return Err(ZoneTableError("malformed or duplicate NPC zone identity"));
        }
    }
    Ok(())
}

fn validate_zone_shape(
    zone: &Zone,
    kind: &ZoneKind,
    shapes: &[u64],
    seen_shapes: &mut [bool],
) -> Result<(), ZoneTableError> {
    let shape_index = usize::from(zone.shape);
    if kind.npc_id < 0 || shape_index >= shapes.len() || seen_shapes[shape_index] {
        return Err(ZoneTableError(
            "malformed, duplicate, or non-NPC shape index",
        ));
    }
    seen_shapes[shape_index] = true;
    let width = i64::from(zone.max_x) - i64::from(zone.min_x) + 1;
    let height = i64::from(zone.max_z) - i64::from(zone.min_z) + 1;
    if !(1..=8).contains(&width) || !(1..=8).contains(&height) {
        return Err(ZoneTableError("zone shape exceeds 8x8 bounds"));
    }
    if zone.min_x != zone.spawn_x.saturating_sub(1)
        || zone.min_z != zone.spawn_z.saturating_sub(1)
        || zone.max_x <= zone.spawn_x
        || zone.max_z <= zone.spawn_z
    {
        return Err(ZoneTableError(
            "shape bounds do not preserve the spawn footprint",
        ));
    }
    let cells = (width * height) as u32;
    let bits = shapes[shape_index];
    if bits == 0 || (cells < 64 && bits >> cells != 0) {
        return Err(ZoneTableError("malformed zone shape bits"));
    }
    Ok(())
}

fn validate_group_memberships(zones: &[Zone], groups: &[ZoneGroup]) -> Result<(), ZoneTableError> {
    for (group_index, group) in groups.iter().enumerate() {
        let mut members = HashSet::with_capacity(group.members.len());
        for member in group.members.iter().copied() {
            let Some(zone) = zones.get(usize::from(member)) else {
                return Err(ZoneTableError("zone group member index is out of range"));
            };
            if !members.insert(member)
                || usize::from(zone.group) != group_index
                || zone.spawn_x < group.rect.min_x
                || zone.spawn_x > group.rect.max_x
                || zone.spawn_z < group.rect.min_z
                || zone.spawn_z > group.rect.max_z
                || group
                    .rect
                    .level
                    .is_some_and(|level| i32::from(zone.level) != level)
            {
                return Err(ZoneTableError("malformed zone group membership"));
            }
        }
    }
    Ok(())
}

fn validate_group_backreferences(
    zones: &[Zone],
    groups: &[ZoneGroup],
) -> Result<(), ZoneTableError> {
    for (index, zone) in zones.iter().enumerate() {
        if zone.group != NO_GROUP
            && !groups[usize::from(zone.group)]
                .members
                .contains(&(index as u16))
        {
            return Err(ZoneTableError("zone is missing from its group members"));
        }
    }
    Ok(())
}

fn validate_carves(zones: &[Zone], carves: &[(u16, AvoidRect)]) -> Result<(), ZoneTableError> {
    for (zone, rect) in carves {
        let Some(owner) = zones.get(usize::from(*zone)) else {
            return Err(ZoneTableError("carve zone index is out of range"));
        };
        if !valid_rect(rect.min_x, rect.min_z, rect.max_x, rect.max_z)
            || rect.min_x < owner.min_x
            || rect.max_x > owner.max_x
            || rect.min_z < owner.min_z
            || rect.max_z > owner.max_z
            || rect
                .level
                .is_some_and(|level| level != i32::from(owner.level))
        {
            return Err(ZoneTableError("malformed zone carve"));
        }
    }
    Ok(())
}

pub(super) fn validate_threat_envelopes(
    envelopes: &mut [ThreatEnvelope],
    zones: &[Zone],
    kinds: &[ZoneKind],
) -> Result<(), ZoneTableError> {
    if envelopes.len() > zones.len() {
        return Err(ZoneTableError(
            "threat envelope count exceeds the zone count",
        ));
    }
    envelopes.sort_unstable_by_key(|envelope| envelope.zone);
    let mut previous = None;
    for envelope in envelopes {
        if previous == Some(envelope.zone) {
            return Err(ZoneTableError("duplicate threat envelope zone key"));
        }
        previous = Some(envelope.zone);
        validate_one_envelope(envelope, zones, kinds)?;
    }
    Ok(())
}

fn validate_one_envelope(
    envelope: &ThreatEnvelope,
    zones: &[Zone],
    kinds: &[ZoneKind],
) -> Result<(), ZoneTableError> {
    let zone = zones
        .get(usize::from(envelope.zone))
        .ok_or(ZoneTableError("threat envelope zone key is out of range"))?;
    let kind = kinds
        .get(usize::from(zone.kind))
        .ok_or(ZoneTableError("threat envelope zone kind is out of range"))?;
    if kind.npc_id < 0 {
        return Err(ZoneTableError("threat envelope belongs to a hazard"));
    }
    let Some((expected_words, tail_bits)) = threat_word_count(
        envelope.min_x,
        envelope.min_z,
        envelope.max_x,
        envelope.max_z,
    ) else {
        return Err(ZoneTableError("invalid threat envelope bounds"));
    };
    if envelope.words.len() != expected_words {
        return Err(ZoneTableError("threat envelope word count is invalid"));
    }
    if tail_bits != 0 {
        let valid_bits = (1u64 << tail_bits) - 1;
        if envelope
            .words
            .last()
            .is_some_and(|word| word & !valid_bits != 0)
        {
            return Err(ZoneTableError(
                "threat envelope has nonzero tail padding bits",
            ));
        }
    }
    Ok(())
}

pub(crate) fn threat_word_count(
    min_x: i32,
    min_z: i32,
    max_x: i32,
    max_z: i32,
) -> Option<(usize, u32)> {
    if !valid_rect(min_x, min_z, max_x, max_z) {
        return None;
    }
    let width = u128::try_from(i64::from(max_x) - i64::from(min_x) + 1).ok()?;
    let height = u128::try_from(i64::from(max_z) - i64::from(min_z) + 1).ok()?;
    let cells = width.checked_mul(height)?;
    let words = usize::try_from(cells.div_ceil(64)).ok()?;
    let tail_bits = u32::try_from(cells % 64).ok()?;
    Some((words, tail_bits))
}

fn valid_rect(min_x: i32, min_z: i32, max_x: i32, max_z: i32) -> bool {
    min_x <= max_x && min_z <= max_z
}

pub(super) fn rect_meets_wilderness(zone: &Zone, wilderness: &[WildernessZone]) -> bool {
    wilderness.iter().any(|wild| {
        wild.x1 <= wild.x2
            && wild.z1 <= wild.z2
            && wild.level1 <= wild.level2
            && i32::from(zone.level) >= wild.level1
            && i32::from(zone.level) <= wild.level2
            && zone.min_x <= wild.x2
            && zone.max_x >= wild.x1
            && zone.min_z <= wild.z2
            && zone.max_z >= wild.z1
    })
}
