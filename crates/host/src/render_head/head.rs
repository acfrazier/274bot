//! One attached head: its service lease and the per-slot `Renderer` that
//! draws it, plus the slot worker's render envelope.

use std::cell::RefCell;
use std::fmt;
use std::sync::Arc;
use std::time::Instant;

use api::host_log;
use api::hostlog::{Category, Level};
use api::identity::{Notifier, SlotKey};
use client::client::Client;
use client::render::backend::{BackendKind, FrameOutput};
use client::render::Renderer;

use crate::render::{HeadIdentity, HeadLease, RenderError};
use crate::slot_io::FramePaintStatus;
use crate::FrameBuf;

use super::fair;
use super::process::PROCESS;
#[cfg(feature = "render-test-hooks")]
use super::test_hooks;
use super::wake::HeadWake;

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
    pub fn new(slot: SlotKey, output: Arc<FrameBuf>, wake: Arc<dyn Notifier>) -> Self {
        Self {
            slot,
            output,
            wake,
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
    pub fn fair_stats(&self) -> Option<fair::HeadFairStats> {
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

/// How a head's backend should be built: the slot's CPU-fidelity request and
/// its memory mode.
pub(crate) struct HeadBuild {
    /// Build the CPU fidelity backend instead of preferring the GPU one.
    pub prefer_cpu: bool,
    /// Build in the low-memory mode.
    pub lowmem: bool,
}

/// One attached head: its service lease and the per-slot `Renderer` that
/// draws it.
pub(crate) struct Head {
    /// `None` only while a GPU frame lends the lease to the scene hook.
    pub(in crate::render_head) lease: Option<HeadLease>,
    pub(in crate::render_head) identity: HeadIdentity,
    pub(in crate::render_head) wake: Arc<HeadWake>,
    pub(in crate::render_head) output: Arc<FrameBuf>,
    /// GPU scene submissions this head has published as its retained scene.
    pub(in crate::render_head) scenes: u64,
    pub(in crate::render_head) renderer: Renderer,
    /// The build request, so a GPU↔CPU or memory-mode change on a live slot
    /// is a retire and reattach, not a restart.
    prefer_cpu: bool,
    lowmem: bool,
    pub(in crate::render_head) fair: fair::FairHead,
    budget: Option<client::render::budget::RenderBudget>,
    #[cfg(feature = "render-diagnostics")]
    budget_observation_clock: BudgetObservationClock,
}

impl Head {
    /// Attach `render`'s slot to the process service, then build its backend.
    /// A refused attach builds nothing. From here on the slot's output
    /// mailbox accepts this head's frames.
    pub(crate) fn attach(render: &SlotRender, build: HeadBuild) -> Result<Self, RenderError> {
        let HeadBuild { prefer_cpu, lowmem } = build;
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
                    client
                        .world()
                        .map_or(0, client::core::World::render_storage_bytes),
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
    pub(in crate::render_head) static GPU_FRAME: RefCell<Option<GpuFrame>> = const { RefCell::new(None) };
}

/// One GPU frame's lent head.
pub(in crate::render_head) struct GpuFrame {
    pub(in crate::render_head) lease: HeadLease,
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    pub(in crate::render_head) wake: Arc<HeadWake>,
    pub(in crate::render_head) scenes: u64,
    pub(in crate::render_head) fair: Option<fair::FairFrame>,
}

/// The client's scene-workspace hook. A thread painting a lent GPU head holds
/// that head's frame lease for exactly this scene submission. A thread with
/// no lent head (a renderer outside a slot head) submits directly under the
/// client's lock, as before.
pub(in crate::render_head) fn scene_workspace(submit: &mut dyn FnMut()) {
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
