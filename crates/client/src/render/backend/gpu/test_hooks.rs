use std::cell::Cell;
use std::marker::PhantomData;
use std::rc::Rc;
use std::sync::MutexGuard;

use super::ctx::context;
use super::workspace::{SceneVertices, GPU_SCENE_LOCK};
use crate::render::backend::TextureHandle;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SceneTestPoint {
    AfterAdmission,
    BeforeTerminal,
    VertexCoordinateOverflow,
    OverlayEntry,
}

thread_local! {
    static HOOK: Cell<Option<fn(SceneTestPoint)>> = const { Cell::new(None) };
    static RESOURCE_FAILURE: Cell<Option<SceneTestPoint>> = const { Cell::new(None) };
}

pub struct ScopedSceneTestHook {
    previous: Option<fn(SceneTestPoint)>,
    thread_bound: PhantomData<Rc<()>>,
}

pub fn install_for_thread(hook: fn(SceneTestPoint)) -> ScopedSceneTestHook {
    ScopedSceneTestHook {
        previous: HOOK.replace(Some(hook)),
        thread_bound: PhantomData,
    }
}

impl Drop for ScopedSceneTestHook {
    fn drop(&mut self) {
        HOOK.set(self.previous);
    }
}

pub struct ScopedResourceFailure {
    previous: Option<SceneTestPoint>,
    thread_bound: PhantomData<Rc<()>>,
}

pub fn resource_failure_at(point: SceneTestPoint) -> ScopedResourceFailure {
    assert!(point != SceneTestPoint::OverlayEntry);
    ScopedResourceFailure {
        previous: RESOURCE_FAILURE.replace(Some(point)),
        thread_bound: PhantomData,
    }
}

impl Drop for ScopedResourceFailure {
    fn drop(&mut self) {
        RESOURCE_FAILURE.set(self.previous);
    }
}

pub struct SceneLockHolder {
    _guard: MutexGuard<'static, Option<SceneVertices>>,
}

pub fn hold_scene_lock() -> SceneLockHolder {
    SceneLockHolder {
        _guard: GPU_SCENE_LOCK.lock().unwrap_or_else(|e| e.into_inner()),
    }
}

/// Run `f` while holding the process GPU context's actual shared-assets
/// mutex. The test fixture cannot retain the guard or substitute a lock.
pub fn with_shared_assets_locked<R>(f: impl FnOnce() -> R) -> Result<R, String> {
    let context = context().ok_or_else(|| "shared GPU context is unavailable".to_string())?;
    let _assets = context
        .assets
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    Ok(f())
}

/// Run `f` while holding the tracked frame's actual present-state mutex.
/// This is a test-only contention seam; production submission stays try-lock.
pub fn with_present_gate_locked<R>(handle: &TextureHandle, f: impl FnOnce() -> R) -> R {
    let gate = handle
        .gate
        .as_ref()
        .expect("present-gate fixture requires a tracked texture");
    let _state = gate.state.lock().unwrap_or_else(|error| error.into_inner());
    f()
}

pub(super) fn at(point: SceneTestPoint) -> bool {
    if let Some(hook) = HOOK.get() {
        hook(point);
    }
    RESOURCE_FAILURE.get() == Some(point)
}
