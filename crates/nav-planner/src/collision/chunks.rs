//! Sparse 64×64-chunked storage for the packed walk surface. One slot-table
//! read per cell yields both the face-byte chunk and the `SQ_BLOCKED` chunk
//! of its 64×64 square. Face chunks with no flag share the all-zero chunk;
//! blocked chunks of the open void share [`EMPTY_SLOT`] and fully blocked
//! ground or sea shares [`FULL_SLOT`]. Only mapped squares own storage, and
//! a blocked-only square owns 512 bytes, not a 4 KiB face chunk. The
//! builders stream the dense level-major `WALK`/`BLKD` wire layout one
//! 64-row band at a time.

use api::query::{
    low_mask, read_bit_chunks, BitChunk, BitWriter, ChunkGrid, CHUNK_EDGE, CHUNK_MASK, CHUNK_SHIFT,
    EMPTY_SLOT, FULL_SLOT,
};

use super::LEVELS;

/// Cells in one 64×64 chunk.
pub(crate) const CHUNK_CELLS: usize = CHUNK_EDGE * CHUNK_EDGE;

/// The chunked walk surface of a `width × height × LEVELS` grid. Face byte
/// of chunk-local `(x, z)` is `faces[slot][z << 6 | x]`; its blocked bit is
/// bit `x` of `blocked[slot][z]`.
pub(crate) struct ChunkedWalk {
    pub(crate) grid: ChunkGrid,
    slots: Vec<ChunkSlots>,
    faces: Vec<[u8; CHUNK_CELLS]>,
    blocked: Vec<[u64; CHUNK_EDGE]>,
}

#[derive(Clone, Copy)]
struct ChunkSlots {
    face: u32,
    blocked: u32,
}

impl ChunkedWalk {
    /// An all-clear surface; [`Self::read_walk`] and [`Self::read_blocked`]
    /// stamp it in either order.
    pub(crate) fn new(width: usize, height: usize) -> Self {
        let grid = ChunkGrid::new(width, height, LEVELS);
        let empty = ChunkSlots {
            face: EMPTY_SLOT,
            blocked: EMPTY_SLOT,
        };
        Self {
            grid,
            slots: vec![empty; grid.chunk_count()],
            faces: vec![[0; CHUNK_CELLS]],
            blocked: vec![[0; CHUNK_EDGE], [u64::MAX; CHUNK_EDGE]],
        }
    }

    /// The face byte and blocked bit at in-grid local `(lx, lz)` on the
    /// plane whose first chunk ordinal is `base`.
    #[inline]
    pub(crate) fn cell(&self, base: usize, lx: usize, lz: usize) -> (u8, bool) {
        let slots = self.slots[self.grid.chunk_of(base, lx, lz)];
        let (cx, cz) = (lx & CHUNK_MASK, lz & CHUNK_MASK);
        (
            self.faces[slots.face as usize][(cz << CHUNK_SHIFT) | cx],
            (self.blocked[slots.blocked as usize][cz] >> cx) & 1 != 0,
        )
    }

    /// Whether any chunk of `plane` holds a face byte or a blocked bit.
    pub(crate) fn plane_has_content(&self, plane: usize) -> bool {
        let base = self.grid.plane_base(plane);
        self.slots[base..base + self.grid.chunks_z * self.grid.chunks_x]
            .iter()
            .any(|slots| slots.face != EMPTY_SLOT || slots.blocked != EMPTY_SLOT)
    }

    /// Stamp the dense level-major face bytes. `read` fills each
    /// destination slice with the next bytes of the stream, one in-grid row
    /// segment of one chunk at a time, in stream order.
    pub(crate) fn read_walk<E>(
        &mut self,
        mut read: impl FnMut(&mut [u8]) -> Result<(), E>,
    ) -> Result<(), E> {
        let grid = self.grid;
        let mut band = vec![[0u8; CHUNK_CELLS]; grid.chunks_x];
        for band_row in 0..grid.levels * grid.chunks_z {
            let rows = grid.rows(band_row % grid.chunks_z);
            fill_walk_band(&mut band, grid, rows, &mut read)?;
            for (cx, cells) in band.iter().enumerate() {
                if cells.iter().fold(0, |any, &b| any | b) != 0 {
                    self.slots[band_row * grid.chunks_x + cx].face = self.faces.len() as u32;
                    self.faces.push(*cells);
                }
            }
        }
        Ok(())
    }

    /// Stamp the dense level-major `SQ_BLOCKED` bitset pulled word by word
    /// from `next_word`.
    pub(crate) fn read_blocked<E>(
        &mut self,
        next_word: impl FnMut() -> Result<u64, E>,
    ) -> Result<(), E> {
        read_bit_chunks(self.grid, next_word, |ordinal, chunk| {
            self.slots[ordinal].blocked = match chunk {
                BitChunk::Empty => EMPTY_SLOT,
                BitChunk::Full => FULL_SLOT,
                BitChunk::Mixed(bits) => {
                    self.blocked.push(*bits);
                    (self.blocked.len() - 1) as u32
                }
            }
        })
    }

    /// Release spare chunk capacity once both sections are stamped.
    pub(crate) fn shrink_to_fit(&mut self) {
        self.faces.shrink_to_fit();
        self.blocked.shrink_to_fit();
    }

    /// Chunks owning storage: face chunks plus mixed blocked chunks.
    pub(crate) fn owned_chunks(&self) -> usize {
        self.faces.len() - 1 + self.blocked.len() - 2
    }

    /// Heap bytes held by the slot table and chunk storage.
    pub(crate) fn heap_bytes(&self) -> usize {
        self.slots.capacity() * size_of::<ChunkSlots>()
            + self.faces.capacity() * CHUNK_CELLS
            + self.blocked.capacity() * size_of::<[u64; CHUNK_EDGE]>()
    }

    /// The dense level-major face bytes (the `WALK` wire layout).
    pub(crate) fn dense_walk(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.grid.cells());
        self.for_each_row_segment(|slots, cz, columns| {
            out.extend_from_slice(&self.faces[slots.face as usize][cz << CHUNK_SHIFT..][..columns]);
        });
        out
    }

    /// The dense level-major blocked words (the `BLKD` wire layout).
    pub(crate) fn dense_blocked(&self) -> Vec<u64> {
        let mut out = BitWriter::default();
        self.for_each_row_segment(|slots, cz, columns| {
            out.push(
                self.blocked[slots.blocked as usize][cz] & low_mask(columns),
                columns,
            );
        });
        out.finish()
    }

    fn for_each_row_segment(&self, mut visit: impl FnMut(ChunkSlots, usize, usize)) {
        let grid = self.grid;
        for row in 0..grid.levels * grid.height {
            let base = grid.plane_base(row / grid.height);
            let lz = row % grid.height;
            for cx in 0..grid.chunks_x {
                let slots = self.slots[grid.chunk_of(base, cx << CHUNK_SHIFT, lz)];
                visit(slots, lz & CHUNK_MASK, grid.columns(cx));
            }
        }
    }
}

fn fill_walk_band<E>(
    band: &mut [[u8; CHUNK_CELLS]],
    grid: ChunkGrid,
    rows: usize,
    read: &mut impl FnMut(&mut [u8]) -> Result<(), E>,
) -> Result<(), E> {
    for row in 0..rows {
        for (cx, cells) in band.iter_mut().enumerate() {
            read(&mut cells[row << CHUNK_SHIFT..][..grid.columns(cx)])?;
        }
    }
    for cells in band.iter_mut() {
        cells[rows << CHUNK_SHIFT..].fill(0);
    }
    Ok(())
}
