use nav_planner::pack::{PackError, MAX_PACKED_INDEX};
use nav_planner::zones::{
    ThreatEnvelope, Zone, ZoneClass, ZoneGroup, ZoneKind, ZoneTable, NO_SHAPE,
};
pub(super) fn wire_size(table: Option<&ZoneTable>) -> Result<(usize, usize), PackError> {
    let Some(table) = table else {
        return Ok((20, 4));
    };
    check_table_counts(table)?;
    let bytes = wire_kinds(table, 20)?;
    let (bytes, shaped_zones) = wire_zones(table, bytes)?;
    if shaped_zones != table.shapes().len() {
        return Err(PackError::BadLength(
            "zone shape count differs from shaped zones".into(),
        ));
    }
    let bytes = wire_groups(table, bytes)?;
    let bytes = wire_carves_shapes(table, bytes)?;
    let threat_bytes = wire_threats(table, 4)?;
    Ok((bytes, threat_bytes))
}

/// The packed-count preflights every table list must satisfy.
fn check_table_counts(table: &ZoneTable) -> Result<(), PackError> {
    packed_count(table.kinds().len(), u16::MAX as usize, "zone kind")?;
    packed_count(table.zones().len(), MAX_PACKED_INDEX, "zone")?;
    packed_count(table.groups().len(), MAX_PACKED_INDEX, "zone group")?;
    packed_count(table.carves().len(), u32::MAX as usize, "zone carve")?;
    packed_count(
        table.threat_envelopes().len(),
        table.zones().len().min(MAX_PACKED_INDEX),
        "zone threat envelope",
    )?;
    packed_count(table.shapes().len(), MAX_PACKED_INDEX, "zone shape")?;
    if table.shapes().len() > table.zones().len() {
        return Err(PackError::BadLength(
            "zone shape count exceeds zone count".into(),
        ));
    }
    Ok(())
}

/// The wire size of the zone-kind records.
fn wire_kinds(table: &ZoneTable, mut bytes: usize) -> Result<usize, PackError> {
    for kind in table.kinds() {
        bytes = add_size(bytes, 7, "zone kind fields")?;
        bytes = add_size(bytes, string_size(&kind.id, "zone kind id")?, "zone kind")?;
        bytes = add_size(
            bytes,
            string_size(&kind.label, "zone kind label")?,
            "zone kind",
        )?;
    }
    Ok(bytes)
}

/// The wire size of the zone records and how many of them carry a shape.
fn wire_zones(table: &ZoneTable, mut bytes: usize) -> Result<(usize, usize), PackError> {
    let mut shaped_zones = 0usize;
    for zone in table.zones() {
        let (next, shaped) = wire_zone(table, zone, bytes)?;
        bytes = next;
        if shaped {
            shaped_zones = shaped_zones
                .checked_add(1)
                .ok_or_else(|| PackError::BadLength("zone shape count overflows".into()))?;
        }
    }
    Ok((bytes, shaped_zones))
}

/// The wire size of one zone record and whether it carries a shape.
fn wire_zone(table: &ZoneTable, zone: &Zone, bytes: usize) -> Result<(usize, bool), PackError> {
    let kind = table
        .kinds()
        .get(usize::from(zone.kind))
        .ok_or_else(|| PackError::BadLength("zone kind index is out of range".into()))?;
    if zone.level > 3 {
        return Err(PackError::BadLength("zone level is out of range".into()));
    }
    if zone.shape == NO_SHAPE {
        wire_unshaped_zone(kind, zone, bytes)
    } else {
        wire_shaped_zone(table, kind, zone, bytes)
    }
}

/// The wire size of a hazard or unshaped NPC zone record.
fn wire_unshaped_zone(
    kind: &ZoneKind,
    zone: &Zone,
    bytes: usize,
) -> Result<(usize, bool), PackError> {
    if kind.npc_id < 0 {
        if kind.npc_id != -1 || zone.class != ZoneClass::Always {
            return Err(PackError::BadLength(
                "hazard zone identity or class is invalid".into(),
            ));
        }
        let bytes = add_size(bytes, 21, "hazard zone")?;
        return Ok((bytes, false));
    }
    let expected_cap = expected_cap(kind, zone.class)?;
    if zone.cap != expected_cap {
        return Err(PackError::BadLength(
            "zone cap differs from its kind".into(),
        ));
    }
    npc_east_extent(zone)?;
    let bytes = add_size(bytes, 14, "NPC zone")?;
    Ok((bytes, false))
}

/// The wire size of a shaped NPC zone record.
fn wire_shaped_zone(
    table: &ZoneTable,
    kind: &ZoneKind,
    zone: &Zone,
    bytes: usize,
) -> Result<(usize, bool), PackError> {
    if kind.npc_id < 0 {
        return Err(PackError::BadLength(
            "zone shape belongs to a hazard".into(),
        ));
    }
    if table.shapes().get(usize::from(zone.shape)).is_none() {
        return Err(PackError::BadLength(
            "zone shape index is out of range".into(),
        ));
    }
    let expected_cap = expected_cap(kind, zone.class)?;
    if zone.cap != expected_cap {
        return Err(PackError::BadLength(
            "zone cap differs from its kind".into(),
        ));
    }
    npc_east_extent(zone)?;
    npc_north_extent(zone)?;
    let bytes = add_size(bytes, 14, "shaped NPC zone")?;
    Ok((bytes, true))
}

/// The wire size of the zone-group records.
fn wire_groups(table: &ZoneTable, mut bytes: usize) -> Result<usize, PackError> {
    for group in table.groups() {
        packed_count(
            group.members.len(),
            table.zones().len(),
            "zone group member",
        )?;
        bytes = add_size(bytes, 21, "zone group fields")?;
        bytes = add_size(
            bytes,
            string_size(&group.id, "zone group id")?,
            "zone group",
        )?;
        bytes = add_size(
            bytes,
            string_size(&group.label, "zone group label")?,
            "zone group",
        )?;
        bytes = add_size(
            bytes,
            group
                .members
                .len()
                .checked_mul(2)
                .ok_or_else(|| PackError::BadLength("zone group size overflows".into()))?,
            "zone group",
        )?;
        if let Some(level) = group.rect.level {
            if !(0..=3).contains(&level) {
                return Err(PackError::BadLength(format!(
                    "zone group level {level} is invalid"
                )));
            }
        }
    }
    Ok(bytes)
}

/// The wire size of the carve and shape records.
fn wire_carves_shapes(table: &ZoneTable, mut bytes: usize) -> Result<usize, PackError> {
    for (zone, _) in table.carves() {
        if usize::from(*zone) >= table.zones().len() {
            return Err(PackError::BadLength(
                "carve zone index is out of range".into(),
            ));
        }
    }
    bytes = add_size(
        bytes,
        table
            .carves()
            .len()
            .checked_mul(18)
            .ok_or_else(|| PackError::BadLength("zone carve size overflows".into()))?,
        "zone carves",
    )?;
    bytes = add_size(
        bytes,
        table
            .shapes()
            .len()
            .checked_mul(11)
            .ok_or_else(|| PackError::BadLength("zone shape size overflows".into()))?,
        "zone shapes",
    )?;
    Ok(bytes)
}

/// The wire size of the threat-envelope records.
fn wire_threats(table: &ZoneTable, mut threat_bytes: usize) -> Result<usize, PackError> {
    let mut previous_threat_zone = None;
    for envelope in table.threat_envelopes() {
        if previous_threat_zone.is_some_and(|zone| zone >= envelope.zone) {
            return Err(PackError::BadLength(
                "threat envelope keys are duplicated or unsorted".into(),
            ));
        }
        previous_threat_zone = Some(envelope.zone);
        let (next, _) = threat_envelope_bytes(table, envelope, threat_bytes)?;
        threat_bytes = next;
    }
    Ok(threat_bytes)
}

/// The wire size of one threat-envelope record and its zone key.
fn threat_envelope_bytes(
    table: &ZoneTable,
    envelope: &ThreatEnvelope,
    bytes: usize,
) -> Result<(usize, u16), PackError> {
    check_threat_envelope(table, envelope)?;
    let word_bytes = envelope
        .words
        .len()
        .checked_mul(8)
        .ok_or_else(|| PackError::BadLength("threat envelope size overflows".into()))?;
    let bytes = add_size(bytes, 22, "threat envelope fields")?;
    let bytes = add_size(bytes, word_bytes, "threat envelope words")?;
    Ok((bytes, envelope.zone))
}

/// Validate one threat envelope against its zone and kind.
fn check_threat_envelope(table: &ZoneTable, envelope: &ThreatEnvelope) -> Result<(), PackError> {
    let zone = table
        .zones()
        .get(usize::from(envelope.zone))
        .ok_or_else(|| PackError::BadLength("threat envelope zone key is out of range".into()))?;
    let kind = table
        .kinds()
        .get(usize::from(zone.kind))
        .ok_or_else(|| PackError::BadLength("threat envelope kind is out of range".into()))?;
    if kind.npc_id < 0 {
        return Err(PackError::BadLength(
            "threat envelope belongs to a hazard".into(),
        ));
    }
    check_envelope_words(envelope)?;
    Ok(())
}

/// Validate the envelope bounds, word count and tail padding bits.
fn check_envelope_words(envelope: &ThreatEnvelope) -> Result<(), PackError> {
    let (expected_words, tail_bits) = threat_word_count(
        envelope.min_x,
        envelope.min_z,
        envelope.max_x,
        envelope.max_z,
    )
    .ok_or_else(|| PackError::BadLength("threat envelope bounds are invalid".into()))?;
    if envelope.words.len() != expected_words {
        return Err(PackError::BadLength(
            "threat envelope word count is invalid".into(),
        ));
    }
    if tail_bits != 0 {
        let valid_bits = (1u64 << tail_bits) - 1;
        if envelope
            .words
            .last()
            .is_some_and(|word| word & !valid_bits != 0)
        {
            return Err(PackError::BadLength(
                "threat envelope has nonzero tail padding bits".into(),
            ));
        }
    }
    packed_count(
        envelope.words.len(),
        u32::MAX as usize,
        "threat envelope word",
    )?;
    Ok(())
}

pub(super) fn write_table(out: &mut Vec<u8>, table: Option<&ZoneTable>) -> Result<(), PackError> {
    // `encode` preflights the complete table with `wire_size` before writing.
    let Some(table) = table else {
        for _ in 0..5 {
            out.extend_from_slice(&0u32.to_le_bytes());
        }
        return Ok(());
    };
    write_kinds(out, table)?;
    write_zones(out, table)?;
    write_groups(out, table)?;
    write_carves(out, table)?;
    write_shapes(out, table)?;
    Ok(())
}

/// The zone-kind records.
fn write_kinds(out: &mut Vec<u8>, table: &ZoneTable) -> Result<(), PackError> {
    out.extend_from_slice(&to_u32(table.kinds().len(), "zone kind count")?.to_le_bytes());
    for kind in table.kinds() {
        out.extend_from_slice(&kind.npc_id.to_le_bytes());
        out.extend_from_slice(&kind.vislevel.to_le_bytes());
        out.push(u8::from(kind.ap) | (u8::from(kind.vis_off) << 1));
        write_string(out, &kind.id)?;
        write_string(out, &kind.label)?;
    }
    Ok(())
}

/// The zone records.
fn write_zones(out: &mut Vec<u8>, table: &ZoneTable) -> Result<(), PackError> {
    out.extend_from_slice(&to_u32(table.zones().len(), "zone count")?.to_le_bytes());
    for zone in table.zones() {
        write_zone_row(out, table, zone)?;
    }
    Ok(())
}

/// One zone row: hazard bounds or the NPC spawn footprint.
fn write_zone_row(out: &mut Vec<u8>, table: &ZoneTable, zone: &Zone) -> Result<(), PackError> {
    let kind = table
        .kinds()
        .get(usize::from(zone.kind))
        .ok_or_else(|| PackError::BadLength("zone kind index is out of range".into()))?;
    if kind.npc_id < 0 {
        out.push(1);
        for value in [zone.min_x, zone.max_x, zone.min_z, zone.max_z] {
            out.extend_from_slice(&value.to_le_bytes());
        }
        out.push(zone.level);
        out.push(zone.class as u8);
        out.extend_from_slice(&zone.kind.to_le_bytes());
    } else {
        let east_extent = npc_east_extent(zone)?;
        out.push(0);
        out.extend_from_slice(&zone.spawn_x.to_le_bytes());
        out.extend_from_slice(&zone.spawn_z.to_le_bytes());
        // Shaped rows reinterpret r as the east extent; the shape row
        // carries its independent north extent.
        out.push(east_extent);
        out.push(zone.level);
        out.push(zone.class as u8);
        out.extend_from_slice(&zone.kind.to_le_bytes());
    }
    Ok(())
}

/// The zone-group records.
fn write_groups(out: &mut Vec<u8>, table: &ZoneTable) -> Result<(), PackError> {
    out.extend_from_slice(&to_u32(table.groups().len(), "zone group count")?.to_le_bytes());
    for group in table.groups() {
        write_group_row(out, group)?;
    }
    Ok(())
}

/// One zone-group row.
fn write_group_row(out: &mut Vec<u8>, group: &ZoneGroup) -> Result<(), PackError> {
    write_string(out, &group.id)?;
    write_string(out, &group.label)?;
    for value in [
        group.rect.min_x,
        group.rect.max_x,
        group.rect.min_z,
        group.rect.max_z,
    ] {
        out.extend_from_slice(&value.to_le_bytes());
    }
    let level = match group.rect.level {
        None => -1,
        Some(level @ 0..=3) => level as i8,
        Some(level) => {
            return Err(PackError::BadLength(format!(
                "zone group has invalid level {level}"
            )));
        }
    };
    out.push(level as u8);
    out.extend_from_slice(&to_u32(group.members.len(), "zone group member count")?.to_le_bytes());
    for member in group.members.iter() {
        out.extend_from_slice(&member.to_le_bytes());
    }
    Ok(())
}

/// The carve records.
fn write_carves(out: &mut Vec<u8>, table: &ZoneTable) -> Result<(), PackError> {
    out.extend_from_slice(&to_u32(table.carves().len(), "zone carve count")?.to_le_bytes());
    for (zone, rect) in table.carves() {
        out.extend_from_slice(&zone.to_le_bytes());
        for value in [rect.min_x, rect.max_x, rect.min_z, rect.max_z] {
            out.extend_from_slice(&value.to_le_bytes());
        }
    }
    Ok(())
}

/// The shape rows for every shaped zone.
fn write_shapes(out: &mut Vec<u8>, table: &ZoneTable) -> Result<(), PackError> {
    out.extend_from_slice(&to_u32(table.shapes().len(), "zone shape count")?.to_le_bytes());
    for (zone_index, zone) in table.zones().iter().enumerate() {
        if zone.shape == NO_SHAPE {
            continue;
        }
        out.extend_from_slice(
            &u16::try_from(zone_index)
                .map_err(|_| PackError::BadLength("zone index exceeds packed limit".into()))?
                .to_le_bytes(),
        );
        out.push(npc_north_extent(zone)?);
        let bits = table
            .shapes()
            .get(usize::from(zone.shape))
            .ok_or_else(|| PackError::BadLength("zone shape index is out of range".into()))?;
        out.extend_from_slice(&bits.to_le_bytes());
    }
    Ok(())
}

pub(super) fn write_threats(out: &mut Vec<u8>, table: Option<&ZoneTable>) -> Result<(), PackError> {
    let Some(table) = table else {
        out.extend_from_slice(&0u32.to_le_bytes());
        return Ok(());
    };
    out.extend_from_slice(
        &to_u32(table.threat_envelopes().len(), "zone threat envelope count")?.to_le_bytes(),
    );
    for envelope in table.threat_envelopes() {
        out.extend_from_slice(&envelope.zone.to_le_bytes());
        for value in [
            envelope.min_x,
            envelope.min_z,
            envelope.max_x,
            envelope.max_z,
        ] {
            out.extend_from_slice(&value.to_le_bytes());
        }
        out.extend_from_slice(
            &to_u32(envelope.words.len(), "threat envelope word count")?.to_le_bytes(),
        );
        for word in envelope.words.iter() {
            out.extend_from_slice(&word.to_le_bytes());
        }
    }

    Ok(())
}
fn packed_count(value: usize, max: usize, what: &str) -> Result<u32, PackError> {
    if value > max {
        return Err(PackError::BadLength(format!(
            "{what} count {value} exceeds {max}"
        )));
    }
    u32::try_from(value).map_err(|_| PackError::BadLength(format!("{what} count exceeds u32")))
}

fn add_size(total: usize, amount: usize, what: &str) -> Result<usize, PackError> {
    total
        .checked_add(amount)
        .ok_or_else(|| PackError::BadLength(format!("{what} size overflows usize")))
}

fn string_size(value: &str, what: &str) -> Result<usize, PackError> {
    u32::try_from(value.len())
        .map_err(|_| PackError::BadLength(format!("{what} length exceeds u32")))?;
    add_size(4, value.len(), what)
}

fn threat_word_count(min_x: i32, min_z: i32, max_x: i32, max_z: i32) -> Option<(usize, u32)> {
    if min_x > max_x || min_z > max_z {
        return None;
    }
    let width = u128::try_from(i64::from(max_x) - i64::from(min_x) + 1).ok()?;
    let height = u128::try_from(i64::from(max_z) - i64::from(min_z) + 1).ok()?;
    let cells = width.checked_mul(height)?;
    Some((
        usize::try_from(cells.div_ceil(64)).ok()?,
        u32::try_from(cells % 64).ok()?,
    ))
}

fn expected_cap(kind: &ZoneKind, class: ZoneClass) -> Result<u16, PackError> {
    match class {
        ZoneClass::Always => Ok(u16::MAX),
        ZoneClass::LevelRule => kind.vislevel.checked_mul(2).ok_or_else(|| {
            PackError::BadLength("zone kind combat level exceeds packed cap".into())
        }),
    }
}

fn npc_east_extent(zone: &Zone) -> Result<u8, PackError> {
    let left = zone
        .spawn_x
        .checked_sub(zone.min_x)
        .ok_or_else(|| PackError::BadLength("zone bounds overflow x".into()))?;
    let east = zone
        .max_x
        .checked_sub(zone.spawn_x)
        .ok_or_else(|| PackError::BadLength("zone bounds overflow x".into()))?;
    let south = zone
        .spawn_z
        .checked_sub(zone.min_z)
        .ok_or_else(|| PackError::BadLength("zone bounds overflow z".into()))?;
    let north = zone
        .max_z
        .checked_sub(zone.spawn_z)
        .ok_or_else(|| PackError::BadLength("zone bounds overflow z".into()))?;
    let extent = if zone.shape == NO_SHAPE {
        if left != east || left != south || left != north {
            return Err(PackError::BadLength(
                "unshaped NPC zone bounds are not square".into(),
            ));
        }
        left
    } else {
        if left != 1 || south != 1 || !(1..=6).contains(&east) || !(1..=6).contains(&north) {
            return Err(PackError::BadLength(
                "shaped NPC zone footprint exceeds 8x8 bounds".into(),
            ));
        }
        east
    };
    u8::try_from(extent).map_err(|_| PackError::BadLength("NPC zone extent exceeds u8".into()))
}

fn npc_north_extent(zone: &Zone) -> Result<u8, PackError> {
    if zone.shape == NO_SHAPE {
        return Err(PackError::BadLength(
            "north extent requested for unshaped NPC zone".into(),
        ));
    }
    let north = zone
        .max_z
        .checked_sub(zone.spawn_z)
        .ok_or_else(|| PackError::BadLength("zone bounds overflow z".into()))?;
    if !(1..=6).contains(&north) {
        return Err(PackError::BadLength(
            "shaped NPC zone north extent exceeds 6".into(),
        ));
    }
    u8::try_from(north)
        .map_err(|_| PackError::BadLength("shaped zone north extent exceeds u8".into()))
}

fn write_string(out: &mut Vec<u8>, value: &str) -> Result<(), PackError> {
    out.extend_from_slice(
        &u32::try_from(value.len())
            .map_err(|_| PackError::BadLength("zone string length exceeds u32".into()))?
            .to_le_bytes(),
    );
    out.extend_from_slice(value.as_bytes());
    Ok(())
}

fn to_u32(value: usize, what: &str) -> Result<u32, PackError> {
    packed_count(value, u32::MAX as usize, what)
}
