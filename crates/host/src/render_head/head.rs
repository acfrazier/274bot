//! One attached head: its service lease and per-slot `Renderer`, plus the
//! slot worker's [`SlotRender`] envelope.

use std::fmt;
use std::sync::Arc;
#[cfg(feature = "render-diagnostics")]
use std::time::Instant;

use api::host_log;
use api::hostlog::{Category, Level};
use api::identity::SlotKey;
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
use client_adapter::render::backend::SceneProgress;
use client_adapter::render::backend::{BackendKind, FrameOutput};
use client_adapter::render::budget::{RenderBudget, RenderBudgetScope};
use client_adapter::render::Renderer;
use client_adapter::Client;

use crate::render::{HeadIdentity, HeadLease, RenderError};
use crate::slot_io::FramePaintStatus;
use crate::FrameBuf;

use super::process::{head_budget, HostPaintScope, PROCESS};
#[cfg(feature = "render-test-hooks")]
use super::test_hooks;

/// Fixed-size per-head renderer sample published on [`FrameBuf`].
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeadDrawStats {
    identity: HeadIdentity,
    backend: BackendKind,
    scene_paints: u64,
    has_valid_scene: bool,
    scene_progress: SceneProgress,
    retained_storage_allocations: u64,
    retained_storage_bytes: usize,
}

#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
impl HeadDrawStats {
    pub const fn identity(self) -> HeadIdentity {
        self.identity
    }

    pub const fn backend(self) -> BackendKind {
        self.backend
    }

    pub const fn scene_paints(self) -> u64 {
        self.scene_paints
    }

    pub const fn has_valid_scene(self) -> bool {
        self.has_valid_scene
    }

    pub const fn scene_progress(self) -> SceneProgress {
        self.scene_progress
    }

    pub const fn retained_storage_allocations(self) -> u64 {
        self.retained_storage_allocations
    }

    pub const fn retained_storage_bytes(self) -> usize {
        self.retained_storage_bytes
    }
}

/// A slot worker's render envelope: the worker's [`SlotKey`] and its
/// single-consumer output mailbox.
#[derive(Clone)]
pub struct SlotRender {
    slot: SlotKey,
    output: Arc<FrameBuf>,
    #[cfg(feature = "render-test-hooks")]
    test_control: Option<Arc<dyn test_hooks::RenderTestControl>>,
}

impl SlotRender {
    /// The envelope for one slot worker.
    pub fn new(slot: SlotKey, output: Arc<FrameBuf>) -> Self {
        Self {
            slot,
            output,
            #[cfg(feature = "render-test-hooks")]
            test_control: None,
        }
    }

    #[cfg(feature = "render-test-hooks")]
    pub fn with_test_control(mut self, control: Arc<dyn test_hooks::RenderTestControl>) -> Self {
        self.test_control = Some(control);
        self
    }

    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    pub fn draw_stats(&self) -> Option<HeadDrawStats> {
        self.output.draw_stats()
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

#[cfg(feature = "render-test-hooks")]
struct LoadingPaintScope<'a> {
    client: &'a mut Client,
    previous_scene_state: Option<i32>,
}

#[cfg(feature = "render-test-hooks")]
impl<'a> LoadingPaintScope<'a> {
    fn enter(client: &'a mut Client, loading: bool) -> Self {
        let previous_scene_state = (loading && client.ingame).then_some(client.scene_state);
        if previous_scene_state.is_some() {
            client.scene_state = 1;
        }
        Self {
            client,
            previous_scene_state,
        }
    }

    fn client(&mut self) -> &mut Client {
        self.client
    }
}

#[cfg(feature = "render-test-hooks")]
impl Drop for LoadingPaintScope<'_> {
    fn drop(&mut self) {
        if let Some(previous) = self.previous_scene_state {
            self.client.scene_state = previous;
        }
    }
}

/// One attached head: its service lease and the per-slot `Renderer` that
/// draws it.
pub(crate) struct Head {
    lease: Option<HeadLease>,
    identity: HeadIdentity,
    output: Arc<FrameBuf>,
    renderer: Renderer,
    prefer_cpu: bool,
    lowmem: bool,
    budget: RenderBudget,
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    scene_paints: u64,
    #[cfg(feature = "render-test-hooks")]
    test_control: Option<Arc<dyn test_hooks::RenderTestControl>>,
    #[cfg(feature = "render-diagnostics")]
    budget_observation_clock: BudgetObservationClock,
}

impl Head {
    /// Attach `render`'s slot to the process service, then build its backend.
    /// A refused attach builds nothing.
    pub(crate) fn attach(render: &SlotRender, build: HeadBuild) -> Result<Self, RenderError> {
        let HeadBuild { prefer_cpu, lowmem } = build;
        let lease = PROCESS.service.attach(render.slot)?;
        let identity = lease.identity();
        let budget = head_budget();
        let _budget_scope = RenderBudget::scope(&budget);
        let renderer = crate::capacity::off_cpu_wait(|| Renderer::new_prefer(lowmem, !prefer_cpu));
        render.output.attach_head(identity);
        #[cfg(feature = "render-diagnostics")]
        emit_budget_samples(&budget, identity, "initial");
        Ok(Self {
            lease: Some(lease),
            identity,
            output: Arc::clone(&render.output),
            renderer,
            prefer_cpu,
            lowmem,
            budget,
            #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
            scene_paints: 0,
            #[cfg(feature = "render-test-hooks")]
            test_control: render.test_control.clone(),
            #[cfg(feature = "render-diagnostics")]
            budget_observation_clock: BudgetObservationClock(Instant::now()),
        })
    }

    pub(crate) fn prefer_cpu(&self) -> bool {
        self.prefer_cpu
    }

    pub(crate) fn lowmem(&self) -> bool {
        self.lowmem
    }

    pub(crate) fn backend_kind(&self) -> BackendKind {
        self.renderer.backend_kind()
    }

    pub(crate) fn release_nav_debug_overlay(&mut self) {
        self.renderer.release_nav_debug_overlay();
    }

    pub(crate) fn budget_scope(&self) -> RenderBudgetScope {
        RenderBudget::scope(&self.budget)
    }

    /// Paint one frame directly on this head's backend.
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
        let _budget_scope = RenderBudget::scope(&self.budget);
        let _host_scope = HostPaintScope::enter();
        let frame = self.redraw_client(client);
        #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
        self.record_draw_stats();
        #[cfg(feature = "draw-memory-case")]
        crate::draw_memory_case::record_render_path(
            self.backend_kind() == BackendKind::Cpu && super::process::host_active(),
            self.renderer.retained_storage_bytes(),
        );
        #[cfg(feature = "draw-memory-profile")]
        self.record_render_bytes_sample(client, &frame);
        #[cfg(feature = "render-diagnostics")]
        if self.budget_observation_clock.due(Instant::now()) {
            emit_budget_samples(&self.budget, self.identity, "periodic");
        }
        frame
    }

    fn redraw_client(&mut self, client: &mut Client) -> FrameOutput {
        #[cfg(feature = "render-test-hooks")]
        {
            let loading = self
                .test_control
                .as_ref()
                .is_some_and(|control| control.loading_paint());
            let mut loading_scope = LoadingPaintScope::enter(client, loading);
            self.renderer.mainredraw(loading_scope.client())
        }
        #[cfg(not(feature = "render-test-hooks"))]
        self.renderer.mainredraw(client)
    }

    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    fn record_draw_stats(&mut self) {
        let scene_progress = self.renderer.scene_progress();
        if scene_progress == SceneProgress::Rebuilt {
            self.scene_paints = self.scene_paints.saturating_add(1);
        }
        self.output.publish_draw_stats(HeadDrawStats {
            identity: self.identity,
            backend: self.renderer.backend_kind(),
            scene_paints: self.scene_paints,
            has_valid_scene: self.renderer.has_valid_scene(),
            scene_progress,
            retained_storage_allocations: self.renderer.retained_storage_allocations(),
            retained_storage_bytes: self.renderer.retained_storage_bytes(),
        });
    }

    #[cfg(feature = "draw-memory-profile")]
    fn record_render_bytes_sample(&self, client: &Client, frame: &FrameOutput) {
        let Some(request) = self.output.render_bytes_request(self.identity) else {
            return;
        };
        let output_pixels = match frame {
            FrameOutput::PixMap(pixmap) => pixmap.pixels.capacity() * std::mem::size_of::<i32>(),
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
                    .map_or(0, |world| world.render_storage_bytes()),
            ),
        );
    }

    fn publication_status(&self) -> FramePaintStatus {
        FramePaintStatus::new(
            self.renderer.has_valid_scene(),
            self.renderer.render_fault(),
        )
    }

    #[cfg(not(feature = "journal-paint-proof"))]
    pub(crate) fn publish(&self, frame: FrameOutput) -> bool {
        self.output
            .publish_with_status(self.identity, frame, self.publication_status())
    }

    #[cfg(feature = "journal-paint-proof")]
    pub(crate) fn publish_journal_paint(
        &self,
        frame: FrameOutput,
        stamp: crate::JournalPaintStamp,
    ) -> bool {
        self.output
            .publish_journal_paint(self.identity, frame, stamp, self.publication_status())
    }

    pub(crate) fn detach(mut self) {
        self.retire();
        let _ = self.output.retire_head(self.identity);
    }

    fn retire(&mut self) {
        if let Some(mut lease) = self.lease.take() {
            if let Err(error) = PROCESS.service.retire(&mut lease) {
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
    fn drop(&mut self) {
        self.retire();
        self.output.release_head(self.identity);
        #[cfg(feature = "render-diagnostics")]
        emit_budget_samples(&self.budget, self.identity, "final");
    }
}

#[cfg(feature = "render-diagnostics")]
fn emit_budget_samples(budget: &RenderBudget, identity: HeadIdentity, stage: &'static str) {
    for sample in budget.diagnostic_snapshots() {
        sample.emit(
            stage,
            identity.slot().incarnation().get(),
            identity.generation().get(),
        );
    }
}

/// Retire `head` if there is one, then drain `output`.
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
