// Port of `~/experiments/Server/webclient/src/dash3d/Occlude.ts`.
pub struct Occlude {
    pub min_tile_x: i32,
    pub max_tile_x: i32,
    pub min_tile_z: i32,
    pub max_tile_z: i32,
    pub r#type: i32,
    pub min_x: i32,
    pub max_x: i32,
    pub min_z: i32,
    pub max_z: i32,
    pub min_y: i32,
    pub max_y: i32,
    pub mode: i32,
    pub min_delta_x: i32,
    pub max_delta_x: i32,
    pub min_delta_z: i32,
    pub max_delta_z: i32,
    pub min_delta_y: i32,
    pub max_delta_y: i32,
}

/// The world-space box one occluder covers (TS `World.setOcclude`'s
/// `minX`, `minY`, `minZ`, `maxX`, `maxY`, `maxZ`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OccludeBounds {
    pub min_x: i32,
    pub min_y: i32,
    pub min_z: i32,
    pub max_x: i32,
    pub max_y: i32,
    pub max_z: i32,
}

impl Occlude {
    /// The TS `new Occlude(minTileX, maxTileX, minTileZ, maxTileZ, type,
    /// minX, maxX, minZ, maxZ, minY, maxY)` call of `World.setOcclude`: the
    /// tile bounds are the world bounds divided by 128.
    pub fn new(r#type: i32, bounds: OccludeBounds) -> Self {
        let OccludeBounds {
            min_x,
            min_y,
            min_z,
            max_x,
            max_y,
            max_z,
        } = bounds;
        Occlude {
            min_tile_x: min_x / 128,
            max_tile_x: max_x / 128,
            min_tile_z: min_z / 128,
            max_tile_z: max_z / 128,
            r#type,
            min_x,
            max_x,
            min_z,
            max_z,
            min_y,
            max_y,
            mode: 0,
            min_delta_x: 0,
            max_delta_x: 0,
            min_delta_z: 0,
            max_delta_z: 0,
            min_delta_y: 0,
            max_delta_y: 0,
        }
    }
}
