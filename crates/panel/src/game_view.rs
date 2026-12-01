//! Game Image: RGBA8 765×503 texture filled from the mailbox's taken
//! `FrameOutput`s.
//!
//! The client paints a 765×503 applet (`client::APPLET_W/H`); the panel keeps
//! the texture at exactly that size and lets the Image widget scale it.
//!
//! Two consume paths (the shared-device seam): the CPU backend's `PixMap`
//! frames upload into the panel-owned texture; the GPU backend's `Texture`
//! frames register the client's frame-texture view directly with the ImGui
//! renderer — the client renders on the panel's injected device, so the
//! frame never round-trips through the CPU. `frame_pixels` keeps the
//! read-back fallback for consumers that still want CPU pixels.

use crate::window::Gpu;
use client::graphics::PixMap;
use client::render::backend::{
    ConsumerFrame, ConsumerRegistration, FrameOutput, ReadbackError, TextureHandle,
};
use dear_imgui_rs::TextureId;
use frontend_core::surface::{FrameStamp, PresentedFrame};

/// Applet draw size the client always paints (never DPI-scaled).
pub const APPLET_W: u32 = 765;
pub const APPLET_H: u32 = 503;

#[cfg(feature = "render-diagnostics")]
fn registration_binding(
    registration: u64,
    slot: u64,
    head_generation: u64,
    mailbox_sequence: u64,
) -> serde_json::Value {
    serde_json::json!({
        "schema": "render-present-binding-v1",
        "registration": registration,
        "slot": slot,
        "head_generation": head_generation,
        "mailbox_sequence": mailbox_sequence,
    })
}

/// The panel window's GPU calls the game-view texture paths need, abstracted
/// so the consume path is unit-testable without a full ImGui renderer (the
/// `Texture`-frame tests drive a recording registrar on a headless device).
pub trait FrameGpu {
    fn device(&self) -> &wgpu::Device;
    fn queue(&self) -> &wgpu::Queue;
    fn register_texture(&mut self, texture: &wgpu::Texture, view: &wgpu::TextureView) -> TextureId;
    fn unregister_texture(&mut self, tex_id: TextureId);
}

impl FrameGpu for Gpu<'_> {
    fn device(&self) -> &wgpu::Device {
        Gpu::device(self)
    }
    fn queue(&self) -> &wgpu::Queue {
        Gpu::queue(self)
    }
    fn register_texture(&mut self, texture: &wgpu::Texture, view: &wgpu::TextureView) -> TextureId {
        Gpu::register_texture(self, texture, view)
    }
    fn unregister_texture(&mut self, tex_id: TextureId) {
        Gpu::unregister_texture(self, tex_id)
    }
}

/// Game texture registered with the ImGui renderer. A new view owns only a
/// 1×1 empty placeholder; the APPLET_W×APPLET_H CPU texture is lazy and the
/// Image widget's display size remains independent of the backing texture.
pub struct GameView {
    pub tex_id: TextureId,
    /// A 1×1 empty placeholder avoids allocating a full upload texture for GPU-only views.
    placeholder: wgpu::Texture,
    placeholder_view: wgpu::TextureView,
    /// Allocated lazily when a CPU frame is actually presented.
    cpu_owner: Option<CpuOwner>,
    rgba: Option<Vec<u8>>,
    /// Which texture `tex_id` currently names: the panel-owned `texture`
    /// (the CPU/upload path) or a client's frame texture (the shared GPU
    /// path). wgpu handles compare by id, so re-registration happens only
    /// on a mode switch or a new client frame texture (a slot restart).
    bound: Bound,
    presented_stamp: Option<FrameStamp>,
    capture_registration: Option<(FrameStamp, ConsumerRegistration)>,
    /// `BOT_DEBUG` / unit-test counters for present routing.
    pub present_stats: PresentStats,
}

struct CpuOwner {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

/// Which texture the view's `tex_id` names. `Client` holds the client's
/// frame texture (a cheap clone) so the direct-bind path detects a new
/// client texture without re-registering every frame.
#[derive(Clone, PartialEq)]
enum Bound {
    /// The panel-owned `texture`, registered by [`GameView::init`] (and
    /// re-registered after a GPU-frame spell).
    Owned,
    /// A client's frame texture (the shared-device seam), registered
    /// directly into the ImGui renderer.
    Client(wgpu::Texture),
}

/// `BOT_DEBUG=1` present counters for one [`GameView`] (rail tile or game pane).
#[derive(Clone, Copy, Debug, Default)]
pub struct PresentStats {
    pub pixmap: u64,
    pub tex: u64,
    pub bind_noop: u64,
    pub bind_rereg: u64,
}

impl GameView {
    /// Create and register the empty placeholder. The 765×503 RGBA8 CPU
    /// texture is created only if a CPU frame is presented. Call once from
    /// the first frame, when `gpu.device()` is live.
    pub fn init(gpu: &mut impl FrameGpu) -> Self {
        let placeholder = gpu.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("274 game image placeholder"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let placeholder_view = placeholder.create_view(&wgpu::TextureViewDescriptor::default());
        gpu.queue().write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &placeholder,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            // Match the old zero-initialized, not-yet-uploaded applet texture.
            &[0, 0, 0, 0],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let tex_id = gpu.register_texture(&placeholder, &placeholder_view);
        Self {
            tex_id,
            placeholder,
            placeholder_view,
            cpu_owner: None,
            rgba: None,
            bound: Bound::Owned,
            presented_stamp: None,
            capture_registration: None,
            present_stats: PresentStats::default(),
        }
    }

    /// Route a taken frame to the view: `PixMap` (CPU backend) frames
    /// upload into the panel-owned texture; `Texture` (GPU backend) frames
    /// bind the client's frame-texture view directly. The GPU arm never
    /// reads the frame back — the client and panel share one device.
    pub fn present(&mut self, gpu: &mut impl FrameGpu, frame: FrameOutput) {
        if !frame.is_fresh() {
            return;
        }
        self.present_output(gpu, frame);
        self.presented_stamp = None;
        self.capture_registration = None;
    }

    fn present_output(&mut self, gpu: &mut impl FrameGpu, frame: FrameOutput) {
        match frame {
            FrameOutput::PixMap(pix) => {
                self.present_stats.pixmap += 1;
                let n = (APPLET_W * APPLET_H) as usize;
                let pixels = if pix.width == APPLET_W as i32
                    && pix.height == APPLET_H as i32
                    && pix.pixels.len() >= n
                {
                    bytemuck::cast_slice(&pix.pixels[..n])
                } else {
                    &[]
                };
                self.upload(gpu, pixels);
            }
            FrameOutput::Texture(handle) => {
                self.present_stats.tex += 1;
                self.bind(gpu, &handle);
            }
            FrameOutput::Refused(_) => {}
        }
    }
    /// Present the exact mailbox envelope. A retained GPU frame binds the
    /// consumer's immutable view, never the producer's newer mutable view.
    pub fn present_stamped(
        &mut self,
        gpu: &mut impl FrameGpu,
        frame: PresentedFrame,
        retained: Option<&ConsumerFrame>,
    ) {
        let stamp = *frame.stamp();
        if let Some(retained) = retained {
            self.present_stats.tex += 1;
            self.bind_view(gpu, retained.display_view());
        } else {
            self.present_output(gpu, frame.into_output());
        }
        self.presented_stamp = Some(stamp);
    }

    pub fn presented_stamp(&self) -> Option<FrameStamp> {
        self.presented_stamp
    }

    /// Establish the singleton consumer before accepting a GPU proof. Its
    /// first offer necessarily belongs to a later successful producer paint.
    pub fn try_capture_frame(
        &mut self,
        frame: &PresentedFrame,
    ) -> Result<Option<ConsumerFrame>, ReadbackError> {
        let stamp = *frame.stamp();
        if !stamp.has_valid_scene() {
            return Err(ReadbackError::InvalidScene);
        }
        let FrameOutput::Texture(handle) = frame.output() else {
            return if stamp.present_token().is_none() {
                Ok(None)
            } else {
                Err(ReadbackError::StalePresent)
            };
        };
        if self
            .capture_registration
            .as_ref()
            .is_none_or(|(registered, _)| registered.head() != stamp.head())
        {
            self.capture_registration = None;
            self.capture_registration = Some((stamp, handle.try_register_consumer()?));
            #[cfg(feature = "render-diagnostics")]
            if let Some((registered, registration)) = self.capture_registration.as_ref() {
                eprintln!(
                    "render_present_binding={}",
                    registration_binding(
                        registration.diagnostic_key(),
                        registered.head().slot().incarnation().get(),
                        registered.head().generation().get(),
                        registered.mailbox_sequence(),
                    ),
                );
            }
            return Err(ReadbackError::Busy);
        }
        let (_, registration) = self
            .capture_registration
            .as_ref()
            .expect("registered above");
        let retained = registration.try_take_frame()?.ok_or(ReadbackError::Busy)?;
        if Some(retained.present_token()) != stamp.present_token() {
            return Err(ReadbackError::StalePresent);
        }
        if !retained.has_valid_scene() {
            return Err(ReadbackError::InvalidScene);
        }
        Ok(Some(retained))
    }

    /// Called only after a non-retained view has replaced the registered
    /// consumer view, so a displayed texture cannot outlive its budget owner.
    pub fn release_capture_registration(&mut self) {
        self.capture_registration = None;
    }

    /// Direct-bind a client GPU frame (the shared-device seam): register
    /// the client's frame-texture view with the ImGui renderer instead of
    /// reading it back, and make the Image draw it. Re-registers only when
    /// the underlying client texture changes — a stable present texture
    /// from the GPU backend makes the per-frame case a no-op. A
    /// transition unregisters the texture the view last drew, so the
    /// renderer's texture cache stays bounded across slot restarts.
    pub fn bind(&mut self, gpu: &mut impl FrameGpu, handle: &TextureHandle) {
        self.bind_view(gpu, handle.display_view());
    }

    fn bind_view(&mut self, gpu: &mut impl FrameGpu, view: &wgpu::TextureView) {
        let texture = view.texture();
        if matches!(&self.bound, Bound::Client(held) if held == texture) {
            self.present_stats.bind_noop += 1;
            #[cfg(feature = "render-diagnostics")]
            client::render::diagnostics::note_gpu_texture_held();
            return;
        }
        self.present_stats.bind_rereg += 1;
        #[cfg(feature = "render-diagnostics")]
        client::render::diagnostics::note_gpu_texture_changed();
        gpu.unregister_texture(self.tex_id);
        self.tex_id = gpu.register_texture(texture, view);
        self.bound = Bound::Client(texture.clone());
    }

    /// Stop drawing a client's `frame_texture` (GPU→CPU while the slot
    /// still paints). Re-registers the panel-owned texture so ImGui cannot
    /// sample a GPU head that the slot thread is about to drop.
    pub fn unbind_client(&mut self, gpu: &mut impl FrameGpu) {
        if self.bound == Bound::Owned {
            self.presented_stamp = None;
            self.capture_registration = None;
            return;
        }
        gpu.unregister_texture(self.tex_id);
        let (texture, view) = self.owned_texture_view();
        self.tex_id = gpu.register_texture(texture, view);
        self.bound = Bound::Owned;
        self.presented_stamp = None;
        self.capture_registration = None;
    }

    /// Drop this view entirely (draw-off / only-render-selected / leave
    /// the wall). Unregisters the current tex_id and does **not**
    /// re-register the panel-owned 765×503 texture — Metal pads that to
    /// 8 MB, and keeping 49 of them after detach is the leftover GPU
    /// histogram. Consume `self` so the owned texture drops with it.
    pub fn dispose(self, gpu: &mut impl FrameGpu) {
        gpu.unregister_texture(self.tex_id);
    }

    /// Upload packed `0x00RRGGBB` pixels (a `FrameBuf` snapshot) into the
    /// texture. `Gpu` exposes no per-texture sampler choice, so
    /// the Image samples with the renderer's default rather than a pixelated
    /// one. Reuses an RGBA scratch buffer so Poll-rate frames don't allocate.
    pub fn upload(&mut self, gpu: &mut impl FrameGpu, pixels: &[u32]) {
        let was_placeholder = self.cpu_owner.is_none();
        if was_placeholder {
            let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
                label: Some("274 game image"),
                size: wgpu::Extent3d {
                    width: APPLET_W,
                    height: APPLET_H,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_DST
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            self.cpu_owner = Some(CpuOwner { texture, view });
        }
        if self.bound != Bound::Owned || was_placeholder {
            gpu.unregister_texture(self.tex_id);
            let (texture, view) = self.owned_texture_view();
            self.tex_id = gpu.register_texture(texture, view);
            self.bound = Bound::Owned;
        }
        let n = (APPLET_W * APPLET_H) as usize;
        let rgba = self.rgba.get_or_insert_with(|| vec![0u8; n * 4]);
        let packed = &pixels[..n.min(pixels.len())];
        expand_rgba(packed, rgba);
        #[cfg(feature = "render-diagnostics")]
        client::render::diagnostics::complete_cpu_upload(
            packed,
            rgba,
            APPLET_W as i32,
            APPLET_H as i32,
        );
        let texture = &self
            .cpu_owner
            .as_ref()
            .expect("CPU owner initialized")
            .texture;
        gpu.queue().write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(APPLET_W * 4),
                rows_per_image: Some(APPLET_H),
            },
            wgpu::Extent3d {
                width: APPLET_W,
                height: APPLET_H,
                depth_or_array_layers: 1,
            },
        );
    }

    fn owned_texture_view(&self) -> (&wgpu::Texture, &wgpu::TextureView) {
        self.cpu_owner
            .as_ref()
            .map(|owner| (&owner.texture, &owner.view))
            .unwrap_or((&self.placeholder, &self.placeholder_view))
    }
}

/// Pack a `PixMap` frame (the CPU backend) into `0x00RRGGBB` pixels,
/// shape-gated like the old `FrameBuf::snapshot`.
fn pixmap_pixels(pix: &PixMap) -> Vec<u32> {
    let n = (APPLET_W * APPLET_H) as usize;
    let mut out = Vec::with_capacity(n);
    if pix.width == APPLET_W as i32 && pix.height == APPLET_H as i32 && pix.pixels.len() >= n {
        for src in pix.pixels.iter().take(n) {
            out.push(*src as u32);
        }
    }
    out
}

/// Pack a taken [`FrameOutput`] into `0x00RRGGBB` pixels. The `PixMap` arm
/// (the CPU backend) packs the applet directly; the `Texture` arm reads the
/// wgpu frame back — the pre-seam fallback. The panel's consume path
/// ([`GameView::present`]) binds `Texture` frames directly instead, so this
/// is the CPU-pixel path for consumers that still need it.
pub fn frame_pixels(frame: FrameOutput) -> Vec<u32> {
    match frame {
        FrameOutput::PixMap(pix) => pixmap_pixels(&pix),
        FrameOutput::Texture(handle) => {
            let n = (handle.width() as usize) * (handle.height() as usize);
            handle
                .read_back()
                .into_iter()
                .take(n)
                .map(|p| p as u32)
                .collect()
        }
        FrameOutput::Refused(_) => Vec::new(),
    }
}

/// Expand packed `0x00RRGGBB` pixels into RGBA8 bytes with alpha 255.
fn expand_rgba(src: &[u32], dst: &mut [u8]) {
    for (i, p) in src.iter().enumerate() {
        dst[i * 4] = ((*p >> 16) & 0xff) as u8;
        dst[i * 4 + 1] = ((*p >> 8) & 0xff) as u8;
        dst[i * 4 + 2] = (*p & 0xff) as u8;
        dst[i * 4 + 3] = 255;
    }
}
