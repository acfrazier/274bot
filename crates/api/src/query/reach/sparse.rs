//! Sparse 64×64-chunked bit grids for world-scale level-major bitsets.
//!
//! The navigation bake spans the whole mapsquare bounding box, so most of a
//! dense `level × z × x` bitset is the empty dungeon void or solid ocean. Here
//! every chunk whose in-grid cells are all clear shares [`EMPTY_SLOT`], every
//! chunk whose in-grid cells are all set shares [`FULL_SLOT`], and only mixed
//! chunks own storage. A lookup is one slot-table read plus one chunk read,
//! with shifts and masks only.

/// Cells along one edge of a chunk.
pub const CHUNK_EDGE: usize = 64;
/// `log2(CHUNK_EDGE)`: a local coordinate's chunk is `coord >> CHUNK_SHIFT`.
pub const CHUNK_SHIFT: u32 = 6;
/// A local coordinate's offset inside its chunk is `coord & CHUNK_MASK`.
pub const CHUNK_MASK: usize = CHUNK_EDGE - 1;
/// The slot every all-clear chunk points at.
pub const EMPTY_SLOT: u32 = 0;
/// The slot every chunk with all in-grid cells set points at.
pub const FULL_SLOT: u32 = 1;

/// The chunk layout of a level-major `levels × height × width` grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChunkGrid {
    pub width: usize,
    pub height: usize,
    pub levels: usize,
    pub chunks_x: usize,
    pub chunks_z: usize,
}

impl ChunkGrid {
    /// The layout for a `width × height` grid replicated across `levels` planes.
    pub fn new(width: usize, height: usize, levels: usize) -> Self {
        Self {
            width,
            height,
            levels,
            chunks_x: width.div_ceil(CHUNK_EDGE),
            chunks_z: height.div_ceil(CHUNK_EDGE),
        }
    }

    /// Chunk slots across every level.
    pub fn chunk_count(&self) -> usize {
        self.levels * self.chunks_z * self.chunks_x
    }

    /// Grid cells across every level.
    pub fn cells(&self) -> usize {
        self.levels * self.height * self.width
    }

    /// The first chunk ordinal of `level`'s plane.
    #[inline]
    pub fn plane_base(&self, level: usize) -> usize {
        level * self.chunks_z * self.chunks_x
    }

    /// The chunk ordinal holding in-grid local `(lx, lz)` on the plane whose
    /// first ordinal is `base` (see [`Self::plane_base`]).
    #[inline]
    pub fn chunk_of(&self, base: usize, lx: usize, lz: usize) -> usize {
        base + (lz >> CHUNK_SHIFT) * self.chunks_x + (lx >> CHUNK_SHIFT)
    }

    /// In-grid cells of chunk column `cx` (64 except on a ragged east edge).
    #[inline]
    pub fn columns(&self, cx: usize) -> usize {
        (self.width - (cx << CHUNK_SHIFT)).min(CHUNK_EDGE)
    }

    /// In-grid rows of chunk row `cz` (64 except on a ragged north edge).
    #[inline]
    pub fn rows(&self, cz: usize) -> usize {
        (self.height - (cz << CHUNK_SHIFT)).min(CHUNK_EDGE)
    }
}

/// The low `n` bits set, for `n` in `0..=64`.
#[inline]
pub fn low_mask(n: usize) -> u64 {
    u64::MAX.checked_shr((64 - n) as u32).unwrap_or(0)
}

/// Sequential reader over a little-endian linear bitstream (cell `i` is bit
/// `i & 63` of word `i >> 6`): each call hands out the next `n` cells.
pub struct BitReader<F> {
    next_word: F,
    word: u64,
    available: usize,
}

impl<F, E> BitReader<F>
where
    F: FnMut() -> Result<u64, E>,
{
    /// A reader pulling words from `next_word` only when it runs dry.
    pub fn new(next_word: F) -> Self {
        Self {
            next_word,
            word: 0,
            available: 0,
        }
    }

    /// The next `n` (`1..=64`) cells as the low bits of a word.
    #[inline]
    pub fn take(&mut self, n: usize) -> Result<u64, E> {
        if n <= self.available {
            let bits = self.word & low_mask(n);
            self.word = self.word.checked_shr(n as u32).unwrap_or(0);
            self.available -= n;
            return Ok(bits);
        }
        let next = (self.next_word)()?;
        let carried = self.available;
        let bits = (self.word | next.checked_shl(carried as u32).unwrap_or(0)) & low_mask(n);
        let used = n - carried;
        self.word = next.checked_shr(used as u32).unwrap_or(0);
        self.available = 64 - used;
        Ok(bits)
    }
}

/// Sequential writer of a little-endian linear bitstream, the inverse of
/// [`BitReader`].
#[derive(Default)]
pub struct BitWriter {
    words: Vec<u64>,
    word: u64,
    used: usize,
}

impl BitWriter {
    /// Append the low `n` (`1..=64`) bits of `bits`; higher bits must be clear.
    pub fn push(&mut self, bits: u64, n: usize) {
        self.word |= bits.checked_shl(self.used as u32).unwrap_or(0);
        if self.used + n < 64 {
            self.used += n;
            return;
        }
        self.words.push(self.word);
        self.word = bits.checked_shr((64 - self.used) as u32).unwrap_or(0);
        self.used = self.used + n - 64;
    }

    /// The written words, the last one zero-padded.
    pub fn finish(mut self) -> Vec<u64> {
        if self.used > 0 {
            self.words.push(self.word);
        }
        self.words
    }
}

/// One streamed 64×64 chunk of a bitset: row `r` of a mixed chunk is its
/// word `r`, with cell `x` at bit `x`. Cells outside the grid read clear.
pub enum BitChunk<'a> {
    Empty,
    Full,
    Mixed(&'a [u64; CHUNK_EDGE]),
}

/// Stream a level-major linear bitset over `grid` into 64×64 chunks, one
/// band of 64 grid rows at a time, so the transient buffer is one band
/// (`chunks_x × 512` bytes) and never the dense bitset. `visit` receives
/// every chunk's ordinal and contents in ordinal order.
pub fn read_bit_chunks<E>(
    grid: ChunkGrid,
    next_word: impl FnMut() -> Result<u64, E>,
    mut visit: impl FnMut(usize, BitChunk<'_>),
) -> Result<(), E> {
    let mut bits = BitReader::new(next_word);
    let mut band = vec![[0u64; CHUNK_EDGE]; grid.chunks_x];
    for band_row in 0..grid.levels * grid.chunks_z {
        let rows = grid.rows(band_row % grid.chunks_z);
        fill_bit_band(&mut bits, &mut band, grid, rows)?;
        for (cx, chunk) in band.iter().enumerate() {
            let ordinal = band_row * grid.chunks_x + cx;
            visit(ordinal, classify(chunk, rows, grid.columns(cx)));
        }
    }
    Ok(())
}

fn fill_bit_band<F, E>(
    bits: &mut BitReader<F>,
    band: &mut [[u64; CHUNK_EDGE]],
    grid: ChunkGrid,
    rows: usize,
) -> Result<(), E>
where
    F: FnMut() -> Result<u64, E>,
{
    for row in 0..rows {
        for (cx, chunk) in band.iter_mut().enumerate() {
            chunk[row] = bits.take(grid.columns(cx))?;
        }
    }
    for chunk in band.iter_mut() {
        chunk[rows..].fill(0);
    }
    Ok(())
}

fn classify(chunk: &[u64; CHUNK_EDGE], rows: usize, columns: usize) -> BitChunk<'_> {
    let full = low_mask(columns);
    if chunk.iter().fold(0, |any, &word| any | word) == 0 {
        BitChunk::Empty
    } else if chunk[..rows].iter().all(|&word| word == full) {
        BitChunk::Full
    } else {
        BitChunk::Mixed(chunk)
    }
}

/// A level-major bitset stored as shared sentinel chunks plus owned mixed
/// 64×64 chunks. Bit `(level, lx, lz)` matches the dense
/// `level * width * height + lz * width + lx` linear layout it was read from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SparseBitset {
    grid: ChunkGrid,
    slots: Vec<u32>,
    chunks: Vec<[u64; CHUNK_EDGE]>,
    stamp: u64,
}

impl SparseBitset {
    /// Stream a dense little-endian linear bitset (`grid.cells()` bits, the
    /// last word zero-padded) from `next_word` without materializing it.
    pub fn read_linear<E>(
        grid: ChunkGrid,
        next_word: impl FnMut() -> Result<u64, E>,
    ) -> Result<Self, E> {
        let mut slots = vec![EMPTY_SLOT; grid.chunk_count()];
        let mut chunks = vec![[0; CHUNK_EDGE], [u64::MAX; CHUNK_EDGE]];
        read_bit_chunks(grid, next_word, |ordinal, chunk| match chunk {
            BitChunk::Empty => {}
            BitChunk::Full => slots[ordinal] = FULL_SLOT,
            BitChunk::Mixed(bits) => {
                slots[ordinal] = chunks.len() as u32;
                chunks.push(*bits);
            }
        })?;
        chunks.shrink_to_fit();
        let stamp = compute_stamp(grid, &slots, &chunks);
        Ok(Self {
            grid,
            slots,
            chunks,
            stamp,
        })
    }

    /// Build from dense linear words, `None` when `words` holds fewer than
    /// `grid.cells()` bits.
    pub fn from_words(grid: ChunkGrid, words: &[u64]) -> Option<Self> {
        let mut words = words.iter().copied();
        Self::read_linear(grid, || words.next().ok_or(())).ok()
    }

    /// The dense linear words this bitset was read from (padding bits clear).
    pub fn to_words(&self) -> Vec<u64> {
        let mut out = BitWriter::default();
        for level in 0..self.grid.levels {
            let base = self.grid.plane_base(level);
            for lz in 0..self.grid.height {
                self.write_row(&mut out, base, lz);
            }
        }
        out.finish()
    }

    fn write_row(&self, out: &mut BitWriter, base: usize, lz: usize) {
        for cx in 0..self.grid.chunks_x {
            let chunk =
                &self.chunks[self.slots[self.grid.chunk_of(base, cx << CHUNK_SHIFT, lz)] as usize];
            let columns = self.grid.columns(cx);
            out.push(chunk[lz & CHUNK_MASK] & low_mask(columns), columns);
        }
    }

    /// The bit at `(level, lx, lz)`; clear outside the grid.
    #[inline]
    pub fn get(&self, level: usize, lx: usize, lz: usize) -> bool {
        if level >= self.grid.levels || lx >= self.grid.width || lz >= self.grid.height {
            return false;
        }
        let slot = self.slots[self.grid.chunk_of(self.grid.plane_base(level), lx, lz)];
        (self.chunks[slot as usize][lz & CHUNK_MASK] >> (lx & CHUNK_MASK)) & 1 != 0
    }

    /// The chunk layout.
    pub fn grid(&self) -> ChunkGrid {
        self.grid
    }

    /// Chunks holding a mix of set and clear cells (each owns 512 bytes).
    pub fn mixed_chunks(&self) -> usize {
        self.chunks.len() - 2
    }

    /// Heap bytes held by the slot table and chunk storage.
    pub fn heap_bytes(&self) -> usize {
        self.slots.capacity() * size_of::<u32>()
            + self.chunks.capacity() * size_of::<[u64; CHUNK_EDGE]>()
    }

    /// Precomputed content fingerprint over layout, every slot index, and every chunk.
    #[inline]
    pub fn stamp(&self) -> u64 {
        self.stamp
    }
}

fn mix64(acc: u64, value: u64) -> u64 {
    (acc ^ value).wrapping_mul(0x0000_0100_0000_01B3)
}

fn compute_stamp(grid: ChunkGrid, slots: &[u32], chunks: &[[u64; CHUNK_EDGE]]) -> u64 {
    let mut h = 0xCBF2_9CE4_8422_2325u64;
    h = mix64(h, grid.width as u64);
    h = mix64(h, grid.height as u64);
    h = mix64(h, grid.levels as u64);
    h = mix64(h, slots.len() as u64);
    for &slot in slots {
        h = mix64(h, u64::from(slot));
    }
    for chunk in chunks.iter().skip(2) {
        for &word in chunk {
            h = mix64(h, word);
        }
    }
    h
}

#[cfg(test)]
#[path = "sparse_tests.rs"]
mod tests;
