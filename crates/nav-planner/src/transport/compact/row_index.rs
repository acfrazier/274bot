//! Flat tile index of row runs and the packed run codec.

use api_read::snapshot::WorldTile;

/// One row: the shared body and requirement set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(C)]
pub struct EdgeRow {
    pub body: u32,
    pub set: u32,
}

const _: () = assert!(std::mem::size_of::<EdgeRow>() == 8);

/// Consecutive row indexes of one tile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct RowRun {
    pub first: u32,
    pub len: u32,
}

const _: () = assert!(std::mem::size_of::<RowRun>() == 8);

const TILE_BLOOM_WORDS: usize = 4096;
const TILE_BLOOM_MASK: usize = (TILE_BLOOM_WORDS * 64) - 1;
const NEAR_CHUNK_WORDS: usize = 512;
const NEAR_CHUNK_MASK: usize = (NEAR_CHUNK_WORDS * 64) - 1;

#[inline]
fn tile_hash(x: i32, z: i32, level: i32) -> u64 {
    let mut h = ((x as u32 as u64) << 32) ^ ((z as u32 as u64) << 4) ^ (level as u32 as u64);
    h ^= h >> 30;
    h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^ (h >> 31)
}

#[inline]
fn bloom_bit_positions(tile: WorldTile) -> (usize, usize) {
    let h = tile_hash(tile.x, tile.z, tile.level);
    let b1 = (h as usize) & TILE_BLOOM_MASK;
    let b2 = ((h >> 32) as usize) & TILE_BLOOM_MASK;
    (b1, b2)
}

#[inline]
fn near_chunk_bit(x: i32, z: i32, level: i32) -> usize {
    (tile_hash(x >> 3, z >> 3, level) as usize) & NEAR_CHUNK_MASK
}

fn build_tile_filters(tiles: &[WorldTile]) -> (Box<[u64]>, Box<[u64]>) {
    if tiles.is_empty() {
        return (Box::default(), Box::default());
    }
    let mut present = vec![0u64; TILE_BLOOM_WORDS];
    let mut near_chunks = vec![0u64; NEAR_CHUNK_WORDS];
    for &tile in tiles {
        let (b1, b2) = bloom_bit_positions(tile);
        present[b1 >> 6] |= 1u64 << (b1 & 63);
        present[b2 >> 6] |= 1u64 << (b2 & 63);
        for dx in -1..=1 {
            for dz in -1..=1 {
                let cb = near_chunk_bit(tile.x + dx, tile.z + dz, tile.level);
                near_chunks[cb >> 6] |= 1u64 << (cb & 63);
            }
        }
    }
    (present.into_boxed_slice(), near_chunks.into_boxed_slice())
}

/// Flat tile index: sorted tiles, `len + 1` offsets, row runs, and compact
/// L1-resident presence filters so empty walk tiles skip binary search.
#[derive(Debug, Default)]
pub struct TakeoffIndex {
    tiles: Box<[WorldTile]>,
    offsets: Box<[u32]>,
    runs: Box<[RowRun]>,
    present: Box<[u64]>,
    near_chunks: Box<[u64]>,
}

impl TakeoffIndex {
    pub(crate) fn from_entries(entries: Vec<(WorldTile, u32)>) -> Self {
        Self::build(entries)
    }

    pub fn tiles(&self) -> impl Iterator<Item = WorldTile> + '_ {
        self.tiles.iter().copied()
    }

    pub fn is_empty(&self) -> bool {
        self.runs.is_empty()
    }

    pub fn indexed_row_count(&self) -> usize {
        self.runs.iter().map(|run| run.len as usize).sum()
    }

    pub(crate) fn build(mut entries: Vec<(WorldTile, u32)>) -> Self {
        entries.sort_by_key(|(tile, index)| (tile.x, tile.z, tile.level, *index));
        let mut tiles = Vec::new();
        let mut offsets = Vec::new();
        let mut runs: Vec<RowRun> = Vec::new();
        let mut at = 0;
        while at < entries.len() {
            let tile = entries[at].0;
            tiles.push(tile);
            offsets.push(runs.len() as u32);
            let mut end = at + 1;
            while end < entries.len() && entries[end].0 == tile {
                end += 1;
            }
            let mut run_start = entries[at].1;
            let mut run_len = 1;
            for &(_, index) in &entries[at + 1..end] {
                if index == run_start + run_len {
                    run_len += 1;
                } else {
                    runs.push(RowRun {
                        first: run_start,
                        len: run_len,
                    });
                    run_start = index;
                    run_len = 1;
                }
            }
            runs.push(RowRun {
                first: run_start,
                len: run_len,
            });
            at = end;
        }
        offsets.push(runs.len() as u32);
        let (present, near_chunks) = build_tile_filters(&tiles);
        Self {
            tiles: tiles.into_boxed_slice(),
            offsets: offsets.into_boxed_slice(),
            runs: runs.into_boxed_slice(),
            present,
            near_chunks,
        }
    }

    /// Cheap L1-resident check: returns `false` only when no indexed tile lies
    /// within Chebyshev radius 1 of `tile`.
    #[inline]
    pub(crate) fn may_have_near(&self, tile: WorldTile) -> bool {
        if self.near_chunks.is_empty() {
            return false;
        }
        let cb = near_chunk_bit(tile.x, tile.z, tile.level);
        (self.near_chunks[cb >> 6] & (1u64 << (cb & 63))) != 0
    }

    #[inline]
    pub(crate) fn runs_at(&self, tile: WorldTile) -> &[RowRun] {
        if self.present.is_empty() {
            return &[];
        }
        let (b1, b2) = bloom_bit_positions(tile);
        if (self.present[b1 >> 6] & (1u64 << (b1 & 63))) == 0
            || (self.present[b2 >> 6] & (1u64 << (b2 & 63))) == 0
        {
            return &[];
        }
        let key = (tile.x, tile.z, tile.level);
        let Ok(index) = self
            .tiles
            .binary_search_by(|probe| (probe.x, probe.z, probe.level).cmp(&key))
        else {
            return &[];
        };
        let start = self.offsets[index] as usize;
        let end = self.offsets[index + 1] as usize;
        &self.runs[start..end]
    }

    /// Every row index of `tile`, in ascending order.
    #[inline]
    pub fn rows_at(&self, tile: WorldTile) -> impl Iterator<Item = u32> + '_ {
        self.runs_at(tile)
            .iter()
            .flat_map(|run| run.first..run.first + run.len)
    }
}

pub(crate) const RUN_START_BITS: u32 = 16;
pub(crate) const RUN_START_MASK: u32 = (1 << RUN_START_BITS) - 1;
pub(crate) const MAX_RUN_START: usize = RUN_START_MASK as usize;
pub(crate) const MAX_RUN_LEN: usize = u16::MAX as usize;

#[inline]
pub(crate) fn pack_run(start: usize, len: usize) -> u32 {
    assert!(
        start <= MAX_RUN_START && len <= MAX_RUN_LEN,
        "requirement run exceeds packed bounds"
    );
    ((start as u32) << 16) | len as u32
}

#[inline]
pub(crate) fn unpack_run(packed: u32) -> (usize, usize) {
    ((packed >> 16) as usize, (packed & 0xffff) as usize)
}
