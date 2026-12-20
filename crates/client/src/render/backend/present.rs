//! Per-head retained-present ownership and nonblocking consumer admission.

#[path = "present_budget.rs"]
mod budget;

#[path = "present_consumer.rs"]
mod consumer;

#[cfg(feature = "render-diagnostics")]
#[path = "present_diagnostics.rs"]
pub(super) mod diagnostics;

/// Fixed scalar-owner receipts. These do not inspect budget counters or
/// create GPU resources. Device-native allocations are not Rust descriptors.
#[cfg(any(test, feature = "render-test-hooks"))]
#[path = "present_test_hooks.rs"]
pub mod test_hooks;

pub use budget::{
    configure_retained_present_budget, process_retained_present_resource_count,
    RetainedPresentBudget, RETAINED_PRESENT_CAP,
};
#[cfg(any(feature = "render-diagnostics", feature = "draw-memory-profile"))]
pub use budget::{retained_present_stats, RetainedPresentStats};
pub use consumer::{ConsumerFrame, ConsumerRegistration};

use super::capture::CaptureGeometry;
use super::readback::ReadbackError;
use budget::RetainedPresentPermit;
use std::num::NonZeroU64;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
#[cfg(any(feature = "render-diagnostics", feature = "draw-memory-profile"))]
use std::time::Instant;

static NEXT_PRESENT_TOKEN: AtomicUsize = AtomicUsize::new(1);
static NEXT_CONSUMER_KEY: AtomicUsize = AtomicUsize::new(1);

/// Identity of one successfully submitted full-frame present.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct PresentToken(NonZeroU64);

impl PresentToken {
    pub const fn get(self) -> u64 {
        self.0.get()
    }
}

fn next_identity(counter: &AtomicUsize) -> Result<NonZeroU64, ReadbackError> {
    let value = counter
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |value| {
            value.checked_add(1)
        })
        .map_err(|_| ReadbackError::IdentityExhausted)?;
    let value = u64::try_from(value).map_err(|_| ReadbackError::IdentityExhausted)?;
    NonZeroU64::new(value).ok_or(ReadbackError::IdentityExhausted)
}

fn next_present_token() -> Result<PresentToken, ReadbackError> {
    next_identity(&NEXT_PRESENT_TOKEN).map(PresentToken)
}

fn try_lock_unpoisoned<T>(mutex: &Mutex<T>) -> Option<MutexGuard<'_, T>> {
    match mutex.try_lock() {
        Ok(guard) => Some(guard),
        Err(std::sync::TryLockError::Poisoned(error)) => Some(error.into_inner()),
        Err(std::sync::TryLockError::WouldBlock) => None,
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct ConsumerKey(NonZeroU64);

/// The policy applied to a retained game-frame readback.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReadbackKind {
    AnyFrame,
    ValidScene,
}

/// Latest producer state for one backend. The lock protects only the
/// short final copy/submit and consumer-slot transitions.
pub(super) struct PresentGate {
    pub(super) state: Mutex<PresentState>,
    registering: AtomicBool,
    unregister_requested: AtomicBool,
    retire_requested: AtomicBool,
}

pub(super) struct PresentState {
    token: Option<PresentToken>,
    has_valid_scene: bool,
    alive: bool,
    consumer: Option<Arc<RetainedPresent>>,
}

/// One immutable texture allocation per registered GPU head. It is reused
/// only while no ConsumerFrame owns the currently offered bytes.
pub(super) struct RetainedPresent {
    pub(super) device: wgpu::Device,
    pub(super) queue: wgpu::Queue,
    pub(super) geometry: CaptureGeometry,
    pub(super) texture: wgpu::Texture,
    pub(super) view: wgpu::TextureView,
    pub(super) state: Mutex<RetainedState>,
    release_pending: AtomicBool,
    _storage: crate::profiling::Allocation,
    _permit: RetainedPresentPermit,
    gate: Weak<PresentGate>,
    // Last: observe release only after the actual process permit has dropped.
    #[cfg(feature = "render-diagnostics")]
    diagnostics: diagnostics::Lifetime,
}

impl RetainedPresent {
    // Inlined into the frame-submit path so production builds keep the exact
    // code that two inline copies produced before the retained present existed.
    #[inline(always)]
    fn encode_copy(&self, encoder: &mut wgpu::CommandEncoder, present: &wgpu::Texture) {
        #[cfg(any(feature = "render-diagnostics", feature = "draw-memory-profile"))]
        let started = Instant::now();
        encoder.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                texture: present,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyTextureInfo {
                texture: &self.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::Extent3d {
                width: self.geometry.width(),
                height: self.geometry.height(),
                depth_or_array_layers: 1,
            },
        );
        #[cfg(any(feature = "render-diagnostics", feature = "draw-memory-profile"))]
        budget::record_copy_encode(started, self.geometry);
    }

    fn drain_pending_release(&self, state: &mut RetainedState) {
        if self.release_pending.swap(false, Ordering::AcqRel) {
            state.held = false;
            state.available = false;
            #[cfg(feature = "render-diagnostics")]
            diagnostics::released(state);
        }
    }

    fn try_offer(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        present: &wgpu::Texture,
        token: PresentToken,
        valid_scene: bool,
    ) -> Option<MutexGuard<'_, RetainedState>> {
        let mut state = try_lock_unpoisoned(&self.state)?;
        self.drain_pending_release(&mut state);
        if state.registered && !state.held {
            self.encode_copy(encoder, present);
            state.token = Some(token);
            state.has_valid_scene = valid_scene;
            state.available = true;
        }
        Some(state)
    }
}

pub(super) struct RetainedState {
    key: ConsumerKey,
    registered: bool,
    token: Option<PresentToken>,
    has_valid_scene: bool,
    held: bool,
    available: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum PresentSubmit {
    Fresh(PresentToken),
    Busy,
    IdentityExhausted,
    Retired,
}

fn encode_present_copy(
    encoder: &mut wgpu::CommandEncoder,
    source: &wgpu::Texture,
    present: &wgpu::Texture,
) {
    encoder.copy_texture_to_texture(
        wgpu::TexelCopyTextureInfo {
            texture: source,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyTextureInfo {
            texture: present,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::Extent3d {
            width: source.width(),
            height: source.height(),
            depth_or_array_layers: 1,
        },
    );
}

#[cfg(feature = "render-diagnostics")]
fn emit_presented_while_held(retained: Option<&RetainedState>, token: PresentToken) {
    if let Some(held) = retained.filter(|held| held.held) {
        diagnostics::emit(
            "presented_while_held",
            held.key.0.get(),
            held.token.map(PresentToken::get),
            Some(token.get()),
            Some(held.held),
            Some(held.registered),
        );
    }
}

impl PresentGate {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(PresentState {
                token: None,
                has_valid_scene: false,
                alive: true,
                consumer: None,
            }),
            registering: AtomicBool::new(false),
            unregister_requested: AtomicBool::new(false),
            retire_requested: AtomicBool::new(false),
        })
    }

    pub(super) fn retained_present_bytes(&self) -> usize {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.consumer.as_ref().map_or(0, |retained| {
            retained
                .geometry
                .checked_layout()
                .expect("registered retained geometry was validated before allocation")
                .0
        })
    }

    /// Run the final display and optional retained copy in one encoder and
    /// one queue submission. Contention submits the already-recorded ordinary
    /// chrome work without publishing a fresh output.
    pub(super) fn submit_present(
        &self,
        queue: &wgpu::Queue,
        mut encoder: wgpu::CommandEncoder,
        source: &wgpu::Texture,
        present: &wgpu::Texture,
        valid_scene: bool,
    ) -> PresentSubmit {
        let Some(mut state) = try_lock_unpoisoned(&self.state) else {
            queue.submit([encoder.finish()]);
            return PresentSubmit::Busy;
        };
        Self::apply_lifecycle(&mut state, self);
        if !state.alive {
            queue.submit([encoder.finish()]);
            return PresentSubmit::Retired;
        }
        let Ok(token) = next_present_token() else {
            queue.submit([encoder.finish()]);
            return PresentSubmit::IdentityExhausted;
        };
        encode_present_copy(&mut encoder, source, present);
        let retained = state.consumer.clone();
        let retained_guard = retained
            .as_ref()
            .and_then(|r| r.try_offer(&mut encoder, present, token, valid_scene));
        budget::submit_present_encoder(queue, encoder);
        state.token = Some(token);
        state.has_valid_scene = valid_scene;
        #[cfg(feature = "render-diagnostics")]
        emit_presented_while_held(retained_guard.as_deref(), token);
        drop(retained_guard);
        PresentSubmit::Fresh(token)
    }

    fn apply_lifecycle(state: &mut PresentState, gate: &PresentGate) {
        if gate.retire_requested.load(Ordering::Acquire) {
            #[cfg(feature = "render-diagnostics")]
            if state.alive {
                if let Some(retained) = state.consumer.as_ref() {
                    diagnostics::emit(
                        "producer_retired",
                        retained.diagnostics.key,
                        None,
                        None,
                        None,
                        None,
                    );
                }
            }
            state.alive = false;
            gate.unregister_requested.store(true, Ordering::Release);
        }
        Self::apply_unregister(state, &gate.unregister_requested);
    }

    fn apply_unregister(state: &mut PresentState, requested: &AtomicBool) {
        if !requested.swap(false, Ordering::AcqRel) {
            return;
        }
        let Some(retained) = state.consumer.clone() else {
            return;
        };
        let Some(mut retained_state) = try_lock_unpoisoned(&retained.state) else {
            requested.store(true, Ordering::Release);
            return;
        };
        retained_state.registered = false;
        retained_state.available = false;
        #[cfg(feature = "render-diagnostics")]
        diagnostics::emit(
            "unregistered",
            retained_state.key.0.get(),
            retained_state.token.map(PresentToken::get),
            None,
            Some(retained_state.held),
            Some(retained_state.registered),
        );
        if !retained_state.held {
            state.consumer = None;
        }
    }

    pub(super) fn retire(&self) {
        self.retire_requested.store(true, Ordering::Release);
        self.unregister_requested.store(true, Ordering::Release);
        let Some(mut state) = try_lock_unpoisoned(&self.state) else {
            return;
        };
        Self::apply_lifecycle(&mut state, self);
        state.alive = false;
    }
}

impl Drop for PresentGate {
    fn drop(&mut self) {
        // A gate can outlive its backend through a display handle or
        // registration; make that old identity fail closed for new offers.
        if let Ok(state) = self.state.get_mut() {
            state.alive = false;
        }
    }
}
