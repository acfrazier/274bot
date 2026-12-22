//! One JS engine instance and what belongs to it rather than to one script.
//!
//! An [`Engine`] owns the underlying [`crate::js_engine::Engine`], its heap
//! budget, its [`HeapLatch`], and its cross-thread [`InterruptHandle`]. A
//! script is a [`Runtime`](super::js_runtime::Runtime): one context on an
//! engine, with its own globals, modules, microtask queue and native state.

use crate::js_engine::{
    Engine as JsEngine, HeapLatch as JsHeapLatch, Interrupt as JsInterrupt, JsContext,
};
use std::rc::Rc;

/// Thread-safe handle that terminates a running JS entry on this engine.
#[derive(Clone)]
pub(crate) struct InterruptHandle(JsInterrupt);

impl InterruptHandle {
    pub(crate) fn terminate_execution(&self) {
        self.0.arm();
    }

    pub(crate) fn cancel_terminate_execution(&self) {
        self.0.clear();
    }
}

/// The heap latch of an engine, for a holder that cannot borrow a runtime.
#[derive(Clone)]
pub(crate) struct HeapLatch(JsHeapLatch);

impl HeapLatch {
    /// Whether the engine reached its heap limit.
    pub(crate) fn exhausted(&self) -> bool {
        self.0.is_exhausted()
    }
}

/// Whether the engine backing `scope` reached its heap limit.
pub(crate) fn heap_exhausted(scope: &crate::js_engine::Scope<'_>) -> bool {
    scope.is_heap_exhausted()
}

/// One JS engine with its heap budget.
pub(crate) struct Engine {
    inner: JsEngine,
    heap: HeapLatch,
    interrupt: InterruptHandle,
}

impl Engine {
    /// Create an engine on this thread. `heap_limit` caps the JS heap in bytes;
    /// `None` leaves the heap uncapped. Reaching the cap latches the engine.
    pub(crate) fn new(heap_limit: Option<usize>) -> Result<Rc<Self>, String> {
        let inner = JsEngine::new(heap_limit.unwrap_or(0))?;
        let heap = HeapLatch(inner.heap().clone());
        let interrupt = InterruptHandle(inner.interrupt().clone());
        Ok(Rc::new(Self {
            inner,
            heap,
            interrupt,
        }))
    }

    pub(super) fn heap(&self) -> &HeapLatch {
        &self.heap
    }

    pub(crate) fn interrupt_handle(&self) -> InterruptHandle {
        self.interrupt.clone()
    }

    pub(super) fn open_context(&self) -> Result<JsContext, String> {
        self.inner.open_context()
    }

    pub(crate) fn heap_usage(&self) -> HeapUsage {
        HeapUsage::from_engine(&self.inner)
    }

    pub(crate) fn collect_garbage(&self) -> HeapUsage {
        self.inner.collect_garbage();
        HeapUsage::from_engine(&self.inner)
    }
}

/// Engine account of one isolate's memory, in bytes, and the contexts its heap holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeapUsage {
    /// Bytes of live JavaScript allocations.
    pub used_heap_size: usize,
    /// Total bytes accounted to the JS heap.
    pub total_heap_size: usize,
    /// Committed physical bytes accounted to the JS heap.
    pub total_physical_size: usize,
    /// Auxiliary malloced memory (0 when unified under the engine allocator).
    pub malloced_memory: usize,
    /// Off-heap external memory.
    pub external_memory: usize,
    /// Live contexts hosted on this engine.
    pub native_contexts: usize,
}

impl HeapUsage {
    pub(crate) fn from_engine(engine: &JsEngine) -> Self {
        let u = engine.heap_usage();
        Self {
            used_heap_size: u.used_bytes,
            total_heap_size: u.total_bytes,
            total_physical_size: u.total_bytes,
            malloced_memory: 0,
            external_memory: 0,
            native_contexts: u.native_contexts,
        }
    }
}
