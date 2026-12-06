//! The canvas GPU pipeline: the cached raster texture and the draw/release
//! path that keeps it in sync with a paint's canvas ops.

use dear_imgui_rs::Ui;
use dear_imgui_wgpu::ExternalTextureId;
use frontend_core::scripts::{map_applet_rect, CanvasOps, CanvasRaster};

use crate::game_view::FrameGpu;

use super::PaintOverlay;

pub(crate) struct CanvasGpu {
    pub texture: wgpu::Texture,
    pub tex_id: ExternalTextureId,
    pub w: u32,
    pub h: u32,
}

impl PaintOverlay {
    /// Unregister the cached canvas texture (Stop / owner teardown).
    pub fn release_canvas(&mut self, gpu: &mut dyn FrameGpu) {
        if let Some(cached) = self.canvas_gpu.take() {
            gpu.unregister_texture(cached.tex_id);
        }
        self.last_ops.clear();
        self.last_dirty = None;
        self.canvas_dest = None;
        self.canvas_dirty = None;
    }

    /// Draw this frame's canvas ops over the applet, uploading a fresh
    /// raster when the ops or texture size changed. Releases the cached
    /// texture when the paint carries no canvas ops.
    pub(super) fn draw_canvas(
        &mut self,
        ui: &Ui,
        gpu: Option<&mut dyn FrameGpu>,
        canvas_ops: Option<CanvasOps<'_>>,
        min: [f32; 2],
        size: [f32; 2],
    ) {
        let Some(canvas_ops) = canvas_ops else {
            self.release_or_clear(gpu);
            return;
        };
        let ops_unchanged = self.last_ops.same_as(canvas_ops);
        let dirty = if ops_unchanged {
            self.last_dirty
        } else {
            canvas_ops.dirty_bounds().inspect(|arr| {
                self.last_dirty = Some(*arr);
            })
        };
        let Some([dx, dy, dw, dh]) = dirty else {
            self.release_or_clear(gpu);
            return;
        };
        self.canvas_dirty = Some([dx, dy, dw, dh]);
        let dest = map_applet_rect(min, size, dx, dy, dw, dh);
        self.canvas_dest = Some(dest);
        let Some(gpu) = gpu else {
            if !ops_unchanged {
                self.last_ops.store(canvas_ops);
            }
            return;
        };
        let reuse_tex = ops_unchanged && self.canvas_gpu.is_some();
        if !reuse_tex {
            if let Some(raster) = canvas_ops.rasterize() {
                #[cfg(test)]
                {
                    self.rasterize_calls = self.rasterize_calls.saturating_add(1);
                }
                self.sync_canvas_texture(gpu, &raster, canvas_ops);
            }
        }
        if let Some(cached) = &self.canvas_gpu {
            let dl = ui.get_window_draw_list();
            dl.add_image(
                cached.tex_id.texture_id(),
                [dest[0], dest[1]],
                [dest[0] + dest[2], dest[1] + dest[3]],
                [0.0, 0.0],
                [1.0, 1.0],
                [1.0, 1.0, 1.0, 1.0],
            );
        }
    }

    /// Release the cached GPU texture, or clear the cached ops when this
    /// frame has no GPU.
    fn release_or_clear(&mut self, gpu: Option<&mut dyn FrameGpu>) {
        if let Some(gpu) = gpu {
            self.release_canvas(gpu);
        } else {
            self.last_ops.clear();
            self.last_dirty = None;
        }
    }

    fn sync_canvas_texture(
        &mut self,
        gpu: &mut dyn FrameGpu,
        raster: &CanvasRaster,
        ops: CanvasOps<'_>,
    ) {
        let reuse = self.last_ops.same_as(ops)
            && self
                .canvas_gpu
                .as_ref()
                .is_some_and(|c| c.w == raster.width() && c.h == raster.height());
        if reuse {
            return;
        }
        self.last_ops.store(ops);
        if self
            .canvas_gpu
            .as_ref()
            .is_some_and(|c| c.w != raster.width() || c.h != raster.height())
        {
            if let Some(old) = self.canvas_gpu.take() {
                gpu.unregister_texture(old.tex_id);
            }
        }
        self.create_canvas_texture(gpu, raster);
        self.write_canvas_raster(gpu, raster);
        #[cfg(test)]
        {
            self.upload_calls = self.upload_calls.saturating_add(1);
        }
    }

    /// Create the canvas texture once, matching `raster`'s size. A stale
    /// texture of a different size was already unregistered by the caller.
    fn create_canvas_texture(&mut self, gpu: &mut dyn FrameGpu, raster: &CanvasRaster) {
        if self.canvas_gpu.is_none() {
            let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
                label: Some("274 script canvas"),
                size: wgpu::Extent3d {
                    width: raster.width().max(1),
                    height: raster.height().max(1),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let tex_id = gpu.register_texture(&view);
            self.canvas_gpu = Some(CanvasGpu {
                texture,
                tex_id,
                w: raster.width().max(1),
                h: raster.height().max(1),
            });
        }
    }

    /// Upload `raster`'s pixels into the cached canvas texture.
    fn write_canvas_raster(&mut self, gpu: &mut dyn FrameGpu, raster: &CanvasRaster) {
        let cached = self.canvas_gpu.as_ref().expect("canvas texture");
        gpu.queue().write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &cached.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            raster.rgba(),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * raster.width().max(1)),
                rows_per_image: Some(raster.height().max(1)),
            },
            wgpu::Extent3d {
                width: raster.width().max(1),
                height: raster.height().max(1),
                depth_or_array_layers: 1,
            },
        );
    }
}
