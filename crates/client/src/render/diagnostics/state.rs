use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::dash3d::BuildArea;

/// Betty north-wall default when TRACE is on but X/Z are omitted.
const DEFAULT_X: i32 = 3012;
const DEFAULT_Z: i32 = 3261;
const DEFAULT_R: i32 = 4;
const MAX_FRAMES: u32 = 300;
/// Orbit-tile Chebyshev slack around the filter origin. `max(R, 8)` so a
/// wide mainland build that merely contains the origin does not arm.
const STATION_MIN: i32 = 8;

pub(super) const PREFIX: &str = "[render-trace]";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TraceFilter {
    pub origin_x: i32,
    pub origin_z: i32,
    pub radius: i32,
    pub ids: Vec<i32>,
    pub max_frames: u32,
}

impl TraceFilter {
    pub fn from_env_values(
        x: Option<i32>,
        z: Option<i32>,
        radius: Option<i32>,
        ids: &[i32],
        frames: Option<u32>,
    ) -> Self {
        let max_frames = frames.unwrap_or(MAX_FRAMES).clamp(1, MAX_FRAMES);
        Self {
            origin_x: x.unwrap_or(DEFAULT_X),
            origin_z: z.unwrap_or(DEFAULT_Z),
            radius: radius.unwrap_or(DEFAULT_R).clamp(0, 16),
            ids: ids.to_vec(),
            max_frames,
        }
    }

    pub fn tile_in_region(&self, world_x: i32, world_z: i32) -> bool {
        (world_x - self.origin_x).abs() <= self.radius
            && (world_z - self.origin_z).abs() <= self.radius
    }

    pub fn id_listed(&self, id: i32) -> bool {
        self.ids.is_empty() || self.ids.contains(&id)
    }

    /// Locs: region AND optional ID list. Entity sprites (kind != loc) in
    /// the region always match so covering NPCs/players are visible.
    pub fn matches(&self, world_x: i32, world_z: i32, id: i32, kind: u8) -> bool {
        if !self.tile_in_region(world_x, world_z) {
            return false;
        }
        if kind != 2 {
            return true;
        }
        self.id_listed(id)
    }

    pub fn station_radius(&self) -> i32 {
        self.radius.max(STATION_MIN)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct FrameCam {
    pub cycle: i32,
    pub eye_x: i32,
    pub eye_y: i32,
    pub eye_z: i32,
    pub yaw: i32,
    pub pitch: i32,
    pub pre_jitter_x: i32,
    pub pre_jitter_y: i32,
    pub pre_jitter_z: i32,
    pub orbit_x: i32,
    pub orbit_z: i32,
    pub orbit_yaw: i32,
    pub orbit_pitch: i32,
    pub macro_x: i32,
    pub macro_z: i32,
    pub macro_angle: i32,
    pub base_x: i32,
    pub base_z: i32,
}

impl FrameCam {
    pub fn orbit_world_tile(&self) -> (i32, i32) {
        (
            self.base_x + (self.orbit_x >> 7),
            self.base_z + (self.orbit_z >> 7),
        )
    }
}

/// True only at the intended station: map is built, filter origin is in
/// this 104×104 build, and the orbit (player follow) world tile is within
/// `max(R, 8)` of the origin. Login/loading/Lumbridge/far-mainland paints
/// do not arm. A build that merely contains the origin is not enough.
pub fn station_near(cam: &FrameCam, filter: &TraceFilter) -> bool {
    if cam.base_x == 0 && cam.base_z == 0 {
        return false;
    }
    let local_x = filter.origin_x - cam.base_x;
    let local_z = filter.origin_z - cam.base_z;
    if !(0..BuildArea::SIZE).contains(&local_x) || !(0..BuildArea::SIZE).contains(&local_z) {
        return false;
    }
    let (owx, owz) = cam.orbit_world_tile();
    let r = filter.station_radius();
    (owx - filter.origin_x).abs() <= r && (owz - filter.origin_z).abs() <= r
}

struct Live {
    cam: FrameCam,
}

static CONFIG: OnceLock<Option<TraceFilter>> = OnceLock::new();
static LIVE: Mutex<Option<Live>> = Mutex::new(None);
static BACKEND: OnceLock<&'static str> = OnceLock::new();
static FRAME: AtomicU32 = AtomicU32::new(0);
static SEQ: AtomicU32 = AtomicU32::new(0);
static BACKEND_LOGGED: AtomicBool = AtomicBool::new(false);
static STOPPED: AtomicBool = AtomicBool::new(false);
static ARMED: AtomicBool = AtomicBool::new(false);

fn parse_ids(raw: &str) -> Vec<i32> {
    raw.split(',')
        .filter_map(|part| part.trim().parse().ok())
        .collect()
}

fn parse_i32(key: &str) -> Option<i32> {
    std::env::var(key).ok().and_then(|v| v.parse().ok())
}

fn parse_u32(key: &str) -> Option<u32> {
    std::env::var(key).ok().and_then(|v| v.parse().ok())
}

fn load_filter() -> Option<TraceFilter> {
    let on = std::env::var("BOT_RENDER_TRACE").is_ok_and(|v| v == "1");
    if !on {
        return None;
    }
    let ids = std::env::var("BOT_RENDER_TRACE_IDS")
        .ok()
        .map(|v| parse_ids(&v))
        .unwrap_or_default();
    Some(TraceFilter::from_env_values(
        parse_i32("BOT_RENDER_TRACE_X"),
        parse_i32("BOT_RENDER_TRACE_Z"),
        parse_i32("BOT_RENDER_TRACE_R"),
        &ids,
        parse_u32("BOT_RENDER_TRACE_FRAMES"),
    ))
}

fn config() -> Option<&'static TraceFilter> {
    CONFIG.get_or_init(load_filter).as_ref()
}

pub(super) fn tracing() -> bool {
    !STOPPED.load(Ordering::Relaxed) && config().is_some()
}

pub(super) fn armed() -> bool {
    ARMED.load(Ordering::Relaxed)
}

fn backend_name() -> &'static str {
    BACKEND.get().copied().unwrap_or("?")
}

fn store_cam(cam: FrameCam) {
    if let Ok(mut g) = LIVE.lock() {
        *g = Some(Live { cam });
    }
}

pub(super) fn current_live_cam() -> Option<FrameCam> {
    let guard = LIVE.lock().ok()?;
    Some(guard.as_ref()?.cam)
}

fn emit_frame_line(n: u32, cam: FrameCam) {
    SEQ.store(0, Ordering::Relaxed);
    eprintln!(
        "{PREFIX} frame={n} cycle={} eye={},{},{} yaw={} pitch={} prejitter={},{},{} orbit={},{} ory={} orp={} macro={},{},{} base={},{} backend={}",
        cam.cycle,
        cam.eye_x,
        cam.eye_y,
        cam.eye_z,
        cam.yaw,
        cam.pitch,
        cam.pre_jitter_x,
        cam.pre_jitter_y,
        cam.pre_jitter_z,
        cam.orbit_x,
        cam.orbit_z,
        cam.orbit_yaw,
        cam.orbit_pitch,
        cam.macro_x,
        cam.macro_z,
        cam.macro_angle,
        cam.base_x,
        cam.base_z,
        backend_name()
    );
}

fn try_count_armed_frame(cam: FrameCam, filter: &TraceFilter) -> bool {
    let n = FRAME.fetch_add(1, Ordering::Relaxed) + 1;
    if n > filter.max_frames {
        FRAME.fetch_sub(1, Ordering::Relaxed);
        if !STOPPED.swap(true, Ordering::Relaxed) {
            eprintln!(
                "{PREFIX} stop frames={} region={},{} r={} ids={:?}",
                filter.max_frames, filter.origin_x, filter.origin_z, filter.radius, filter.ids
            );
        }
        ARMED.store(false, Ordering::Relaxed);
        return false;
    }
    ARMED.store(true, Ordering::Relaxed);
    emit_frame_line(n, cam);
    true
}

pub(super) fn late_arm() -> bool {
    if !tracing() || armed() {
        return armed() && tracing();
    }
    let Some(filter) = filter_ref() else {
        return false;
    };
    let Some(cam) = current_live_cam() else {
        return false;
    };
    if !station_near(&cam, &filter) {
        return false;
    }
    try_count_armed_frame(cam, &filter)
}

pub(super) fn loc_id(typecode: i32) -> i32 {
    (typecode >> 14) & 0x7fff
}

pub(super) fn loc_kind(typecode: i32) -> u8 {
    ((typecode >> 29) & 0x3) as u8
}

pub(super) fn kind_name(kind: u8) -> &'static str {
    match kind {
        0 => "player",
        1 => "npc",
        2 => "loc",
        3 => "obj",
        _ => "unknown",
    }
}

pub(super) fn next_seq() -> u32 {
    SEQ.fetch_add(1, Ordering::Relaxed) + 1
}

pub(super) fn world_tile(local_x: i32, local_z: i32) -> (i32, i32) {
    match current_live_cam() {
        Some(cam) => (cam.base_x + local_x, cam.base_z + local_z),
        None => (local_x, local_z),
    }
}

pub(super) fn filter_ref() -> Option<TraceFilter> {
    config().cloned()
}

pub(super) fn frame_no() -> u32 {
    FRAME.load(Ordering::Relaxed)
}

/// Persist the selected raster backend before any frame line. Logs once.
pub fn backend(kind: &'static str) {
    let _ = BACKEND.set(kind);
    if config().is_none() {
        return;
    }
    if BACKEND_LOGGED.swap(true, Ordering::Relaxed) {
        return;
    }
    eprintln!("{PREFIX} backend={kind}");
}

/// Start a traced frame. The 300 cap counts **armed** frames only: orbit
/// world tile near the filter origin inside this build. Unarmed paints
/// store the camera for world-tile conversion and emit nothing.
pub fn begin_frame(cam: FrameCam) {
    let Some(filter) = config().cloned() else {
        return;
    };
    if STOPPED.load(Ordering::Relaxed) {
        return;
    }
    store_cam(cam);
    ARMED.store(false, Ordering::Relaxed);
    SEQ.store(0, Ordering::Relaxed);
    if !station_near(&cam, &filter) {
        return;
    }
    try_count_armed_frame(cam, &filter);
}

pub(super) fn accept_tile_id(
    local_x: i32,
    local_z: i32,
    typecode: i32,
) -> Option<(i32, i32, i32, u8)> {
    if !tracing() {
        return None;
    }
    let filter = filter_ref()?;
    let (wx, wz) = world_tile(local_x, local_z);
    let id = loc_id(typecode);
    let kind = loc_kind(typecode);
    if !filter.matches(wx, wz, id, kind) {
        return None;
    }
    if !armed() && !late_arm() {
        return None;
    }
    Some((wx, wz, id, kind))
}

pub(super) fn accept_tile(local_x: i32, local_z: i32) -> Option<(i32, i32)> {
    if !tracing() {
        return None;
    }
    let filter = filter_ref()?;
    let (wx, wz) = world_tile(local_x, local_z);
    if !filter.tile_in_region(wx, wz) {
        return None;
    }
    if !armed() && !late_arm() {
        return None;
    }
    Some((wx, wz))
}
