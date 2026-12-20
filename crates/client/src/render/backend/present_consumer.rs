use super::super::capture::CaptureGeometry;
use super::super::readback::ReadbackError;
use super::super::TextureHandle;
#[cfg(feature = "render-diagnostics")]
use super::diagnostics;
use super::{
    next_identity, try_lock_unpoisoned, ConsumerKey, PresentGate, PresentState, PresentToken,
    RetainedPresent, RetainedPresentBudget, RetainedState, NEXT_CONSUMER_KEY,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// Non-Clone registration for the one retained texture belonging to a head.
pub struct ConsumerRegistration {
    gate: Arc<PresentGate>,
    retained: Arc<RetainedPresent>,
    key: ConsumerKey,
}

/// Non-Clone accepted frame. Its Drop explicitly releases the held resource;
/// until then the producer must not overwrite the retained texture.
pub struct ConsumerFrame {
    pub(in super::super) retained: Arc<RetainedPresent>,
    key: ConsumerKey,
    token: PresentToken,
    has_valid_scene: bool,
}

struct RegisteringGuard<'a>(&'a AtomicBool);

impl Drop for RegisteringGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn acquire_registering(gate: &PresentGate) -> Result<RegisteringGuard<'_>, ReadbackError> {
    gate.registering
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .map_err(|_| ReadbackError::Busy)?;
    Ok(RegisteringGuard(&gate.registering))
}

fn lock_available_slot(gate: &PresentGate) -> Result<MutexGuard<'_, PresentState>, ReadbackError> {
    let mut state = try_lock_unpoisoned(&gate.state).ok_or(ReadbackError::Busy)?;
    PresentGate::apply_lifecycle(&mut state, gate);
    if !state.alive {
        return Err(ReadbackError::Retired);
    }
    if state.consumer.is_some() {
        return Err(ReadbackError::Busy);
    }
    Ok(state)
}

fn create_retained_texture(device: &wgpu::Device, geometry: CaptureGeometry) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("r274 retained consumer present"),
        size: wgpu::Extent3d {
            width: geometry.width(),
            height: geometry.height(),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
}

impl TextureHandle {
    /// Allocate and install the one retained present resource for this head.
    /// Registration does not promise the handle's already-published frame;
    /// the next successful present creates the first offer.
    pub fn try_register_consumer(&self) -> Result<ConsumerRegistration, ReadbackError> {
        let gate = self.gate.as_ref().ok_or(ReadbackError::Ungated)?.clone();
        if !self.fresh {
            return Err(ReadbackError::Busy);
        }
        let geometry = CaptureGeometry::new(self.width, self.height);
        let (raw_bytes, _, _) = geometry.checked_layout()?;
        let _registering = acquire_registering(&gate)?;
        drop(lock_available_slot(&gate)?);
        let (key, retained) = self.allocate_retained(&gate, geometry, raw_bytes)?;
        lock_available_slot(&gate)?.consumer = Some(Arc::clone(&retained));
        drop(_registering);
        #[cfg(feature = "render-diagnostics")]
        diagnostics::emit(
            "registered",
            key.0.get(),
            None,
            None,
            Some(false),
            Some(true),
        );
        Ok(ConsumerRegistration {
            gate,
            retained,
            key,
        })
    }

    fn allocate_retained(
        &self,
        gate: &Arc<PresentGate>,
        geometry: CaptureGeometry,
        raw_bytes: usize,
    ) -> Result<(ConsumerKey, Arc<RetainedPresent>), ReadbackError> {
        let permit = RetainedPresentBudget::process().try_acquire()?;
        let texture = create_retained_texture(&self.device, geometry);
        #[cfg(any(feature = "render-diagnostics", feature = "draw-memory-profile"))]
        let permit = permit.record_allocation(raw_bytes);
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let key = ConsumerKey(next_identity(&NEXT_CONSUMER_KEY)?);
        let retained = Arc::new(RetainedPresent {
            device: self.device.clone(),
            queue: self.queue.clone(),
            geometry,
            _storage: crate::profiling::Allocation::new(0, raw_bytes as u64),
            texture,
            view,
            state: Mutex::new(RetainedState {
                key,
                registered: true,
                token: None,
                has_valid_scene: false,
                held: false,
                available: false,
            }),
            release_pending: AtomicBool::new(false),
            _permit: permit,
            gate: Arc::downgrade(gate),
            #[cfg(feature = "render-diagnostics")]
            diagnostics: diagnostics::Lifetime { key: key.0.get() },
        });
        Ok((key, retained))
    }
}

impl ConsumerRegistration {
    /// The actual registration identity, for binding observation to a host head.
    #[cfg(feature = "render-diagnostics")]
    pub fn diagnostic_key(&self) -> u64 {
        self.key.0.get()
    }

    fn lock_registered_gate(&self) -> Result<MutexGuard<'_, PresentState>, ReadbackError> {
        let mut gate_state = try_lock_unpoisoned(&self.gate.state).ok_or(ReadbackError::Busy)?;
        PresentGate::apply_lifecycle(&mut gate_state, &self.gate);
        let matches = gate_state.alive
            && gate_state
                .consumer
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &self.retained));
        if !matches {
            return Err(ReadbackError::Retired);
        }
        Ok(gate_state)
    }

    /// Take the newest unheld offer, if one exists. A frame already held by
    /// this consumer remains immutable until its explicit release.
    pub fn try_take_frame(&self) -> Result<Option<ConsumerFrame>, ReadbackError> {
        let _gate_state = self.lock_registered_gate()?;
        let mut retained_state =
            try_lock_unpoisoned(&self.retained.state).ok_or(ReadbackError::Busy)?;
        self.retained.drain_pending_release(&mut retained_state);
        if !retained_state.registered || retained_state.key != self.key {
            return Err(ReadbackError::Retired);
        }
        let token = match retained_state.token {
            Some(token) if !retained_state.held && retained_state.available => token,
            _ => return Ok(None),
        };
        retained_state.held = true;
        retained_state.available = false;
        #[cfg(feature = "render-diagnostics")]
        diagnostics::emit(
            "held",
            self.key.0.get(),
            Some(token.get()),
            None,
            Some(retained_state.held),
            Some(retained_state.registered),
        );
        Ok(Some(ConsumerFrame {
            retained: Arc::clone(&self.retained),
            key: self.key,
            token,
            has_valid_scene: retained_state.has_valid_scene,
        }))
    }
}

impl Drop for ConsumerRegistration {
    fn drop(&mut self) {
        #[cfg(feature = "render-diagnostics")]
        diagnostics::emit(
            "unregister_requested",
            self.key.0.get(),
            None,
            None,
            None,
            None,
        );
        let Some(mut gate_state) = try_lock_unpoisoned(&self.gate.state) else {
            self.gate
                .unregister_requested
                .store(true, Ordering::Release);
            return;
        };
        if !gate_state
            .consumer
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &self.retained))
        {
            return;
        }
        let Some(mut retained_state) = try_lock_unpoisoned(&self.retained.state) else {
            self.gate
                .unregister_requested
                .store(true, Ordering::Release);
            return;
        };
        if retained_state.key == self.key {
            retained_state.registered = false;
            retained_state.available = false;
            #[cfg(feature = "render-diagnostics")]
            diagnostics::emit(
                "unregistered",
                self.key.0.get(),
                retained_state.token.map(PresentToken::get),
                None,
                Some(retained_state.held),
                Some(retained_state.registered),
            );
            if !retained_state.held {
                gate_state.consumer = None;
            }
        }
    }
}

impl ConsumerFrame {
    pub fn present_token(&self) -> PresentToken {
        self.token
    }

    pub fn has_valid_scene(&self) -> bool {
        self.has_valid_scene
    }

    pub fn display_view(&self) -> &wgpu::TextureView {
        &self.retained.view
    }

    pub(in super::super) fn key_matches(&self, state: &RetainedState) -> bool {
        state.key == self.key && state.token == Some(self.token) && state.held
    }

    pub(in super::super) fn release_gate_resource_if_unregistered(&self) {
        #[cfg(feature = "render-diagnostics")]
        diagnostics::emit(
            "release_requested",
            self.key.0.get(),
            Some(self.token.get()),
            None,
            None,
            None,
        );
        let released = {
            let Some(mut state) = try_lock_unpoisoned(&self.retained.state) else {
                self.retained.release_pending.store(true, Ordering::Release);
                #[cfg(feature = "render-diagnostics")]
                diagnostics::emit(
                    "release_deferred",
                    self.key.0.get(),
                    Some(self.token.get()),
                    None,
                    None,
                    None,
                );
                return;
            };
            let retired = self
                .retained
                .gate
                .upgrade()
                .is_none_or(|gate| gate.retire_requested.load(Ordering::Acquire));
            if state.key == self.key && state.held && state.token == Some(self.token) {
                state.held = false;
                state.available = false;
                #[cfg(feature = "render-diagnostics")]
                diagnostics::emit(
                    "released",
                    self.key.0.get(),
                    Some(self.token.get()),
                    None,
                    Some(state.held),
                    Some(state.registered),
                );
            }
            if retired {
                state.registered = false;
                state.available = false;
            }
            !state.registered && !state.held
        };
        if released {
            self.clear_gate_consumer();
        }
    }

    fn clear_gate_consumer(&self) {
        let Some(gate) = self.retained.gate.upgrade() else {
            return;
        };
        let Some(mut state) = try_lock_unpoisoned(&gate.state) else {
            gate.unregister_requested.store(true, Ordering::Release);
            return;
        };
        if state
            .consumer
            .as_ref()
            .is_some_and(|retained| Arc::ptr_eq(retained, &self.retained))
        {
            state.consumer = None;
        }
    }
}

impl Drop for ConsumerFrame {
    fn drop(&mut self) {
        self.release_gate_resource_if_unregistered();
    }
}
