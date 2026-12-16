//! Memory-only paint input and owner observations shared by both comparison arms.
//!
//! This module does not implement a renderer or admission policy. The selected
//! head calls its existing paint path, with an optional paint-only loading input.
//! The input is restored before simulation resumes, including on unwind. The
//! fixed-layout observation owns no frame pixels, textures, strings, or vectors.
//! Its census enumerates only the owners documented by the client's common
//! `memory_case` module; it is not a complete heap or native-allocation census.

use std::cell::RefCell;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use client_adapter::render::backend::FrameOutput;
use client_adapter::render::budget::{RenderBudget, RenderResource};
use client_adapter::render::memory_case::Census;
use client_adapter::Client;

use crate::render::HeadIdentity;

thread_local! {
    static ACTIVE: RefCell<Option<Arc<Control>>> = const { RefCell::new(None) };
}

/// One diagnostic allocation per observed slot, independent of drawing state.
/// Both comparison arms use this exact type and install it on their actual
/// slot thread. No allocation occurs while recording a paint observation.
#[derive(Default)]
pub struct Control {
    loading: AtomicBool,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    paints: u64,
    loading_paints: u64,
    latest: Option<Observation>,
    path: Option<RenderPath>,
}

/// A completed call to the arm's existing paint path. `scene_cycle` in the
/// census is the renderer's preparation counter, not a GPU completion fence.
#[derive(Clone, Copy, Debug)]
pub struct Observation {
    pub slot: u64,
    pub head_generation: u64,
    pub paints: u64,
    pub loading_paints: u64,
    pub simulation_scene_state: i32,
    pub paint_scene_state: i32,
    pub census: Census,
    pub path: RenderPath,
}

/// Actual production owners observed inside the fair paint scope, without diagnostics.
#[derive(Clone, Copy, Debug)]
pub struct RenderPath {
    pub cpu_host_overlay: bool,
    pub budget_scope: bool,
    pub retained_3d_bytes: usize,
    pub budgets: [BudgetObservation; 13],
}

#[derive(Clone, Copy, Debug)]
pub struct BudgetObservation {
    pub resource: RenderResource,
    pub live: usize,
    pub peak: usize,
    pub maximum: usize,
}

fn observe_budget(budget: &RenderBudget, resource: RenderResource) -> BudgetObservation {
    let owner = budget
        .for_resource(resource)
        .expect("byte resource has an owner");
    BudgetObservation {
        resource,
        live: owner.live(),
        peak: owner.peak(),
        maximum: owner.maximum(),
    }
}

/// The production byte resources, in census order.
const BUDGET_RESOURCES: [RenderResource; 13] = [
    RenderResource::Capture,
    RenderResource::NavVertices,
    RenderResource::NavQuads,
    RenderResource::NavEdges,
    RenderResource::NavInput,
    RenderResource::HeadModels,
    RenderResource::HeadMisc,
    RenderResource::TempModels,
    RenderResource::SharedModels,
    RenderResource::SharedSprites,
    RenderResource::Vertex,
    RenderResource::ContextCpu,
    RenderResource::ContextGpu,
];

fn record_path(active: &Option<Arc<Control>>, cpu_host_overlay: bool, retained_3d_bytes: usize) {
    let Some(control) = active else { return };
    let budget = RenderBudget::current().expect("production paint owns a render budget");
    let budgets = BUDGET_RESOURCES.map(|resource| observe_budget(&budget, resource));
    control
        .state
        .lock()
        .expect("draw memory case state lock poisoned")
        .path = Some(RenderPath {
        cpu_host_overlay,
        budget_scope: RenderBudget::is_scoped(),
        retained_3d_bytes,
        budgets,
    });
}

pub(crate) fn record_render_path(cpu_host_overlay: bool, retained_3d_bytes: usize) {
    ACTIVE.with_borrow(|active| record_path(active, cpu_host_overlay, retained_3d_bytes));
}

impl Control {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn set_loading(&self, loading: bool) {
        self.loading.store(loading, Ordering::Release);
    }

    pub fn latest(&self) -> Option<Observation> {
        self.state
            .lock()
            .expect("draw memory case state lock poisoned")
            .latest
    }

    /// Release only the diagnostic observation. The renderer and mailbox own
    /// their resources; this operation never detaches or drains either one.
    pub fn clear_observation(&self) {
        self.state
            .lock()
            .expect("draw memory case state lock poisoned")
            .latest = None;
    }

    fn record(
        &self,
        identity: HeadIdentity,
        simulation_scene_state: i32,
        paint_scene_state: i32,
        loading: bool,
        census: &Census,
    ) {
        let mut state = self
            .state
            .lock()
            .expect("draw memory case state lock poisoned");
        state.paints = state
            .paints
            .checked_add(1)
            .expect("diagnostic paint counter exhausted");
        if loading {
            state.loading_paints = state
                .loading_paints
                .checked_add(1)
                .expect("diagnostic loading counter exhausted");
        }
        let path = state
            .path
            .take()
            .expect("every observed paint entered the production path");
        state.latest = Some(Observation {
            slot: identity.slot().incarnation().get(),
            head_generation: identity.generation().get(),
            paints: state.paints,
            loading_paints: state.loading_paints,
            simulation_scene_state,
            paint_scene_state,
            census: *census,
            path,
        });
    }
}

/// Bind the diagnostic to the current slot thread. Repeated frame hooks do
/// no allocation or Arc reference-count update once the same binding exists.
fn needs_rebind(previous: Option<&Arc<Control>>, control: &Arc<Control>) -> bool {
    previous.is_none_or(|previous| !Arc::ptr_eq(previous, control))
}

pub fn install(control: &Arc<Control>) {
    ACTIVE.with(|active| {
        let mut active = active.borrow_mut();
        if needs_rebind(active.as_ref(), control) {
            *active = Some(Arc::clone(control));
        }
    });
}

/// Release the current thread's diagnostic reference, without touching render
/// state. The isolated allocation receipt calls this before its final sample.
pub fn clear() {
    ACTIVE.with(|active| *active.borrow_mut() = None);
}

/// Call exactly the existing paint implementation, then retain only the
/// common fixed-layout census. No frame output is cloned or retained here.
pub(crate) fn paint(
    client: &mut Client,
    identity: HeadIdentity,
    redraw: impl FnOnce(&mut Client) -> (FrameOutput, Census),
) -> FrameOutput {
    let control = ACTIVE.with(|active| active.borrow().clone());
    let Some(control) = control else {
        return redraw(client).0;
    };
    let simulation_scene_state = client.scene_state;
    let loading = client.ingame && control.loading.load(Ordering::Acquire);
    if loading {
        client.scene_state = 1;
    }
    let paint_scene_state = client.scene_state;
    let result = catch_unwind(AssertUnwindSafe(|| redraw(client)));
    client.scene_state = simulation_scene_state;
    let (output, census) = match result {
        Ok(value) => value,
        Err(payload) => resume_unwind(payload),
    };
    control.record(
        identity,
        simulation_scene_state,
        paint_scene_state,
        loading,
        &census,
    );
    output
}
