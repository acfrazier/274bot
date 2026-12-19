use crate::config::CornerHeights;

/// Java's retained wall model2 (`Wall.field1538`).
///
/// `sequence == None` records the original static model; `Some(sequence)`
/// records the `ClientLocAnim` attached by shape-2 LOC_ANIM. Later non-2 packet
/// shapes leave either form untouched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WallModel2State {
    pub sequence: Option<i32>,
    pub angle: i32,
    pub h_sw: i32,
    pub h_se: i32,
    pub h_ne: i32,
    pub h_nw: i32,
    /// Client loop cycle when an animation sequence was attached.
    pub start_cycle: i32,
}
// Port of `~/experiments/Server/webclient/src/dash3d/Wall.ts`.
//
// Task 3b: the placed models (`model1`/`model2` in the TS) no longer live
// here. The sim half keeps the placement (y/x/z, angles, typecodes), the
// decode heights (`h_*`, the exact values `addLoc`/`changeLocUnchecked`/
// `locAnimChange` fed `getModel`), and the LOC_ANIM override state
// (`anim_seq` >= 0 = the tile's wall is animated with that seq id). The
// render half (`render::world::RenderWorld`) decodes the models from these
// small ints lazily on first draw.
pub struct Wall {
    pub y: i32,
    pub x: i32,
    pub z: i32,
    pub angle1: i32,
    pub angle2: i32,
    pub typecode: i32,
    pub typecode2: i32,
    /// Decode heights fed to `getModel`/`ClientLocAnim` at placement
    /// (`groundh[level][x][z]` with the `changeLocUnchecked` true-level /
    /// walldecor hill-skew corrections applied).
    pub h_sw: i32,
    pub h_se: i32,
    pub h_ne: i32,
    pub h_nw: i32,
    /// LOC_ANIM override: the anim seq id, or -1 for the base model.
    pub anim_seq: i32,
    /// LOC_ANIM override: the info shape and rotation the anim applies.
    pub anim_shape: i32,
    pub anim_angle: i32,
    /// Java's retained model2 state; placement resets this to `None`.
    pub wall_model2_state: Option<WallModel2State>,
}

impl Wall {
    /// Model2 before or after the first LOC_ANIM, normalising static placement
    /// so its already-lit render model survives the packet.
    pub fn model2_state(&self) -> Option<WallModel2State> {
        self.wall_model2_state.or_else(|| {
            ((self.typecode2 & 0x1f) == crate::dash3d::LocShape::WALL_L).then_some(
                WallModel2State {
                    sequence: None,
                    angle: (((self.typecode2 & 0xff) >> 6) + 1) & 3,
                    h_sw: self.h_sw,
                    h_se: self.h_se,
                    h_ne: self.h_ne,
                    h_nw: self.h_nw,
                    start_cycle: 0,
                },
            )
        })
    }

    /// The TS `Wall` constructor: `pos` is the scene `[x, y, z]` and
    /// `heights` the decode heights the models are fetched with.
    pub fn new(
        pos: [i32; 3],
        angle1: i32,
        angle2: i32,
        typecode: i32,
        typecode2: i32,
        heights: CornerHeights,
    ) -> Self {
        let [x, y, z] = pos;
        let CornerHeights {
            sw: h_sw,
            se: h_se,
            ne: h_ne,
            nw: h_nw,
        } = heights;
        Wall {
            y,
            x,
            z,
            angle1,
            angle2,
            typecode,
            typecode2,
            h_sw,
            h_se,
            h_ne,
            h_nw,
            anim_seq: -1,
            anim_shape: 0,
            anim_angle: 0,
            wall_model2_state: None,
        }
    }
}
