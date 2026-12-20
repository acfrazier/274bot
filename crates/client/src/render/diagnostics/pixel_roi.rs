use std::cell::RefCell;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Mutex;

use super::state::{frame_no, FrameCam};

/// Inclusive scene-space slot on `area_game` (512×334). Verified from
/// `CpuBackend::scene` (`set_clipping(game.width, game.height)` after
/// `cls`) and the hop-4 still census 617–746 × 160–240 via
/// `x=40+2*sx`, `y=2*sy`. Not a product viewport.
pub const CAVE_SLOT_SX0: i32 = 288;
pub const CAVE_SLOT_SX1: i32 = 353;
pub const CAVE_SLOT_SY0: i32 = 80;
pub const CAVE_SLOT_SY1: i32 = 120;
/// `area_game.blit_into(draw_area, 4, 4)` in `CpuBackend::composite_scene`.
pub const AREA_GAME_BLIT_X: i32 = 4;
pub const AREA_GAME_BLIT_Y: i32 = 4;
pub const PACKED_ZERO: u32 = 0x0000_0000;
/// `colour_table[2]` at brightness 0.8 (Hermes-corrected gouraud
/// `(((S<<15)>>7)>>8)=S` → table[2], not table[256]).
pub const PACKED_PALETTE2: u32 = 0x0009_0707;
pub const PACKED_RGB2: u32 = 0x0002_0202;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoiRect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl RoiRect {
    pub const fn from_tuple((x0, y0, x1, y1): (i32, i32, i32, i32)) -> Self {
        Self { x0, y0, x1, y1 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SampleGate {
    pub scene_state: i32,
    pub armed: bool,
    pub already: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PackedHist {
    pub n: u32,
    pub zero: u32,
    pub palette2: u32,
    pub rgb2: u32,
    pub other: u32,
}

impl PackedHist {
    pub const EMPTY: Self = Self {
        n: 0,
        zero: 0,
        palette2: 0,
        rgb2: 0,
        other: 0,
    };
}

/// Camera copied at pixel production. Never reread from `LIVE` to label
/// a later upload or PNG.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PixelRoiCam {
    pub cycle: i32,
    pub eye_x: i32,
    pub eye_y: i32,
    pub eye_z: i32,
    pub yaw: i32,
    pub pitch: i32,
    pub origin_x: i32,
    pub origin_z: i32,
    pub trace_frame: u32,
}

/// ImGui `HiDpiMode::Default`: item rects are logical; PNG is physical
/// (`logical * display_framebuffer_scale`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelRoiCoordDomain {
    LogicalImGui,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PixelRoiImage {
    pub logical_min: [f32; 2],
    pub logical_size: [f32; 2],
    pub fb_scale: [f32; 2],
    pub domain: PixelRoiCoordDomain,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PixelRoiUpload {
    pub frame_id: u64,
    pub packed: PackedHist,
    pub rgba: PackedHist,
    pub packed_fp: u64,
    pub slot: String,
    pub generation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PixelRoiMeta {
    pub frame_id: u64,
    pub cam: PixelRoiCam,
    pub area_game: PackedHist,
    pub draw_area: PackedHist,
    pub area_game_fp: u64,
    pub draw_area_fp: u64,
    pub upload: Option<PixelRoiUpload>,
}

impl PixelRoiMeta {
    pub fn produced(
        frame_id: u64,
        cam: PixelRoiCam,
        area_game: PackedHist,
        draw_area: PackedHist,
    ) -> Self {
        Self {
            frame_id,
            cam,
            area_game,
            draw_area,
            area_game_fp: 0,
            draw_area_fp: 0,
            upload: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PixelRoiShotBind {
    pub meta: PixelRoiMeta,
    pub image: PixelRoiImage,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PixelRoiProof {
    Accept { frame_id: u64 },
    RejectUnavailable { reason: &'static str },
    RejectMismatch { reason: &'static str },
}

#[derive(Clone, Copy, Debug)]
struct GameImageFb {
    min_x: f32,
    min_y: f32,
    size_x: f32,
    size_y: f32,
    fb_x: f32,
    fb_y: f32,
}

thread_local! {
    static THREAD_PIXEL_ROI: RefCell<Option<PixelRoiMeta>> = const { RefCell::new(None) };
}

static GAME_IMAGE_FB: Mutex<Option<GameImageFb>> = Mutex::new(None);
static UI_TAKEN_ROI: Mutex<Option<(PixelRoiMeta, String, u64)>> = Mutex::new(None);
static PRESENTED_ROI: Mutex<Option<(PixelRoiMeta, String)>> = Mutex::new(None);
static READBACK_CTX: Mutex<Option<String>> = Mutex::new(None);
static GAME_IMAGE_PRESENT: AtomicU32 = AtomicU32::new(0);
const GAME_IMAGE_NONE: u32 = 0;
pub(super) const GAME_IMAGE_CPU: u32 = 1;
const GAME_IMAGE_GPU: u32 = 2;

static PIXEL_ROI_ID: AtomicU64 = AtomicU64::new(1);

pub fn next_pixel_roi_id() -> u64 {
    PIXEL_ROI_ID.fetch_add(1, Ordering::Relaxed)
}

pub fn stamp_thread_pixel_roi(meta: PixelRoiMeta) {
    THREAD_PIXEL_ROI.with(|slot| *slot.borrow_mut() = Some(meta));
}

pub fn take_thread_pixel_roi() -> Option<PixelRoiMeta> {
    THREAD_PIXEL_ROI.with(|slot| slot.borrow_mut().take())
}

pub fn clear_thread_pixel_roi() {
    THREAD_PIXEL_ROI.with(|slot| *slot.borrow_mut() = None);
}

pub fn attach_upload(
    meta: &mut PixelRoiMeta,
    packed: PackedHist,
    rgba: PackedHist,
    packed_fp: u64,
    slot: &str,
    generation: u64,
) {
    meta.upload = Some(PixelRoiUpload {
        frame_id: meta.frame_id,
        packed,
        rgba,
        packed_fp,
        slot: slot.to_string(),
        generation,
    });
}

pub fn bind_shot(meta: PixelRoiMeta, image: PixelRoiImage) -> PixelRoiShotBind {
    PixelRoiShotBind { meta, image }
}

pub fn label_cam<'a>(
    bind: &'a PixelRoiShotBind,
    _live_now: Option<&PixelRoiCam>,
) -> &'a PixelRoiCam {
    &bind.meta.cam
}

pub fn pixel_roi_proof(
    screenshot_requested: bool,
    bind: Option<&PixelRoiShotBind>,
) -> PixelRoiProof {
    if !screenshot_requested {
        return PixelRoiProof::RejectUnavailable {
            reason: "no-screenshot-request",
        };
    }
    let Some(bind) = bind else {
        return PixelRoiProof::RejectUnavailable {
            reason: "no-attached-bind",
        };
    };
    if bind.meta.frame_id == 0 {
        return PixelRoiProof::RejectUnavailable {
            reason: "no-frame-id",
        };
    }
    PixelRoiProof::Accept {
        frame_id: bind.meta.frame_id,
    }
}

pub fn pixel_roi_ids_agree(cpu_id: u64, other_id: Option<u64>) -> PixelRoiProof {
    match other_id {
        Some(id) if id == cpu_id && cpu_id != 0 => PixelRoiProof::Accept { frame_id: cpu_id },
        Some(_) => PixelRoiProof::RejectMismatch {
            reason: "frame-id-mismatch",
        },
        None => PixelRoiProof::RejectUnavailable {
            reason: "missing-stage-id",
        },
    }
}

pub fn cam_from_live(cam: FrameCam) -> PixelRoiCam {
    PixelRoiCam {
        cycle: cam.cycle,
        eye_x: cam.eye_x,
        eye_y: cam.eye_y,
        eye_z: cam.eye_z,
        yaw: cam.yaw,
        pitch: cam.pitch,
        origin_x: cam.base_x,
        origin_z: cam.base_z,
        trace_frame: frame_no(),
    }
}

/// Inclusive applet rectangle of the cave slot after the (4,4) blit.
pub fn cave_slot_applet() -> (i32, i32, i32, i32) {
    (
        AREA_GAME_BLIT_X + CAVE_SLOT_SX0,
        AREA_GAME_BLIT_Y + CAVE_SLOT_SY0,
        AREA_GAME_BLIT_X + CAVE_SLOT_SX1,
        AREA_GAME_BLIT_Y + CAVE_SLOT_SY1,
    )
}

/// Sample only an armed `scene_state==2` frame, once. `scene_state==1`
/// is the last-FBO freeze and must not touch pixels.
pub fn pixel_roi_should_sample(gate: SampleGate) -> bool {
    pixel_roi_should_sample_impl(gate)
}

pub(crate) fn pixel_roi_should_sample_impl(gate: SampleGate) -> bool {
    gate.scene_state == 2 && gate.armed && !gate.already
}

/// Layout-only stash of this UI frame's Game Image rect (no pixel copy).
pub fn note_game_image_fb(min_x: f32, min_y: f32, size_x: f32, size_y: f32, fb_x: f32, fb_y: f32) {
    if let Ok(mut g) = GAME_IMAGE_FB.lock() {
        *g = Some(GameImageFb {
            min_x,
            min_y,
            size_x,
            size_y,
            fb_x,
            fb_y,
        });
    }
}

pub fn this_frame_image() -> Option<PixelRoiImage> {
    let fb = {
        let guard = GAME_IMAGE_FB.lock().ok()?;
        (*guard)?
    };
    Some(PixelRoiImage {
        logical_min: [fb.min_x, fb.min_y],
        logical_size: [fb.size_x, fb.size_y],
        fb_scale: [fb.fb_x, fb.fb_y],
        domain: PixelRoiCoordDomain::LogicalImGui,
    })
}

pub fn set_ui_taken_roi(meta: PixelRoiMeta, slot: &str, generation: u64) {
    if let Ok(mut g) = UI_TAKEN_ROI.lock() {
        *g = Some((meta, slot.to_string(), generation));
    }
}

pub fn take_ui_taken_roi() -> Option<(PixelRoiMeta, String, u64)> {
    UI_TAKEN_ROI.lock().ok().and_then(|mut g| g.take())
}

fn clear_ui_taken_roi() {
    if let Ok(mut g) = UI_TAKEN_ROI.lock() {
        *g = None;
    }
}

pub(super) fn set_presented_roi(meta: PixelRoiMeta, slot: &str) {
    if let Ok(mut g) = PRESENTED_ROI.lock() {
        *g = Some((meta, slot.to_string()));
    }
}

pub(super) fn clear_presented_roi() {
    if let Ok(mut g) = PRESENTED_ROI.lock() {
        *g = None;
    }
}

/// Focused Game Image is about to upload a CPU pixmap. `None` clears any
/// leftover taken stamp so an untracked present cannot keep a prior ROI.
pub fn prepare_present_roi(roi: Option<(PixelRoiMeta, &str, u64)>) {
    match roi {
        Some((meta, slot, generation)) => set_ui_taken_roi(meta, slot, generation),
        None => clear_ui_taken_roi(),
    }
}

/// Arm the next focused Game Image CPU upload so a missing stamp clears
/// presented instead of leaving the previous bot frame attached.
pub fn arm_game_image_cpu_upload() {
    GAME_IMAGE_PRESENT.store(GAME_IMAGE_CPU, Ordering::Relaxed);
}

/// Arm the next Game Image GPU bind so a texture change clears presented
/// and a same-texture last-FBO hold does not.
pub fn arm_game_image_gpu_present() {
    GAME_IMAGE_PRESENT.store(GAME_IMAGE_GPU, Ordering::Relaxed);
}

pub(super) fn take_game_image_arm(kind: u32) -> bool {
    GAME_IMAGE_PRESENT
        .compare_exchange(kind, GAME_IMAGE_NONE, Ordering::Relaxed, Ordering::Relaxed)
        .is_ok()
}

/// New GPU texture on the focused Game Image: prior CPU ROI is not that image.
/// Rail/tile rebinds are not armed and must not drop the Game Image stamp.
pub fn note_gpu_texture_changed() {
    if take_game_image_arm(GAME_IMAGE_GPU) {
        clear_ui_taken_roi();
        clear_presented_roi();
    }
}

/// Same actual GPU texture as last present (last-FBO / bind no-op).
pub fn note_gpu_texture_held() {
    let _ = take_game_image_arm(GAME_IMAGE_GPU);
}

/// Slot identity of the texture being copied at readback enqueue.
pub fn note_readback_context(slot: &str) {
    if let Ok(mut g) = READBACK_CTX.lock() {
        *g = Some(slot.to_string());
    }
}

pub fn reset_pixel_roi_ui() {
    clear_ui_taken_roi();
    clear_presented_roi();
    if let Ok(mut g) = READBACK_CTX.lock() {
        *g = None;
    }
    if let Ok(mut g) = GAME_IMAGE_FB.lock() {
        *g = None;
    }
    GAME_IMAGE_PRESENT.store(GAME_IMAGE_NONE, Ordering::Relaxed);
}

/// Snapshot presented CPU meta + this-frame logical image at readback enqueue.
/// Bound to the held-texture slot: another slot's context cannot wear this ROI.
pub fn snapshot_shot_bind() -> Option<PixelRoiShotBind> {
    let (meta, slot) = PRESENTED_ROI.lock().ok().and_then(|g| g.clone())?;
    if let Some(ctx) = READBACK_CTX.lock().ok().and_then(|g| g.clone()) {
        if ctx != slot {
            return None;
        }
    }
    let image = this_frame_image()?;
    Some(bind_shot(meta, image))
}
