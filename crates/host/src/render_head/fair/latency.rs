//! Fair-stats grant-latency, focus, lease and retained-storage getters.
use super::*;

impl HeadFairStats {
    pub fn grant_delivery_samples(&self) -> u64 {
        self.grant_delivery_samples
    }
    pub fn max_grant_to_consume(&self) -> Duration {
        self.max_grant_to_consume
    }
    pub fn max_publication_to_notice(&self) -> Duration {
        self.max_publication_to_notice
    }
    pub fn max_notice_to_wake(&self) -> Duration {
        self.max_notice_to_wake
    }
    pub fn max_wake_to_consume(&self) -> Duration {
        self.max_wake_to_consume
    }
    pub fn grant_wake_samples(&self) -> u64 {
        self.grant_wake_samples
    }
    pub fn last_grant_latency(&self) -> Option<GrantLatency> {
        self.last_grant_latency
    }
    pub fn max_grant_latency(&self) -> Option<GrantLatency> {
        self.max_grant_latency
    }
    pub fn render_focused(&self) -> Option<bool> {
        self.render_focused
    }
    pub fn focus_applications(&self) -> u64 {
        self.focus_applications
    }
    pub fn scene_releases(&self) -> u64 {
        self.scene_releases
    }
    pub fn scene_lease_time(&self) -> Duration {
        self.scene_lease_time
    }
    pub fn max_scene_lease_time(&self) -> Duration {
        self.max_scene_lease_time
    }
    pub fn oldest_demand_age(&self) -> Duration {
        self.oldest_demand_age
    }
    pub fn backend(&self) -> BackendKind {
        self.backend
    }
    pub fn has_valid_scene(&self) -> bool {
        self.has_valid_scene
    }
    pub fn scene_progress(&self) -> SceneProgress {
        self.scene_progress
    }
    pub fn retained_storage_allocations(&self) -> u64 {
        self.retained_storage_allocations
    }
    pub fn retained_storage_bytes(&self) -> usize {
        self.retained_storage_bytes
    }
}
