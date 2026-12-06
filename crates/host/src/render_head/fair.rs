//! Production fair admission, with optional calibration and diagnostic controls.
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
use client::render::backend::SceneProgress;
use std::num::NonZeroU64;

use std::sync::Arc;
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
use std::time::Duration;
use std::time::Instant;

use api::host_log;
use api::hostlog::{Category, Level};
use api::identity::Deadline;
#[cfg(feature = "render-test-hooks")]
use api::identity::SlotKey;
use client::client::Client;
use client::render::backend::{BackendKind, FrameOutput};

use crate::render::{
    FrameLease, HeadIdentity, HeadLease, RenderError, RenderService, RequestOutcome,
    ReservationIdentity, ReservationState, SceneEligibility, SceneHandle,
};

use super::head::Head;
use super::process::PROCESS;
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
use super::wake::lock;
use super::wake::HeadWake;

mod calibration;
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
mod latency;
mod paint;
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
mod stats;
#[cfg(feature = "render-test-hooks")]
pub mod test_hooks;

#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
pub use calibration::{
    calibration_configured, configure_calibration, configure_calibration_limits,
};
pub use calibration::{with_process_render_budget, CalibrationConfig};
pub(super) use paint::{admission, host_active, paint, submit, FairFrame};

/// One distinct ordinary due-scene opportunity, not a grant poll.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DueOpportunity(NonZeroU64);

#[cfg(feature = "render-test-hooks")]
pub(super) fn configured_test_control() -> Option<Arc<dyn test_hooks::RenderTestControl>> {
    calibration::configured_test_control()
}

pub(super) fn initialize() -> CalibrationConfig {
    calibration::initialize()
}

pub(super) fn head_budget() -> Option<client::render::budget::RenderBudget> {
    calibration::head_budget()
}

pub(super) fn process_budget_scope() -> Option<client::render::budget::RenderBudgetScope> {
    calibration::process_budget_scope()
}

pub(super) fn heartbeat(now: Instant, deadline: Option<Deadline>) -> Option<Deadline> {
    calibration::heartbeat(now, deadline)
}

/// One cross-thread grant delivery, measured at its four distinct boundaries.
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
#[derive(Debug, Clone, Copy)]
pub struct GrantLatency {
    reservation: ReservationIdentity,
    published_at: Instant,
    notified_at: Instant,
    woke_at: Instant,
    consumed_at: Instant,
}

#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
impl GrantLatency {
    fn observed(
        reservation: ReservationIdentity,
        published_at: Instant,
        notified_at: Instant,
        woke_at: Instant,
        consumed_at: Instant,
    ) -> Option<Self> {
        notified_at.checked_duration_since(published_at)?;
        woke_at.checked_duration_since(notified_at)?;
        consumed_at.checked_duration_since(woke_at)?;
        Some(Self {
            reservation,
            published_at,
            notified_at,
            woke_at,
            consumed_at,
        })
    }

    pub const fn reservation(self) -> ReservationIdentity {
        self.reservation
    }
    pub const fn published_at(self) -> Instant {
        self.published_at
    }
    pub const fn notified_at(self) -> Instant {
        self.notified_at
    }
    pub const fn woke_at(self) -> Instant {
        self.woke_at
    }
    pub const fn consumed_at(self) -> Instant {
        self.consumed_at
    }
    pub fn publication_to_consume(self) -> Duration {
        self.consumed_at.duration_since(self.published_at)
    }
    pub fn publication_to_notice(self) -> Duration {
        self.notified_at.duration_since(self.published_at)
    }
    pub fn notice_to_wake(self) -> Duration {
        self.woke_at.duration_since(self.notified_at)
    }
    pub fn wake_to_consume(self) -> Duration {
        self.consumed_at.duration_since(self.woke_at)
    }
}

/// A fixed-size identity-checked sample. No renderer container traversal occurs here.
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
#[derive(Debug, Clone, Copy)]
pub struct HeadFairStats {
    identity: HeadIdentity,
    due_skips: u64,
    max_due_skips: u64,
    skipped_due_opportunities: u64,
    expiry_streak: u64,
    max_expiry_streak: u64,
    expiry_events: u64,
    busy_paints: u64,
    busy_paint_time: Duration,
    granted_paints: u64,
    granted_paint_time: Duration,
    scene_consumes: u64,
    #[cfg(feature = "render-diagnostics")]
    rebuilt_scenes: u64,
    last_scene_consume_at: Option<Instant>,
    max_scene_consume_gap: Duration,
    scene_gap_window_start: Option<Instant>,
    max_window_scene_consume_gap: Duration,
    grant_delivery_samples: u64,
    max_grant_to_consume: Duration,
    max_publication_to_notice: Duration,
    max_notice_to_wake: Duration,
    max_wake_to_consume: Duration,
    grant_wake_samples: u64,
    last_grant_latency: Option<GrantLatency>,
    max_grant_latency: Option<GrantLatency>,
    scene_releases: u64,
    scene_lease_time: Duration,
    max_scene_lease_time: Duration,
    last_opportunity: Option<DueOpportunity>,
    last_expired: Option<ReservationIdentity>,
    oldest_demand_age: Duration,
    render_focused: Option<bool>,
    focus_applications: u64,
    backend: BackendKind,
    has_valid_scene: bool,
    scene_progress: SceneProgress,
    retained_storage_allocations: u64,
    retained_storage_bytes: usize,
}

#[derive(Default)]
struct SceneDemand {
    due_at: Option<Deadline>,
    reservation: Option<ReservationIdentity>,
}

pub(super) struct FairHead {
    identity: HeadIdentity,
    backend: BackendKind,
    demand: SceneDemand,
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    stats: HeadFairStats,
    next_opportunity: Option<NonZeroU64>,
    opportunity: Option<DueOpportunity>,
    focused: Option<bool>,
    #[cfg(feature = "render-test-hooks")]
    control: Option<Arc<dyn test_hooks::RenderTestControl>>,
    opportunity_exhausted: bool,
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    woke_at: Option<Instant>,
}

impl FairHead {
    #[cfg(feature = "render-test-hooks")]
    pub(super) fn observe_client_cycle(
        &self,
        slot: SlotKey,
        backend: BackendKind,
        cycle: i32,
        complete_game_scene: bool,
    ) {
        if let Some(control) = &self.control {
            control.client_cycle(slot, backend, cycle, complete_game_scene);
        }
    }

    pub(super) fn new(identity: HeadIdentity, backend: BackendKind) -> Self {
        Self {
            identity,
            backend,
            demand: SceneDemand::default(),
            #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
            stats: HeadFairStats {
                identity,
                due_skips: 0,
                max_due_skips: 0,
                skipped_due_opportunities: 0,
                expiry_streak: 0,
                max_expiry_streak: 0,
                expiry_events: 0,
                busy_paints: 0,
                busy_paint_time: Duration::ZERO,
                granted_paints: 0,
                granted_paint_time: Duration::ZERO,
                scene_consumes: 0,
                #[cfg(feature = "render-diagnostics")]
                rebuilt_scenes: 0,
                last_scene_consume_at: None,
                max_scene_consume_gap: Duration::ZERO,
                scene_gap_window_start: None,
                max_window_scene_consume_gap: Duration::ZERO,
                grant_delivery_samples: 0,
                max_grant_to_consume: Duration::ZERO,
                max_publication_to_notice: Duration::ZERO,
                max_notice_to_wake: Duration::ZERO,
                max_wake_to_consume: Duration::ZERO,
                grant_wake_samples: 0,
                last_grant_latency: None,
                max_grant_latency: None,
                scene_releases: 0,
                scene_lease_time: Duration::ZERO,
                max_scene_lease_time: Duration::ZERO,
                last_opportunity: None,
                last_expired: None,
                oldest_demand_age: Duration::ZERO,
                render_focused: Some(false),
                focus_applications: 0,
                backend,
                has_valid_scene: false,
                scene_progress: SceneProgress::NoScene,
                retained_storage_allocations: 0,
                retained_storage_bytes: 0,
            },
            next_opportunity: NonZeroU64::new(1),
            opportunity: None,
            focused: Some(false),
            #[cfg(feature = "render-test-hooks")]
            control: None,
            opportunity_exhausted: false,
            #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
            woke_at: None,
        }
    }
    #[cfg(feature = "render-test-hooks")]
    pub(super) fn with_control(
        mut self,
        control: Option<Arc<dyn test_hooks::RenderTestControl>>,
    ) -> Self {
        self.control = control;
        self
    }

    fn refresh(&mut self, snapshot: crate::render::HeadSnapshot, _now: Instant) {
        #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
        if snapshot.state() == ReservationState::Expired
            && snapshot.reservation() != self.stats.last_expired
        {
            self.stats.last_expired = snapshot.reservation();
            self.stats.expiry_events = self.stats.expiry_events.saturating_add(1);
            self.stats.expiry_streak = self.stats.expiry_streak.saturating_add(1);
            self.stats.max_expiry_streak =
                self.stats.max_expiry_streak.max(self.stats.expiry_streak);
        }
        match snapshot.state() {
            ReservationState::Pending | ReservationState::Granted | ReservationState::Expired => {
                self.demand.due_at = snapshot.due_at();
                self.demand.reservation = snapshot.reservation();
            }
            ReservationState::Cancelled => self.demand = SceneDemand::default(),
            ReservationState::Idle | ReservationState::Consumed => {}
        }
        #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
        {
            self.stats.oldest_demand_age = if matches!(
                snapshot.state(),
                ReservationState::Pending | ReservationState::Granted
            ) {
                snapshot.due_at().map_or(Duration::ZERO, |due| {
                    _now.saturating_duration_since(due.instant())
                })
            } else {
                Duration::ZERO
            };
        }
    }

    fn note_due(&mut self, now: Instant) -> Result<(), RenderError> {
        let Some(next) = self.next_opportunity else {
            self.opportunity_exhausted = true;
            return Err(RenderError::ReservationIdExhausted);
        };
        self.next_opportunity = next.get().checked_add(1).and_then(NonZeroU64::new);
        self.opportunity = Some(DueOpportunity(next));
        if self.demand.due_at.is_none() {
            self.demand.due_at = Some(Deadline::at(now));
        }
        Ok(())
    }
}

impl Head {
    pub(crate) fn slot_woke(&mut self, _now: Instant) {
        #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
        {
            self.fair.woke_at = Some(_now);
        }
    }

    pub(crate) fn reconcile_scene_eligibility(
        &mut self,
        eligibility: SceneEligibility,
        now: Instant,
    ) {
        let Some(lease) = self.lease.as_ref() else {
            return;
        };
        if self.fair.focused != Some(eligibility.focused) {
            match PROCESS.service.set_focused(lease, eligibility.focused, now) {
                Ok(()) => {
                    self.fair.focused = Some(eligibility.focused);
                    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
                    {
                        self.fair.stats.focus_applications =
                            self.fair.stats.focus_applications.saturating_add(1);
                    }
                }
                Err(error) => paint::report(Err(error)),
            }
        }
        #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
        {
            self.fair.stats.render_focused = self.fair.focused;
        }
        if self.backend_kind() != BackendKind::Gpu {
            #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
            self.output.publish_fair_stats(self.fair.stats);
            return;
        }
        match PROCESS.service.poll(lease, now) {
            Ok((_, snapshot)) => {
                self.fair.refresh(snapshot, now);
                if !eligibility.can_scene {
                    if matches!(
                        snapshot.state(),
                        ReservationState::Pending | ReservationState::Granted
                    ) {
                        paint::report(PROCESS.service.cancel_request(lease, now));
                    }
                    self.fair.demand = SceneDemand::default();
                    self.fair.opportunity = None;
                    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
                    {
                        self.fair.stats.oldest_demand_age = Duration::ZERO;
                    }
                }
            }
            Err(error) => paint::report(Err(error)),
        }
        #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
        self.output.publish_fair_stats(self.fair.stats);
    }

    pub(crate) fn has_grant(&self, now: Instant) -> bool {
        let Some(lease) = self.lease.as_ref() else {
            return false;
        };
        lease_grant_unexpired(lease, now)
    }

    pub(crate) fn note_due(&mut self, now: Instant) -> Result<(), RenderError> {
        if self.backend_kind() != BackendKind::Gpu {
            return Ok(());
        }
        self.fair.note_due(now)
    }
}

fn lease_grant_unexpired(lease: &HeadLease, now: Instant) -> bool {
    let snapshot = lease.snapshot().1;
    snapshot.state() == ReservationState::Granted
        && snapshot
            .expires_at()
            .is_some_and(|expiry| now < expiry.instant())
}

pub(super) fn retire(head: &mut Head) {
    head.fair.demand = SceneDemand::default();
    head.fair.opportunity = None;
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    {
        head.fair.stats.due_skips = 0;
        head.fair.stats.expiry_streak = 0;
        head.fair.stats.oldest_demand_age = Duration::ZERO;
        head.output.publish_fair_stats(head.fair.stats);
    }
}
