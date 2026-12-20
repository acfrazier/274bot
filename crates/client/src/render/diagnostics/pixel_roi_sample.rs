use crate::client::client::{APPLET_H, APPLET_W};

use super::pixel_roi::{
    attach_upload, cam_from_live, cave_slot_applet, clear_presented_roi, clear_thread_pixel_roi,
    next_pixel_roi_id, pixel_roi_ids_agree, pixel_roi_proof, pixel_roi_should_sample_impl,
    set_presented_roi, stamp_thread_pixel_roi, take_game_image_arm, take_ui_taken_roi, PackedHist,
    PixelRoiCam, PixelRoiImage, PixelRoiMeta, PixelRoiProof, PixelRoiShotBind, RoiRect, SampleGate,
    CAVE_SLOT_SX0, CAVE_SLOT_SX1, CAVE_SLOT_SY0, CAVE_SLOT_SY1, GAME_IMAGE_CPU, PACKED_PALETTE2,
    PACKED_RGB2, PACKED_ZERO,
};
use super::state::{armed, current_live_cam, frame_no, tracing, PREFIX};

#[derive(Clone, Copy, Debug)]
pub struct PanelUploadPixels<'a> {
    pub packed: &'a [u32],
    pub rgba: &'a [u8],
    pub width: i32,
    pub height: i32,
}

fn clamp_roi(dims: (i32, i32), roi: RoiRect) -> Option<RoiRect> {
    let (width, height) = dims;
    if width <= 0 || height <= 0 {
        return None;
    }
    let x0 = roi.x0.max(0);
    let y0 = roi.y0.max(0);
    let x1 = roi.x1.min(width - 1);
    let y1 = roi.y1.min(height - 1);
    if x0 > x1 || y0 > y1 {
        return None;
    }
    Some(RoiRect { x0, y0, x1, y1 })
}

fn bucket(packed: u32, h: &mut PackedHist) {
    h.n += 1;
    match packed & 0x00ff_ffff {
        PACKED_ZERO => h.zero += 1,
        PACKED_PALETTE2 => h.palette2 += 1,
        PACKED_RGB2 => h.rgb2 += 1,
        _ => h.other += 1,
    }
}

fn slice_roi_hist<T: Copy>(
    pixels: &[T],
    dims: (i32, i32),
    roi: RoiRect,
    to_u32: fn(T) -> u32,
) -> PackedHist {
    let mut h = PackedHist::EMPTY;
    let Some(rect) = clamp_roi(dims, roi) else {
        return h;
    };
    let width = dims.0;
    for y in rect.y0..=rect.y1 {
        let row = (y * width) as usize;
        for x in rect.x0..=rect.x1 {
            let i = row + x as usize;
            if let Some(&p) = pixels.get(i) {
                bucket(to_u32(p), &mut h);
            }
        }
    }
    h
}

fn slice_roi_fp<T: Copy>(
    pixels: &[T],
    dims: (i32, i32),
    roi: RoiRect,
    to_u32: fn(T) -> u32,
) -> u64 {
    let Some(rect) = clamp_roi(dims, roi) else {
        return 0;
    };
    let width = dims.0;
    let mut fp = 0u64;
    let mut i = 1u64;
    for y in rect.y0..=rect.y1 {
        let row = (y * width) as usize;
        for x in rect.x0..=rect.x1 {
            if let Some(&p) = pixels.get(row + x as usize) {
                fp ^= u64::from(to_u32(p)).wrapping_mul(i);
                i = i.wrapping_add(1);
            }
        }
    }
    fp
}

pub fn packed_roi_hist(pixels: &[i32], width: i32, height: i32, roi: RoiRect) -> PackedHist {
    packed_roi_hist_impl(pixels, (width, height), roi)
}

pub(crate) fn packed_roi_hist_impl(pixels: &[i32], dims: (i32, i32), roi: RoiRect) -> PackedHist {
    slice_roi_hist(pixels, dims, roi, |p| p as u32)
}

pub fn packed_u32_roi_hist(pixels: &[u32], width: i32, height: i32, roi: RoiRect) -> PackedHist {
    packed_u32_roi_hist_impl(pixels, (width, height), roi)
}

fn packed_u32_roi_hist_impl(pixels: &[u32], dims: (i32, i32), roi: RoiRect) -> PackedHist {
    slice_roi_hist(pixels, dims, roi, |p| p)
}

fn rgba_packed_at(rgba: &[u8], width: i32, x: i32, y: i32) -> Option<u32> {
    let i = ((y * width + x) as usize) * 4;
    let r = *rgba.get(i)?;
    let g = *rgba.get(i + 1)?;
    let b = *rgba.get(i + 2)?;
    Some((u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b))
}

pub fn rgba_roi_hist(rgba: &[u8], width: i32, height: i32, roi: RoiRect) -> PackedHist {
    rgba_roi_hist_impl(rgba, (width, height), roi)
}

fn rgba_roi_hist_impl(rgba: &[u8], dims: (i32, i32), roi: RoiRect) -> PackedHist {
    let mut h = PackedHist::EMPTY;
    let Some(rect) = clamp_roi(dims, roi) else {
        return h;
    };
    let width = dims.0;
    for y in rect.y0..=rect.y1 {
        for x in rect.x0..=rect.x1 {
            if let Some(packed) = rgba_packed_at(rgba, width, x, y) {
                bucket(packed, &mut h);
            }
        }
    }
    h
}

pub fn packed_roi_fp(pixels: &[i32], width: i32, height: i32, roi: RoiRect) -> u64 {
    packed_roi_fp_impl(pixels, (width, height), roi)
}

fn packed_roi_fp_impl(pixels: &[i32], dims: (i32, i32), roi: RoiRect) -> u64 {
    slice_roi_fp(pixels, dims, roi, |p| p as u32)
}

fn packed_u32_roi_fp(pixels: &[u32], dims: (i32, i32), roi: RoiRect) -> u64 {
    slice_roi_fp(pixels, dims, roi, |p| p)
}

fn roi_samples_rgba(rgba: &[u8], dims: (i32, i32), roi: RoiRect) -> String {
    let Some(rect) = clamp_roi(dims, roi) else {
        return String::new();
    };
    let width = dims.0;
    let mut out = Vec::new();
    'walk: for y in rect.y0..=rect.y1 {
        for x in rect.x0..=rect.x1 {
            let Some(packed) = rgba_packed_at(rgba, width, x, y) else {
                continue;
            };
            out.push(format!("{packed:06x}"));
            if out.len() == 8 {
                break 'walk;
            }
        }
    }
    out.join(",")
}

/// Map the inclusive applet slot through the Game Image rect into PNG
/// framebuffer pixels: the image's logical min/size place the
/// `applet_w`×`applet_h` applet, and its framebuffer scale (HiDPI) maps
/// logical to physical pixels.
pub fn cave_slot_png_roi(
    image: &PixelRoiImage,
    applet_w: f32,
    applet_h: f32,
) -> (i32, i32, i32, i32) {
    let [min_x, min_y] = image.logical_min;
    let [size_x, size_y] = image.logical_size;
    let [fb_x, fb_y] = image.fb_scale;
    let (ax0, ay0, ax1, ay1) = cave_slot_applet();
    let sx = if applet_w > 0.0 {
        size_x / applet_w
    } else {
        1.0
    };
    let sy = if applet_h > 0.0 {
        size_y / applet_h
    } else {
        1.0
    };
    let x0 = ((min_x + ax0 as f32 * sx) * fb_x).floor() as i32;
    let y0 = ((min_y + ay0 as f32 * sy) * fb_y).floor() as i32;
    let x1 = ((min_x + ax1 as f32 * sx) * fb_x).floor() as i32;
    let y1 = ((min_y + ay1 as f32 * sy) * fb_y).floor() as i32;
    (x0, y0, x1, y1)
}

struct HistLine<'a> {
    stage: &'a str,
    dim: (i32, i32),
    roi: (i32, i32, i32, i32),
    hist: PackedHist,
    fp: u64,
    sample: &'a str,
    extra: &'a str,
}

fn emit_hist_line(cam: PixelRoiCam, frame_id: u64, line: HistLine<'_>) {
    let HistLine {
        stage,
        dim: (dim_w, dim_h),
        roi: (x0, y0, x1, y1),
        hist: h,
        fp,
        sample,
        extra,
    } = line;
    eprintln!(
        "{PREFIX} pixel-roi stage={stage} frame_id={frame_id} f={} cycle={} eye={},{},{} yaw={} pitch={} origin={},{} dim={dim_w}x{dim_h} roi={x0}..{x1},{y0}..{y1} n={} zero={} palette2={} rgb2={} other={} fp={fp:016x} sample={sample}{extra}",
        cam.trace_frame,
        cam.cycle,
        cam.eye_x,
        cam.eye_y,
        cam.eye_z,
        cam.yaw,
        cam.pitch,
        cam.origin_x,
        cam.origin_z,
        h.n,
        h.zero,
        h.palette2,
        h.rgb2,
        h.other,
    );
}

/// Hist + TLS stamp for this production pixmap. Does not emit and does
/// not consume a later screenshot proof.
pub fn stamp_cpu_slot_pixels(
    area_game: Option<(&[i32], i32, i32)>,
    draw_area: Option<(&[i32], i32, i32)>,
    cam: PixelRoiCam,
) -> Option<PixelRoiMeta> {
    let mut meta = PixelRoiMeta::produced(
        next_pixel_roi_id(),
        cam,
        PackedHist::EMPTY,
        PackedHist::EMPTY,
    );
    if let Some((px, w, h)) = area_game {
        let roi = RoiRect {
            x0: CAVE_SLOT_SX0,
            y0: CAVE_SLOT_SY0,
            x1: CAVE_SLOT_SX1,
            y1: CAVE_SLOT_SY1,
        };
        meta.area_game = packed_roi_hist_impl(px, (w, h), roi);
        meta.area_game_fp = packed_roi_fp_impl(px, (w, h), roi);
    }
    if let Some((px, w, h)) = draw_area {
        let roi = RoiRect::from_tuple(cave_slot_applet());
        meta.draw_area = packed_roi_hist_impl(px, (w, h), roi);
        meta.draw_area_fp = packed_roi_fp_impl(px, (w, h), roi);
    }
    stamp_thread_pixel_roi(meta.clone());
    Some(meta)
}

/// Stamp this armed `scene_state==2` frame onto the slot-thread TLS.
/// Does not emit and does not consume a later screenshot proof.
pub fn dump_cpu_slot_pixels(
    area_game: Option<(&[i32], i32, i32)>,
    draw_area: Option<(&[i32], i32, i32)>,
    scene_state: i32,
) {
    if !tracing() {
        clear_thread_pixel_roi();
        return;
    }
    let gate = SampleGate {
        scene_state,
        armed: armed(),
        already: false,
    };
    if !pixel_roi_should_sample_impl(gate) {
        clear_thread_pixel_roi();
        return;
    }
    let cam = current_live_cam()
        .map(cam_from_live)
        .unwrap_or(PixelRoiCam {
            cycle: 0,
            eye_x: 0,
            eye_y: 0,
            eye_z: 0,
            yaw: 0,
            pitch: 0,
            origin_x: 0,
            origin_z: 0,
            trace_frame: frame_no(),
        });
    let _ = stamp_cpu_slot_pixels(area_game, draw_area, cam);
}

/// Attach upload hists to the mailbox meta that travelled with this pixmap.
pub fn attach_panel_upload(
    meta: &mut PixelRoiMeta,
    pixels: PanelUploadPixels<'_>,
    slot: &str,
    generation: u64,
) {
    attach_panel_upload_impl(meta, pixels, slot, generation)
}

fn attach_panel_upload_impl(
    meta: &mut PixelRoiMeta,
    pixels: PanelUploadPixels<'_>,
    slot: &str,
    generation: u64,
) {
    if !tracing() {
        return;
    }
    let dims = (pixels.width, pixels.height);
    let roi = RoiRect::from_tuple(cave_slot_applet());
    let packed_h = packed_u32_roi_hist_impl(pixels.packed, dims, roi);
    let fp = packed_u32_roi_fp(pixels.packed, dims, roi);
    let rgba_h = rgba_roi_hist_impl(pixels.rgba, dims, roi);
    attach_upload(meta, packed_h, rgba_h, fp, slot, generation);
}

/// Finish a CPU upload: attach when a stamp travelled with this present,
/// otherwise drop presented if this upload is the focused Game Image.
pub fn complete_cpu_upload(packed: &[u32], rgba: &[u8], width: i32, height: i32) {
    let armed = take_game_image_arm(GAME_IMAGE_CPU);
    match take_ui_taken_roi() {
        Some((mut meta, slot, generation)) => {
            attach_panel_upload_impl(
                &mut meta,
                PanelUploadPixels {
                    packed,
                    rgba,
                    width,
                    height,
                },
                slot.as_str(),
                generation,
            );
            set_presented_roi(meta, &slot);
        }
        None if armed => clear_presented_roi(),
        None => {}
    }
}

/// Emit the triad from the bind attached at readback enqueue, or reject.
/// Never reads current `LIVE` / last Game Image rect.
pub fn dump_png_slot(
    rgba: &[u8],
    width: i32,
    height: i32,
    label: &str,
    screenshot_requested: bool,
    bind: Option<&PixelRoiShotBind>,
) {
    if !tracing() {
        return;
    }
    match pixel_roi_proof(screenshot_requested, bind) {
        PixelRoiProof::RejectUnavailable { reason } => {
            eprintln!(
                "{PREFIX} pixel-roi rejected=unavailable reason={reason} label={label} dim={width}x{height}"
            );
        }
        PixelRoiProof::RejectMismatch { reason } => {
            eprintln!("{PREFIX} pixel-roi rejected=mismatch reason={reason} label={label}");
        }
        PixelRoiProof::Accept { frame_id } => {
            let Some(bind) = bind else { return };
            if let Some(upload) = bind.meta.upload.as_ref() {
                if let PixelRoiProof::RejectMismatch { reason } =
                    pixel_roi_ids_agree(frame_id, Some(upload.frame_id))
                {
                    eprintln!(
                        "{PREFIX} pixel-roi rejected=mismatch reason={reason} label={label} frame_id={frame_id}"
                    );
                    return;
                }
            }
            let cam = bind.meta.cam;
            let slot_roi = (CAVE_SLOT_SX0, CAVE_SLOT_SY0, CAVE_SLOT_SX1, CAVE_SLOT_SY1);
            let applet_roi = cave_slot_applet();
            emit_hist_line(
                cam,
                frame_id,
                HistLine {
                    stage: "area_game",
                    dim: (512, 334),
                    roi: slot_roi,
                    hist: bind.meta.area_game,
                    fp: bind.meta.area_game_fp,
                    sample: "",
                    extra: "",
                },
            );
            emit_hist_line(
                cam,
                frame_id,
                HistLine {
                    stage: "draw_area",
                    dim: (765, 503),
                    roi: applet_roi,
                    hist: bind.meta.draw_area,
                    fp: bind.meta.draw_area_fp,
                    sample: "",
                    extra: "",
                },
            );
            if let Some(upload) = bind.meta.upload.as_ref() {
                let extra = format!(" slot={} gen={}", upload.slot, upload.generation);
                emit_hist_line(
                    cam,
                    frame_id,
                    HistLine {
                        stage: "upload-packed",
                        dim: (765, 503),
                        roi: applet_roi,
                        hist: upload.packed,
                        fp: upload.packed_fp,
                        sample: "",
                        extra: &extra,
                    },
                );
                emit_hist_line(
                    cam,
                    frame_id,
                    HistLine {
                        stage: "upload-rgba",
                        dim: (765, 503),
                        roi: applet_roi,
                        hist: upload.rgba,
                        fp: upload.packed_fp,
                        sample: "",
                        extra: &extra,
                    },
                );
            }
            let img = bind.image;
            let png_roi = cave_slot_png_roi(&img, APPLET_W as f32, APPLET_H as f32);
            let rect = RoiRect::from_tuple(png_roi);
            let hist = rgba_roi_hist(rgba, width, height, rect);
            let sample = roi_samples_rgba(rgba, (width, height), rect);
            let extra = format!(
                " label={label} domain=logical-imgui image={:.1},{:.1},{:.1}x{:.1} fb={:.2},{:.2}",
                img.logical_min[0],
                img.logical_min[1],
                img.logical_size[0],
                img.logical_size[1],
                img.fb_scale[0],
                img.fb_scale[1]
            );
            emit_hist_line(
                cam,
                frame_id,
                HistLine {
                    stage: "png",
                    dim: (width, height),
                    roi: png_roi,
                    hist,
                    fp: 0,
                    sample: &sample,
                    extra: &extra,
                },
            );
        }
    }
}
