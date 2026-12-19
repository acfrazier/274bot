// Port of `~/experiments/Server/webclient/src/dash3d/GroundDecor.ts`.
//
// Task 3b: the placed model no longer lives here; the sim half keeps the
// placement and typecodes, and `render::world::RenderWorld` decodes the
// model lazily on first draw.
use crate::config::CornerHeights;

pub struct GroundDecor {
    pub y: i32,
    pub x: i32,
    pub z: i32,
    pub typecode: i32,
    pub typecode2: i32,
    /// Decode heights fed to `getModel`/`ClientLocAnim` at placement.
    pub h_sw: i32,
    pub h_se: i32,
    pub h_ne: i32,
    pub h_nw: i32,
    /// LOC_ANIM override: the anim seq id, or -1 for the base model.
    pub anim_seq: i32,
    /// LOC_ANIM override: the info shape and rotation the anim applies.
    pub anim_shape: i32,
    pub anim_angle: i32,
}

impl GroundDecor {
    /// The TS `GroundDecor` constructor: `pos` is the scene `[x, y, z]` and
    /// `heights` the decode heights the model is fetched with.
    pub fn new(pos: [i32; 3], typecode: i32, typecode2: i32, heights: CornerHeights) -> Self {
        let [x, y, z] = pos;
        let CornerHeights {
            sw: h_sw,
            se: h_se,
            ne: h_ne,
            nw: h_nw,
        } = heights;
        GroundDecor {
            y,
            x,
            z,
            typecode,
            typecode2,
            h_sw,
            h_se,
            h_ne,
            h_nw,
            anim_seq: -1,
            anim_shape: 0,
            anim_angle: 0,
        }
    }
}
