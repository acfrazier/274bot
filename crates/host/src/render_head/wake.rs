//! A head's notification sink: the latest publication sequence the service
//! announced for it, and the condition a waiting GPU head sleeps on.

use std::sync::Arc;
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
use std::sync::{Mutex, MutexGuard};
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
use std::time::Instant;

use api::identity::Notice;
use api::identity::Notifier;
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
use api::identity::PublishSequence;

pub(in crate::render_head) struct HeadWake {
    owner: std::thread::ThreadId,
    slot_wake: Arc<dyn Notifier>,
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    latest_cross_notice: Mutex<Option<(PublishSequence, Instant)>>,
}

impl HeadWake {
    pub(in crate::render_head) fn new(slot_wake: Arc<dyn Notifier>) -> Self {
        Self {
            owner: std::thread::current().id(),
            slot_wake,
            #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
            latest_cross_notice: Mutex::new(None),
        }
    }

    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    pub(in crate::render_head) fn grant_notice(
        &self,
        sequence: PublishSequence,
    ) -> Option<Instant> {
        lock(&self.latest_cross_notice)
            .filter(|(published, _)| *published == sequence)
            .map(|(_, notified_at)| notified_at)
    }
}

impl Notifier for HeadWake {
    fn notify(&self, notice: Notice) {
        if std::thread::current().id() != self.owner {
            #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
            {
                *lock(&self.latest_cross_notice) = Some((notice.sequence(), Instant::now()));
            }
            self.slot_wake.notify(notice);
        }
    }
}

#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
pub(in crate::render_head) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
