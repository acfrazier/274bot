//! Explicit integration-test configuration, capture fixtures and receipts.
use super::calibration::{
    fair_process_static_bytes, head_thread_local_bytes, process_budget_scalar_receipt,
    validate_calibration, CALIBRATION, CONFIG,
};
use std::sync::LazyLock;

use client::render::Renderer;

use crate::FrameBuf;

use super::super::head::{HeadBuild, SlotRender};
use super::super::process::ProcessRender;
use super::*;

mod receipt;

/// Explicit integration-test configuration, never a production default.
#[derive(Clone, Copy)]
pub struct ProcessFixture {
    pub grant_ttl: Duration,
    pub quantum: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderTestPoint {
    AfterConsume,
    BeforeTerminal,
    BeforeLeaseRelease,
    AfterLeaseRelease,
    OverlayEntry,
}

#[derive(Debug, Clone, Copy)]
pub struct RenderTestEvent {
    pub head: HeadIdentity,
    pub point: RenderTestPoint,
    pub owns_lease: bool,
    pub reservation: Option<ReservationIdentity>,
}

/// Paint-only crosshair input, restored before the next simulation step.
#[derive(Debug, Clone, Copy)]
pub enum RenderTestCross {
    Hidden,
    At { x: i32, y: i32 },
}

pub trait RenderTestControl: Send + Sync {
    fn now(&self) -> Instant;
    fn loading_paint(&self) -> bool {
        false
    }
    fn cross_paint(&self) -> Option<RenderTestCross> {
        None
    }
    fn resource_failure(&self) -> Option<client::render::backend::gpu::test_hooks::SceneTestPoint> {
        None
    }
    /// Observe a completed simulation pass, independent of paint cadence.
    fn client_cycle(
        &self,
        _slot: SlotKey,
        _backend: BackendKind,
        _cycle: i32,
        _complete_game_scene: bool,
    ) {
    }
    fn at(&self, event: RenderTestEvent);
}

pub fn configure_process(fixture: ProcessFixture) -> Result<(), RenderError> {
    let mut config = lock(&CONFIG);
    if config.started || config.fixture.is_some() || CALIBRATION.get().is_some() {
        return Err(RenderError::ConfigurationLocked);
    }
    let calibration = CalibrationConfig {
        grant_ttl: fixture.grant_ttl,
        scene_quantum: fixture.quantum,
    };
    validate_calibration(calibration)?;
    CALIBRATION
        .set(calibration)
        .map_err(|_| RenderError::ConfigurationLocked)?;
    config.fixture = Some(fixture);
    Ok(())
}

/// Supply fixture-owned memory ceilings after fair admission is configured,
/// and before the first process service or head is constructed.
pub fn configure_render_budgets(
    limits: client::render::budget::RenderBudgetLimits,
) -> Result<(), RenderError> {
    let mut config = lock(&CONFIG);
    if config.started || config.fixture.is_none() || config.budget.is_some() {
        return Err(RenderError::ConfigurationLocked);
    }
    config.budget = Some(client::render::budget::RenderBudget::new(limits));
    Ok(())
}

/// Charge headed shared-device initialization to the configured process
/// budget before any slot constructs its own head-local budget scope.
pub fn with_process_render_budget<T>(action: impl FnOnce() -> T) -> T {
    super::with_process_render_budget(action)
}

/// Install a caller-owned control for real slots created by a headed
/// integration fixture. This cannot enable fair admission on its own.
pub fn configure_process_control(control: Arc<dyn RenderTestControl>) -> Result<(), RenderError> {
    let mut config = lock(&CONFIG);
    if config.started || config.fixture.is_none() || config.control.is_some() {
        return Err(RenderError::ConfigurationLocked);
    }
    config.control = Some(control);
    Ok(())
}

/// Genuine producer used by cross-crate capture tests. Stamps can only
/// leave this fixture through the real renderer and mailbox publisher.
pub struct CaptureFixture {
    head: Head,
    render: SlotRender,
    _park: crate::SlotPark,
}

/// Backend and memory selection for [`CaptureFixture::new`].
pub struct CaptureFixtureOptions {
    pub prefer_cpu: bool,
    pub lowmem: bool,
}

impl CaptureFixture {
    pub fn new(slot: SlotKey, options: CaptureFixtureOptions) -> Result<Self, RenderError> {
        let output = FrameBuf::new();
        let (wake, park) = crate::wake_channel();
        let render = SlotRender::new(slot, output, Arc::new(wake));
        let head = Head::attach(
            &render,
            HeadBuild {
                prefer_cpu: options.prefer_cpu,
                lowmem: options.lowmem,
            },
        )?;
        Ok(Self {
            head,
            render,
            _park: park,
        })
    }

    pub fn output(&self) -> &Arc<FrameBuf> {
        self.render.output()
    }

    pub fn backend_kind(&self) -> BackendKind {
        self.head.backend_kind()
    }

    pub fn note_due(&mut self, now: Instant) -> Result<(), RenderError> {
        self.head.note_due(now)
    }

    pub fn paint(&mut self, client: &mut Client) -> bool {
        let frame = self.head.paint(client);
        #[cfg(not(feature = "journal-paint-proof"))]
        {
            self.head.publish(frame)
        }
        #[cfg(feature = "journal-paint-proof")]
        {
            self.head.publish_journal_paint(
                frame,
                crate::JournalPaintStamp {
                    modal_root: client.main_modal_id,
                    journal_paint_hidden: client.journal_paint_hidden(),
                },
            )
        }
    }
}

/// Fixed render scalar storage grouped by the accepted memory rows.
///
/// `s_head` includes the inline `Head` state other than `Renderer` (already
/// reported by the renderer census), the per-head HeadWake and HeadCell Arc
/// allocation blocks, enabled head-local budget states, and head-thread
/// TLS. It counts neither the aliased HeadWake notifier payload nor the
/// pre-existing SlotWake payload. The caller-supplied RenderTestControl Arc
/// payload is fixture-owned and is not represented as zero-byte storage.
/// The mailbox row is the no-hooks production layout, not the larger instrumented `FrameBuf`.
/// The no-hooks slot-I/O receipt measures that layout against the actual production type.
/// `s_consumer_active_bytes` omits the gate block already present in `s_gate`; `s_consumer`
/// is the draining receipt, which adds that gate block once when its producer has retired.
#[derive(Debug, Clone, Copy, Default, Eq, PartialEq)]
pub struct ScalarReceipt {
    s_head: usize,
    s_gate: usize,
    s_consumer_active_bytes: usize,
    s_consumer: usize,
    s_service: usize,
    mailbox_per_loaded_bot_bytes: usize,
    head_inline_bytes: usize,
    head_thread_local_bytes: usize,
    head_wake_arc_allocation_bytes: usize,
    head_cell_arc_allocation_bytes: usize,
    head_budget_state_allocation_count: usize,
    head_budget_arc_allocation_bytes: usize,
    render_process_static_bytes: usize,
    fair_process_static_bytes: usize,
    render_service_arc_allocation_bytes: usize,
    process_budget_state_allocation_count: usize,
    process_budget_arc_allocation_bytes: usize,
    present_gate_arc_allocation_bytes: usize,
    present_retained_arc_allocation_bytes: usize,
    present_registration_descriptor_bytes: usize,
    present_held_frame_descriptor_bytes: usize,
    present_draining_gate_arc_allocation_bytes: usize,
    present_process_service_bytes: usize,
}

impl ScalarReceipt {
    pub const fn s_head(self) -> usize {
        self.s_head
    }
    pub const fn s_gate(self) -> usize {
        self.s_gate
    }
    pub const fn s_consumer_active_bytes(self) -> usize {
        self.s_consumer_active_bytes
    }
    pub const fn s_consumer(self) -> usize {
        self.s_consumer
    }
    pub const fn s_service(self) -> usize {
        self.s_service
    }
    pub const fn mailbox_per_loaded_bot_bytes(self) -> usize {
        self.mailbox_per_loaded_bot_bytes
    }
    pub const fn head_inline_bytes(self) -> usize {
        self.head_inline_bytes
    }
    pub const fn head_thread_local_bytes(self) -> usize {
        self.head_thread_local_bytes
    }
    pub const fn head_wake_arc_allocation_bytes(self) -> usize {
        self.head_wake_arc_allocation_bytes
    }
    pub const fn head_cell_arc_allocation_bytes(self) -> usize {
        self.head_cell_arc_allocation_bytes
    }
    pub const fn head_budget_state_allocation_count(self) -> usize {
        self.head_budget_state_allocation_count
    }
    pub const fn head_budget_arc_allocation_bytes(self) -> usize {
        self.head_budget_arc_allocation_bytes
    }
}

/// Head-row storage measured for [`ScalarReceipt`].
struct HeadRows {
    inline_bytes: usize,
    thread_local_bytes: usize,
    wake_arc_allocation_bytes: usize,
    cell_arc_allocation_bytes: usize,
    budget_state_allocation_count: usize,
    budget_arc_allocation_bytes: usize,
}

fn head_rows(budgets_enabled: bool) -> HeadRows {
    let inline_bytes = std::mem::size_of::<Head>() - std::mem::size_of::<Renderer>();
    let thread_local_bytes = head_thread_local_bytes(budgets_enabled);
    let wake_arc_allocation_bytes = crate::render::arc_allocation_bytes::<HeadWake>();
    let cell_arc_allocation_bytes = crate::render::head_cell_arc_allocation_bytes();
    let budget_state_allocation_count = if budgets_enabled {
        client::render::budget::RenderBudget::head_local_state_count()
    } else {
        0
    };
    let budget_arc_allocation_bytes = if budgets_enabled {
        client::render::budget::RenderBudget::head_local_state_allocation_bytes()
    } else {
        0
    };
    HeadRows {
        inline_bytes,
        thread_local_bytes,
        wake_arc_allocation_bytes,
        cell_arc_allocation_bytes,
        budget_state_allocation_count,
        budget_arc_allocation_bytes,
    }
}

/// Return release `size_of` receipts for one head, one GPU gate, one
/// registered/draining consumer and the process-wide render owners.
/// No backend renderer census or budget live-byte counter is queried.
pub fn scalar_receipt() -> ScalarReceipt {
    let present = client::render::backend::present::test_hooks::scalar_receipt();
    let process_budget = process_budget_scalar_receipt();
    let budgets_enabled = process_budget.state_allocation_count != 0;
    let head = head_rows(budgets_enabled);
    let s_head = head.inline_bytes
        + head.thread_local_bytes
        + head.wake_arc_allocation_bytes
        + head.cell_arc_allocation_bytes
        + head.budget_arc_allocation_bytes;
    let render_process_static_bytes = std::mem::size_of::<LazyLock<ProcessRender>>();
    let fair_process_static_bytes = fair_process_static_bytes();
    let render_service_arc_allocation_bytes = crate::render::service_arc_allocation_bytes();
    let present_process_service_bytes = present.process_service_bytes();
    let s_service = render_process_static_bytes
        + fair_process_static_bytes
        + render_service_arc_allocation_bytes
        + process_budget.state_allocation_bytes
        + present_process_service_bytes;
    let s_consumer = present.s_consumer();
    let present_draining_gate_arc_allocation_bytes = present.draining_gate_allocation_bytes();
    let s_consumer_active_bytes = s_consumer
        .checked_sub(present_draining_gate_arc_allocation_bytes)
        .expect("draining gate allocation is included in the consumer receipt");
    ScalarReceipt {
        s_head,
        s_gate: present.s_gate(),
        s_consumer_active_bytes,
        s_consumer,
        s_service,
        mailbox_per_loaded_bot_bytes: FrameBuf::fixed_storage_bytes(),
        head_inline_bytes: head.inline_bytes,
        head_thread_local_bytes: head.thread_local_bytes,
        head_wake_arc_allocation_bytes: head.wake_arc_allocation_bytes,
        head_cell_arc_allocation_bytes: head.cell_arc_allocation_bytes,
        head_budget_state_allocation_count: head.budget_state_allocation_count,
        head_budget_arc_allocation_bytes: head.budget_arc_allocation_bytes,
        render_process_static_bytes,
        fair_process_static_bytes,
        render_service_arc_allocation_bytes,
        process_budget_state_allocation_count: process_budget.state_allocation_count,
        process_budget_arc_allocation_bytes: process_budget.state_allocation_bytes,
        present_gate_arc_allocation_bytes: present.gate_allocation_bytes(),
        present_retained_arc_allocation_bytes: present.retained_present_allocation_bytes(),
        present_registration_descriptor_bytes: present.registration_descriptor_bytes(),
        present_held_frame_descriptor_bytes: present.held_frame_descriptor_bytes(),
        present_draining_gate_arc_allocation_bytes,
        present_process_service_bytes,
    }
}
