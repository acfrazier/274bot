//! Fixed render-world constants and lookup tables ported from the
//! original Java/TS `World` implementation.

/// Maximum number of sprites in the sprite buffer.
pub(super) const MAX_SPRITE_BUFFER: usize = 100;

// prettier-ignore
pub(super) const PRETAB: [i32; 9] = [19, 55, 38, 155, 255, 110, 137, 205, 76];
// prettier-ignore
pub(super) const MIDTAB: [i32; 9] = [160, 192, 80, 96, 0, 144, 80, 48, 160];
// prettier-ignore
pub(super) const POSTTAB: [i32; 9] = [76, 8, 137, 4, 0, 1, 38, 2, 19];

// prettier-ignore
pub(super) const MIDDEP_16: [i32; 9] = [0, 0, 2, 0, 0, 2, 1, 1, 0];
// prettier-ignore
pub(super) const MIDDEP_32: [i32; 9] = [2, 0, 0, 2, 0, 0, 0, 4, 4];
// prettier-ignore
pub(super) const MIDDEP_64: [i32; 9] = [0, 4, 4, 8, 0, 0, 8, 0, 0];
// prettier-ignore
pub(super) const MIDDEP_128: [i32; 9] = [1, 1, 0, 0, 0, 8, 0, 0, 8];

// prettier-ignore
pub(super) const DECORXOF: [i32; 4] = [53, -53, -53, 53];
// prettier-ignore
pub(super) const DECORZOF: [i32; 4] = [-53, -53, 53, 53];
// prettier-ignore
pub(super) const DECORXOF2: [i32; 4] = [-45, 45, 45, -45];
// prettier-ignore
pub(super) const DECORZOF2: [i32; 4] = [45, 45, -45, -45];

// prettier-ignore
pub(super) const TEXTURE_AVERAGE: [i32; 50] = [
    41, 39248, // water
    41, 4643, // planks
    41, 41, 41, 41, 41, 41, 41, 41, 41, 41, 41, 43086, // marble
    41, 41, 41, 41, 41, 41, 41, 8602, // mossybricks
    41, 28992, // gungywater
    41, 41, 41, 41, 41, 5056, // lava
    41, 41, 41, 41, 41, 41, 41, 41, 41, 41, 41, 41, 41, 41, 3131, // pebblefloor
    41, 41, 41,
];

// prettier-ignore
/// `MINIMAP_SHAPE` from World.ts 39-51: the minimap overlay masks, indexed
/// by `Ground.overlay_shape` (TerrainOverlayShape).
pub(super) const MINIMAP_SHAPE: [[i32; 16]; 13] = [
    [0; 16],
    [1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1], // PLAIN_SHAPE
    [1, 0, 0, 0, 1, 1, 0, 0, 1, 1, 1, 0, 1, 1, 1, 1], // DIAGONAL_SHAPE
    [1, 1, 0, 0, 1, 1, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0], // LEFT_SEMI_DIAGONAL_SMALL_SHAPE
    [0, 0, 1, 1, 0, 0, 1, 1, 0, 0, 0, 1, 0, 0, 0, 1], // RIGHT_SEMI_DIAGONAL_SMALL_SHAPE
    [0, 1, 1, 1, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1], // LEFT_SEMI_DIAGONAL_BIG_SHAPE
    [1, 1, 1, 0, 1, 1, 1, 0, 1, 1, 1, 1, 1, 1, 1, 1], // RIGHT_SEMI_DIAGONAL_BIG_SHAPE
    [1, 1, 0, 0, 1, 1, 0, 0, 1, 1, 0, 0, 1, 1, 0, 0], // HALF_SQUARE_SHAPE
    [0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 1, 1, 0, 0], // CORNER_SMALL_SHAPE
    [1, 1, 1, 1, 1, 1, 1, 1, 0, 1, 1, 1, 0, 0, 1, 1], // CORNER_BIG_SHAPE
    [1, 1, 1, 1, 1, 1, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0], // FAN_SMALL_SHAPE
    [0, 0, 0, 0, 0, 0, 1, 1, 0, 1, 1, 1, 0, 1, 1, 1], // FAN_BIG_SHAPE
    [0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 0, 1, 1, 1, 1], // TRAPEZIUM_SHAPE
];

// prettier-ignore
/// `MINIMAP_ROTATE` from World.ts 53-61: the minimap overlay rotations,
/// indexed by `Ground.overlay_rotation`.
pub(super) const MINIMAP_ROTATE: [[usize; 16]; 4] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [12, 8, 4, 0, 13, 9, 5, 1, 14, 10, 6, 2, 15, 11, 7, 3],
    [15, 14, 13, 12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0],
    [3, 7, 11, 15, 2, 6, 10, 14, 1, 5, 9, 13, 0, 4, 8, 12],
];

/// Width of the 512×512 minimap buffer: the row stride `render_2d_ground`
/// plots with (`minimapBuildBuffer` passes it as the TS `step`).
pub(super) const MINIMAP_BUFFER_WIDTH: i32 = 512;
