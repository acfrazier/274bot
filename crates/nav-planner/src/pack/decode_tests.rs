use super::*;
use crate::collision::{walk_word_from_parts, LEVELS};
use crate::pack::{read_canlight_sidecar, MAGIC_CANLIGHT, VERSION_CANLIGHT};

const ORIGIN: WorldTile = WorldTile {
    x: 1792,
    z: 2496,
    level: 0,
};

fn lcg(seed: &mut u64) -> u64 {
    *seed = seed
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    *seed >> 11
}

fn set_bit(words: &mut [u64], i: usize) {
    words[i >> 6] |= 1 << (i & 63);
}

fn bit(words: &[u64], i: usize) -> bool {
    (words[i >> 6] >> (i & 63)) & 1 != 0
}

struct Dense {
    width: usize,
    height: usize,
    walk: Vec<u8>,
    blocked: Vec<u64>,
}

impl Dense {
    fn new(width: usize, height: usize) -> Self {
        let cells = LEVELS * width * height;
        Self {
            width,
            height,
            walk: vec![0; cells],
            blocked: vec![0; cells.div_ceil(64)],
        }
    }

    fn index(&self, level: usize, lx: usize, lz: usize) -> usize {
        (level * self.height + lz) * self.width + lx
    }

    fn block_plane(&mut self, level: usize) {
        for i in self.index(level, 0, 0)..self.index(level + 1, 0, 0) {
            set_bit(&mut self.blocked, i);
        }
    }

    fn populate_square(&mut self, level: usize, cx: usize, cz: usize, seed: &mut u64) {
        let xs = cx * 64..((cx + 1) * 64).min(self.width);
        for lz in cz * 64..((cz + 1) * 64).min(self.height) {
            for lx in xs.clone() {
                let i = self.index(level, lx, lz);
                let roll = lcg(seed);
                self.walk[i] = if roll.is_multiple_of(3) {
                    (roll >> 8) as u8
                } else {
                    0
                };
                self.blocked[i >> 6] &= !(1 << (i & 63));
                self.blocked[i >> 6] |= ((roll >> 20) & 1) << (i & 63);
            }
        }
    }

    fn mark_east_edge(&mut self, level: usize) {
        for lz in 0..self.height {
            let i = self.index(level, self.width - 1, lz);
            self.walk[i] = 0x02;
        }
    }

    fn walk_bytes(&self) -> &[u8] {
        &self.walk
    }

    fn blocked_bytes(&self) -> Vec<u8> {
        self.blocked.iter().flat_map(|w| w.to_le_bytes()).collect()
    }
}

/// FIXTURE: the shape mapped squares, void and edges take in a real bake —
/// level 0 is blocked ground outside the mapped squares (the gap fill), one
/// square is mapped on levels 0 and 2, and level 3 carries a face flag
/// along the ragged east edge.
fn fixture(width: usize, height: usize) -> Dense {
    let mut dense = Dense::new(width, height);
    let mut seed = (width * 31 + height) as u64;
    dense.block_plane(0);
    dense.populate_square(0, 0, 0, &mut seed);
    dense.populate_square(
        2,
        width.div_ceil(64) - 1,
        height.div_ceil(64) - 1,
        &mut seed,
    );
    dense.mark_east_edge(3);
    dense
}

fn stream(dense: &Dense, blocked_first: bool) -> Result<WorldCollision, PackError> {
    let geometry = Geometry {
        origin: ORIGIN,
        width: dense.width,
        height: dense.height,
    };
    let mut chunked = ChunkedWalk::new(dense.width, dense.height);
    let blocked = dense.blocked_bytes();
    let mut walk_src = dense.walk_bytes();
    let mut blocked_src = blocked.as_slice();
    let mut walk_body = BoundedReader::new(&mut walk_src, dense.walk.len());
    let mut blocked_body = BoundedReader::new(&mut blocked_src, blocked.len());
    if blocked_first {
        read_blocked(&mut blocked_body, geometry, &mut chunked)?;
    }
    read_walk(&mut walk_body, geometry, &mut chunked)?;
    if !blocked_first {
        read_blocked(&mut blocked_body, geometry, &mut chunked)?;
    }
    assert_eq!(walk_body.remaining() + blocked_body.remaining(), 0);
    Ok(WorldCollision::from_chunks(ORIGIN, chunked, None))
}

fn assert_matches_dense(collision: &WorldCollision, dense: &Dense) {
    assert_eq!(collision.dense_walk(), dense.walk);
    assert_eq!(collision.dense_blocked(), dense.blocked);
    for level in 0..LEVELS {
        for lz in 0..dense.height {
            for lx in 0..dense.width {
                let i = dense.index(level, lx, lz);
                let word = walk_word_from_parts(dense.walk[i], bit(&dense.blocked, i));
                let (x, z) = (ORIGIN.x + lx as i32, ORIGIN.z + lz as i32);
                assert_eq!(collision.walkable_word(x, z, level as i32), word);
                assert_eq!(collision.walk_face(x, z, level as i32), dense.walk[i]);
            }
        }
    }
    let (east, north) = (
        ORIGIN.x + dense.width as i32,
        ORIGIN.z + dense.height as i32,
    );
    assert_eq!(collision.walkable_word(east, ORIGIN.z, 0), 0);
    assert_eq!(collision.walkable_word(ORIGIN.x, north, 0), 0);
    assert_eq!(collision.walkable_word(ORIGIN.x, ORIGIN.z, 4), 0);
}

#[test]
fn streaming_decode_matches_dense_walk_and_blocked_on_every_level() {
    for (width, height) in [(130, 70), (64, 64), (1, 1), (65, 129), (200, 3)] {
        let dense = fixture(width, height);
        for blocked_first in [false, true] {
            let collision = stream(&dense, blocked_first).expect("fixture decodes");
            assert_matches_dense(&collision, &dense);
        }
        let from_dense =
            WorldCollision::from_dense(ORIGIN, width, height, &dense.walk, &dense.blocked, None);
        assert_matches_dense(&from_dense, &dense);
        assert!(from_dense.plane_has_content(0));
        assert!(!from_dense.plane_has_content(1));
        assert!(from_dense.plane_has_content(3));
    }
}

#[test]
fn streaming_decode_rejects_section_lengths_off_the_geometry() {
    let mut dense = fixture(130, 70);
    dense.walk.pop();
    let walk = stream(&dense, false).err().expect("short walk");
    assert!(matches!(walk, PackError::SectionLength { id: Id::WALK }));

    let mut dense = fixture(130, 70);
    dense.blocked.pop();
    let blocked = stream(&dense, true).err().expect("short blocked");
    assert!(matches!(blocked, PackError::SectionLength { id: Id::BLKD }));
}

fn canlight_sidecar(width: usize, height: usize, words: &[u64]) -> Vec<u8> {
    let mut out = MAGIC_CANLIGHT.to_vec();
    out.push(VERSION_CANLIGHT);
    for v in [ORIGIN.x, ORIGIN.z, ORIGIN.level] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for v in [width, height, words.len()] {
        out.extend_from_slice(&(v as u32).to_le_bytes());
    }
    out.extend(words.iter().flat_map(|w| w.to_le_bytes()));
    out
}

#[test]
fn canlight_streams_into_sparse_bits_matching_the_dense_payload() {
    for (width, height) in [(130, 70), (1, 1), (65, 129)] {
        let words = fixture(width, height).blocked;
        let bytes = canlight_sidecar(width, height, &words);
        let load = read_canlight_sidecar(&mut bytes.as_slice(), bytes.len()).expect("decodes");
        assert_eq!(load.header.word_count, words.len());
        assert_eq!(load.bits.to_words(), words);
        let i = (2 * height + height - 1) * width + width - 1;
        assert_eq!(load.bits.get(2, width - 1, height - 1), bit(&words, i));
    }
    let bytes = canlight_sidecar(130, 70, &[0; 3]);
    let error = read_canlight_sidecar(&mut bytes.as_slice(), bytes.len()).err();
    assert!(matches!(error, Some(PackError::BadLength(_))));
}

#[test]
fn whole_world_void_streams_into_under_one_mib() {
    let (width, height) = (2048, 8000);
    let mut dense = Dense::new(width, height);
    let mut seed = 289;
    dense.block_plane(0);
    for square in 0..50 {
        dense.populate_square(square % 4, square % 32, 2 + square * 2, &mut seed);
    }
    let collision = stream(&dense, false).expect("world decodes");
    assert_eq!(collision.owned_chunks(), 50 + 50);
    assert!(
        collision.walk_heap_bytes() < 1 << 20,
        "{} bytes",
        collision.walk_heap_bytes()
    );
    let i = dense.index(1, 64 + 5, 4 * 64 + 7);
    let word = walk_word_from_parts(dense.walk[i], bit(&dense.blocked, i));
    assert_eq!(
        collision.walkable_word(ORIGIN.x + 69, ORIGIN.z + 263, 1),
        word
    );

    let bytes = canlight_sidecar(width, height, &dense.blocked);
    let canlight = read_canlight_sidecar(&mut bytes.as_slice(), bytes.len()).expect("decodes");
    assert_eq!(canlight.bits.mixed_chunks(), 50);
    assert!(
        canlight.bits.heap_bytes() < 1 << 20,
        "{} bytes",
        canlight.bits.heap_bytes()
    );
}
