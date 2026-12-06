//! Observed-tick waits. Repeated polls and scene changes cannot spend them; only observed ticks do.
use super::page::page;
use crate::native::{ActionContext, PrereqFailure, PrereqWaitName};
use crate::quester::families::dialogue::PageAcknowledgement;
use crate::quester::families::reach;
use api::WorldTile;

/// Repeated polls and scene changes cannot spend this wait: only observed ticks do.
#[derive(Clone, Copy)]
pub(crate) struct TickWait {
    pub(super) since: u64,
    pub(super) bound: u16,
    pub(super) chat_mark: i32,
    pub(super) page: PageAcknowledgement,
    pub(super) here: Option<WorldTile>,
}
impl TickWait {
    pub(super) fn new(cx: &ActionContext<'_>, bound: u16) -> Self {
        Self {
            since: cx.evidence().tick,
            bound,
            chat_mark: reach::last_chat_seq(cx),
            page: page(cx),
            here: cx.snapshot().here().map(|here| here.value),
        }
    }
    pub(super) fn started(self, name: PrereqWaitName) -> Self {
        api::host_log!(
            api::hostlog::Category::NavEvent,
            api::hostlog::Level::Info,
            "prereq wait-start={name:?} since={} bound={} from={:?}",
            self.since,
            self.bound,
            self.here
        );
        self
    }
    pub(super) fn spent(self, tick: u64) -> bool {
        tick.saturating_sub(self.since) > u64::from(self.bound)
    }
    pub(super) fn failure(self, wait: PrereqWaitName, tick: u64) -> PrereqFailure {
        wait_log(wait, self, tick, "spent");
        PrereqFailure::WaitSpent {
            wait,
            since: self.since,
            at: tick,
            bound: self.bound,
        }
    }
    pub(super) fn changed(self, cx: &ActionContext<'_>) -> bool {
        let now = page(cx);
        self.page != now
    }
}

pub(super) fn wait_log(name: PrereqWaitName, wait: TickWait, at: u64, end: &str) {
    api::host_log!(
        api::hostlog::Category::NavEvent,
        api::hostlog::Level::Info,
        "prereq wait={name:?} since={} at={at} count={} bound={} end={end} from={:?}",
        wait.since,
        at.saturating_sub(wait.since),
        wait.bound,
        wait.here
    );
}
