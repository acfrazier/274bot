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

/// Flat tile index: sorted tiles, `len + 1` offsets, and row runs.
#[derive(Debug, Default)]
pub struct TakeoffIndex {
    tiles: Box<[WorldTile]>,
    offsets: Box<[u32]>,
    runs: Box<[RowRun]>,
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
        Self {
            tiles: tiles.into_boxed_slice(),
            offsets: offsets.into_boxed_slice(),
            runs: runs.into_boxed_slice(),
        }
    }

    pub(crate) fn runs_at(&self, tile: WorldTile) -> &[RowRun] {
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
