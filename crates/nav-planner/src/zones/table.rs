//! The validated zone table, its 8×8 bucket index, and diagnostic formatting.

use std::collections::HashSet;
use std::fmt;
use std::mem::{align_of, size_of};
use std::slice;
use std::sync::Arc;

use api::snapshot::WorldTile;

use crate::router::AvoidRect;
use crate::transport::WildernessRules;

use super::diagnostics::{blocking_detail_bytes_bound, blocking_detail_lengths};
use super::index::{build_index, max_bucket_zones_bound, BucketIndex};
use super::validation::{rect_meets_wilderness, validate_table_parts, validate_threat_envelopes};
use super::zone::{Zone, ZoneGroup, ZoneKey, ZoneKind};
use super::{BLOCKED_DETAIL_PREFIX, BUCKET_SIDE, MAX_GRID_SIDE, NO_GROUP, NO_SHAPE};

/// A row-major hostile-tile mask for one mobile NPC zone.
///
/// The plane is inherited from the referenced zone. Bits use x-fast order
/// over the inclusive bounds, with no set padding bits in the final word.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreatEnvelope {
    pub zone: u16,
    pub min_x: i32,
    pub min_z: i32,
    pub max_x: i32,
    pub max_z: i32,
    pub words: Box<[u64]>,
}

/// Exact shared index capacities and occupancy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZoneIndexMetrics {
    pub total_buckets: usize,
    pub occupied_buckets: usize,
    pub entries: usize,
    pub presence_bytes: usize,
    pub bucket_bytes: usize,
    pub entry_bytes: usize,
}

/// The row lists a [`ZoneTable`] is built from: zones, their kinds and groups,
/// the rectangle carves, and the packed shape masks.
pub struct ZoneTableParts {
    pub zones: Vec<Zone>,
    pub kinds: Vec<ZoneKind>,
    pub groups: Vec<ZoneGroup>,
    pub carves: Vec<(u16, AvoidRect)>,
    pub shapes: Vec<u64>,
}

/// The grid a [`ZoneTable`] covers: its origin tile and its size in tiles.
pub struct ZoneGrid {
    pub origin: WorldTile,
    pub cols: u32,
    pub rows: u32,
}

/// A validated, immutable zone table and its shared spatial index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZoneTable {
    pub(crate) zones: Box<[Zone]>,
    pub(crate) kinds: Box<[ZoneKind]>,
    pub(crate) groups: Box<[ZoneGroup]>,
    pub(crate) carves: Box<[(u16, AvoidRect)]>,
    pub(crate) shapes: Box<[u64]>,
    threat_envelopes: Box<[ThreatEnvelope]>,
    present: Box<[u64]>,
    buckets: Box<[(u32, u32)]>,
    entries: Box<[u16]>,
    origin: WorldTile,
    cols: u32,
    rows: u32,
    blocking_detail_bytes_bound: usize,
    max_bucket_zones: usize,
}

/// Malformed or internally inconsistent zone-table input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZoneTableError(pub(crate) &'static str);

impl fmt::Display for ZoneTableError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for ZoneTableError {}

/// Iterator over the zones geometrically containing one tile.
pub struct ZoneAt<'a> {
    table: &'a ZoneTable,
    tile: WorldTile,
    candidates: slice::Iter<'a, u16>,
}

impl Iterator for ZoneAt<'_> {
    type Item = u16;

    fn next(&mut self) -> Option<Self::Item> {
        self.candidates
            .by_ref()
            .copied()
            .find(|index| self.table.zone_contains(*index, self.tile))
    }
}

impl ZoneTable {
    /// Validate the content-derived rows and build the 8×8 bucket index.
    /// `wild` on every row is recomputed from the supplied packed Wilderness
    /// rectangles and the row's bounding geometry. Shape indices are
    /// canonicalized to zone order so the v12 wire has a stable row order.
    pub fn from_parts(
        ZoneTableParts {
            mut zones,
            kinds,
            groups,
            mut carves,
            mut shapes,
        }: ZoneTableParts,
        ZoneGrid { origin, cols, rows }: ZoneGrid,
        wilderness: &WildernessRules,
    ) -> Result<Self, ZoneTableError> {
        if origin.level != 0
            || cols == 0
            || rows == 0
            || cols > MAX_GRID_SIDE
            || rows > MAX_GRID_SIDE
            || i64::from(origin.x) + i64::from(cols) > i64::from(i32::MAX) + 1
            || i64::from(origin.z) + i64::from(rows) > i64::from(i32::MAX) + 1
        {
            return Err(ZoneTableError("invalid zone index bounds"));
        }
        validate_table_parts(&zones, &kinds, &groups, &carves, &shapes)?;
        canonicalize_shape_order(&mut zones, &mut shapes)?;
        for zone in &mut zones {
            zone.wild = rect_meets_wilderness(zone, &wilderness.zones);
        }
        carves.sort_unstable_by_key(|(zone, rect)| {
            (*zone, rect.min_z, rect.min_x, rect.max_z, rect.max_x)
        });
        let BucketIndex {
            present,
            buckets,
            entries,
        } = build_index(&zones, origin, cols, rows)?;
        // Every tile query examines only one bucket. Later predicates only
        // remove candidates, so this also bounds each goal's zone-ID row.
        let max_bucket_zones = max_bucket_zones_bound(&buckets, &entries);
        let blocking_detail_bytes_bound = blocking_detail_bytes_bound(&zones, &kinds, &groups);
        Ok(Self {
            zones: zones.into_boxed_slice(),
            kinds: kinds.into_boxed_slice(),
            groups: groups.into_boxed_slice(),
            carves: carves.into_boxed_slice(),
            shapes: shapes.into_boxed_slice(),
            threat_envelopes: Box::new([]),
            present: present.into_boxed_slice(),
            buckets: buckets.into_boxed_slice(),
            entries: entries.into_boxed_slice(),
            origin,
            cols,
            rows,
            blocking_detail_bytes_bound,
            max_bucket_zones,
        })
    }

    /// Attach validated, zone-indexed mobile NPC threat masks.
    ///
    /// Envelopes are sorted by zone index for allocation-free lookup.
    pub fn with_threat_envelopes(
        mut self,
        mut envelopes: Vec<ThreatEnvelope>,
    ) -> Result<Self, ZoneTableError> {
        validate_threat_envelopes(&mut envelopes, &self.zones, &self.kinds)?;
        self.threat_envelopes = envelopes.into_boxed_slice();
        Ok(self)
    }

    /// Zone rows in deterministic pack order.
    pub fn zones(&self) -> &[Zone] {
        &self.zones
    }

    /// Content-derived upper bound on zone IDs returned for any one tile.
    pub(crate) const fn max_zones_per_tile(&self) -> usize {
        self.max_bucket_zones
    }

    /// Packed kind descriptions.
    pub fn kinds(&self) -> &[ZoneKind] {
        &self.kinds
    }

    /// Curated group descriptions.
    pub fn groups(&self) -> &[ZoneGroup] {
        &self.groups
    }

    /// Subtracted rectangles, retained for pack round-trips.
    pub fn carves(&self) -> &[(u16, AvoidRect)] {
        &self.carves
    }

    /// Row-major cell masks, one u64 per shaped zone.
    pub fn shapes(&self) -> &[u64] {
        &self.shapes
    }

    /// Mobile NPC threat masks in deterministic zone-index order.
    pub fn threat_envelopes(&self) -> &[ThreatEnvelope] {
        &self.threat_envelopes
    }

    /// Grid origin and dimensions used by the bucket index.
    pub fn bounds(&self) -> (WorldTile, u32, u32) {
        (self.origin, self.cols, self.rows)
    }

    /// Every shaped/carve-adjusted zone whose identity geometrically contains
    /// `tile`, regardless of combat activation or exemptions.
    pub fn at(&self, tile: WorldTile) -> ZoneAt<'_> {
        let candidates = self.bucket_entries(tile);
        ZoneAt {
            table: self,
            tile,
            candidates: candidates.iter(),
        }
    }

    /// Membership in a dedicated packed threat envelope. `None` means the
    /// row has no such envelope; callers must choose a conservative fallback.
    pub fn threat_contains(&self, index: u16, tile: WorldTile) -> Option<bool> {
        let zone = self.zones.get(usize::from(index))?;
        let position = self
            .threat_envelopes
            .binary_search_by_key(&index, |envelope| envelope.zone)
            .ok()?;
        let envelope = &self.threat_envelopes[position];
        if i32::from(zone.level) != tile.level
            || tile.x < envelope.min_x
            || tile.x > envelope.max_x
            || tile.z < envelope.min_z
            || tile.z > envelope.max_z
        {
            return Some(false);
        }
        let width = (i64::from(envelope.max_x) - i64::from(envelope.min_x) + 1) as u64;
        let dx = (i64::from(tile.x) - i64::from(envelope.min_x)) as u64;
        let dz = (i64::from(tile.z) - i64::from(envelope.min_z)) as u64;
        let Some(bit) = dz
            .checked_mul(width)
            .and_then(|row| row.checked_add(dx))
            .and_then(|bit| usize::try_from(bit).ok())
        else {
            return Some(false);
        };
        Some(
            envelope
                .words
                .get(bit / 64)
                .is_some_and(|word| word & (1u64 << (bit % 64)) != 0),
        )
    }

    /// Resolve a group id, hazard id, or exact NPC spawn identity.
    pub fn resolve(&self, id: &str) -> Option<ZoneKey> {
        if let Some(index) = self.groups.iter().position(|group| group.id.as_ref() == id) {
            return u16::try_from(index).ok().map(ZoneKey::Group);
        }
        let spawn = parse_spawn_identity(id);
        self.zones
            .iter()
            .enumerate()
            .find_map(|(index, zone)| resolve_zone_match(&self.kinds, zone, index, id, spawn))
    }

    /// Canonical opt-out identity for a zone or group key.
    pub fn name(&self, key: ZoneKey) -> String {
        match key {
            ZoneKey::Group(index) => self
                .groups
                .get(usize::from(index))
                .map_or_else(String::new, |group| group.id.to_string()),
            ZoneKey::Zone(index) => {
                self.zones
                    .get(usize::from(index))
                    .map_or_else(String::new, |zone| {
                        let Some(kind) = self.kinds.get(usize::from(zone.kind)) else {
                            return String::new();
                        };
                        if kind.npc_id < 0 {
                            kind.id.to_string()
                        } else {
                            format!(
                                "{}@{},{},{}",
                                kind.id, zone.spawn_x, zone.spawn_z, zone.level
                            )
                        }
                    })
            }
        }
    }

    /// Human-readable zone or group label for refusal diagnostics.
    pub fn label(&self, key: ZoneKey) -> String {
        match key {
            ZoneKey::Group(index) => self
                .groups
                .get(usize::from(index))
                .map_or_else(String::new, |group| group.label.to_string()),
            ZoneKey::Zone(index) => {
                self.zones
                    .get(usize::from(index))
                    .map_or_else(String::new, |zone| {
                        let Some(kind) = self.kinds.get(usize::from(zone.kind)) else {
                            return String::new();
                        };
                        if kind.npc_id < 0 {
                            kind.label.to_string()
                        } else {
                            format!(
                                "{} at {},{} level {}",
                                kind.label, zone.spawn_x, zone.spawn_z, zone.level
                            )
                        }
                    })
            }
        }
    }
    /// The cached upper bound for any blocked-zone diagnostic from this table.
    ///
    /// The bound includes the fixed prefix and every ungrouped zone and group.
    /// It requires no scan or allocation.
    pub fn blocking_detail_bytes_bound(&self) -> usize {
        self.blocking_detail_bytes_bound
    }

    /// Exact byte length of one formatted key detail, without allocating.
    pub fn blocking_detail_item_bytes(&self, key: ZoneKey) -> usize {
        let lengths = blocking_detail_lengths(self, key);
        lengths.map_or(3, |(label, name)| {
            label.saturating_add(name).saturating_add(3)
        })
    }

    /// Append one formatted key detail without temporary strings.
    pub fn write_blocking_detail_item(&self, key: ZoneKey, output: &mut String) -> fmt::Result {
        use fmt::Write as _;

        self.write_label(key, output)?;
        output.write_str(" [")?;
        self.write_name(key, output)?;
        output.write_char(']')
    }

    /// Append the exact existing blocked-zone diagnostic prefix.
    pub fn write_blocking_detail_prefix(&self, output: &mut String) -> fmt::Result {
        use fmt::Write as _;

        output.write_str(BLOCKED_DETAIL_PREFIX)
    }

    fn write_label(&self, key: ZoneKey, output: &mut String) -> fmt::Result {
        use fmt::Write as _;

        match key {
            ZoneKey::Group(index) => {
                if let Some(group) = self.groups.get(usize::from(index)) {
                    output.write_str(&group.label)?;
                }
            }
            ZoneKey::Zone(index) => {
                if let Some(zone) = self.zones.get(usize::from(index)) {
                    if let Some(kind) = self.kinds.get(usize::from(zone.kind)) {
                        if kind.npc_id < 0 {
                            output.write_str(&kind.label)?;
                        } else {
                            write!(
                                output,
                                "{} at {},{} level {}",
                                kind.label, zone.spawn_x, zone.spawn_z, zone.level
                            )?;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn write_name(&self, key: ZoneKey, output: &mut String) -> fmt::Result {
        use fmt::Write as _;

        match key {
            ZoneKey::Group(index) => {
                if let Some(group) = self.groups.get(usize::from(index)) {
                    output.write_str(&group.id)?;
                }
            }
            ZoneKey::Zone(index) => {
                if let Some(zone) = self.zones.get(usize::from(index)) {
                    if let Some(kind) = self.kinds.get(usize::from(zone.kind)) {
                        if kind.npc_id < 0 {
                            output.write_str(&kind.id)?;
                        } else {
                            write!(
                                output,
                                "{}@{},{},{}",
                                kind.id, zone.spawn_x, zone.spawn_z, zone.level
                            )?;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// The key that represents a zone in diagnostics. A grouped member maps
    /// to its group key; otherwise the key is the zone index.
    pub fn key(&self, index: u16) -> ZoneKey {
        self.zones
            .get(usize::from(index))
            .filter(|zone| zone.group != NO_GROUP)
            .map_or(ZoneKey::Zone(index), |zone| ZoneKey::Group(zone.group))
    }

    /// Exact payload bytes owned by this table: all resident fixed-size rows,
    /// boxed index/slice capacities, group-member indices, and Arc string
    /// allocations (reference-count headers and contents). Allocator
    /// bookkeeping and the stack-owned `ZoneTable` value itself are excluded.
    pub fn resident_heap_payload_bytes(&self) -> usize {
        resident_fixed_rows_bytes(self) + resident_string_bytes(self)
    }

    /// Exact shared index capacities and occupancy. `entries` counts
    /// `(bucket, zone)` references, not unique map tiles.
    pub fn index_metrics(&self) -> ZoneIndexMetrics {
        let bucket_cols = self.cols.div_ceil(BUCKET_SIDE as u32) as usize;
        let bucket_rows = self.rows.div_ceil(BUCKET_SIDE as u32) as usize;
        ZoneIndexMetrics {
            total_buckets: bucket_cols * bucket_rows * 4,
            occupied_buckets: self.buckets.len(),
            entries: self.entries.len(),
            presence_bytes: self.present.len() * size_of::<u64>(),
            bucket_bytes: self.buckets.len() * size_of::<(u32, u32)>(),
            entry_bytes: self.entries.len() * size_of::<u16>(),
        }
    }

    fn bucket_entries(&self, tile: WorldTile) -> &[u16] {
        let Some(key) = self.bucket_key(tile) else {
            return &[];
        };
        let word = usize::try_from(key / 64).expect("bucket word index fits usize");
        if self
            .present
            .get(word)
            .is_none_or(|bits| bits & (1 << (key & 63)) == 0)
        {
            return &[];
        }
        let Ok(position) = self
            .buckets
            .binary_search_by_key(&key, |(bucket, _)| *bucket)
        else {
            return &[];
        };
        let start = self.buckets[position].1 as usize;
        let end = self
            .buckets
            .get(position + 1)
            .map_or(self.entries.len(), |(_, start)| *start as usize);
        &self.entries[start..end]
    }

    fn bucket_key(&self, tile: WorldTile) -> Option<u32> {
        if !(0..4).contains(&tile.level) {
            return None;
        }
        let x = tile.x.checked_sub(self.origin.x)?;
        let z = tile.z.checked_sub(self.origin.z)?;
        if x < 0 || z < 0 || x as u32 >= self.cols || z as u32 >= self.rows {
            return None;
        }
        let bucket_cols = self.cols.div_ceil(BUCKET_SIDE as u32);
        let bucket_rows = self.rows.div_ceil(BUCKET_SIDE as u32);
        let per_level = bucket_cols.checked_mul(bucket_rows)?;
        let bx = x as u32 / BUCKET_SIDE as u32;
        let bz = z as u32 / BUCKET_SIDE as u32;
        (tile.level as u32)
            .checked_mul(per_level)?
            .checked_add(bz.checked_mul(bucket_cols)?)?
            .checked_add(bx)
    }

    pub(crate) fn zone_contains(&self, index: u16, tile: WorldTile) -> bool {
        let zone = &self.zones[usize::from(index)];
        if i32::from(zone.level) != tile.level
            || tile.x < zone.min_x
            || tile.x > zone.max_x
            || tile.z < zone.min_z
            || tile.z > zone.max_z
        {
            return false;
        }
        if zone.shape != NO_SHAPE {
            let width = (i64::from(zone.max_x) - i64::from(zone.min_x) + 1) as u32;
            let dx = (tile.x - zone.min_x) as u32;
            let dz = (tile.z - zone.min_z) as u32;
            let bit = dz * width + dx;
            if self.shapes[usize::from(zone.shape)] & (1u64 << bit) == 0 {
                return false;
            }
        }
        !self.carved(index, tile)
    }

    fn carved(&self, index: u16, tile: WorldTile) -> bool {
        let start = self.carves.partition_point(|(zone, _)| *zone < index);
        self.carves[start..]
            .iter()
            .take_while(|(zone, _)| *zone == index)
            .any(|(_, rect)| rect.contains(tile))
    }
}

/// Canonicalize shaped-zone indices into zone order so the v12 wire has a
/// stable row order; reorders `shapes` in place when the rows are not yet
/// canonical.
fn canonicalize_shape_order(
    zones: &mut [Zone],
    shapes: &mut Vec<u64>,
) -> Result<(), ZoneTableError> {
    let mut expected = 0usize;
    let canonical_shape_order = zones
        .iter()
        .filter(|zone| zone.shape != NO_SHAPE)
        .all(|zone| {
            let canonical = usize::from(zone.shape) == expected;
            expected += 1;
            canonical
        })
        && expected == shapes.len();
    if canonical_shape_order {
        return Ok(());
    }
    let mut ordered = Vec::with_capacity(shapes.len());
    for zone in zones.iter_mut() {
        if zone.shape == NO_SHAPE {
            continue;
        }
        let Some(bits) = shapes.get(usize::from(zone.shape)).copied() else {
            return Err(ZoneTableError("zone shape index is out of range"));
        };
        let shape_index = u16::try_from(ordered.len())
            .map_err(|_| ZoneTableError("zone shape count exceeds packed limit"))?;
        zone.shape = shape_index;
        ordered.push(bits);
    }
    if ordered.len() != shapes.len() {
        return Err(ZoneTableError("unreferenced zone shape"));
    }
    *shapes = ordered;
    Ok(())
}

/// Parse an `id@x,z,level` spawn identity into its kind and coordinates.
fn parse_spawn_identity(id: &str) -> Option<(&str, i32, i32, i32)> {
    id.rsplit_once('@').and_then(|(kind, coordinates)| {
        let mut parts = coordinates.split(',');
        let x = parse_spawn_coordinate(parts.next()?)?;
        let z = parse_spawn_coordinate(parts.next()?)?;
        let level = parse_spawn_coordinate(parts.next()?)?;
        parts.next().is_none().then_some((kind, x, z, level))
    })
}

/// Parse one canonical signed decimal spawn coordinate.
fn parse_spawn_coordinate(value: &str) -> Option<i32> {
    let digits = value.strip_prefix('-').unwrap_or(value);
    if digits.is_empty()
        || (digits.starts_with('0') && (digits.len() != 1 || value.starts_with('-')))
        || !digits.bytes().all(|digit| digit.is_ascii_digit())
    {
        return None;
    }
    value.parse::<i32>().ok()
}

/// Whether one zone row matches the resolved hazard id or spawn identity.
fn resolve_zone_match(
    kinds: &[ZoneKind],
    zone: &Zone,
    index: usize,
    id: &str,
    spawn: Option<(&str, i32, i32, i32)>,
) -> Option<ZoneKey> {
    let kind = kinds.get(usize::from(zone.kind))?;
    let matches = if kind.npc_id < 0 {
        kind.id.as_ref() == id
    } else {
        spawn.is_some_and(|(id, x, z, level)| {
            kind.id.as_ref() == id
                && zone.spawn_x == x
                && zone.spawn_z == z
                && i32::from(zone.level) == level
        })
    };
    matches
        .then(|| u16::try_from(index).ok())
        .flatten()
        .map(|index| {
            if zone.group == NO_GROUP {
                ZoneKey::Zone(index)
            } else {
                ZoneKey::Group(zone.group)
            }
        })
}

/// Resident bytes of every fixed-size row and boxed index in the table.
fn resident_fixed_rows_bytes(table: &ZoneTable) -> usize {
    table.zones.len() * size_of::<Zone>()
        + table.kinds.len() * size_of::<ZoneKind>()
        + table.groups.len() * size_of::<ZoneGroup>()
        + table.carves.len() * size_of::<(u16, AvoidRect)>()
        + table.shapes.len() * size_of::<u64>()
        + table.threat_envelopes.len() * size_of::<ThreatEnvelope>()
        + table
            .threat_envelopes
            .iter()
            .map(|envelope| envelope.words.len() * size_of::<u64>())
            .sum::<usize>()
        + table.present.len() * size_of::<u64>()
        + table.buckets.len() * size_of::<(u32, u32)>()
        + table.entries.len() * size_of::<u16>()
        + table
            .groups
            .iter()
            .map(|group| group.members.len() * size_of::<u16>())
            .sum::<usize>()
}

/// Rounded-up bytes of every distinct Arc string allocation in the table.
fn resident_string_bytes(table: &ZoneTable) -> usize {
    let mut strings = HashSet::new();
    let mut string_bytes = 0usize;
    for text in table
        .kinds
        .iter()
        .flat_map(|kind| [&kind.id, &kind.label])
        .chain(
            table
                .groups
                .iter()
                .flat_map(|group| [&group.id, &group.label]),
        )
    {
        let allocation = Arc::as_ptr(text) as *const () as usize;
        if strings.insert(allocation) {
            let bytes = 2 * size_of::<usize>() + text.len();
            string_bytes += bytes.div_ceil(align_of::<usize>()) * align_of::<usize>();
        }
    }
    string_bytes
}
