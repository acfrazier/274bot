//! Per-slot production fair rendering over one process render service.
//!
//! A drawing slot attaches a [`HeadLease`] carrying `(SlotKey, head_generation)`
//! and retires it on draw-off, backend changes or slot exit. Reattach preserves
//! the Client and connection. GPU scene admission never waits for another
//! head: Busy paints reuse the retained scene and continue overlays. CPU heads
//! own their clean retained scene without reserving the GPU workspace.
//! The independent pump expires unconsumed grants and reports consumed overruns
//! without reclaiming a workspace that is still in use.
//!
//! A head publishes frames only into its slot's output mailbox while it is
//! that mailbox's attached head ([`FrameBuf`] checks the identity), and a
//! GPU head publishes its retained scene only through its live frame lease.

use std::cell::RefCell;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use api::host_log;
use api::hostlog::{Category, Level};
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
use api::identity::PublishSequence;
use api::identity::{Deadline, Notice, Notifier, SlotKey};
use client::client::Client;
use client::render::backend::{BackendKind, FrameOutput};
use client::render::Renderer;

use crate::render::{
    FrameLease, HeadIdentity, HeadLease, RenderError, RenderPumpLease, RenderService,
    RequestOutcome, ReservationIdentity, SceneHandle,
};
use crate::slot_io::FramePaintStatus;
use crate::FrameBuf;

mod fair;
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
pub use fair::calibration_configured;
#[cfg(feature = "render-test-hooks")]
pub use fair::test_hooks;
pub use fair::with_process_render_budget;
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
pub use fair::{
    configure_calibration, configure_calibration_limits, CalibrationConfig, DueOpportunity,
    GrantLatency, HeadFairStats,
};

pub(crate) fn slot_budget_scope(
    head: Option<&Head>,
) -> Option<client::render::budget::RenderBudgetScope> {
    LazyLock::force(&PROCESS);
    head.and_then(Head::budget_scope)
        .or_else(fair::process_budget_scope)
}

/// Maximum lifetime of an unconsumed GPU scene grant.
pub const RENDER_GRANT_TTL: Duration = Duration::from_millis(100);

/// Maximum consumed scene duration before the pump reports an overrun.
pub const RENDER_SCENE_QUANTUM: Duration = Duration::from_millis(1000);

/// The one process service, its independent pump registration and the
/// counters of its GPU scene submissions.
struct ProcessRender {
    service: RenderService,
    pump: RenderPumpLease,
    counters: WorkspaceCounters,
}

/// The process service, independent pump and GPU scene-submission counters.
fn build_process_render() -> ProcessRender {
    let config = fair::initialize();
    client::render::backend::gpu::set_scene_admission_hook(fair::admission);
    client::render::backend::cpu::set_cpu_host_overlay_hook(fair::host_active);
    client::render::backend::gpu::set_scene_workspace_hook(scene_workspace);
    let service =
        RenderService::new(config.grant_ttl).expect("the grant lifetime is positive and finite");
    service
        .set_consumed_quantum(config.scene_quantum)
        .expect("the scene quantum is positive and finite");
    let pump = service
        .register_pump()
        .expect("a new service registers its one pump");
    ProcessRender {
        service,
        pump,
        counters: WorkspaceCounters::default(),
    }
}

static PROCESS: LazyLock<ProcessRender> = LazyLock::new(build_process_render);

/// Run the process render pump at `now` and return its next deadline. The
/// headed composition calls it from its own loop (the panel window), so a
/// grant whose head stopped consuming expires at its deadline even when no
/// slot asks for a frame.
pub fn pump(now: Instant) -> Option<Deadline> {
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    {
        let entered_at = Instant::now();
        PROCESS.counters.record_pump(entered_at);
    }
    match PROCESS.service.pump(&PROCESS.pump, now) {
        Ok(deadline) => fair::heartbeat(now, deadline),
        Err(error) => {
            host_log!(Category::Lifecycle, Level::Warn, "render pump: {error}");
            None
        }
    }
}

/// What GPU scene submissions in this process have cost in workspace
/// admission so far: the evidence for the wrap's retained wait.
pub fn workspace_stats() -> WorkspaceStats {
    let mut stats = PROCESS.counters.stats();
    stats.faults = PROCESS.service.fault_stats();
    stats
}

/// Acknowledge an incident without clearing its totals or live ownership.
pub fn acknowledge_fault(sequence: u64) -> Result<(), RenderError> {
    PROCESS.service.acknowledge_fault(sequence)
}

/// A snapshot of the process's GPU scene-workspace counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WorkspaceStats {
    leased: u64,
    waited: u64,
    wait_ns: u64,
    max_wait_ns: u64,
    unleased: u64,
    faults: crate::render::RenderFaultStats,
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    busy: u64,
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    pump_calls: u64,
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    max_pump_interval_ns: u64,
}

impl WorkspaceStats {
    pub const fn faults(&self) -> crate::render::RenderFaultStats {
        self.faults
    }

    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    pub const fn busy(&self) -> u64 {
        self.busy
    }
    /// Process-lifetime count of calls to the central render pump.
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    pub const fn pump_calls(self) -> u64 {
        self.pump_calls
    }

    /// Longest process-lifetime interval between central render pump entries.
    /// Measured with actual monotonic time, independently of caller time.
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    pub const fn max_pump_interval(self) -> Duration {
        Duration::from_nanos(self.max_pump_interval_ns)
    }

    /// Scene submissions that ran under a frame lease.
    pub const fn leased(self) -> u64 {
        self.leased
    }

    /// Of the leased submissions, those that found the workspace held and
    /// waited for their own grant.
    pub const fn waited(self) -> u64 {
        self.waited
    }

    /// Total time leased submissions spent waiting for their grant.
    pub const fn wait(self) -> Duration {
        Duration::from_nanos(self.wait_ns)
    }

    /// The longest single wait for a grant.
    pub const fn max_wait(self) -> Duration {
        Duration::from_nanos(self.max_wait_ns)
    }

    /// Submissions that ran under the client's lock alone because their head
    /// had no grant (retired under the frame).
    pub const fn unleased(self) -> u64 {
        self.unleased
    }
}

#[derive(Default)]
struct WorkspaceCounters {
    leased: AtomicU64,
    waited: AtomicU64,
    wait_ns: AtomicU64,
    max_wait_ns: AtomicU64,
    unleased: AtomicU64,
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    busy: AtomicU64,
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    pump_calls: AtomicU64,
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    last_pump_at: Mutex<Option<Instant>>,
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    max_pump_interval_ns: AtomicU64,
}

impl WorkspaceCounters {
    fn leased(&self, wait: Option<Duration>) {
        self.leased.fetch_add(1, Ordering::Relaxed);
        if let Some(wait) = wait {
            let nanos = u64::try_from(wait.as_nanos()).unwrap_or(u64::MAX);
            self.waited.fetch_add(1, Ordering::Relaxed);
            self.wait_ns.fetch_add(nanos, Ordering::Relaxed);
            self.max_wait_ns.fetch_max(nanos, Ordering::Relaxed);
        }
    }

    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    fn record_pump(&self, entered_at: Instant) {
        self.pump_calls.fetch_add(1, Ordering::Relaxed);
        let previous = lock(&self.last_pump_at).replace(entered_at);
        if let Some(previous) = previous {
            let nanos = u64::try_from(entered_at.saturating_duration_since(previous).as_nanos())
                .unwrap_or(u64::MAX);
            self.max_pump_interval_ns
                .fetch_max(nanos, Ordering::Relaxed);
        }
    }

    fn stats(&self) -> WorkspaceStats {
        WorkspaceStats {
            leased: self.leased.load(Ordering::Relaxed),
            waited: self.waited.load(Ordering::Relaxed),
            wait_ns: self.wait_ns.load(Ordering::Relaxed),
            max_wait_ns: self.max_wait_ns.load(Ordering::Relaxed),
            unleased: self.unleased.load(Ordering::Relaxed),
            faults: crate::render::RenderFaultStats::default(),
            #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
            busy: self.busy.load(Ordering::Relaxed),
            #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
            pump_calls: self.pump_calls.load(Ordering::Relaxed),
            #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
            max_pump_interval_ns: self.max_pump_interval_ns.load(Ordering::Relaxed),
        }
    }
}

/// A slot worker's render envelope: the worker's [`SlotKey`] and its
/// single-consumer output mailbox. Composition mints the key once per worker
/// lifetime, so every head the worker attaches carries it.
#[derive(Clone)]
pub struct SlotRender {
    slot: SlotKey,
    output: Arc<FrameBuf>,
    wake: Arc<dyn Notifier>,
    #[cfg(feature = "render-test-hooks")]
    test_control: Option<Arc<dyn test_hooks::RenderTestControl>>,
}

impl SlotRender {
    /// The envelope for one slot worker.
    pub fn new(slot: SlotKey, output: Arc<FrameBuf>, _wake: Arc<dyn Notifier>) -> Self {
        Self {
            slot,
            output,
            wake: _wake,
            #[cfg(feature = "render-test-hooks")]
            test_control: fair::configured_test_control(),
        }
    }

    #[cfg(feature = "render-test-hooks")]
    pub fn with_test_control(mut self, control: Arc<dyn test_hooks::RenderTestControl>) -> Self {
        self.test_control = Some(control);
        self
    }

    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    pub fn fair_stats(&self) -> Option<HeadFairStats> {
        self.output.fair_stats()
    }

    #[cfg(feature = "render-test-hooks")]
    pub(crate) fn render_now(&self, fallback: Instant) -> Instant {
        self.test_control
            .as_ref()
            .map_or(fallback, |control| control.now())
    }

    #[cfg(feature = "render-test-hooks")]
    pub(crate) fn loading_paint(&self) -> bool {
        self.test_control
            .as_ref()
            .is_some_and(|control| control.loading_paint())
    }

    /// The slot worker lifetime every head of this slot carries.
    pub fn slot(&self) -> SlotKey {
        self.slot
    }

    /// The slot's single-consumer output mailbox.
    pub fn output(&self) -> &Arc<FrameBuf> {
        &self.output
    }
}

impl fmt::Debug for SlotRender {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SlotRender")
            .field("slot", &self.slot)
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "render-diagnostics")]
struct BudgetObservationClock(Instant);

#[cfg(feature = "render-diagnostics")]
impl BudgetObservationClock {
    fn due(&mut self, now: Instant) -> bool {
        if now.saturating_duration_since(self.0) < std::time::Duration::from_secs(1) {
            return false;
        }
        self.0 = now;
        true
    }
}
/// One attached head: its service lease and the per-slot `Renderer` that
/// draws it.
pub(crate) struct Head {
    /// `None` only while a GPU frame lends the lease to the scene hook.
    lease: Option<HeadLease>,
    identity: HeadIdentity,
    wake: Arc<HeadWake>,
    output: Arc<FrameBuf>,
    /// GPU scene submissions this head has published as its retained scene.
    scenes: u64,
    renderer: Renderer,
    /// The build request, so a GPU↔CPU or memory-mode change on a live slot
    /// is a retire and reattach, not a restart.
    prefer_cpu: bool,
    lowmem: bool,
    fair: fair::FairHead,
    budget: Option<client::render::budget::RenderBudget>,
    #[cfg(feature = "render-diagnostics")]
    budget_observation_clock: BudgetObservationClock,
}

impl Head {
    /// Attach `render`'s slot to the process service, then build its backend.
    /// A refused attach builds nothing. From here on the slot's output
    /// mailbox accepts this head's frames.
    pub(crate) fn attach(
        render: &SlotRender,
        prefer_cpu: bool,
        lowmem: bool,
    ) -> Result<Self, RenderError> {
        let wake = Arc::new(HeadWake::new(Arc::clone(&render.wake)));
        let notifier: Arc<dyn Notifier> = wake.clone();
        let lease = PROCESS
            .service
            .attach(&PROCESS.pump, render.slot, notifier)?;
        let identity = lease.identity();
        let budget = fair::head_budget();
        let _budget_scope = budget
            .as_ref()
            .map(client::render::budget::RenderBudget::scope);
        // GPU-first (the host default): the head prefers the wgpu backend,
        // with `CpuBackend` as the fallback on wgpu init failure
        // (`Renderer::new_prefer` selects, `Renderer::backend_kind` reports);
        // `BOT_CPU=1` forces the CPU fidelity path. GPU set-up blocks on the
        // driver: not time the host kept us waiting.
        let renderer = crate::capacity::off_cpu_wait(|| Renderer::new_prefer(lowmem, !prefer_cpu));
        render.output.attach_head(identity);
        let fair = {
            let fair = fair::FairHead::new(identity, renderer.backend_kind());
            #[cfg(feature = "render-test-hooks")]
            let fair = fair.with_control(render.test_control.clone());
            fair
        };
        #[cfg(feature = "render-diagnostics")]
        emit_budget_samples(budget.as_ref(), identity, "initial");
        Ok(Self {
            lease: Some(lease),
            identity,
            wake,
            output: Arc::clone(&render.output),
            scenes: 0,
            renderer,
            prefer_cpu,
            lowmem,
            fair,
            budget,
            #[cfg(feature = "render-diagnostics")]
            budget_observation_clock: BudgetObservationClock(Instant::now()),
        })
    }

    /// Whether the head was built with the CPU request.
    pub(crate) fn prefer_cpu(&self) -> bool {
        self.prefer_cpu
    }

    /// The memory mode the head was built with.
    pub(crate) fn lowmem(&self) -> bool {
        self.lowmem
    }

    /// The backend the head actually got (a GPU request can fall back).
    pub(crate) fn backend_kind(&self) -> BackendKind {
        self.renderer.backend_kind()
    }

    /// Release retained GPU nav resources after the client input clears.
    pub(crate) fn release_nav_debug_overlay(&mut self) {
        self.renderer.release_nav_debug_overlay();
    }

    pub(crate) fn budget_scope(&self) -> Option<client::render::budget::RenderBudgetScope> {
        self.budget
            .as_ref()
            .map(client::render::budget::RenderBudget::scope)
    }

    #[cfg(feature = "render-test-hooks")]
    pub(crate) fn observe_client_cycle(&self, client: &Client) {
        self.fair.observe_client_cycle(
            self.identity.slot(),
            self.renderer.backend_kind(),
            client.loop_cycle,
            client.ingame && client.scene_state == 2 && self.renderer.has_valid_scene(),
        );
    }

    /// Paint one frame. A GPU head lends its lease to this thread's scene
    /// hook for the frame, so its scene submission runs under a frame lease.
    #[inline]
    pub(crate) fn paint(&mut self, client: &mut Client) -> FrameOutput {
        #[cfg(feature = "draw-memory-case")]
        {
            crate::draw_memory_case::paint(client, self.identity, |client| {
                let output = self.paint_without_memory_case(client);
                let census = self.renderer.memory_case_census(&output);
                (output, census)
            })
        }
        #[cfg(not(feature = "draw-memory-case"))]
        self.paint_without_memory_case(client)
    }

    fn paint_without_memory_case(&mut self, client: &mut Client) -> FrameOutput {
        let _budget_scope = self
            .budget
            .as_ref()
            .map(client::render::budget::RenderBudget::scope);
        let frame = fair::paint(self, client);
        #[cfg(feature = "draw-memory-profile")]
        if let Some(request) = self.output.render_bytes_request(self.identity) {
            let output_pixels = match &frame {
                FrameOutput::PixMap(pixmap) => {
                    pixmap.pixels.capacity() * std::mem::size_of::<i32>()
                }
                _ => self.output.render_output_storage_bytes(),
            };
            self.output.publish_render_bytes_sample(
                self.identity,
                request,
                self.renderer.render_bytes().with_host_storage(
                    output_pixels,
                    client
                        .nav_debug_paint()
                        .map_or(0, |paint| paint.retained_bytes()),
                    client.world.render_storage_bytes(),
                ),
            );
        }
        #[cfg(feature = "render-diagnostics")]
        if self.budget_observation_clock.due(Instant::now()) {
            emit_budget_samples(self.budget.as_ref(), self.identity, "periodic");
        }
        frame
    }

    fn publication_status(&self) -> FramePaintStatus {
        let recovered_fault = self.renderer.render_fault();
        FramePaintStatus::new(self.renderer.has_valid_scene(), recovered_fault)
    }

    /// Publish a painted frame into the slot's output mailbox. Refused, and
    /// the frame dropped, unless this head is still that mailbox's attached
    /// head. (The journal paint-proof build publishes through
    /// `publish_journal_paint` instead.)
    #[cfg(not(feature = "journal-paint-proof"))]
    pub(crate) fn publish(&self, frame: FrameOutput) -> bool {
        self.output
            .publish_with_status(self.identity, frame, self.publication_status())
    }

    /// `publish` for the journal paint-proof fixture: the same identity check,
    /// with the paint's journal stamp.
    #[cfg(feature = "journal-paint-proof")]
    pub(crate) fn publish_journal_paint(
        &self,
        frame: FrameOutput,
        stamp: crate::JournalPaintStamp,
    ) -> bool {
        self.output
            .publish_journal_paint(self.identity, frame, stamp, self.publication_status())
    }

    /// Detach in today's order: retire the lease (its generation stops
    /// admitting), drain the output mailbox so no consumer keeps a GPU frame
    /// texture past its backend, then drop the backend.
    pub(crate) fn detach(mut self) {
        self.retire();
        let _ = self.output.retire_head(self.identity);
    }

    fn retire(&mut self) {
        fair::retire(self);
        if let Some(mut lease) = self.lease.take() {
            if let Err(error) = PROCESS.service.retire(&mut lease, Instant::now()) {
                host_log!(
                    Category::Lifecycle,
                    Level::Warn,
                    "render head retire: {error}"
                );
            }
        }
    }
}

impl Drop for Head {
    /// A head dropped without [`Head::detach`] (its slot loop ended) retires
    /// its lease and stops its mailbox accepting its frames. The last frame
    /// stays for the consumer, as before.
    fn drop(&mut self) {
        self.retire();
        self.output.release_head(self.identity);
        #[cfg(feature = "render-diagnostics")]
        emit_budget_samples(self.budget.as_ref(), self.identity, "final");
    }
}

#[cfg(feature = "render-diagnostics")]
fn emit_budget_samples(
    budget: Option<&client::render::budget::RenderBudget>,
    identity: HeadIdentity,
    stage: &'static str,
) {
    if let Some(budget) = budget {
        for sample in budget.diagnostic_snapshots() {
            sample.emit(
                stage,
                identity.slot().incarnation().get(),
                identity.generation().get(),
            );
        }
    }
}

/// Retire `head` if there is one, then drain `output`: the draw-off and
/// backend-change detach. With no head the drain still runs, so a frame a
/// previous slot loop left behind never outlives draw off.
pub(crate) fn detach(head: Option<Head>, output: Option<&FrameBuf>) {
    match head {
        Some(head) => head.detach(),
        None => {
            if let Some(output) = output {
                let _ = output.take();
            }
        }
    }
}

thread_local! {
    /// The GPU head this slot thread is painting, lent to the scene hook for
    /// one `mainredraw`.
    static GPU_FRAME: RefCell<Option<GpuFrame>> = const { RefCell::new(None) };
}

/// One GPU frame's lent head.
struct GpuFrame {
    lease: HeadLease,
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    wake: Arc<HeadWake>,
    scenes: u64,
    fair: Option<fair::FairFrame>,
}

/// The client's scene-workspace hook. A thread painting a lent GPU head holds
/// that head's frame lease for exactly this scene submission. A thread with
/// no lent head (a renderer outside a slot head) submits directly under the
/// client's lock, as before.
fn scene_workspace(submit: &mut dyn FnMut()) {
    GPU_FRAME.with(|frame| match frame.borrow_mut().as_mut() {
        Some(frame) => {
            if frame.fair.is_some() {
                fair::submit(frame, submit);
            } else {
                unreachable!("a production GPU frame always holds fair admission");
            }
        }
        None => submit(),
    });
}

/// A head's notification sink: the latest publication sequence the service
/// announced for it, and the condition a waiting GPU head sleeps on.
struct HeadWake {
    owner: std::thread::ThreadId,
    slot_wake: Arc<dyn Notifier>,
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    latest_cross_notice: Mutex<Option<(PublishSequence, Instant)>>,
}

impl HeadWake {
    fn new(slot_wake: Arc<dyn Notifier>) -> Self {
        Self {
            owner: std::thread::current().id(),
            slot_wake,
            #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
            latest_cross_notice: Mutex::new(None),
        }
    }

    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    fn grant_notice(&self, sequence: PublishSequence) -> Option<Instant> {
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
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
