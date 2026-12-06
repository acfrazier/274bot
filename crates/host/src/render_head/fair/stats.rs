//! Fair-stats counters: identity, due/expiry streaks and scene-consume gaps.
use super::*;
#[cfg(feature = "render-diagnostics")]
use client::render::backend::SceneProgress;

impl HeadFairStats {
    pub fn identity(&self) -> HeadIdentity {
        self.identity
    }
    pub fn due_skips(&self) -> u64 {
        self.due_skips
    }
    pub fn max_due_skips(&self) -> u64 {
        self.max_due_skips
    }
    pub fn skipped_due_opportunities(&self) -> u64 {
        self.skipped_due_opportunities
    }
    pub fn expiry_streak(&self) -> u64 {
        self.expiry_streak
    }
    pub fn max_expiry_streak(&self) -> u64 {
        self.max_expiry_streak
    }
    pub fn expiry_events(&self) -> u64 {
        self.expiry_events
    }
    pub fn busy_paints(&self) -> u64 {
        self.busy_paints
    }

    #[cfg(feature = "render-diagnostics")]
    pub fn rebuilt_scenes(&self) -> u64 {
        self.rebuilt_scenes
    }

    #[cfg(feature = "render-diagnostics")]
    pub(super) fn observe_scene_progress(&mut self, progress: SceneProgress) {
        self.scene_progress = progress;
        if self.backend == BackendKind::Cpu && progress == SceneProgress::Rebuilt {
            self.rebuilt_scenes = self.rebuilt_scenes.saturating_add(1);
        }
    }
    pub fn busy_paint_time(&self) -> Duration {
        self.busy_paint_time
    }
    pub fn granted_paints(&self) -> u64 {
        self.granted_paints
    }
    pub fn granted_paint_time(&self) -> Duration {
        self.granted_paint_time
    }
    pub fn scene_consumes(&self) -> u64 {
        self.scene_consumes
    }
    pub fn last_scene_consume_at(&self) -> Option<Instant> {
        self.last_scene_consume_at
    }
    pub fn max_scene_consume_gap(&self) -> Duration {
        self.max_scene_consume_gap
    }
    pub fn scene_gap_window_start(&self) -> Option<Instant> {
        self.scene_gap_window_start
    }
    pub fn max_window_scene_consume_gap(&self) -> Duration {
        self.max_window_scene_consume_gap
    }

    pub(crate) fn begin_scene_gap_window(&mut self, start: Instant) {
        self.scene_gap_window_start = Some(start);
        self.max_window_scene_consume_gap = Duration::ZERO;
    }

    pub(crate) fn inherit_scene_gap_window(&mut self, previous: Self) {
        self.scene_gap_window_start = previous.scene_gap_window_start;
        self.max_window_scene_consume_gap = previous.max_window_scene_consume_gap;
        let Some(start) = self.scene_gap_window_start else {
            return;
        };
        if self.scene_consumes == previous.scene_consumes {
            return;
        }
        if let Some(consumed_at) = self.last_scene_consume_at {
            let previous_at = previous.last_scene_consume_at.unwrap_or(start).max(start);
            self.max_window_scene_consume_gap = self
                .max_window_scene_consume_gap
                .max(consumed_at.saturating_duration_since(previous_at));
        }
    }
}
