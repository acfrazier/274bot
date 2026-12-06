//! Host paint cadence: lease lending, GPU admission and scene submission.
use std::cell::Cell;
#[cfg(feature = "render-test-hooks")]
use std::cell::RefCell;
#[cfg(feature = "render-test-hooks")]
use std::marker::PhantomData;
#[cfg(feature = "render-test-hooks")]
use std::rc::Rc;
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
use std::time::Duration;
use std::time::Instant;

#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
use api::identity::PublishSequence;
use client::render::backend::gpu::{SceneAdmission, SceneSubmit};
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
use std::sync::atomic::Ordering;

use super::super::head::{GpuFrame, GPU_FRAME};
use super::*;

thread_local! {
    static HOST_ACTIVE: Cell<bool> = const { Cell::new(false) };
    #[cfg(feature = "render-test-hooks")]
    static OWNS_LEASE: Cell<bool> = const { Cell::new(false) };
    #[cfg(feature = "render-test-hooks")]
    static RESERVATION: Cell<Option<ReservationIdentity>> = const { Cell::new(None) };
    #[cfg(feature = "render-test-hooks")]
    static CONTROL: RefCell<Option<(HeadIdentity, Arc<dyn test_hooks::RenderTestControl>)>> = const { RefCell::new(None) };
}

struct HostPaintScope {
    previous: bool,
    #[cfg(feature = "render-test-hooks")]
    previous_control: Option<(HeadIdentity, Arc<dyn test_hooks::RenderTestControl>)>,
    #[cfg(feature = "render-test-hooks")]
    previous_lease: bool,
    #[cfg(feature = "render-test-hooks")]
    previous_reservation: Option<ReservationIdentity>,
    #[cfg(feature = "render-test-hooks")]
    _thread_bound: PhantomData<Rc<()>>,
}
impl HostPaintScope {
    fn enter(_head: &Head) -> Self {
        Self {
            previous: HOST_ACTIVE.replace(true),
            #[cfg(feature = "render-test-hooks")]
            previous_control: CONTROL.replace(
                _head
                    .fair
                    .control
                    .as_ref()
                    .map(|control| (_head.identity, Arc::clone(control))),
            ),
            #[cfg(feature = "render-test-hooks")]
            previous_lease: OWNS_LEASE.replace(false),
            #[cfg(feature = "render-test-hooks")]
            previous_reservation: RESERVATION.replace(None),
            #[cfg(feature = "render-test-hooks")]
            _thread_bound: PhantomData,
        }
    }
}
impl Drop for HostPaintScope {
    fn drop(&mut self) {
        HOST_ACTIVE.set(self.previous);
        #[cfg(feature = "render-test-hooks")]
        {
            CONTROL.replace(self.previous_control.take());
            OWNS_LEASE.set(self.previous_lease);
            RESERVATION.set(self.previous_reservation);
        }
    }
}

pub fn host_active() -> bool {
    HOST_ACTIVE.get()
}

#[cfg(feature = "render-test-hooks")]
fn event(point: test_hooks::RenderTestPoint) {
    CONTROL.with(|cell| {
        if let Some((head, control)) = cell.borrow().as_ref() {
            control.at(test_hooks::RenderTestEvent {
                head: *head,
                point,
                owns_lease: OWNS_LEASE.get(),
                reservation: RESERVATION.get(),
            });
        }
    });
}

#[cfg(feature = "render-test-hooks")]
fn bridge(point: client::render::backend::gpu::test_hooks::SceneTestPoint) {
    use client::render::backend::gpu::test_hooks::SceneTestPoint;
    match point {
        SceneTestPoint::AfterAdmission | SceneTestPoint::VertexCoordinateOverflow => {}
        SceneTestPoint::BeforeTerminal => event(test_hooks::RenderTestPoint::BeforeTerminal),
        SceneTestPoint::OverlayEntry => event(test_hooks::RenderTestPoint::OverlayEntry),
    }
}

#[cfg(feature = "render-test-hooks")]
struct LoadingPaintScope<'a> {
    client: &'a mut Client,
    previous: Option<i32>,
    previous_cross: Option<(i32, i32, i32, i32)>,
}
#[cfg(feature = "render-test-hooks")]
impl<'a> LoadingPaintScope<'a> {
    fn enter(client: &'a mut Client, loading: bool) -> Self {
        let previous = (loading && client.ingame).then_some(client.scene_state);
        if previous.is_some() {
            client.scene_state = 1;
        }
        Self {
            client,
            previous,
            previous_cross: None,
        }
    }
    fn cross_paint(&mut self, input: Option<test_hooks::RenderTestCross>) {
        let Some(input) = input.filter(|_| self.client.ingame) else {
            return;
        };
        self.previous_cross = Some((
            self.client.cross_mode,
            self.client.cross_cycle,
            self.client.cross_x,
            self.client.cross_y,
        ));
        self.client.cross_cycle = 0;
        match input {
            test_hooks::RenderTestCross::Hidden => self.client.cross_mode = 0,
            test_hooks::RenderTestCross::At { x, y } => {
                self.client.cross_mode = 1;
                self.client.cross_x = x;
                self.client.cross_y = y;
            }
        }
    }
    fn client(&mut self) -> &mut Client {
        self.client
    }
}
#[cfg(feature = "render-test-hooks")]
impl Drop for LoadingPaintScope<'_> {
    fn drop(&mut self) {
        if let Some(previous) = self.previous {
            self.client.scene_state = previous;
        }
        if let Some((mode, cycle, x, y)) = self.previous_cross {
            self.client.cross_mode = mode;
            self.client.cross_cycle = cycle;
            self.client.cross_x = x;
            self.client.cross_y = y;
        }
    }
}

pub struct FairFrame {
    head: FairHead,
    lease: Option<FrameLease>,
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    consumed_at: Option<Instant>,
}

struct FairLent<'a> {
    lease: &'a mut Option<HeadLease>,
    scenes: &'a mut u64,
    state: &'a mut FairHead,
}
impl<'a> FairLent<'a> {
    fn lend(
        lease: &'a mut Option<HeadLease>,
        scenes: &'a mut u64,
        state: &'a mut FairHead,
        _wake: &Arc<HeadWake>,
    ) -> Self {
        let empty = FairHead::new(state.identity, state.backend);
        let lent_state = std::mem::replace(state, empty);
        let frame = GpuFrame {
            lease: lease.take().expect("attached head owns its lease"),
            #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
            wake: Arc::clone(_wake),
            scenes: *scenes,
            fair: Some(FairFrame {
                head: lent_state,
                lease: None,
                #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
                consumed_at: None,
            }),
        };
        GPU_FRAME.with(|cell| {
            assert!(
                cell.borrow().is_none(),
                "a slot cannot recursively lend a render head"
            );
            *cell.borrow_mut() = Some(frame);
        });
        Self {
            lease,
            scenes,
            state,
        }
    }
}
impl Drop for FairLent<'_> {
    fn drop(&mut self) {
        if let Some(mut frame) = GPU_FRAME.with(|cell| cell.borrow_mut().take()) {
            let mut fair = frame.fair.take().expect("fair lend has fair state");
            drop(fair.lease.take());
            *self.lease = Some(frame.lease);
            *self.scenes = frame.scenes;
            *self.state = fair.head;
        }
    }
}

pub fn paint(head: &mut Head, client: &mut Client) -> FrameOutput {
    let _scope = HostPaintScope::enter(head);
    #[cfg(feature = "render-test-hooks")]
    let _observer = client::render::backend::gpu::test_hooks::install_for_thread(bridge);
    #[cfg(feature = "render-test-hooks")]
    let failure = head
        .fair
        .control
        .as_ref()
        .and_then(|control| control.resource_failure());
    #[cfg(feature = "render-test-hooks")]
    let _failure = failure.map(client::render::backend::gpu::test_hooks::resource_failure_at);
    #[cfg(feature = "render-test-hooks")]
    let mut loading_scope = begin_loading_paint(head, client);
    #[cfg(feature = "render-test-hooks")]
    let client = loading_scope.client();

    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    let start = Instant::now();
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    let consumes = head.fair.stats.scene_consumes;
    let output = if head.backend_kind() == BackendKind::Gpu {
        let _lent = FairLent::lend(
            &mut head.lease,
            &mut head.scenes,
            &mut head.fair,
            &head.wake,
        );
        head.renderer.mainredraw(&mut *client)
    } else {
        head.renderer.mainredraw(&mut *client)
    };
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    record_paint_stats(head, client.scene_state, start, consumes);
    #[cfg(feature = "draw-memory-case")]
    crate::draw_memory_case::record_render_path(
        head.backend_kind() == BackendKind::Cpu && host_active(),
        head.renderer.retained_storage_bytes(),
    );
    output
}

#[cfg(feature = "render-test-hooks")]
fn begin_loading_paint<'a>(head: &Head, client: &'a mut Client) -> LoadingPaintScope<'a> {
    let loading = head
        .fair
        .control
        .as_ref()
        .is_some_and(|control| control.loading_paint());
    let mut scope = LoadingPaintScope::enter(client, loading);
    scope.cross_paint(
        head.fair
            .control
            .as_ref()
            .and_then(|control| control.cross_paint()),
    );
    scope
}

#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
fn record_paint_stats(head: &mut Head, client_scene_state: i32, start: Instant, consumes: u64) {
    let elapsed = start.elapsed();
    if head.backend_kind() == BackendKind::Gpu {
        record_grant_or_busy(head, client_scene_state, elapsed, consumes);
    }
    head.fair.stats.has_valid_scene = head.renderer.has_valid_scene();
    #[cfg(feature = "render-diagnostics")]
    head.fair
        .stats
        .observe_scene_progress(head.renderer.scene_progress());
    #[cfg(not(feature = "render-diagnostics"))]
    {
        head.fair.stats.scene_progress = head.renderer.scene_progress();
    }
    head.fair.stats.retained_storage_allocations = head.renderer.retained_storage_allocations();
    head.fair.stats.retained_storage_bytes = head.renderer.retained_storage_bytes();
    head.output.publish_fair_stats(head.fair.stats);
}

#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
fn record_grant_or_busy(
    head: &mut Head,
    client_scene_state: i32,
    elapsed: Duration,
    consumes: u64,
) {
    if head.fair.stats.scene_consumes > consumes {
        head.fair.stats.granted_paints = head.fair.stats.granted_paints.saturating_add(1);
        head.fair.stats.granted_paint_time =
            head.fair.stats.granted_paint_time.saturating_add(elapsed);
    } else if client_scene_state == 2 {
        head.fair.stats.busy_paints = head.fair.stats.busy_paints.saturating_add(1);
        head.fair.stats.busy_paint_time = head.fair.stats.busy_paint_time.saturating_add(elapsed);
        PROCESS.counters.busy.fetch_add(1, Ordering::Relaxed);
    }
    if let Some(opportunity) = head.fair.opportunity.take() {
        if head.fair.stats.last_opportunity != Some(opportunity) {
            head.fair.stats.last_opportunity = Some(opportunity);
            if head.fair.stats.scene_consumes == consumes {
                head.fair.stats.due_skips = head.fair.stats.due_skips.saturating_add(1);
                head.fair.stats.max_due_skips =
                    head.fair.stats.max_due_skips.max(head.fair.stats.due_skips);
                head.fair.stats.skipped_due_opportunities =
                    head.fair.stats.skipped_due_opportunities.saturating_add(1);
            }
        }
    }
}

pub fn admission() -> SceneAdmission {
    GPU_FRAME.with(|cell| {
        let mut frame = cell.borrow_mut();
        let Some(frame) = frame.as_mut() else {
            return SceneAdmission::Standalone;
        };
        #[cfg(feature = "render-test-hooks")]
        let now = frame_control_now(frame);
        #[cfg(not(feature = "render-test-hooks"))]
        let now = Instant::now();
        admit(frame, &PROCESS.service, now)
    })
}

#[cfg(feature = "render-test-hooks")]
fn frame_control_now(frame: &GpuFrame) -> Instant {
    frame
        .fair
        .as_ref()
        .and_then(|fair| fair.head.control.as_ref())
        .map_or_else(Instant::now, |control| control.now())
}

fn admit(frame: &mut GpuFrame, service: &RenderService, now: Instant) -> SceneAdmission {
    let Some(fair) = frame.fair.as_mut() else {
        return SceneAdmission::Standalone;
    };
    if fair.head.opportunity_exhausted {
        return SceneAdmission::Retained;
    }
    let due = fair.head.demand.due_at.unwrap_or_else(|| Deadline::at(now));
    let request = service.request_frame(&frame.lease, due, now);
    let (_grant_sequence, grant_snapshot) = frame.lease.snapshot();
    fair.head.refresh(grant_snapshot, now);
    let identity = match request {
        Ok(RequestOutcome::Busy(identity)) => {
            fair.head.demand.reservation = Some(identity);
            return SceneAdmission::Retained;
        }
        Ok(RequestOutcome::Granted(identity)) => identity,
        Err(error) => {
            report(Err(error));
            return SceneAdmission::Retained;
        }
    };
    match service.try_consume(&frame.lease, identity, now) {
        Ok(lease) => {
            #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
            record_consume_stats(fair, &frame.wake, grant_snapshot, _grant_sequence, identity);
            fair.lease = Some(lease);
            fair.head.demand = SceneDemand::default();
            #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
            reset_consume_streaks(fair);
            #[cfg(feature = "render-test-hooks")]
            note_consume_observed(identity);
            SceneAdmission::Rebuild
        }
        Err(error) => note_consume_refused(fair, frame.lease.snapshot().1, now, error),
    }
}

#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
fn reset_consume_streaks(fair: &mut FairFrame) {
    fair.head.stats.due_skips = 0;
    fair.head.stats.expiry_streak = 0;
    fair.head.stats.scene_consumes = fair.head.stats.scene_consumes.saturating_add(1);
    fair.head.stats.oldest_demand_age = Duration::ZERO;
}

#[cfg(feature = "render-test-hooks")]
fn note_consume_observed(identity: ReservationIdentity) {
    OWNS_LEASE.set(true);
    RESERVATION.set(Some(identity));
    event(test_hooks::RenderTestPoint::AfterConsume);
}

#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
fn record_consume_stats(
    fair: &mut FairFrame,
    wake: &Arc<HeadWake>,
    grant_snapshot: crate::render::HeadSnapshot,
    grant_sequence: PublishSequence,
    identity: ReservationIdentity,
) {
    let consumed_at = Instant::now();
    let stats = &mut fair.head.stats;
    if let Some(previous) = stats.last_scene_consume_at.replace(consumed_at) {
        stats.max_scene_consume_gap = stats
            .max_scene_consume_gap
            .max(consumed_at.saturating_duration_since(previous));
    }
    record_delivery_sample(stats, &grant_snapshot, consumed_at);
    if let Some(latency) = grant_snapshot
        .granted_at()
        .zip(wake.grant_notice(grant_sequence))
        .zip(fair.head.woke_at)
        .and_then(|((published, notified), woke)| {
            GrantLatency::observed(identity, published, notified, woke, consumed_at)
        })
    {
        stats.grant_wake_samples = stats.grant_wake_samples.saturating_add(1);
        stats.last_grant_latency = Some(latency);
        stats.max_publication_to_notice = stats
            .max_publication_to_notice
            .max(latency.publication_to_notice());
        stats.max_notice_to_wake = stats.max_notice_to_wake.max(latency.notice_to_wake());
        stats.max_wake_to_consume = stats.max_wake_to_consume.max(latency.wake_to_consume());
        if stats.max_grant_latency.is_none_or(|previous| {
            latency.publication_to_consume() > previous.publication_to_consume()
        }) {
            stats.max_grant_latency = Some(latency);
        }
    }
    fair.consumed_at = Some(consumed_at);
}

#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
fn record_delivery_sample(
    stats: &mut HeadFairStats,
    grant_snapshot: &crate::render::HeadSnapshot,
    consumed_at: Instant,
) {
    if let Some(elapsed) = grant_snapshot
        .granted_at()
        .and_then(|published_at| consumed_at.checked_duration_since(published_at))
    {
        stats.grant_delivery_samples = stats.grant_delivery_samples.saturating_add(1);
        stats.max_grant_to_consume = stats.max_grant_to_consume.max(elapsed);
    }
}

fn note_consume_refused(
    fair: &mut FairFrame,
    snapshot: crate::render::HeadSnapshot,
    now: Instant,
    error: RenderError,
) -> SceneAdmission {
    fair.head.refresh(snapshot, now);
    match error {
        RenderError::Expired
        | RenderError::Cancelled
        | RenderError::StaleReservation
        | RenderError::NotGranted => {}
        _ => report(Err(error)),
    }
    SceneAdmission::Retained
}

pub fn submit(frame: &mut GpuFrame, submit: &mut dyn FnMut()) {
    let fair = frame.fair.as_mut().expect("fair callback owns fair state");
    let Some(lease) = fair.lease.take() else {
        return;
    };
    submit();
    #[cfg(feature = "render-test-hooks")]
    let now = control_now(fair.head.control.as_deref());
    #[cfg(not(feature = "render-test-hooks"))]
    let now = Instant::now();
    match client::render::backend::gpu::current_scene_submit_result() {
        SceneSubmit::Submitted => {
            PROCESS.counters.leased(None);
            frame.scenes = frame.scenes.saturating_add(1);
            report(lease.publish_retained_scene(SceneHandle::from_opaque(frame.scenes)));
        }
        SceneSubmit::LockContended => {
            report_fault(&lease, crate::render::RenderFaultKind::LockContention, now)
        }
        SceneSubmit::ResourceLimited => {
            report_fault(&lease, crate::render::RenderFaultKind::ResourceLimit, now)
        }
        SceneSubmit::NotRun => host_log!(
            Category::Lifecycle,
            Level::Warn,
            "render callback did not submit the consumed scene"
        ),
    }
    #[cfg(feature = "render-test-hooks")]
    event(test_hooks::RenderTestPoint::BeforeLeaseRelease);
    #[cfg(feature = "render-test-hooks")]
    let finished_at = control_now(fair.head.control.as_deref());
    #[cfg(not(feature = "render-test-hooks"))]
    let finished_at = Instant::now();
    report(lease.finish(finished_at));
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    record_release_stats(fair);
    #[cfg(feature = "render-test-hooks")]
    {
        OWNS_LEASE.set(false);
        RESERVATION.set(None);
        event(test_hooks::RenderTestPoint::AfterLeaseRelease);
    }
}

#[cfg(feature = "render-test-hooks")]
fn control_now(control: Option<&dyn test_hooks::RenderTestControl>) -> Instant {
    control.map_or_else(Instant::now, |control| control.now())
}

fn report_fault(lease: &FrameLease, kind: crate::render::RenderFaultKind, now: Instant) {
    report(PROCESS.service.record_fault(lease.identity(), kind, now));
}

#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
fn record_release_stats(fair: &mut FairFrame) {
    if let Some(consumed_at) = fair.consumed_at.take() {
        let elapsed = consumed_at.elapsed();
        let stats = &mut fair.head.stats;
        stats.scene_releases = stats.scene_releases.saturating_add(1);
        stats.scene_lease_time = stats.scene_lease_time.saturating_add(elapsed);
        stats.max_scene_lease_time = stats.max_scene_lease_time.max(elapsed);
    }
}

pub(super) fn report(result: Result<(), RenderError>) {
    if let Err(error) = result {
        host_log!(Category::Lifecycle, Level::Warn, "fair render: {error}");
    }
}
