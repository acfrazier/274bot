use std::sync::atomic::Ordering;
use std::sync::Arc;

use super::ctx::logical_texture_bytes;
use super::overlay::{
    fill_draw_area_rgba, fill_minimap_rgba, scene_overlay_changed, ChromeUploadMask,
};
use super::workspace::{GPU_HEADS, GPU_SCENE_LOCK, SCENE_VERTEX_BYTES};
use super::{GpuBackend, FRAME_H, FRAME_W, MINIMAP_H, MINIMAP_W, SCENE_H, SCENE_W};
use crate::render::backend::present::PresentSubmit;
use crate::render::backend::{
    CaptureGeometry, FrameKind, FrameOutput, PresentTarget, RenderFault, TextureHandle,
};
use crate::render::budget::RenderBytes;
use crate::render::Renderer;

impl GpuBackend {
    pub(super) fn present_target(&self) -> PresentTarget {
        PresentTarget {
            device: self.context.device.clone(),
            queue: self.context.queue.clone(),
            view: self.present_view.clone(),
            geometry: CaptureGeometry::new(FRAME_W, FRAME_H),
            gate: Arc::clone(&self.present_gate),
        }
    }

    fn clear_and_copy_scene(&mut self, write: usize) {
        let mut copy_encoder =
            self.context
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("r274 frame copy encoder"),
                });
        {
            let _pass = copy_encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("r274 frame clear"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.frame_views[write],
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
        }
        if self.last_kind == FrameKind::Title {
            self.scene_ready = false;
        }
        if self.scene_ready {
            copy_encoder.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.scene_texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyTextureInfo {
                    texture: &self.frame_textures[write],
                    mip_level: 0,
                    origin: wgpu::Origin3d { x: 4, y: 4, z: 0 },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::Extent3d {
                    width: SCENE_W,
                    height: SCENE_H,
                    depth_or_array_layers: 1,
                },
            );
        }
        self.context.queue.submit([copy_encoder.finish()]);
    }

    fn maybe_upload_chrome(&mut self, r: &Renderer) {
        let bytes_per_row = (FRAME_W * 4).div_ceil(256) * 256;
        let overlay_changed = self.chrome_uploaded
            && scene_overlay_changed(
                &r.draw_area,
                &self.overlay_coverage,
                &self.chrome_rgba,
                bytes_per_row,
                self.scene_ready,
            );
        let punch_minimap = self.minimap_live
            || (overlay_changed && !self.chrome_upload_pending && self.minimap_held);
        if !self.chrome_upload_pending && !overlay_changed {
            return;
        }
        fill_draw_area_rgba(
            &r.draw_area,
            &self.overlay_coverage,
            ChromeUploadMask {
                scene_ready: self.scene_ready,
                punch_minimap,
            },
            bytes_per_row,
            &mut self.chrome_rgba,
        );
        self.context.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.chrome_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &self.chrome_rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: Some(FRAME_H),
            },
            wgpu::Extent3d {
                width: FRAME_W,
                height: FRAME_H,
                depth_or_array_layers: 1,
            },
        );
        self.chrome_upload_count += 1;
        self.chrome_uploaded = true;
        self.chrome_upload_pending = false;
        if !punch_minimap {
            self.minimap_held = false;
        }
    }

    fn maybe_upload_minimap(&mut self, r: &Renderer) {
        if !self.minimap_live {
            return;
        }
        let Some(map) = r.area_map.as_ref() else {
            return;
        };
        let bytes_per_row = (MINIMAP_W * 4).div_ceil(256) * 256;
        fill_minimap_rgba(map, bytes_per_row, &mut self.minimap_rgba);
        self.context.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.minimap_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &self.minimap_rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: Some(MINIMAP_H),
            },
            wgpu::Extent3d {
                width: MINIMAP_W,
                height: MINIMAP_H,
                depth_or_array_layers: 1,
            },
        );
        self.minimap_upload_count += 1;
        self.minimap_held = true;
    }

    fn composite_frame_layers(
        &self,
        write: usize,
        composite_minimap: bool,
    ) -> wgpu::CommandEncoder {
        let mut chrome_encoder =
            self.context
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("r274 chrome encoder"),
                });
        if self.scene_ready {
            self.composite_nav_overlay(
                &mut chrome_encoder,
                &self.frame_views[write],
                (4.0, 4.0, SCENE_W as f32, SCENE_H as f32),
            );
        }
        {
            let mut pass = chrome_encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("r274 chrome composite pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.frame_views[write],
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.context.chrome_pipeline);
            pass.set_bind_group(0, &self.chrome_bind_group, &[]);
            pass.set_vertex_buffer(0, self.chrome_vertex_buf.slice(..));
            pass.draw(0..6, 0..1);
            if composite_minimap {
                pass.set_bind_group(0, &self.minimap_bind_group, &[]);
                pass.set_vertex_buffer(0, self.minimap_vertex_buf.slice(..));
                pass.draw(0..6, 0..1);
            }
        }
        chrome_encoder
    }

    fn present_frame(&mut self, write: usize, encoder: wgpu::CommandEncoder) -> FrameOutput {
        let submission = self.present_gate.submit_present(
            &self.context.queue,
            encoder,
            &self.frame_textures[write],
            &self.present_texture,
            self.scene_ready,
        );
        let fault = match submission {
            PresentSubmit::Fresh(token) => {
                self.present_slot = write;
                self.last_present_token = Some(token);
                self.last_present_valid = self.scene_ready;
                return FrameOutput::Texture(TextureHandle::presented(
                    self.present_target(),
                    token,
                    self.scene_ready,
                    self.last_render_fault,
                ));
            }
            PresentSubmit::Busy => RenderFault::PresentContended,
            PresentSubmit::IdentityExhausted => RenderFault::PresentIdentityExhausted,
            PresentSubmit::Retired => RenderFault::PresentRetired,
        };
        self.last_render_fault = Some(fault);
        FrameOutput::Texture(TextureHandle::nonfresh(
            self.present_target(),
            self.last_present_token,
            self.last_present_valid,
            self.last_render_fault,
        ))
    }

    pub(super) fn run_finish_stage(&mut self, r: &mut Renderer) -> FrameOutput {
        if let Some(fault) = self.last_render_fault {
            return FrameOutput::Texture(TextureHandle::nonfresh(
                self.present_target(),
                self.last_present_token,
                self.last_present_valid,
                Some(fault),
            ));
        }
        let write = 1 - self.present_slot;
        self.clear_and_copy_scene(write);
        self.maybe_upload_chrome(r);
        self.maybe_upload_minimap(r);
        let composite_minimap = self.minimap_live || self.minimap_held;
        let encoder = self.composite_frame_layers(write, composite_minimap);
        self.present_frame(write, encoder)
    }

    fn fixed_gpu_storage_bytes(&self) -> (usize, usize) {
        let fixed_textures = [
            &self.scene_texture,
            &self.frame_textures[0],
            &self.frame_textures[1],
            &self.present_texture,
            &self.chrome_texture,
            &self.minimap_texture,
        ]
        .into_iter()
        .map(logical_texture_bytes)
        .fold(0usize, usize::saturating_add);
        let fixed_buffers = [
            self.chrome_vertex_buf.size(),
            self.minimap_vertex_buf.size(),
        ]
        .into_iter()
        .map(|bytes| usize::try_from(bytes).expect("GPU buffer sizes fit usize"))
        .fold(0usize, usize::saturating_add);
        (fixed_textures, fixed_buffers)
    }

    fn shared_context_render_bytes(&self) -> (usize, usize, usize) {
        let assets = self
            .context
            .assets
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let (context_cpu, context_gpu) = assets.render_bytes();
        drop(assets);
        let scene_vertices = SCENE_VERTEX_BYTES.load(Ordering::Acquire);
        (context_cpu, context_gpu, scene_vertices)
    }

    pub(super) fn collect_render_bytes(&self) -> RenderBytes {
        let (fixed_textures, fixed_buffers) = self.fixed_gpu_storage_bytes();
        let (context_cpu, context_gpu, scene_vertices) = self.shared_context_render_bytes();
        let nav_target = self
            .nav_target
            .as_ref()
            .map(|target| logical_texture_bytes(&target._texture))
            .unwrap_or_default();
        let scene_uniforms = usize::from(scene_vertices != 0) * 16;
        RenderBytes {
            capture: self.scene_mesh.retained_bytes(),
            nav_vertices: self.nav_mesh.vertices_capacity_bytes(),
            nav_quads: self.nav_mesh.quads_capacity_bytes(),
            nav_edges: self.nav_mesh.edges_capacity_bytes(),
            gpu_fixed_textures: fixed_textures,
            gpu_fixed_buffers: fixed_buffers,
            gpu_vertex_live: scene_vertices,
            gpu_vertex_retired: 0,
            gpu_nav_target: nav_target,
            gpu_nav_vertices: self
                .nav_target
                .as_ref()
                .map_or(0, |target| target.vertex_capacity),
            gpu_retained_present: self.present_gate.retained_present_bytes(),
            gpu_upload_scratch: self
                .chrome_rgba
                .capacity()
                .saturating_add(self.minimap_rgba.capacity())
                .saturating_add(self.overlay_coverage.capacity()),
            context_cpu: context_cpu
                + std::mem::size_of_val(&GPU_SCENE_LOCK)
                + std::mem::size_of_val(&GPU_HEADS),
            context_gpu: context_gpu + scene_uniforms,
            scalar_state: std::mem::size_of::<Self>(),
            ..RenderBytes::default()
        }
    }
}
