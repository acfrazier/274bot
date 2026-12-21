use super::*;

fn lcg(seed: &mut u64) -> u64 {
    *seed = seed
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    *seed >> 11
}

fn dense_bit(words: &[u64], i: usize) -> bool {
    (words[i >> 6] >> (i & 63)) & 1 != 0
}

fn dense_world(grid: ChunkGrid) -> Vec<u64> {
    let mut words = vec![0u64; grid.cells().div_ceil(64)];
    let mut seed = 7;
    for level in 0..grid.levels {
        for lz in 0..grid.height {
            for lx in 0..grid.width {
                let i = (level * grid.height + lz) * grid.width + lx;
                let mixed = lx < 64 && lz < 64 && lcg(&mut seed).is_multiple_of(3);
                let solid = lx >= 64 && lz >= 64 && level == 1;
                let edge = lx == grid.width - 1 || lz == grid.height - 1;
                if mixed || solid || (edge && level == 3) {
                    words[i >> 6] |= 1 << (i & 63);
                }
            }
        }
    }
    words
}

#[test]
fn bit_writer_round_trips_through_bit_reader_at_every_width() {
    let mut writer = BitWriter::default();
    let mut seed = 3;
    let mut pushed = Vec::new();
    for n in (1..=64).chain((1..=64).rev()) {
        let bits = lcg(&mut seed) & low_mask(n);
        writer.push(bits, n);
        pushed.push((bits, n));
    }
    let words = writer.finish();
    let mut it = words.iter().copied();
    let mut reader = BitReader::new(|| it.next().ok_or(()));
    for (bits, n) in pushed {
        assert_eq!(reader.take(n), Ok(bits), "width {n}");
    }
}

#[test]
fn sparse_bitset_matches_dense_on_ragged_grid() {
    for (width, height) in [(130, 70), (64, 64), (1, 1), (65, 129), (200, 3)] {
        let grid = ChunkGrid::new(width, height, 4);
        let words = dense_world(grid);
        let sparse = SparseBitset::from_words(grid, &words).expect("enough words");
        assert_eq!(sparse.to_words(), words, "{width}x{height}");
        for level in 0..4 {
            for lz in 0..height {
                for lx in 0..width {
                    let i = (level * height + lz) * width + lx;
                    assert_eq!(sparse.get(level, lx, lz), dense_bit(&words, i));
                }
            }
        }
        assert!(!sparse.get(4, 0, 0));
        assert!(!sparse.get(0, width, 0));
        assert!(!sparse.get(0, 0, height));
    }
}

#[test]
fn sparse_bitset_shares_empty_and_full_chunks() {
    let grid = ChunkGrid::new(130, 70, 4);
    let sparse = SparseBitset::from_words(grid, &dense_world(grid)).expect("enough words");
    // FIXTURE: the 130x70 grid is 3x2 chunks per level. Chunk (0,0) is mixed
    // on all four levels, the level-1 solid block shares FULL_SLOT, and the
    // four level-3 chunks touching the east or north edge are mixed.
    assert_eq!(sparse.mixed_chunks(), 4 + 4);
    assert!(sparse.get(1, 129, 69));
    assert!(sparse.heap_bytes() < 16 * 512);
}

#[test]
fn sparse_bitset_rejects_short_payload() {
    let grid = ChunkGrid::new(64, 64, 4);
    assert!(SparseBitset::from_words(grid, &[0; 10]).is_none());
}

#[test]
fn empty_and_full_sparse_bitsets_produce_distinct_stamps() {
    let grid = ChunkGrid::new(64, 64, 4);
    let words = grid.cells().div_ceil(64);
    let empty = SparseBitset::from_words(grid, &vec![0u64; words]).expect("empty bitset");
    let full = SparseBitset::from_words(grid, &vec![u64::MAX; words]).expect("full bitset");
    assert_ne!(empty.stamp(), full.stamp());
}
