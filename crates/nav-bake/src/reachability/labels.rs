//! Chunked palette encoding of the movement label map.

use std::collections::BTreeSet;

use nav_planner::collision::WorldCollision;
use nav_planner::pack::PackError;
use nav_planner::reachability::{chunk_cells, chunk_side, pack_indexes, palette_bit_width, Chunk};

/// The chunked label tables: chunk table, palette and packed indexes.
pub(super) struct LabelTables {
    pub(super) chunks: Box<[Chunk]>,
    pub(super) palette: Box<[u32]>,
    pub(super) indexes: Box<[u8]>,
}

/// One chunk's unique labels, their palette indices and packing bit width.
struct ChunkPalette {
    unique: Vec<u32>,
    pal_index: Vec<u32>,
    bit_width: u8,
}

/// The unique labels of one chunk's cells, their palette indices and the
/// bit width their packing needs.
fn chunk_palette(
    collision: &WorldCollision,
    labels: &[u32],
    level: usize,
    cz: usize,
    cx: usize,
    side: usize,
) -> Result<ChunkPalette, PackError> {
    let plane = collision.width * collision.height;
    let mut cells = vec![0u32; chunk_cells()];
    for lz in 0..side {
        for lx in 0..side {
            let x = cx * side + lx;
            let z = cz * side + lz;
            if x < collision.width && z < collision.height {
                cells[lz * side + lx] = labels[level * plane + z * collision.width + x];
            }
        }
    }
    let unique: Vec<u32> = cells
        .iter()
        .copied()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let bit_width = palette_bit_width(unique.len() as u32)?;
    let mut pal_index = Vec::with_capacity(cells.len());
    for &label in &cells {
        let i = unique.binary_search(&label).unwrap_or(0) as u32;
        pal_index.push(i);
    }
    Ok(ChunkPalette {
        unique,
        pal_index,
        bit_width,
    })
}

/// One chunk's packed index run and table entry, with its palette and index
/// offsets still to fill.
fn pack_chunk(palette: &ChunkPalette) -> Result<(Vec<u8>, Chunk), PackError> {
    let packed = pack_indexes(&palette.pal_index, palette.bit_width)?;
    let index_len = u32::try_from(packed.len())
        .map_err(|_| PackError::BadLength("atlas index length exceeds u32".into()))?;
    let chunk = Chunk {
        palette_start: 0,
        palette_count: palette.unique.len() as u32,
        index_start: 0,
        index_len,
        bit_width: palette.bit_width,
    };
    Ok((packed, chunk))
}

/// The chunked label encoding: one chunk per grid cell block, each with its
/// own palette slice and packed index run.
pub(super) fn encode_labels(
    collision: &WorldCollision,
    labels: &[u32],
) -> Result<LabelTables, PackError> {
    let side = chunk_side() as usize;
    let chunk_cols = collision.width.div_ceil(side);
    let chunk_rows = collision.height.div_ceil(side);
    let mut chunks = Vec::new();
    let mut palette = Vec::new();
    let mut indexes = Vec::new();
    for level in 0..4 {
        for cz in 0..chunk_rows {
            for cx in 0..chunk_cols {
                let chunk_palette = chunk_palette(collision, labels, level, cz, cx, side)?;
                let (packed, mut chunk) = pack_chunk(&chunk_palette)?;
                chunk.palette_start = u32::try_from(palette.len())
                    .map_err(|_| PackError::BadLength("atlas palette start exceeds u32".into()))?;
                chunk.index_start = u32::try_from(indexes.len())
                    .map_err(|_| PackError::BadLength("atlas index start exceeds u32".into()))?;
                palette.extend_from_slice(&chunk_palette.unique);
                indexes.extend_from_slice(&packed);
                chunks.push(chunk);
            }
        }
    }
    Ok(LabelTables {
        chunks: chunks.into_boxed_slice(),
        palette: palette.into_boxed_slice(),
        indexes: indexes.into_boxed_slice(),
    })
}
