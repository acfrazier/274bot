//! The 8×8 bucket index built over the validated zone rows.

use api_read::snapshot::WorldTile;

use super::table::ZoneTableError;
use super::zone::Zone;
use super::BUCKET_SIDE;

#[derive(Default)]
pub(super) struct BucketIndex {
    pub(super) present: Vec<u64>,
    pub(super) buckets: Vec<(u32, u32)>,
    pub(super) entries: Vec<u16>,
}

pub(super) fn build_index(
    zones: &[Zone],
    origin: WorldTile,
    cols: u32,
    rows: u32,
) -> Result<BucketIndex, ZoneTableError> {
    let (bucket_cols, per_level, bucket_count) = index_bucket_dims(cols, rows)?;
    if zones.is_empty() {
        return Ok(BucketIndex::default());
    }
    let mut present = vec![0u64; bucket_count.div_ceil(64) as usize];
    let pairs = zone_bucket_pairs(zones, origin, cols, rows, bucket_cols, per_level)?;
    let (buckets, entries) = bucketize_pairs(pairs, &mut present);
    Ok(BucketIndex {
        present,
        buckets,
        entries,
    })
}

/// Bucket-grid dimensions and the per-level stride, with overflow checks.
fn index_bucket_dims(cols: u32, rows: u32) -> Result<(u32, u32, u32), ZoneTableError> {
    let bucket_cols = cols.div_ceil(BUCKET_SIDE as u32);
    let bucket_rows = rows.div_ceil(BUCKET_SIDE as u32);
    let per_level = bucket_cols
        .checked_mul(bucket_rows)
        .ok_or(ZoneTableError("zone bucket count overflows"))?;
    let bucket_count = per_level
        .checked_mul(4)
        .ok_or(ZoneTableError("zone bucket count overflows"))?;
    Ok((bucket_cols, per_level, bucket_count))
}

/// One `(bucket, zone)` reference per bucket cell a zone's clipped footprint
/// covers, in zone order.
fn zone_bucket_pairs(
    zones: &[Zone],
    origin: WorldTile,
    cols: u32,
    rows: u32,
    bucket_cols: u32,
    per_level: u32,
) -> Result<Vec<(u32, u16)>, ZoneTableError> {
    let mut pairs = Vec::new();
    for (index, zone) in zones.iter().enumerate() {
        let index = u16::try_from(index).map_err(|_| ZoneTableError("too many zones"))?;
        let Some((x0, x1, z0, z1)) = zone_bucket_range(zone, origin, cols, rows) else {
            continue;
        };
        let base = u32::from(zone.level) * per_level;
        for bz in z0..=z1 {
            for bx in x0..=x1 {
                let key = base + bz * bucket_cols + bx;
                pairs.push((key, index));
            }
        }
    }
    Ok(pairs)
}

/// Bucket coordinate range for one zone clipped to the grid; `None` when the
/// zone covers no routable cell.
///
/// Keep the full geometric identity, but index only routable cells.
/// Hunter reach can overhang the baked map's outer boundary.
fn zone_bucket_range(
    zone: &Zone,
    origin: WorldTile,
    cols: u32,
    rows: u32,
) -> Option<(u32, u32, u32, u32)> {
    let min_x = i64::from(zone.min_x).max(i64::from(origin.x));
    let min_z = i64::from(zone.min_z).max(i64::from(origin.z));
    let max_x = i64::from(zone.max_x).min(i64::from(origin.x) + i64::from(cols) - 1);
    let max_z = i64::from(zone.max_z).min(i64::from(origin.z) + i64::from(rows) - 1);
    if min_x > max_x || min_z > max_z {
        return None;
    }
    let x0 = ((min_x - i64::from(origin.x)) as u32) / BUCKET_SIDE as u32;
    let x1 = ((max_x - i64::from(origin.x)) as u32) / BUCKET_SIDE as u32;
    let z0 = ((min_z - i64::from(origin.z)) as u32) / BUCKET_SIDE as u32;
    let z1 = ((max_z - i64::from(origin.z)) as u32) / BUCKET_SIDE as u32;
    Some((x0, x1, z0, z1))
}

/// Sort the references and group them into contiguous bucket runs, marking
/// each occupied bucket in `present`.
fn bucketize_pairs(pairs: Vec<(u32, u16)>, present: &mut [u64]) -> (Vec<(u32, u32)>, Vec<u16>) {
    let mut pairs = pairs;
    pairs.sort_unstable();
    let mut buckets = Vec::new();
    let mut entries = Vec::with_capacity(pairs.len());
    let mut previous = None;
    for (bucket, zone) in pairs {
        if previous != Some(bucket) {
            buckets.push((bucket, entries.len() as u32));
            previous = Some(bucket);
            present[(bucket / 64) as usize] |= 1u64 << (bucket & 63);
        }
        entries.push(zone);
    }
    (buckets, entries)
}

/// The largest zone row any one bucket holds; 0 for an empty index.
pub(super) fn max_bucket_zones_bound(buckets: &[(u32, u32)], entries: &[u16]) -> usize {
    buckets
        .iter()
        .enumerate()
        .map(|(index, &(_, start))| bucket_zone_count(buckets, entries, index, start))
        .max()
        .unwrap_or(0)
}

/// Zone references held by one bucket, bounded by the next bucket's start.
fn bucket_zone_count(buckets: &[(u32, u32)], entries: &[u16], index: usize, start: u32) -> usize {
    let end = buckets
        .get(index + 1)
        .map_or(entries.len(), |&(_, next_start)| next_start as usize);
    end - start as usize
}
