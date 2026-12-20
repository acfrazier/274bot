// Port of `~/experiments/Server/webclient/src/dash3d/GroundObject.ts`.
//
// Task 3b: the stack's `ClientObj` models no longer live here (they are
// lightweight `(id, count)` descriptors; `render::world::RenderWorld`
// materialises `SceneModel::Obj(ClientObj::new(id, count))` from them on
// first draw). The `height` (stack offset from the tile's sprite
// `obj_raise`) is likewise computed by the render side at draw time, so the
// sim half stores only placement, the typecode and the stack descriptors.
pub struct GroundObject {
    pub y: i32,
    pub x: i32,
    pub z: i32,
    pub typecode: i32,
    /// The stack top / middle / bottom `(obj id, count)` descriptors
    /// `showObject` selected; `None` = no object on that stack level.
    pub top: Option<(i32, i32)>,
    pub middle: Option<(i32, i32)>,
    pub bottom: Option<(i32, i32)>,
}

/// The `(obj id, count)` descriptors of a ground-object stack's top,
/// middle and bottom levels (`World::set_obj`); `None` = no object there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObjStack {
    pub top: Option<(i32, i32)>,
    pub middle: Option<(i32, i32)>,
    pub bottom: Option<(i32, i32)>,
}

/// Placement and stack descriptors for [`GroundObject::new`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GroundObjectSpec {
    pub y: i32,
    pub x: i32,
    pub z: i32,
    pub typecode: i32,
    pub top: Option<(i32, i32)>,
    pub middle: Option<(i32, i32)>,
    pub bottom: Option<(i32, i32)>,
}

impl GroundObject {
    pub fn new(spec: GroundObjectSpec) -> Self {
        let GroundObjectSpec {
            y,
            x,
            z,
            typecode,
            top,
            middle,
            bottom,
        } = spec;
        GroundObject {
            y,
            x,
            z,
            typecode,
            top,
            middle,
            bottom,
        }
    }
}
