//! Diagnostic and tracing helpers for the render world. These compile to
//! no-ops when the `render-diagnostics` feature is disabled.

#[cfg(feature = "render-diagnostics")]
use crate::core::world::{tile_at, World};
use crate::dash3d::SceneModel;

pub(super) struct DebugList<I>(pub I);

impl<I> std::fmt::Debug for DebugList<I>
where
    I: Iterator + Clone,
    I::Item: std::fmt::Debug,
{
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_list().entries(self.0.clone()).finish()
    }
}

/// Forward one fill decision to `render-diagnostics`. Wide events take a
/// named-field record from that module: `decor(DecorTrace { .. })`.
#[cfg(feature = "render-diagnostics")]
macro_rules! render_trace {
    ($event:ident($record:ident { $($field:ident $(: $value:expr)?),* $(,)? })) => {
        crate::render::diagnostics::$event(crate::render::diagnostics::$record {
            $($field $(: $value)?),*
        })
    };
    ($event:ident($($arg:expr),* $(,)?)) => {
        crate::render::diagnostics::$event($($arg),*)
    };
}

/// Without `render-diagnostics` a trace compiles to nothing: the closure is
/// never called; it only marks the traced values as read.
#[cfg(not(feature = "render-diagnostics"))]
macro_rules! render_trace {
    ($event:ident($record:ident { $($field:ident $(: $value:expr)?),* $(,)? })) => {
        let _ = || ($(render_trace!(@value $field $(: $value)?),)*);
    };
    ($event:ident($($arg:expr),* $(,)?)) => {
        let _ = || ($($arg,)*);
    };
    (@value $field:ident) => {
        $field
    };
    (@value $field:ident: $value:expr) => {
        $value
    };
}

pub(super) use render_trace;

#[cfg(not(feature = "render-diagnostics"))]
pub(super) fn dump_loc_shades(
    _local_x: i32,
    _local_z: i32,
    _typecode: i32,
    _layer: &'static str,
    _model: &SceneModel,
) {
}

#[cfg(feature = "render-diagnostics")]
pub(super) fn dump_loc_shades(
    local_x: i32,
    local_z: i32,
    typecode: i32,
    layer: &'static str,
    model: &SceneModel,
) {
    if let Some(m) = model.as_model() {
        crate::render::diagnostics::loc_shades(local_x, local_z, typecode, layer, m);
    }
}

#[cfg(feature = "render-diagnostics")]
fn dump_overlay_ground_shades(
    tile_x: i32,
    tile_z: i32,
    ground: &crate::dash3d::Ground,
    stamp: Option<&crate::dash3d::GroundStamp>,
) {
    use crate::render::diagnostics::{ground_shades, GroundShades};
    let n = ground.faces();
    ground_shades(
        tile_x,
        tile_z,
        GroundShades {
            src: "overlay",
            shape: stamp.map(|s| s.shape).unwrap_or(ground.overlay_shape),
            rotation: stamp.map(|s| s.rotation).unwrap_or(ground.overlay_rotation),
            texture: stamp.map(|s| s.texture).unwrap_or(-1),
            overlay: stamp.map(|s| s.overlay).unwrap_or(ground.minimap_overlay),
            underlay: stamp.map(|s| s.underlay).unwrap_or(ground.minimap_underlay),
            face_colour_a: &ground.face_colour_a[..n],
            colours: [
                stamp.map(|s| s.colour_sw).unwrap_or(0),
                stamp.map(|s| s.colour_se).unwrap_or(0),
                stamp.map(|s| s.colour_ne).unwrap_or(0),
                stamp.map(|s| s.colour_nw).unwrap_or(0),
            ],
            colour2: [
                stamp.map(|s| s.colour2_sw).unwrap_or(0),
                stamp.map(|s| s.colour2_se).unwrap_or(0),
                stamp.map(|s| s.colour2_ne).unwrap_or(0),
                stamp.map(|s| s.colour2_nw).unwrap_or(0),
            ],
        },
    );
}

#[cfg(feature = "render-diagnostics")]
fn dump_quick_ground_shades(
    tile_x: i32,
    tile_z: i32,
    quick: crate::dash3d::QuickGround,
    stamp: Option<&crate::dash3d::GroundStamp>,
) {
    use crate::render::diagnostics::{ground_shades, GroundShades};
    let colours = [
        quick.colour_sw,
        quick.colour_se,
        quick.colour_ne,
        quick.colour_nw,
    ];
    ground_shades(
        tile_x,
        tile_z,
        GroundShades {
            src: "quick",
            shape: stamp.map(|s| s.shape).unwrap_or(0),
            rotation: stamp.map(|s| s.rotation).unwrap_or(0),
            texture: if quick.texture != -1 {
                quick.texture
            } else {
                stamp.map(|s| s.texture).unwrap_or(-1)
            },
            overlay: stamp.map(|s| s.overlay).unwrap_or(quick.minimap_rgb),
            underlay: stamp.map(|s| s.underlay).unwrap_or(0),
            face_colour_a: &colours,
            colours,
            colour2: stamp
                .map(|s| [s.colour2_sw, s.colour2_se, s.colour2_ne, s.colour2_nw])
                .unwrap_or([0; 4]),
        },
    );
}

#[cfg(feature = "render-diagnostics")]
fn dump_stamp_ground_shades(tile_x: i32, tile_z: i32, stamp: &crate::dash3d::GroundStamp) {
    use crate::render::diagnostics::{ground_shades, GroundShades};
    let colours = [
        stamp.colour_sw,
        stamp.colour_se,
        stamp.colour_ne,
        stamp.colour_nw,
    ];
    ground_shades(
        tile_x,
        tile_z,
        GroundShades {
            src: "stamp",
            shape: stamp.shape,
            rotation: stamp.rotation,
            texture: stamp.texture,
            overlay: stamp.overlay,
            underlay: stamp.underlay,
            face_colour_a: &colours,
            colours,
            colour2: [
                stamp.colour2_sw,
                stamp.colour2_se,
                stamp.colour2_ne,
                stamp.colour2_nw,
            ],
        },
    );
}

#[cfg(feature = "render-diagnostics")]
pub(super) fn dump_ground_shades(world: &World, level: i32, tile_x: i32, tile_z: i32) {
    use crate::render::diagnostics::{ground_shades, GroundShades};

    let Some(tile) = tile_at(&world.squares, level, tile_x, tile_z) else {
        ground_shades(tile_x, tile_z, GroundShades::NONE);
        return;
    };
    let stamp = tile.overlay_stamp.as_deref();
    if let Some(ground) = tile.ground.as_deref() {
        dump_overlay_ground_shades(tile_x, tile_z, ground, stamp);
        return;
    }
    if let Some(quick) = tile.quick_ground {
        dump_quick_ground_shades(tile_x, tile_z, quick, stamp);
        return;
    }
    if let Some(stamp) = stamp {
        dump_stamp_ground_shades(tile_x, tile_z, stamp);
        return;
    }
    ground_shades(tile_x, tile_z, GroundShades::NONE);
}
