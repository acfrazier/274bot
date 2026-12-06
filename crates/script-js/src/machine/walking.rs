//! Walking ownership published to the host and user-move intent.

use super::host::{HOST, WALK_BASELINE};

/// Live walking ownership copied from machine rows; the takeover watermark is shared with the host
/// so a callback cannot republish an interrupted operation.
#[derive(Default)]
pub(crate) struct WalkingOwnership {
    pub(super) live: std::sync::atomic::AtomicBool,
    pub(super) baseline: std::sync::atomic::AtomicU64,
    pub(super) takeover: std::sync::atomic::AtomicU64,
}

impl WalkingOwnership {
    pub(crate) fn live(&self) -> bool {
        self.live.load(std::sync::atomic::Ordering::Acquire)
            && self.baseline.load(std::sync::atomic::Ordering::Acquire)
                >= self.takeover.load(std::sync::atomic::Ordering::Acquire)
    }

    pub(crate) fn note_takeover(&self, seq: u64) {
        self.takeover
            .fetch_max(seq, std::sync::atomic::Ordering::AcqRel);
    }
}

pub(crate) fn set_walking_publication(publication: std::sync::Arc<WalkingOwnership>) {
    HOST.with(|host| {
        let mut host = host.borrow_mut();
        host.walking_publication = Some(publication);
        host.publish_walking();
    });
}

pub(super) struct WalkBaselineGuard(Option<u64>);

impl Drop for WalkBaselineGuard {
    fn drop(&mut self) {
        WALK_BASELINE.with(|baseline| baseline.set(self.0));
    }
}

pub(super) fn with_walk_baseline<T>(baseline: Option<u64>, f: impl FnOnce() -> T) -> T {
    let previous = WALK_BASELINE.with(|active| active.replace(baseline));
    let _restore = WalkBaselineGuard(previous);
    f()
}

pub(super) fn observed_user_move_intent_seq() -> u64 {
    crate::scene::observed::with(|scene| scene.since_login().user_move_intent_seq().unwrap_or(0))
}

pub(crate) fn user_move_intent_seq() -> u64 {
    observed_user_move_intent_seq().max(HOST.with(|host| host.borrow().takeover_seq()))
}
