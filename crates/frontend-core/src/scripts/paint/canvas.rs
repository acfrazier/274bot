//! The canvas half of a paint frame: its operations as a borrowed view,
//! the rasterizer's output and a reusable cache of the last drawn canvas.

use script::canvas;
use script::canvas::CanvasOp;

/// A paint frame's canvas operations.
#[derive(Debug, Clone, Copy)]
pub struct CanvasOps<'a>(pub(crate) &'a [CanvasOp]);

impl<'a> CanvasOps<'a> {
    /// No operations.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The applet-space rectangle `[x, y, w, h]` the operations touch.
    pub fn dirty_bounds(&self) -> Option<[i32; 4]> {
        #[cfg(feature = "canvas-raster")]
        {
            canvas::dirty_bounds(self.0).map(|d| [d.x, d.y, d.w, d.h])
        }
        #[cfg(not(feature = "canvas-raster"))]
        {
            None
        }
    }

    /// Rasterize the operations (bounded; `None` past the operation limit
    /// or with nothing to draw).
    pub fn rasterize(&self) -> Option<CanvasRaster> {
        #[cfg(feature = "canvas-raster")]
        {
            canvas::rasterize(self.0).map(|raster| CanvasRaster {
                x: raster.x,
                y: raster.y,
                width: raster.w,
                height: raster.h,
                rgba: raster.rgba,
            })
        }
        #[cfg(not(feature = "canvas-raster"))]
        {
            None
        }
    }
}

/// A rasterized canvas: an RGBA8 image placed in applet space.
#[derive(Debug)]
pub struct CanvasRaster {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl CanvasRaster {
    /// The applet-space left edge.
    pub fn x(&self) -> i32 {
        self.x
    }

    /// The applet-space top edge.
    pub fn y(&self) -> i32 {
        self.y
    }

    /// The width in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// The height in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// The RGBA8 pixels, row-major.
    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }
}

/// The canvas operations a front end drew last, kept to skip an unchanged
/// re-raster. Its buffer is reused, so a steady canvas allocates nothing.
#[derive(Debug, Default)]
pub struct CanvasCache(Vec<CanvasOp>);

impl CanvasCache {
    /// Whether `ops` are the operations drawn last.
    pub fn same_as(&self, ops: CanvasOps<'_>) -> bool {
        self.0.as_slice() == ops.0
    }

    /// Remember `ops` as drawn.
    pub fn store(&mut self, ops: CanvasOps<'_>) {
        super::super::util::refill(&mut self.0, ops.0);
    }

    /// Forget the last canvas.
    pub fn clear(&mut self) {
        self.0.clear();
    }
}

/// Map an applet-space rectangle onto a game image drawn at `min` with
/// `size`: the screen rectangle `[x, y, w, h]`.
pub fn map_applet_rect(min: [f32; 2], size: [f32; 2], x: i32, y: i32, w: i32, h: i32) -> [f32; 4] {
    canvas::map_applet_rect(min, size, x, y, w, h)
}
