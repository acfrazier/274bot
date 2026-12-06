//! Diagnostic byte-length computations for blocked-zone detail messages.

use super::table::ZoneTable;
use super::zone::{Zone, ZoneGroup, ZoneKey, ZoneKind};
use super::{BLOCKED_DETAIL_PREFIX, NO_GROUP};

/// Formatted label/name byte lengths for one key, without allocating.
pub(super) fn blocking_detail_lengths(table: &ZoneTable, key: ZoneKey) -> Option<(usize, usize)> {
    match key {
        ZoneKey::Group(index) => table
            .groups
            .get(usize::from(index))
            .map(|group| (group.label.len(), group.id.len())),
        ZoneKey::Zone(index) => zone_detail_lengths(table, index),
    }
}

/// Formatted label/name byte lengths for the zone at `index`, via its kind.
fn zone_detail_lengths(table: &ZoneTable, index: u16) -> Option<(usize, usize)> {
    let zone = table.zones.get(usize::from(index))?;
    let kind = table.kinds.get(usize::from(zone.kind))?;
    Some(zone_text_bytes(zone, kind))
}

pub(super) fn blocking_detail_bytes_bound(
    zones: &[Zone],
    kinds: &[ZoneKind],
    groups: &[ZoneGroup],
) -> usize {
    let mut bytes = BLOCKED_DETAIL_PREFIX.len();
    let mut keys = 0usize;
    for zone in zones.iter().filter(|zone| zone.group == NO_GROUP) {
        let Some(kind) = kinds.get(usize::from(zone.kind)) else {
            continue;
        };
        let (label, name) = zone_text_bytes(zone, kind);
        bytes = bytes.saturating_add(label.saturating_add(name).saturating_add(3));
        keys = keys.saturating_add(1);
    }
    for group in groups {
        bytes = bytes.saturating_add(
            group
                .label
                .len()
                .saturating_add(group.id.len())
                .saturating_add(3),
        );
        keys = keys.saturating_add(1);
    }
    bytes.saturating_add(keys.saturating_sub(1).saturating_mul(2))
}

fn zone_text_bytes(zone: &Zone, kind: &ZoneKind) -> (usize, usize) {
    if kind.npc_id < 0 {
        (kind.label.len(), kind.id.len())
    } else {
        let x = display_i32_bytes(zone.spawn_x);
        let z = display_i32_bytes(zone.spawn_z);
        let level = display_i32_bytes(i32::from(zone.level));
        (
            kind.label
                .len()
                .saturating_add(12)
                .saturating_add(x)
                .saturating_add(z)
                .saturating_add(level),
            kind.id
                .len()
                .saturating_add(3)
                .saturating_add(x)
                .saturating_add(z)
                .saturating_add(level),
        )
    }
}

fn display_i32_bytes(value: i32) -> usize {
    let mut magnitude = value.unsigned_abs();
    let mut digits = 1usize;
    while magnitude >= 10 {
        magnitude /= 10;
        digits += 1;
    }
    digits + usize::from(value < 0)
}
