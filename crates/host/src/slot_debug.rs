//! `BOT_DEBUG=1` window-summary knobs and the frame-cost snapshot they read.

/// `BOT_DEBUG=1` summaries: every N `client_frame`s, **not** per game tick.
pub(crate) const DEBUG_SUMMARY_EVERY: u32 = 50;
/// One `client_frame` over this (µs) is a hitch vs the 20 ms cadence.
/// Logged as `[host] hitch` only — default `BOT_DEBUG=1` stays a window summary.
pub(crate) const HITCH_US: u64 = 50_000;
/// Observe sits in front of present. One missed ~60 fps frame is enough
/// to feel, and the 50 ms `client_frame` hitch never sees it.
pub(crate) const OBSERVE_HITCH_US: u64 = 16_000;

#[derive(Clone, Copy, Default)]
pub(crate) struct DebugSnap {
    pub(crate) loop_ns: u64,
    pub(crate) raster_ns: u64,
    pub(crate) observe_ns: u64,
    pub(crate) paint_n: u64,
    pub(crate) skip_n: u64,
    pub(crate) tick_n: u64,
}

/// Deltas since the last summary, in µs / counts.
pub(crate) fn debug_window_delta(
    prev: DebugSnap,
    now: DebugSnap,
) -> (u64, u64, u64, u64, u64, u64) {
    (
        now.loop_ns.wrapping_sub(prev.loop_ns) / 1000,
        now.raster_ns.wrapping_sub(prev.raster_ns) / 1000,
        now.observe_ns.wrapping_sub(prev.observe_ns) / 1000,
        now.paint_n.wrapping_sub(prev.paint_n),
        now.skip_n.wrapping_sub(prev.skip_n),
        now.tick_n.wrapping_sub(prev.tick_n),
    )
}

pub(crate) fn debug_hitch_us(frame_us: u64) -> Option<u64> {
    (frame_us >= HITCH_US).then_some(frame_us)
}

pub(crate) fn debug_observe_hitch_us(observe_us: u64) -> Option<u64> {
    (observe_us >= OBSERVE_HITCH_US).then_some(observe_us)
}
