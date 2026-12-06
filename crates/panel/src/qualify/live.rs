//! The process-wide qualify API the live harness drives: every hook is one
//! call into [`Recorder`](super::Recorder), which is a no-op unless
//! `--qualify` armed it.

use std::path::{Path, PathBuf};
use std::time::Instant;

use super::{GameBackend, Outcome, PassGate, QualifyConfig, Timing, RECORDER};

/// Where an early failure's receipt goes when neither `--qualify-receipt`
/// nor a shot directory exists: a fresh run directory, else the working
/// directory.
fn fallback_receipt_dir() -> PathBuf {
    frontend_core::live::create_shot_run_dir().unwrap_or_else(|error| {
        eprintln!(
            "[panel] shot dir: {error}; writing the qualify receipt to the working directory"
        );
        PathBuf::new()
    })
}

/// Arm the process-wide recorder for a `--qualify` run.
pub fn arm(config: QualifyConfig, timing: Timing) {
    RECORDER.arm(config, timing, Instant::now());
}

/// The panel window's adapter came up.
pub fn note_adapter(adapter: &wgpu::Adapter) {
    if RECORDER.is_active() {
        RECORDER.note_adapter(&adapter.get_info(), &mut std::io::stdout());
    }
}

/// The swapchain presented a frame.
pub fn note_frame_presented() {
    if RECORDER.wants_present() {
        RECORDER.note_frame_presented(Instant::now(), &mut std::io::stdout());
    }
}

/// A game frame was uploaded to the game image.
pub fn note_game_frame(backend: GameBackend) {
    if RECORDER.is_active() {
        RECORDER.note_game_frame(backend, &mut std::io::stdout());
    }
}

pub fn note_shot_dir(dir: &Path) {
    RECORDER.note_shot_dir(dir, &mut std::io::stdout());
}

pub fn note_scene2_png(path: &Path) {
    RECORDER.note_scene2_png(path, &mut std::io::stdout());
}

pub fn scene_settled(ingame: bool, now: Instant) -> bool {
    RECORDER.scene_settled(ingame, now)
}

/// Whether the armed run already has its verdict (receipt written).
pub fn has_verdict() -> bool {
    RECORDER.has_verdict()
}

/// One live-harness tick of the armed run.
pub fn tick(ingame: bool, scene_state: i32) -> Outcome {
    tick_gated(ingame, scene_state, PassGate::Permitted)
}

/// Advance the qualification run but keep passing sealed until the gate
/// opens.
pub fn tick_gated(ingame: bool, scene_state: i32, gate: PassGate) -> Outcome {
    RECORDER.tick_gated(
        ingame,
        scene_state,
        Instant::now(),
        gate,
        &mut std::io::stdout(),
        fallback_receipt_dir,
    )
}

/// Record a failure the live tick did not see (boot, GPU, window error, or
/// a window closed early). No-op when the run already has its verdict.
pub fn fail(reason: &str) {
    if let Err(error) = RECORDER.finish(
        Some(reason.to_owned()),
        Instant::now(),
        &mut std::io::stdout(),
        fallback_receipt_dir,
    ) {
        eprintln!("[panel] qualify: {error}");
    }
}
