//! One acquired frame: UI encoding, promoted-capture readback staging and
//! the pending readback poll.

use std::time::Instant;

use dear_imgui_rs::render::PendingFrame;
use dear_imgui_wgpu as imgui_wgpu;
use frontend_core::lock_order::Mutex;

use client_adapter::render::backend::{
    begin_window_readback, CaptureGeometry, PendingWindowReadback, ReadbackPermit,
};

use super::capture::{map_readback_error, CaptureError, CaptureStamp};
use super::error::PanelError;
use super::gpu::make_offscreen;
use super::shot_state::ShotState;

/// One pending staging readback; the copy is recorded in the encoder and
/// the bytes land after submit + poll.
pub(super) struct PendingCapture {
    pub(super) pending: PendingWindowReadback,
    pub(super) format: wgpu::TextureFormat,
}

pub(super) fn poll_pending_capture(
    pending: &mut Option<PendingCapture>,
    shots: &Mutex<ShotState>,
) -> bool {
    let result = match pending.as_mut() {
        Some(capture) => capture.pending.poll(Instant::now()),
        None => return false,
    };
    match result {
        Ok(None) => false,
        Ok(Some(completed)) => {
            let Some(capture) = pending.take() else {
                return false;
            };
            let (mut rgba, geometry, permit) = completed.into_parts();
            normalize_rgba(&mut rgba, capture.format);
            let mut shots = shots_lock(shots);
            let completion =
                shots.complete_active(geometry.width(), geometry.height(), rgba, permit);
            if let Err(error) = completion {
                shots.fail_active(error);
            }
            true
        }
        Err(error) => {
            pending.take();
            shots_lock(shots).fail_active(map_readback_error(error));
            true
        }
    }
}

fn normalize_rgba(rgba: &mut [u8], format: wgpu::TextureFormat) {
    if matches!(
        format,
        wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
    ) {
        for pixel in rgba.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
    }
}

/// One frame's acquired surface state, normalized from
/// [`wgpu::CurrentSurfaceTexture`] for the production draw path:
/// [`AcquiredFrame::Presentable`] for `Success`/`Suboptimal`, and
/// [`AcquiredFrame::Occluded`] for a surface that cannot present.
pub(super) enum AcquiredFrame<'a> {
    /// A presentable swapchain image: the UI blits onto it, and the caller
    /// presents it after submission.
    Presentable(&'a wgpu::Texture),
    /// The surface is occluded: no image exists this frame, so a promoted
    /// capture rasterizes offscreen and nothing is blitted or presented.
    Occluded,
}

/// Normalize surface acquisition; the caller reconciles uploads before retrying.
pub(super) fn acquired_surface_frame(
    surface_frame: &wgpu::CurrentSurfaceTexture,
) -> Result<Option<AcquiredFrame<'_>>, PanelError> {
    match surface_frame {
        wgpu::CurrentSurfaceTexture::Success(frame)
        | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => {
            Ok(Some(AcquiredFrame::Presentable(&frame.texture)))
        }
        wgpu::CurrentSurfaceTexture::Occluded => Ok(Some(AcquiredFrame::Occluded)),
        wgpu::CurrentSurfaceTexture::Lost
        | wgpu::CurrentSurfaceTexture::Outdated
        | wgpu::CurrentSurfaceTexture::Timeout => Ok(None),
        wgpu::CurrentSurfaceTexture::Validation => Err(PanelError::SurfaceValidation),
    }
}

/// GUI processing can stage CPU pixmaps and other texture uploads before
/// acquisition. Submit them even when no UI draw follows, so wgpu can retire
/// their staging buffers instead of retaining them until a visible frame.
fn submit_queued_uploads(queue: &wgpu::Queue) {
    queue.submit([]);
}

/// What one acquired frame recorded. `Skipped` (occluded, no promoted capture) allocates no
/// target and presents nothing; queued uploads still submit. `Submitted` is polled after present.
pub(super) enum FrameSubmission {
    Skipped,
    Submitted,
}

/// The device, queue and surface facts one frame is encoded and submitted with.
pub(super) struct GpuFrame<'a> {
    pub(super) device: &'a wgpu::Device,
    pub(super) queue: &'a wgpu::Queue,
    pub(super) clear_color: wgpu::Color,
    pub(super) desc: &'a wgpu::SurfaceConfiguration,
    pub(super) offscreen: Option<&'a wgpu::Texture>,
}

/// The shot state, pending readback and paint identity a frame may capture into.
pub(super) struct CaptureOwners<'a> {
    pub(super) shots: &'a Mutex<ShotState>,
    pub(super) pending: &'a mut Option<PendingCapture>,
    pub(super) paint_sequence: Option<u64>,
}

/// Draw/capture path for one acquired frame: rasterizes into `target` and blits onto the
/// presentable image when there is one. Draw, blit, and any promoted capture copy share one
/// submission on the same queue.
///
/// Target: the persistent offscreen when the backend keeps one, else the acquired image, else a
/// one-off offscreen dropped with this frame so `COPY_SRC` backends keep no second framebuffer.
/// An occluded frame with nothing promoted returns `Skipped` before any allocation, draw, or
/// readback, still flushing queued uploads. The readback is polled after presentation so a slow
/// map never holds the drawable.
pub(super) fn submit_acquired_frame(
    renderer: &mut imgui_wgpu::WgpuRenderer,
    frame: PendingFrame<'_>,
    gpu: GpuFrame<'_>,
    acquired: AcquiredFrame<'_>,
    capture: CaptureOwners<'_>,
) -> Result<FrameSubmission, PanelError> {
    let GpuFrame {
        device,
        queue,
        clear_color,
        desc,
        offscreen,
    } = gpu;
    let CaptureOwners {
        shots,
        pending,
        paint_sequence,
    } = capture;
    let present_dest = match acquired {
        AcquiredFrame::Presentable(image) => Some(image),
        AcquiredFrame::Occluded => None,
    };
    if present_dest.is_none()
        && !shots
            .lock()
            .expect("shots lock is never poisoned")
            .capture_pending()
    {
        let _ = renderer
            .reconcile_frame(frame)
            .map_err(PanelError::FramePrepare)?;
        submit_queued_uploads(queue);
        return Ok(FrameSubmission::Skipped);
    }
    let one_off;
    let target = match offscreen {
        Some(existing) => existing,
        None => match present_dest {
            Some(image) => image,
            None => {
                one_off = make_offscreen(device, desc);
                &one_off
            }
        },
    };
    let blit_dest = present_dest.filter(|_| offscreen.is_some());
    let mut encoder = encode_ui_frame(device, renderer, frame, clear_color, target)?;
    if let Some(dest) = blit_dest {
        blit_texture(&mut encoder, target, dest);
    }
    queue.submit(Some(encoder.finish()));
    stage_promoted_readback(PromotedStaging {
        device,
        queue,
        desc,
        shots,
        pending,
        paint_sequence,
        target,
    });
    Ok(FrameSubmission::Submitted)
}

struct PromotedStaging<'a> {
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    desc: &'a wgpu::SurfaceConfiguration,
    shots: &'a Mutex<ShotState>,
    pending: &'a mut Option<PendingCapture>,
    paint_sequence: Option<u64>,
    target: &'a wgpu::Texture,
}

fn shots_lock(shots: &Mutex<ShotState>) -> impl std::ops::DerefMut<Target = ShotState> + '_ {
    shots.lock().expect("shots lock is never poisoned")
}

fn stage_promoted_readback(s: PromotedStaging<'_>) {
    if s.pending.is_some() {
        return;
    }
    let Some(paint_sequence) = s.paint_sequence else {
        shots_lock(s.shots).refuse_capture_sequence();
        return;
    };
    let geometry = CaptureGeometry::new(s.desc.width, s.desc.height);
    let reservation =
        shots_lock(s.shots).reserve_next_readback(geometry, Instant::now(), paint_sequence);
    let Ok(Some(permit)) = reservation else {
        return;
    };
    stage_admitted_readback(s, paint_sequence, permit);
}

fn stage_admitted_readback(s: PromotedStaging<'_>, paint_sequence: u64, permit: ReadbackPermit) {
    let PromotedStaging {
        device,
        queue,
        shots,
        pending,
        target,
        ..
    } = s;
    let staging_check = shots_lock(shots).validate_active_actor_for_staging();
    if let Err(error) = staging_check {
        reject_staging(shots, permit, error);
        return;
    }
    let stamp = CaptureStamp {
        paint_sequence,
        #[cfg(feature = "render-diagnostics")]
        pixel_roi: client_adapter::render::diagnostics::snapshot_shot_bind(),
    };
    let attach_result = shots_lock(shots).attach_capture_stamp(stamp);
    if let Err(error) = attach_result {
        reject_staging(shots, permit, error);
        return;
    }
    match begin_window_readback(device, queue, target, permit) {
        Ok(readback) => finish_promoted_readback(shots, pending, readback, target),
        Err((error, permit)) => reject_staging(shots, permit, map_readback_error(error)),
    }
}

fn reject_staging(shots: &Mutex<ShotState>, permit: ReadbackPermit, error: CaptureError) {
    drop(permit);
    shots_lock(shots).fail_active(error);
}

fn finish_promoted_readback(
    shots: &Mutex<ShotState>,
    pending: &mut Option<PendingCapture>,
    readback: PendingWindowReadback,
    target: &wgpu::Texture,
) {
    let release_result = shots_lock(shots).release_actor_consumer_after_staging();
    if let Err(error) = release_result {
        drop(readback);
        shots_lock(shots).fail_active(error);
        return;
    }
    *pending = Some(PendingCapture {
        pending: readback,
        format: target.format(),
    });
}

fn encode_ui_frame(
    device: &wgpu::Device,
    renderer: &mut imgui_wgpu::WgpuRenderer,
    frame: PendingFrame<'_>,
    clear_color: wgpu::Color,
    target: &wgpu::Texture,
) -> Result<wgpu::CommandEncoder, PanelError> {
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("Render Encoder"),
    });
    {
        let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Render Pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(clear_color),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        renderer
            .render(
                frame,
                &mut rpass,
                imgui_wgpu::FramebufferExtent::from_texture(target),
            )
            .map_err(PanelError::Render)?;
    }
    Ok(encoder)
}

fn blit_texture(encoder: &mut wgpu::CommandEncoder, src: &wgpu::Texture, dest: &wgpu::Texture) {
    encoder.copy_texture_to_texture(
        wgpu::TexelCopyTextureInfo {
            texture: src,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyTextureInfo {
            texture: dest,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::Extent3d {
            width: src.width(),
            height: src.height(),
            depth_or_array_layers: 1,
        },
    );
}
